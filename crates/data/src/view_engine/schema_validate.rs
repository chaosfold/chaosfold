use super::is_numeric_arrow_type;
use datafusion::arrow::datatypes::{DataType, Schema};
use kernel_core::view::{
    suggest_closest, ChartLayerSpec, ChartMarginalYSpec, ChartRefLinesQuerySpec,
    ChartRegionsQuerySpec, ChartSubPaneSpec, DetailDrawerSpec, KpiAgg, KpiItemSpec, SortSpec,
    TableColumnSpec, TableFilterSpec, ViewBlock, ViewDiagnostic, ViewSpec,
};
use std::collections::BTreeMap;
use std::sync::Arc;

struct SchemaMeta {
    avail: Vec<String>,
    types: BTreeMap<String, DataType>,
    nums: Vec<String>,
}

fn extract_schema_meta(
    schemas: &BTreeMap<String, Arc<Schema>>,
    query: &str,
) -> Option<SchemaMeta> {
    let sch = schemas.get(query)?;
    let mut avail = Vec::with_capacity(sch.fields().len());
    let mut types = BTreeMap::new();
    let mut nums = Vec::new();
    for f in sch.fields() {
        avail.push(f.name().clone());
        types.insert(f.name().clone(), f.data_type().clone());
        if is_numeric_arrow_type(f.data_type()) {
            nums.push(f.name().clone());
        }
    }
    Some(SchemaMeta { avail, types, nums })
}

fn diag_missing_col(path: String, col: &str, query: &str, avail: &[String]) -> ViewDiagnostic {
    let refs: Vec<&str> = avail.iter().map(String::as_str).collect();
    let sug = suggest_closest(col, &refs);
    ViewDiagnostic {
        severity: "error".into(),
        code: "MISSING_SQL_COLUMN".into(),
        path,
        message: format!("Column '{}' not found in query '{}' output schema.", col, query),
        allowed: Vec::new(),
        available_columns: avail.to_vec(),
        did_you_mean: sug.clone(),
        fix_hint: Some(match sug {
            Some(s) => format!("Change column to '{}' or alias it in `queries.{}.sql`.", s, query),
            None => format!(
                "Select '{}' in `queries.{}.sql` or choose from `available_columns`.",
                col, query
            ),
        }),
        example: None,
    }
}

fn diag_type_mismatch(
    path: String,
    col: &str,
    actual: &DataType,
    numeric_cols: &[String],
) -> ViewDiagnostic {
    ViewDiagnostic {
        severity: "error".into(),
        code: "TYPE_MISMATCH".into(),
        path,
        message: format!(
            "Column '{}' has Arrow type {}, expected numeric (Int/Float/Decimal).",
            col, actual
        ),
        allowed: numeric_cols.to_vec(),
        available_columns: numeric_cols.to_vec(),
        did_you_mean: None,
        fix_hint: Some(
            "Bind numeric aggregations, tone thresholds, or chart y_field to a numeric column."
                .into(),
        ),
        example: None,
    }
}

fn check_col_exists(
    col: &str,
    path: String,
    query: &str,
    meta: &SchemaMeta,
    issues: &mut Vec<ViewDiagnostic>,
) {
    if !meta.types.contains_key(col) {
        issues.push(diag_missing_col(path, col, query, &meta.avail));
    }
}

fn check_col_numeric(
    col: &str,
    path: String,
    query: &str,
    meta: &SchemaMeta,
    issues: &mut Vec<ViewDiagnostic>,
) {
    match meta.types.get(col) {
        None => issues.push(diag_missing_col(path, col, query, &meta.avail)),
        Some(dt) if !is_numeric_arrow_type(dt) => {
            issues.push(diag_type_mismatch(path, col, dt, &meta.nums));
        }
        _ => {}
    }
}

