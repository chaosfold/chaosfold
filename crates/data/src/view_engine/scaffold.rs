use super::sql_security::validate_strict_view_query_sql;
use super::{is_numeric_type_str, MAX_VIEW_EVAL_ROWS};
use anyhow::{anyhow, Result};
use datafusion::parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use kernel_core::view::{
    AssertionSeverity, ChartKind, ColumnAlign, FilterKind, KpiAgg, KpiItemSpec, QuerySpec,
    SortDir, SortSpec, TableColumnSpec, TableFilterSpec, ViewAssertionRule, ViewAssertionSpec,
    ViewBlock, ViewMount, ViewSpec, ViewTone, DEFAULT_VIEW_DISPLAY_ROWS, MAX_VIEW_BLOCKS,
    MAX_VIEW_QUERIES,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScaffoldCategoryCol {
    pub column: String,
    pub distinct_count: usize,
    pub top_value: String,
}

#[derive(Debug, Clone)]
pub struct ScaffoldParquetMeta {
    pub columns: Vec<(String, String)>,
    pub row_count: usize,
    pub unique_single_col: Option<String>,
    pub pk_is_valid_unique: bool,
    pub category_col: Option<ScaffoldCategoryCol>,
}

#[derive(Debug, Clone)]
pub struct ScaffoldDatasetInput {
    pub uri: String,
    pub name: String,
    pub title: String,
    pub pk_columns: Vec<String>,
    pub columns: Vec<(String, String)>,
    pub row_count: usize,
    pub unique_single_col: Option<String>,
    pub pk_is_valid_unique: bool,
    pub category_col: Option<ScaffoldCategoryCol>,
}

fn is_float_type_str(type_str: &str) -> bool {
    let u = type_str.to_ascii_uppercase();
    u.starts_with("FLOAT") || u.starts_with("DECIMAL") || u.contains("DOUBLE")
}

fn is_temporal_type_str(type_str: &str) -> bool {
    let u = type_str.to_ascii_uppercase();
    u.starts_with("DATE") || u.starts_with("TIMESTAMP")
}

fn is_percent_col_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with("_pct")
        || lower.ends_with("_ratio")
        || lower.ends_with("_rate")
        || matches!(lower.as_str(), "pct" | "ratio" | "rate")
}

fn prettify_label(raw: &str) -> String {
    let mut parts = Vec::new();
    for seg in raw.split(['_', '-', '.']) {
        if seg.is_empty() {
            continue;
        }
        let mut chars = seg.chars();
        let first = chars.next().expect("non-empty segment");
        let mut word = first.to_uppercase().to_string();
        word.push_str(chars.as_str());
        parts.push(word);
    }
    if parts.is_empty() {
        raw.to_string()
    } else {
        parts.join(" ")
    }
}

fn sanitize_view_alias(raw: &str, used: &mut BTreeSet<String>) -> String {
    let mut base: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect();
    base = base.trim_matches('_').to_string();
    if base.is_empty()
        || !base.as_bytes()[0].is_ascii_alphabetic()
        || validate_strict_view_query_sql(&format!("SELECT * FROM {} LIMIT 1", base)).is_err()
    {
        base = format!("d_{}", base);
    }
    base.truncate(28);
    if used.insert(base.clone()) {
        return base;
    }
    let mut idx = 2usize;
    loop {
        let cand = format!("{}_{}", base, idx);
        if used.insert(cand.clone()) {
            return cand;
        }
        idx += 1;
    }
}

fn rows_have_unique_keys(rows: &[Map<String, Value>], cols: &[String]) -> bool {
    let mut seen = BTreeSet::new();
    for row in rows {
        let mut tuple = Vec::with_capacity(cols.len());
        for col in cols {
            match row.get(col) {
                Some(v) if !v.is_null() => tuple.push(v.to_string()),
                _ => return false,
            }
        }
        if !seen.insert(tuple) {
            return false;
        }
    }
    true
}

fn is_semantic_category_col(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "status" | "state" | "priority" | "category" | "stage" | "severity" | "kind" | "type"
            | "bucket" | "group" | "tier" | "region" | "domain" | "service" | "env" | "action"
    )
}

