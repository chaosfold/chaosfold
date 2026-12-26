use super::chart::parse_chart_block;
use super::field_parsers::{
    check_query_ref, check_unknown_fields, err_diag, opt_bool, opt_span, opt_string, opt_tone,
    parse_tone, parse_tone_rule, require_non_empty_str,
};
use super::types::{
    ActionConditionSpec, BadgeEntrySpec, ColumnAlign, DetailDrawerSpec, DrawerActionSpec,
    FilterKind, KpiAgg, KpiItemSpec, RefLinkSpec, SortDir, SortSpec, TableColumnSpec,
    TableFilterSpec, ViewBlock, ViewDiagnostic, ViewTone,
};
use super::{is_valid_column_format, suggest_closest, MAX_VIEW_BLOCKS};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

fn parse_data_table_block(
    id: String,
    query: String,
    bobj: &Map<String, Value>,
    bpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> ViewBlock {
    check_unknown_fields(
        bobj,
        bpath,
        "DataTableBlock",
        &[
            "id",
            "type",
            "query",
            "title",
            "span",
            "row_key",
            "default_sort",
            "default_collapsed",
            "filters",
            "columns",
        ],
        issues,
    );
    ViewBlock::DataTable {
        id,
        query,
        title: opt_string(bobj, "title", bpath, issues),
        span: opt_span(bobj, bpath, issues),
        row_key: parse_row_key(bobj, bpath, issues),
        default_sort: parse_sort(bobj, bpath, issues),
        default_collapsed: opt_bool(bobj, "default_collapsed", bpath, issues),
        filters: parse_table_filters(bobj, bpath, issues),
        columns: parse_table_columns(bobj, bpath, issues),
    }
}

fn parse_single_block(
    bobj: &Map<String, Value>,
    bpath: &str,
    query_names: &[&str],
    seen_ids: &mut BTreeSet<String>,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<ViewBlock> {
    let allowed_block_types = ["assertion_banner", "kpi_strip", "data_table", "chart"];
    let id = require_non_empty_str(bobj, "id", bpath, issues);
    if !id.is_empty() && !seen_ids.insert(id.clone()) {
        issues.push(err_diag(
            "DUPLICATE_BLOCK_ID",
            format!("{}.id", bpath),
            format!("Duplicate block id '{}'.", id),
            &[],
            None,
            None,
            None,
        ));
    }
    let btype = require_non_empty_str(bobj, "type", bpath, issues);
    let query = require_non_empty_str(bobj, "query", bpath, issues);
    check_query_ref(&query, &format!("{}.query", bpath), query_names, issues);

    match btype.as_str() {
        "assertion_banner" => {
            check_unknown_fields(bobj, bpath, "AssertionBannerBlock", &["id", "type", "query", "title", "span"], issues);
            Some(ViewBlock::AssertionBanner {
                id,
                query,
                title: opt_string(bobj, "title", bpath, issues),
                span: opt_span(bobj, bpath, issues),
            })
        }
        "kpi_strip" => {
            check_unknown_fields(bobj, bpath, "KpiStripBlock", &["id", "type", "query", "span", "items"], issues);
            Some(ViewBlock::KpiStrip {
                id,
                query,
                span: opt_span(bobj, bpath, issues),
                items: parse_kpi_items(bobj, bpath, issues),
            })
        }
        "data_table" => Some(parse_data_table_block(id, query, bobj, bpath, issues)),
        "chart" => Some(parse_chart_block(id, query, bobj, bpath, query_names, issues)),
        _ => {
            if !btype.is_empty() {
                let sug = suggest_closest(&btype, &allowed_block_types);
                issues.push(err_diag(
                    "INVALID_ENUM",
                    format!("{}.type", bpath),
                    format!("Unsupported V1 block type '{}'.", btype),
                    &allowed_block_types,
                    sug,
                    Some("Supported V1 block types: assertion_banner, kpi_strip, data_table, chart.".into()),
                    None,
                ));
            }
            None
        }
    }
}

pub(crate) fn parse_blocks(
    root: &Map<String, Value>,
    query_names: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<ViewBlock> {
    let Some(Value::Array(arr)) = root.get("blocks") else {
        issues.push(err_diag(
            "MISSING_FIELD",
            "$.blocks".into(),
            "Missing or invalid `blocks` array.".into(),
            &[],
            None,
            Some("Add at least one block (`assertion_banner`, `kpi_strip`, `data_table`, or `chart`).".into()),
            None,
        ));
        return Vec::new();
    };
    if arr.is_empty() || arr.len() > MAX_VIEW_BLOCKS {
        issues.push(err_diag(
            "INVALID_RANGE",
            "$.blocks".into(),
            format!("`blocks` must contain 1..={} items (got {}).", MAX_VIEW_BLOCKS, arr.len()),
            &[],
            None,
            None,
            None,
        ));
    }
    let mut seen_ids = BTreeSet::new();
    let mut out = Vec::new();
    for (idx, bval) in arr.iter().enumerate() {
        let bpath = format!("$.blocks[{}]", idx);
        let Some(bobj) = bval.as_object() else {
            issues.push(err_diag("INVALID_TYPE", bpath, "Block item must be a JSON object.".into(), &[], None, None, None));
            continue;
        };
        if let Some(block) = parse_single_block(bobj, &bpath, query_names, &mut seen_ids, issues) {
            out.push(block);
        }
    }
    out
}

fn parse_single_kpi_item(
    obj: &Map<String, Value>,
    p: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> KpiItemSpec {
    let allowed_aggs = ["count", "count_where", "sum", "avg", "min", "max"];
    check_unknown_fields(obj, p, "KpiItemSpec", &["label", "agg", "column", "eq", "format", "tone"], issues);
    let label = require_non_empty_str(obj, "label", p, issues);
    let agg_str = require_non_empty_str(obj, "agg", p, issues);
    let agg = match agg_str.as_str() {
        "count" => KpiAgg::Count,
        "count_where" => KpiAgg::CountWhere,
        "sum" => KpiAgg::Sum,
        "avg" => KpiAgg::Avg,
        "min" => KpiAgg::Min,
        "max" => KpiAgg::Max,
        _ => {
            if !agg_str.is_empty() {
                let sug = suggest_closest(&agg_str, &allowed_aggs);
                issues.push(err_diag("INVALID_ENUM", format!("{}.agg", p), format!("Invalid KPI agg '{}'.", agg_str), &allowed_aggs, sug, None, None));
            }
            KpiAgg::Count
        }
    };
    let column = opt_string(obj, "column", p, issues);
    if agg != KpiAgg::Count && column.is_none() {
        issues.push(err_diag("MISSING_FIELD", format!("{}.column", p), format!("KPI agg '{}' requires `column`.", agg_str), &[], None, None, None));
    }
    let eq = obj.get("eq").cloned();
    if agg == KpiAgg::CountWhere && eq.is_none() {
        issues.push(err_diag("MISSING_FIELD", format!("{}.eq", p), "KPI agg `count_where` requires `eq` match value.".into(), &[], None, None, None));
    }
    let format = opt_string(obj, "format", p, issues);
    if let Some(ref f) = format {
        if !is_valid_column_format(f) {
            issues.push(err_diag("INVALID_FORMAT", format!("{}.format", p), format!("Unsupported format '{}'.", f), &["text", "mono", "date", "datetime", "number:0..6", "percent:0..4"], None, None, None));
        }
    }
    let tone = opt_tone(obj, "tone", p, issues);
    KpiItemSpec { label, agg, column, eq, format, tone }
}

fn parse_kpi_items(
    bobj: &Map<String, Value>,
    bpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<KpiItemSpec> {
    let ipath = format!("{}.items", bpath);
    let Some(Value::Array(arr)) = bobj.get("items") else {
        issues.push(err_diag("MISSING_FIELD", ipath, "`kpi_strip` requires a non-empty `items` array.".into(), &[], None, None, None));
        return Vec::new();
    };
    if arr.is_empty() || arr.len() > 8 {
        issues.push(err_diag("INVALID_RANGE", ipath.clone(), format!("`kpi_strip.items` must contain 1..=8 items (got {}).", arr.len()), &[], None, None, None));
    }
    let mut out = Vec::new();
    for (idx, val) in arr.iter().enumerate() {
        let p = format!("{}[{}]", ipath, idx);
        let Some(obj) = val.as_object() else {
            issues.push(err_diag("INVALID_TYPE", p, "KPI item must be an object.".into(), &[], None, None, None));
            continue;
        };
        out.push(parse_single_kpi_item(obj, &p, issues));
    }
    out
}

fn parse_row_key(
    bobj: &Map<String, Value>,
    bpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<String> {
    let p = format!("{}.row_key", bpath);
    match bobj.get("row_key") {
        Some(Value::String(s)) if !s.trim().is_empty() => vec![s.trim().to_string()],
        Some(Value::Array(arr)) if !arr.is_empty() => {
            let mut cols = Vec::new();
            for (i, item) in arr.iter().enumerate() {
                match item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(s) => cols.push(s.to_string()),
                    None => issues.push(err_diag("INVALID_TYPE", format!("{}[{}]", p, i), "`row_key` elements must be non-empty column strings.".into(), &[], None, None, None)),
                }
            }
            cols
        }
        _ => {
            issues.push(err_diag("MISSING_FIELD", p, "`data_table.row_key` is required (string column name or non-empty array of key columns).".into(), &[], None, Some("Example: `\"row_key\": \"service\"` or `[\"sku\", \"warehouse\"]`.".into()), None));
            Vec::new()
        }
    }
}

fn parse_sort(
    bobj: &Map<String, Value>,
    bpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<SortSpec> {
    let raw = bobj.get("default_sort").filter(|v| !v.is_null())?;
    let spath = format!("{}.default_sort", bpath);
    let Some(sobj) = raw.as_object() else {
        issues.push(err_diag("INVALID_TYPE", spath, "`default_sort` must be an object.".into(), &[], None, None, None));
        return None;
    };
    check_unknown_fields(sobj, &spath, "SortSpec", &["column", "dir"], issues);
    let column = require_non_empty_str(sobj, "column", &spath, issues);
    let dir = match sobj.get("dir") {
        None | Some(Value::Null) => SortDir::Asc,
        Some(Value::String(s)) if s == "asc" => SortDir::Asc,
        Some(Value::String(s)) if s == "desc" => SortDir::Desc,
        Some(other) => {
            issues.push(err_diag("INVALID_ENUM", format!("{}.dir", spath), format!("Invalid sort direction {} (expected 'asc' or 'desc').", other), &["asc", "desc"], None, None, None));
            SortDir::Asc
        }
    };
    Some(SortSpec { column, dir })
}

fn parse_single_table_filter(
    obj: &Map<String, Value>,
    p: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> TableFilterSpec {
    let allowed_kinds = ["pills", "select", "search"];
    check_unknown_fields(obj, p, "TableFilterSpec", &["column", "kind", "label", "also_columns"], issues);
    let column = require_non_empty_str(obj, "column", p, issues);
    let kstr = require_non_empty_str(obj, "kind", p, issues);
    let kind = match kstr.as_str() {
        "pills" => FilterKind::Pills,
        "select" => FilterKind::Select,
        "search" => FilterKind::Search,
        _ => {
            if !kstr.is_empty() {
                let sug = suggest_closest(&kstr, &allowed_kinds);
                issues.push(err_diag("INVALID_ENUM", format!("{}.kind", p), format!("Invalid filter kind '{}'.", kstr), &allowed_kinds, sug, None, None));
            }
            FilterKind::Search
        }
    };
    let label = opt_string(obj, "label", p, issues);
    let mut also_columns = Vec::new();
    if let Some(ac_val) = obj.get("also_columns").filter(|v| !v.is_null()) {
        match ac_val.as_array() {
            Some(ac_arr) => {
                for (j, item) in ac_arr.iter().enumerate() {
                    match item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        Some(s) => also_columns.push(s.to_string()),
                        None => issues.push(err_diag("INVALID_TYPE", format!("{}.also_columns[{}]", p, j), "`also_columns` entries must be non-empty strings.".into(), &[], None, None, None)),
                    }
                }
            }
            None => issues.push(err_diag("INVALID_TYPE", format!("{}.also_columns", p), "`also_columns` must be an array of column names.".into(), &[], None, None, None)),
        }
    }
    TableFilterSpec { column, kind, label, also_columns }
}

fn parse_table_filters(
    bobj: &Map<String, Value>,
    bpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<TableFilterSpec> {
    let Some(raw) = bobj.get("filters").filter(|v| !v.is_null()) else {
        return Vec::new();
    };
    let fpath = format!("{}.filters", bpath);
    let Some(arr) = raw.as_array() else {
        issues.push(err_diag("INVALID_TYPE", fpath, "`filters` must be an array.".into(), &[], None, None, None));
        return Vec::new();
    };
    let mut out = Vec::new();
    for (idx, val) in arr.iter().enumerate() {
        let p = format!("{}[{}]", fpath, idx);
        let Some(obj) = val.as_object() else {
            issues.push(err_diag("INVALID_TYPE", p, "Filter item must be an object.".into(), &[], None, None, None));
            continue;
        };
        out.push(parse_single_table_filter(obj, &p, issues));
    }
    out
}

fn parse_single_table_column(
    obj: &Map<String, Value>,
    p: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> TableColumnSpec {
    check_unknown_fields(obj, p, "TableColumnSpec", &["key", "label", "format", "align", "tone_rule", "badge_map"], issues);
    let key = require_non_empty_str(obj, "key", p, issues);
    let label = require_non_empty_str(obj, "label", p, issues);
    let format = opt_string(obj, "format", p, issues);
    if let Some(ref f) = format {
        if !is_valid_column_format(f) {
            issues.push(err_diag(
                "INVALID_FORMAT",
                format!("{}.format", p),
                format!("Unsupported column format '{}'.", f),
                &["text", "mono", "date", "datetime", "number:0..6", "percent:0..4", "badge"],
                None,
                Some("Examples: `\"number:2\"`, `\"percent:1\"`, `\"badge\"`, `\"mono\"`, `\"date\"`.".into()),
                None,
            ));
        }
    }
    let align = match obj.get("align") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s == "left" => Some(ColumnAlign::Left),
        Some(Value::String(s)) if s == "right" => Some(ColumnAlign::Right),
        Some(Value::String(s)) if s == "center" => Some(ColumnAlign::Center),
        Some(other) => {
            issues.push(err_diag("INVALID_ENUM", format!("{}.align", p), format!("Invalid column align {}.", other), &["left", "right", "center"], None, None, None));
            None
        }
    };
    TableColumnSpec {
        key,
        label,
        format,
        align,
        tone_rule: parse_tone_rule(obj, p, issues),
        badge_map: parse_badge_map(obj, p, issues),
    }
}

fn parse_table_columns(
    bobj: &Map<String, Value>,
    bpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<TableColumnSpec> {
    let cpath = format!("{}.columns", bpath);
    let Some(Value::Array(arr)) = bobj.get("columns") else {
        issues.push(err_diag("MISSING_FIELD", cpath, "`data_table` requires a non-empty `columns` array.".into(), &[], None, None, None));
        return Vec::new();
    };
    if arr.is_empty() {
        issues.push(err_diag("INVALID_RANGE", cpath.clone(), "`data_table.columns` must not be empty.".into(), &[], None, None, None));
    }
    let mut out = Vec::new();
    for (idx, val) in arr.iter().enumerate() {
        let p = format!("{}[{}]", cpath, idx);
        let Some(obj) = val.as_object() else {
            issues.push(err_diag("INVALID_TYPE", p, "Column item must be an object.".into(), &[], None, None, None));
            continue;
        };
        out.push(parse_single_table_column(obj, &p, issues));
    }
    out
}

fn parse_badge_map(
    obj: &Map<String, Value>,
    cpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> BTreeMap<String, BadgeEntrySpec> {
    let mut out = BTreeMap::new();
    let Some(raw) = obj.get("badge_map").filter(|v| !v.is_null()) else {
        return out;
    };
    let bpath = format!("{}.badge_map", cpath);
    let Some(map) = raw.as_object() else {
        issues.push(err_diag("INVALID_TYPE", bpath, "`badge_map` must be an object.".into(), &[], None, None, None));
        return out;
    };
    for (k, v) in map {
        let ep = format!("{}.{}", bpath, k);
        let Some(eobj) = v.as_object() else {
            issues.push(err_diag("INVALID_TYPE", ep, "Badge entry must be `{ \"label\", \"tone\" }`.".into(), &[], None, None, None));
            continue;
        };
        check_unknown_fields(eobj, &ep, "BadgeEntrySpec", &["label", "tone"], issues);
        let label = require_non_empty_str(eobj, "label", &ep, issues);
        let tone = match eobj.get("tone") {
            Some(tv) => parse_tone(tv, &format!("{}.tone", ep), issues).unwrap_or(ViewTone::Slate),
            None => {
                issues.push(err_diag("MISSING_FIELD", format!("{}.tone", ep), "Missing `tone` on badge entry.".into(), &["slate", "indigo", "emerald", "amber", "rose"], None, None, None));
                ViewTone::Slate
            }
        };
        out.insert(k.clone(), BadgeEntrySpec { label, tone });
    }
    out
}

fn parse_drawer_actions(
    dobj: &Map<String, Value>,
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<DrawerActionSpec> {
    let Some(aval) = dobj.get("actions").filter(|v| !v.is_null()) else {
        return Vec::new();
    };
    let Some(arr) = aval.as_array() else {
        issues.push(err_diag("INVALID_TYPE", "$.detail_drawer.actions".into(), "`actions` must be an array.".into(), &[], None, None, None));
        return Vec::new();
    };
    let mut actions = Vec::new();
    for (i, item) in arr.iter().enumerate() {
        let ap = format!("$.detail_drawer.actions[{}]", i);
        let Some(aobj) = item.as_object() else {
            issues.push(err_diag("INVALID_TYPE", ap, "Drawer action must be an object.".into(), &[], None, None, None));
            continue;
        };
        check_unknown_fields(aobj, &ap, "DrawerActionSpec", &["when", "kind", "label", "template"], issues);
        let kind = require_non_empty_str(aobj, "kind", &ap, issues);
        if !kind.is_empty() && kind != "copy_prompt" {
            let sug = suggest_closest(&kind, &["copy_prompt"]);
            issues.push(err_diag("INVALID_ENUM", format!("{}.kind", ap), format!("Unsupported V1 drawer action kind '{}' (only 'copy_prompt' is supported in V1).", kind), &["copy_prompt"], sug, None, None));
        }
        let label = require_non_empty_str(aobj, "label", &ap, issues);
        let template = require_non_empty_str(aobj, "template", &ap, issues);
        let when = match aobj.get("when") {
            None | Some(Value::Null) => None,
            Some(Value::Object(wobj)) => {
                let wp = format!("{}.when", ap);
                check_unknown_fields(wobj, &wp, "ActionConditionSpec", &["column", "eq"], issues);
                let column = require_non_empty_str(wobj, "column", &wp, issues);
                let eq = match wobj.get("eq") {
                    Some(v) => v.clone(),
                    None => {
                        issues.push(err_diag("MISSING_FIELD", format!("{}.eq", wp), "Missing `eq` in `when`.".into(), &[], None, None, None));
                        Value::Null
                    }
                };
                Some(ActionConditionSpec { column, eq })
            }
            Some(_) => {
                issues.push(err_diag("INVALID_TYPE", format!("{}.when", ap), "`when` must be an object.".into(), &[], None, None, None));
                None
            }
        };
        actions.push(DrawerActionSpec { when, kind, label, template });
    }
    actions
}

pub(crate) fn parse_detail_drawer(
    root: &Map<String, Value>,
    query_names: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<DetailDrawerSpec> {
    let raw = root.get("detail_drawer").filter(|v| !v.is_null())?;
    let dpath = "$.detail_drawer";
    let Some(dobj) = raw.as_object() else {
        issues.push(err_diag("INVALID_TYPE", dpath.into(), "`detail_drawer` must be an object.".into(), &[], None, None, None));
        return None;
    };
    check_unknown_fields(
        dobj,
        dpath,
        "DetailDrawerSpec",
        &["query", "title_column", "subtitle_column", "ref_link", "memory_key_column", "actions"],
        issues,
    );
    let query = require_non_empty_str(dobj, "query", dpath, issues);
    check_query_ref(&query, "$.detail_drawer.query", query_names, issues);
    let title_column = require_non_empty_str(dobj, "title_column", dpath, issues);
    let subtitle_column = opt_string(dobj, "subtitle_column", dpath, issues);
    let memory_key_column = opt_string(dobj, "memory_key_column", dpath, issues);
    let ref_link = match dobj.get("ref_link") {
        None | Some(Value::Null) => None,
        Some(Value::Object(robj)) => {
            let rpath = "$.detail_drawer.ref_link";
            check_unknown_fields(robj, rpath, "RefLinkSpec", &["workstream_column", "ref_id_column"], issues);
            Some(RefLinkSpec {
                workstream_column: require_non_empty_str(robj, "workstream_column", rpath, issues),
                ref_id_column: require_non_empty_str(robj, "ref_id_column", rpath, issues),
            })
        }
        Some(_) => {
            issues.push(err_diag("INVALID_TYPE", "$.detail_drawer.ref_link".into(), "`ref_link` must be an object.".into(), &[], None, None, None));
            None
        }
    };
    Some(DetailDrawerSpec {
        query,
        title_column,
        subtitle_column,
        ref_link,
        memory_key_column,
        actions: parse_drawer_actions(dobj, issues),
    })
}