fn validate_chart_layers_against_schema(
    layers: &[ChartLayerSpec],
    lpath_prefix: &str,
    query: &str,
    meta: &SchemaMeta,
    issues: &mut Vec<ViewDiagnostic>,
) {
    for (li, layer) in layers.iter().enumerate() {
        let lp = format!("{}[{}]", lpath_prefix, li);
        for (fname, fopt) in [
            ("y_field", &layer.y_field),
            ("open_field", &layer.open_field),
            ("high_field", &layer.high_field),
            ("low_field", &layer.low_field),
            ("close_field", &layer.close_field),
        ] {
            if let Some(ref col) = fopt {
                check_col_numeric(col, format!("{}.{}", lp, fname), query, meta, issues);
            }
        }
        for (fname, fopt) in [
            ("tone_column", &layer.tone_column),
            ("callout_column", &layer.callout_column),
        ] {
            if let Some(ref col) = fopt {
                check_col_exists(col, format!("{}.{}", lp, fname), query, meta, issues);
            }
        }
    }
}

fn validate_kpi_strip_bindings(
    bpath: &str,
    query: &str,
    items: &[KpiItemSpec],
    meta: &SchemaMeta,
    issues: &mut Vec<ViewDiagnostic>,
) {
    for (i, item) in items.iter().enumerate() {
        if let Some(ref col) = item.column {
            let ipath = format!("{}.items[{}].column", bpath, i);
            match meta.types.get(col) {
                None => issues.push(diag_missing_col(ipath, col, query, &meta.avail)),
                Some(dt)
                    if matches!(item.agg, KpiAgg::Sum | KpiAgg::Avg)
                        && !is_numeric_arrow_type(dt) =>
                {
                    issues.push(diag_type_mismatch(ipath, col, dt, &meta.nums));
                }
                _ => {}
            }
        }
    }
}

fn validate_table_col_binding(
    col: &TableColumnSpec,
    cpath: &str,
    query: &str,
    meta: &SchemaMeta,
    issues: &mut Vec<ViewDiagnostic>,
) {
    let Some(dt) = meta.types.get(&col.key) else {
        issues.push(diag_missing_col(format!("{}.key", cpath), &col.key, query, &meta.avail));
        return;
    };
    let needs_num_fmt = col
        .format
        .as_deref()
        .map(|f| f.starts_with("number:") || f.starts_with("percent:"))
        .unwrap_or(false);
    if (needs_num_fmt || col.tone_rule.is_some()) && !is_numeric_arrow_type(dt) {
        issues.push(diag_type_mismatch(format!("{}.key", cpath), &col.key, dt, &meta.nums));
    }
}

struct DataTableBindingTarget<'a> {
    query: &'a str,
    row_key: &'a [String],
    default_sort: Option<&'a SortSpec>,
    filters: &'a [TableFilterSpec],
    columns: &'a [TableColumnSpec],
}

fn validate_data_table_bindings(
    bpath: &str,
    target: &DataTableBindingTarget<'_>,
    meta: &SchemaMeta,
    issues: &mut Vec<ViewDiagnostic>,
) {
    let DataTableBindingTarget { query, row_key, default_sort, filters, columns } = *target;
    for rk in row_key {
        check_col_exists(rk, format!("{}.row_key", bpath), query, meta, issues);
    }
    if let Some(sort) = default_sort {
        check_col_exists(&sort.column, format!("{}.default_sort.column", bpath), query, meta, issues);
    }
    for (fi, flt) in filters.iter().enumerate() {
        check_col_exists(&flt.column, format!("{}.filters[{}].column", bpath, fi), query, meta, issues);
        for (aj, acol) in flt.also_columns.iter().enumerate() {
            check_col_exists(
                acol,
                format!("{}.filters[{}].also_columns[{}]", bpath, fi, aj),
                query,
                meta,
                issues,
            );
        }
    }
    for (ci, col) in columns.iter().enumerate() {
        validate_table_col_binding(col, &format!("{}.columns[{}]", bpath, ci), query, meta, issues);
    }
}