fn pick_categorical_dimension(
    columns: &[(String, String)],
    rows: &[Map<String, Value>],
) -> Option<ScaffoldCategoryCol> {
    if rows.len() < 2 {
        return None;
    }
    let mut best: Option<((bool, usize), ScaffoldCategoryCol)> = None;
    for (name, dtype) in columns {
        if is_numeric_type_str(dtype)
            || is_temporal_type_str(dtype)
            || dtype.eq_ignore_ascii_case("Boolean")
        {
            continue;
        }
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for row in rows {
            if let Some(s) = row
                .get(name)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                *counts.entry(s.to_string()).or_insert(0) += 1;
            }
        }
        let distinct = counts.len();
        let semantic = is_semantic_category_col(name);
        if !(2..=15).contains(&distinct) || (!semantic && distinct >= rows.len()) {
            continue;
        }
        let mut top_value = String::new();
        let mut top_count = 0usize;
        for (k, c) in &counts {
            if *c > top_count {
                top_count = *c;
                top_value = k.clone();
            }
        }
        let score = (semantic, 15usize.saturating_sub(distinct.abs_diff(5)));
        let candidate = ScaffoldCategoryCol {
            column: name.clone(),
            distinct_count: distinct,
            top_value,
        };
        if best.as_ref().is_none_or(|(prev, _)| score > *prev) {
            best = Some((score, candidate));
        }
    }
    best.map(|(_, col)| col)
}

/// Inspect a Parquet dataset payload to extract schema types, row count, safe unique row_key
/// candidates, and low-cardinality categorical dimensions for `chaosfold view scaffold`.
pub fn inspect_parquet_for_scaffold(
    parquet_bytes: &[u8],
    pk_cols: &[String],
) -> Result<ScaffoldParquetMeta> {
    let builder =
        ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(parquet_bytes))?;
    let columns: Vec<(String, String)> = builder
        .schema()
        .fields()
        .iter()
        .map(|f| (f.name().clone(), f.data_type().to_string()))
        .collect();
    let (_, rows) = crate::decode_parquet_rows(parquet_bytes, MAX_VIEW_EVAL_ROWS)?;
    let row_count = rows.len();
    let col_names: BTreeSet<&str> = columns.iter().map(|(c, _)| c.as_str()).collect();
    let pk_is_valid_unique = !pk_cols.is_empty()
        && pk_cols.iter().all(|c| col_names.contains(c.as_str()))
        && rows_have_unique_keys(&rows, pk_cols);

    let unique_single_col = if !pk_is_valid_unique && row_count > 0 {
        columns.iter().find_map(|(name, dtype)| {
            if is_float_type_str(dtype) || dtype.eq_ignore_ascii_case("Boolean") {
                return None;
            }
            let single = [name.clone()];
            rows_have_unique_keys(&rows, &single).then(|| name.clone())
        })
    } else {
        None
    };
    let category_col = pick_categorical_dimension(&columns, &rows);

    Ok(ScaffoldParquetMeta {
        columns,
        row_count,
        unique_single_col,
        pk_is_valid_unique,
        category_col,
    })
}

fn infer_table_column_spec(name: &str, dtype: &str) -> TableColumnSpec {
    let u = dtype.to_ascii_uppercase();
    let (format, align) = if u.starts_with("DATE") {
        (Some("date".to_string()), Some(ColumnAlign::Left))
    } else if u.starts_with("TIMESTAMP") {
        (Some("datetime".to_string()), Some(ColumnAlign::Left))
    } else if u.starts_with("INT") || u.starts_with("UINT") {
        (Some("number:0".to_string()), Some(ColumnAlign::Right))
    } else if is_float_type_str(dtype) {
        let fmt = if is_percent_col_name(name) { "percent:2" } else { "number:2" };
        (Some(fmt.to_string()), Some(ColumnAlign::Right))
    } else if u == "BOOLEAN" {
        (Some("badge".to_string()), Some(ColumnAlign::Center))
    } else {
        (None, Some(ColumnAlign::Left))
    };
    TableColumnSpec {
        key: name.to_string(),
        label: prettify_label(name),
        format,
        align,
        tone_rule: None,
        badge_map: BTreeMap::new(),
    }
}