fn validate_chart_aux_queries(
    bpath: &str,
    schemas: &BTreeMap<String, Arc<Schema>>,
    ref_lines_query: Option<&ChartRefLinesQuerySpec>,
    regions_query: Option<&ChartRegionsQuerySpec>,
    marginal_y: Option<&ChartMarginalYSpec>,
    issues: &mut Vec<ViewDiagnostic>,
) {
    if let Some(rq) = ref_lines_query {
        if let Some(meta) = extract_schema_meta(schemas, &rq.query) {
            check_col_numeric(&rq.value_field, format!("{}.ref_lines_query.value_field", bpath), &rq.query, &meta, issues);
            for (fname, fopt) in [("label_field", &rq.label_field), ("tone_field", &rq.tone_field), ("style_field", &rq.style_field)] {
                if let Some(ref col) = fopt {
                    check_col_exists(col, format!("{}.ref_lines_query.{}", bpath, fname), &rq.query, &meta, issues);
                }
            }
        }
    }
    if let Some(rq) = regions_query {
        if let Some(meta) = extract_schema_meta(schemas, &rq.query) {
            for (fname, col) in [("y_min_field", &rq.y_min_field), ("y_max_field", &rq.y_max_field)] {
                check_col_numeric(col, format!("{}.regions_query.{}", bpath, fname), &rq.query, &meta, issues);
            }
            for (fname, fopt) in [
                ("x_start_field", &rq.x_start_field),
                ("x_end_field", &rq.x_end_field),
                ("label_field", &rq.label_field),
                ("tone_field", &rq.tone_field),
            ] {
                if let Some(ref col) = fopt {
                    check_col_exists(col, format!("{}.regions_query.{}", bpath, fname), &rq.query, &meta, issues);
                }
            }
        }
    }
    if let Some(mq) = marginal_y {
        if let Some(meta) = extract_schema_meta(schemas, &mq.query) {
            for (fname, col) in [
                ("y_low_field", &mq.y_low_field),
                ("y_high_field", &mq.y_high_field),
                ("value_field", &mq.value_field),
            ] {
                check_col_numeric(col, format!("{}.marginal_y.{}", bpath, fname), &mq.query, &meta, issues);
            }
            for (fname, fopt) in [("tone_field", &mq.tone_field), ("caption_field", &mq.caption_field)] {
                if let Some(ref col) = fopt {
                    check_col_exists(col, format!("{}.marginal_y.{}", bpath, fname), &mq.query, &meta, issues);
                }
            }
        }
    }
}

struct ChartMainBindingTarget<'a> {
    query: &'a str,
    x_field: &'a str,
    y_field: Option<&'a String>,
    opt_cols: [(&'a str, Option<&'a String>); 4],
    layers: &'a [ChartLayerSpec],
    sub_pane: Option<&'a ChartSubPaneSpec>,
}

fn validate_chart_main_bindings(
    bpath: &str,
    target: &ChartMainBindingTarget<'_>,
    meta: &SchemaMeta,
    issues: &mut Vec<ViewDiagnostic>,
) {
    let ChartMainBindingTarget { query, x_field, y_field, opt_cols, layers, sub_pane } = *target;
    check_col_exists(x_field, format!("{}.x_field", bpath), query, meta, issues);
    if let Some(yf) = y_field {
        check_col_numeric(yf, format!("{}.y_field", bpath), query, meta, issues);
    }
    for (fname, fopt) in opt_cols {
        if let Some(col) = fopt {
            check_col_exists(col, format!("{}.{}", bpath, fname), query, meta, issues);
        }
    }
    validate_chart_layers_against_schema(layers, &format!("{}.layers", bpath), query, meta, issues);
    if let Some(sp) = sub_pane {
        validate_chart_layers_against_schema(
            &sp.layers,
            &format!("{}.sub_pane.layers", bpath),
            query,
            meta,
            issues,
        );
    }
}