fn pick_scaffold_chart(columns: &[(String, String)]) -> Option<(ChartKind, String, String)> {
    let temporal_x = columns
        .iter()
        .find(|(_, dt)| is_temporal_type_str(dt))
        .map(|(c, _)| (ChartKind::Line, c.clone()));
    let (chart_type, x_field) = match temporal_x {
        Some(pair) => pair,
        None => columns
            .iter()
            .find(|(_, dt)| !is_float_type_str(dt) && !dt.eq_ignore_ascii_case("Boolean"))
            .map(|(c, _)| (ChartKind::Bar, c.clone()))?,
    };
    let y_field = columns
        .iter()
        .find(|(c, dt)| c != &x_field && is_float_type_str(dt))
        .or_else(|| columns.iter().find(|(c, dt)| c != &x_field && is_numeric_type_str(dt)))
        .map(|(c, _)| c.clone())?;
    Some((chart_type, x_field, y_field))
}

type PreparedTable<'a> = (String, &'a ScaffoldDatasetInput, Vec<String>, Vec<TableColumnSpec>);

fn resolve_scaffold_title(
    aliased: &[(String, &ScaffoldDatasetInput)],
    title_override: Option<&str>,
) -> String {
    title_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            if aliased.len() == 1 {
                let ds = aliased[0].1;
                if !ds.title.trim().is_empty() && ds.title != ds.name {
                    ds.title.clone()
                } else {
                    prettify_label(&ds.name)
                }
            } else {
                aliased
                    .iter()
                    .take(3)
                    .map(|(_, ds)| prettify_label(&ds.name))
                    .collect::<Vec<_>>()
                    .join(" & ")
            }
        })
}

fn prepare_scaffold_queries<'a>(
    aliased: &[(String, &'a ScaffoldDatasetInput)],
) -> (BTreeMap<String, String>, BTreeMap<String, QuerySpec>, Vec<PreparedTable<'a>>) {
    let mut inputs = BTreeMap::new();
    let mut queries = BTreeMap::new();
    let mut prepared_tables = Vec::with_capacity(aliased.len());
    for (alias, ds) in aliased {
        inputs.insert(alias.clone(), ds.uri.clone());
        let (sql, row_key) = if ds.pk_is_valid_unique {
            (format!("SELECT * FROM {}", alias), ds.pk_columns.clone())
        } else if let Some(ref ucol) = ds.unique_single_col {
            (format!("SELECT * FROM {}", alias), vec![ucol.clone()])
        } else {
            (
                format!(
                    "SELECT ROW_NUMBER() OVER () AS {}, * FROM {}",
                    kernel_core::protocol::VIEW_SYNTHETIC_ROW_ID,
                    alias
                ),
                vec![kernel_core::protocol::VIEW_SYNTHETIC_ROW_ID.to_string()],
            )
        };
        let mut assertions = Vec::new();
        if ds.row_count > 0 {
            assertions.push(ViewAssertionSpec {
                id: format!("{}_non_empty", alias),
                label: Some(format!("{} Non-Empty", prettify_label(&ds.name))),
                description: None,
                severity: AssertionSeverity::Error,
                target: "__result".into(),
                rule: ViewAssertionRule::MinRows { value: 1 },
            });
        }
        queries.insert(
            alias.clone(),
            QuerySpec {
                sql,
                max_rows: DEFAULT_VIEW_DISPLAY_ROWS,
                base_coverage: None,
                assertions,
            },
        );
        let table_cols = ds.columns.iter().map(|(c, dt)| infer_table_column_spec(c, dt)).collect();
        prepared_tables.push((alias.clone(), *ds, row_key, table_cols));
    }
    (inputs, queries, prepared_tables)
}

fn build_primary_kpi_strip(
    first_alias: String,
    first_ds: &ScaffoldDatasetInput,
    first_table_cols: &[TableColumnSpec],
) -> ViewBlock {
    let mut kpi_items = vec![KpiItemSpec {
        label: "Rows".into(),
        agg: KpiAgg::Count,
        column: None,
        eq: None,
        format: Some("number:0".into()),
        tone: Some(ViewTone::Slate),
    }];
    for ((col, dt), tcol) in first_ds.columns.iter().zip(first_table_cols.iter()) {
        if kpi_items.len() >= 3 {
            break;
        }
        if !is_numeric_type_str(dt) {
            continue;
        }
        let (agg, prefix) = if is_float_type_str(dt) {
            (KpiAgg::Avg, "Avg")
        } else {
            (KpiAgg::Sum, "Total")
        };
        kpi_items.push(KpiItemSpec {
            label: format!("{} {}", prefix, tcol.label),
            agg,
            column: Some(col.clone()),
            eq: None,
            format: tcol.format.clone(),
            tone: Some(ViewTone::Indigo),
        });
    }
    if kpi_items.len() == 1 {
        if let Some(ref cat) = first_ds.category_col {
            kpi_items.push(KpiItemSpec {
                label: format!("{}: {}", prettify_label(&cat.column), cat.top_value),
                agg: KpiAgg::CountWhere,
                column: Some(cat.column.clone()),
                eq: Some(json!(cat.top_value)),
                format: Some("number:0".into()),
                tone: Some(ViewTone::Indigo),
            });
        }
    }
    ViewBlock::KpiStrip {
        id: format!("{}_kpis", first_alias),
        query: first_alias,
        span: Some(2),
        items: kpi_items,
    }
}

fn append_scaffold_charts(
    aliased: &[(String, &ScaffoldDatasetInput)],
    used_aliases: &mut BTreeSet<String>,
    queries: &mut BTreeMap<String, QuerySpec>,
    blocks: &mut Vec<ViewBlock>,
) {
    let max_charts = MAX_VIEW_BLOCKS.saturating_sub(2 + aliased.len()).min(3);
    let mut chart_specs = Vec::new();
    for (alias, ds) in aliased {
        if chart_specs.len() >= max_charts {
            break;
        }
        if let Some((chart_type, x_field, y_field)) = pick_scaffold_chart(&ds.columns) {
            chart_specs.push((
                format!("{}_chart", alias),
                alias.clone(),
                format!("{}: {}", prettify_label(&ds.name), prettify_label(&y_field)),
                chart_type,
                x_field,
                y_field,
            ));
        } else if let Some(ref cat) = ds.category_col {
            if queries.len() < MAX_VIEW_QUERIES {
                let dist_q = sanitize_view_alias(&format!("{}_dist", alias), used_aliases);
                let esc_col = cat.column.replace('"', "\"\"");
                queries.insert(
                    dist_q.clone(),
                    QuerySpec {
                        sql: format!(
                            "SELECT COALESCE(CAST(\"{0}\" AS VARCHAR), '(null)') AS \"{0}\", COUNT(*) AS row_count FROM {1} GROUP BY 1 ORDER BY row_count DESC LIMIT 20",
                            esc_col, alias
                        ),
                        max_rows: 20,
                        base_coverage: None,
                        assertions: Vec::new(),
                    },
                );
                chart_specs.push((
                    format!("{}_dist_chart", alias),
                    dist_q,
                    format!("{} by {}", prettify_label(&ds.name), prettify_label(&cat.column)),
                    ChartKind::Hbar,
                    cat.column.clone(),
                    "row_count".into(),
                ));
            }
        }
    }
    let chart_span = if chart_specs.len() >= 2 { Some(1) } else { Some(2) };
    for (id, query, chart_title, chart_type, x_field, y_field) in chart_specs {
        blocks.push(ViewBlock::Chart {
            id,
            query,
            title: Some(chart_title),
            span: chart_span,
            chart_type,
            x_field,
            y_field: Some(y_field),
            tone: Some(ViewTone::Indigo),
            tone_column: None,
            tone_rule: None,
            color_by_sign: false,
            group_by: None,
            group_label_column: None,
            subtitle_column: None,
            layers: Vec::new(),
            ref_lines: Vec::new(),
            ref_lines_query: None,
            regions: Vec::new(),
            regions_query: None,
            sub_pane: None,
            marginal_y: None,
        });
    }
}

fn append_scaffold_tables(prepared_tables: Vec<PreparedTable<'_>>, blocks: &mut Vec<ViewBlock>) {
    let total_tables = prepared_tables.len();
    for (idx, (alias, ds, row_key, table_cols)) in prepared_tables.into_iter().enumerate() {
        let default_sort = ds
            .columns
            .iter()
            .find(|(_, dt)| is_temporal_type_str(dt))
            .or_else(|| ds.columns.iter().find(|(_, dt)| is_numeric_type_str(dt)))
            .map(|(c, _)| SortSpec {
                column: c.clone(),
                dir: SortDir::Desc,
            });
        let mut filters = Vec::new();
        if let Some(ref cat) = ds.category_col {
            filters.push(TableFilterSpec {
                column: cat.column.clone(),
                kind: FilterKind::Pills,
                label: Some(prettify_label(&cat.column)),
                also_columns: Vec::new(),
            });
        }
        if let Some((c, _)) = ds.columns.iter().find(|(_, dt)| {
            let u = dt.to_ascii_uppercase();
            u.contains("UTF8") || u.contains("STRING")
        }) {
            filters.push(TableFilterSpec {
                column: c.clone(),
                kind: FilterKind::Search,
                label: Some("Search".into()),
                also_columns: Vec::new(),
            });
        }
        blocks.push(ViewBlock::DataTable {
            id: format!("{}_table", alias),
            query: alias,
            title: Some(prettify_label(&ds.name)),
            span: Some(2),
            row_key,
            default_sort,
            default_collapsed: total_tables >= 3 && idx >= 2,
            filters,
            columns: table_cols,
        });
    }
}

/// Build a domain-agnostic, schema-valid, immediately runnable `ViewSpec` from one or more
/// `chaosfold data` datasets.
pub fn build_scaffold_view_spec(
    datasets: &[ScaffoldDatasetInput],
    mount: ViewMount,
    title_override: Option<&str>,
    desc_override: Option<&str>,
    category_override: Option<&str>,
) -> Result<ViewSpec> {
    if datasets.is_empty() || datasets.len() > MAX_VIEW_QUERIES {
        return Err(anyhow!(
            "`chaosfold view scaffold` requires 1..={} datasets (got {}).",
            MAX_VIEW_QUERIES,
            datasets.len()
        ));
    }

    let mut used_aliases = BTreeSet::new();
    let mut aliased = Vec::with_capacity(datasets.len());
    for ds in datasets {
        if ds.columns.is_empty() {
            return Err(anyhow!("Dataset '{}' has no columns to scaffold.", ds.uri));
        }
        let alias = sanitize_view_alias(&ds.name, &mut used_aliases);
        aliased.push((alias, ds));
    }

    let title = resolve_scaffold_title(&aliased, title_override);
    let description = desc_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let (inputs, mut queries, prepared_tables) = prepare_scaffold_queries(&aliased);

    let first_alias = aliased[0].0.clone();
    let mut blocks = vec![
        ViewBlock::AssertionBanner {
            id: "health".into(),
            query: first_alias.clone(),
            title: Some("Data Integrity Checks".into()),
            span: Some(2),
        },
        build_primary_kpi_strip(first_alias, aliased[0].1, &prepared_tables[0].3),
    ];
    append_scaffold_charts(&aliased, &mut used_aliases, &mut queries, &mut blocks);
    append_scaffold_tables(prepared_tables, &mut blocks);

    let category = match category_override.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(kernel_core::view::normalize_view_category(raw).map_err(|e| anyhow!(e))?),
        None => None,
    };

    Ok(ViewSpec {
        schema_v: 1,
        title: Some(title),
        description,
        category,
        mount,
        inputs,
        params: BTreeMap::new(),
        queries,
        blocks,
        detail_drawer: None,
    })
}