fn validate_detail_drawer_bindings(
    drawer: &DetailDrawerSpec,
    schemas: &BTreeMap<String, Arc<Schema>>,
    issues: &mut Vec<ViewDiagnostic>,
) {
    let Some(meta) = extract_schema_meta(schemas, &drawer.query) else {
        return;
    };
    check_col_exists(&drawer.title_column, "$.detail_drawer.title_column".into(), &drawer.query, &meta, issues);
    if let Some(ref sub) = drawer.subtitle_column {
        check_col_exists(sub, "$.detail_drawer.subtitle_column".into(), &drawer.query, &meta, issues);
    }
    if let Some(ref rl) = drawer.ref_link {
        check_col_exists(&rl.workstream_column, "$.detail_drawer.ref_link.workstream_column".into(), &drawer.query, &meta, issues);
        check_col_exists(&rl.ref_id_column, "$.detail_drawer.ref_link.ref_id_column".into(), &drawer.query, &meta, issues);
    }
    if let Some(ref mk) = drawer.memory_key_column {
        check_col_exists(mk, "$.detail_drawer.memory_key_column".into(), &drawer.query, &meta, issues);
    }
    for (ai, act) in drawer.actions.iter().enumerate() {
        if let Some(ref w) = act.when {
            check_col_exists(&w.column, format!("$.detail_drawer.actions[{}].when.column", ai), &drawer.query, &meta, issues);
        }
    }
}

fn validate_single_block(
    block: &ViewBlock,
    bpath: &str,
    schemas: &BTreeMap<String, Arc<Schema>>,
    issues: &mut Vec<ViewDiagnostic>,
) {
    match block {
        ViewBlock::AssertionBanner { .. } => {}
        ViewBlock::KpiStrip { query, items, .. } => {
            if let Some(meta) = extract_schema_meta(schemas, query) {
                validate_kpi_strip_bindings(bpath, query, items, &meta, issues);
            }
        }
        ViewBlock::DataTable { query, row_key, default_sort, filters, columns, .. } => {
            if let Some(meta) = extract_schema_meta(schemas, query) {
                validate_data_table_bindings(
                    bpath,
                    &DataTableBindingTarget {
                        query,
                        row_key,
                        default_sort: default_sort.as_ref(),
                        filters,
                        columns,
                    },
                    &meta,
                    issues,
                );
            }
        }
        ViewBlock::Chart {
            query, x_field, y_field, tone_column, group_by, group_label_column,
            subtitle_column, layers, ref_lines_query, regions_query, sub_pane, marginal_y, ..
        } => {
            if let Some(meta) = extract_schema_meta(schemas, query) {
                let opt_cols = [
                    ("tone_column", tone_column.as_ref()),
                    ("group_by", group_by.as_ref()),
                    ("group_label_column", group_label_column.as_ref()),
                    ("subtitle_column", subtitle_column.as_ref()),
                ];
                validate_chart_main_bindings(
                    bpath,
                    &ChartMainBindingTarget {
                        query,
                        x_field,
                        y_field: y_field.as_ref(),
                        opt_cols,
                        layers,
                        sub_pane: sub_pane.as_ref(),
                    },
                    &meta,
                    issues,
                );
            }
            validate_chart_aux_queries(bpath, schemas, ref_lines_query.as_ref(), regions_query.as_ref(), marginal_y.as_ref(), issues);
        }
    }
}

pub(super) fn validate_block_bindings_against_schema(
    spec: &ViewSpec,
    schemas: &BTreeMap<String, Arc<Schema>>,
    issues: &mut Vec<ViewDiagnostic>,
) {
    for (bidx, block) in spec.blocks.iter().enumerate() {
        validate_single_block(block, &format!("$.blocks[{}]", bidx), schemas, issues);
    }
    if let Some(ref drawer) = spec.detail_drawer {
        validate_detail_drawer_bindings(drawer, schemas, issues);
    }
}
