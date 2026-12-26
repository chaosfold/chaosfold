use super::field_parsers::{
    check_query_ref, check_unknown_fields, err_diag, opt_bool, opt_line_style, opt_span,
    opt_string, opt_tone, parse_tone_rule, require_finite_f64, require_non_empty_str,
};
use super::types::{
    ChartKind, ChartLayerKind, ChartLayerSpec, ChartMarginalYSpec, ChartRefLineSpec,
    ChartRefLinesQuerySpec, ChartRegionSpec, ChartRegionsQuerySpec, ChartSubPaneSpec, ViewBlock,
    ViewDiagnostic,
};
use super::{suggest_closest, MAX_CHART_LAYERS};
use serde_json::{Map, Value};

const CHART_BLOCK_FIELDS: &[&str] = &[
    "id",
    "type",
    "query",
    "title",
    "span",
    "chart_type",
    "x_field",
    "y_field",
    "tone",
    "tone_column",
    "tone_rule",
    "color_by_sign",
    "group_by",
    "group_label_column",
    "subtitle_column",
    "layers",
    "ref_lines",
    "ref_lines_query",
    "regions",
    "regions_query",
    "sub_pane",
    "marginal_y",
];

fn parse_chart_kind(
    bobj: &Map<String, Value>,
    bpath: &str,
    has_layers: bool,
    issues: &mut Vec<ViewDiagnostic>,
) -> ChartKind {
    let allowed = ["bar", "hbar", "line", "area", "kpi", "composed"];
    if has_layers && matches!(bobj.get("chart_type"), None | Some(Value::Null)) {
        return ChartKind::Composed;
    }
    let cstr = require_non_empty_str(bobj, "chart_type", bpath, issues);
    match cstr.as_str() {
        "bar" => ChartKind::Bar,
        "hbar" => ChartKind::Hbar,
        "line" => ChartKind::Line,
        "area" => ChartKind::Area,
        "kpi" => ChartKind::Kpi,
        "composed" => ChartKind::Composed,
        _ => {
            if !cstr.is_empty() {
                let sug = suggest_closest(&cstr, &allowed);
                issues.push(err_diag(
                    "INVALID_ENUM",
                    format!("{}.chart_type", bpath),
                    format!("Invalid chart_type '{}'.", cstr),
                    &allowed,
                    sug,
                    None,
                    None,
                ));
            }
            ChartKind::Bar
        }
    }
}

fn parse_ohlc_layer(
    lobj: &Map<String, Value>,
    p: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> ChartLayerSpec {
    check_unknown_fields(
        lobj,
        p,
        "OhlcChartLayerSpec",
        &[
            "kind",
            "label",
            "open_field",
            "high_field",
            "low_field",
            "close_field",
            "up_tone",
            "down_tone",
            "tone_column",
            "callout_column",
        ],
        issues,
    );
    ChartLayerSpec {
        kind: ChartLayerKind::Ohlc,
        label: opt_string(lobj, "label", p, issues),
        y_field: None,
        open_field: Some(require_non_empty_str(lobj, "open_field", p, issues)),
        high_field: Some(require_non_empty_str(lobj, "high_field", p, issues)),
        low_field: Some(require_non_empty_str(lobj, "low_field", p, issues)),
        close_field: Some(require_non_empty_str(lobj, "close_field", p, issues)),
        tone: None,
        up_tone: opt_tone(lobj, "up_tone", p, issues),
        down_tone: opt_tone(lobj, "down_tone", p, issues),
        tone_column: opt_string(lobj, "tone_column", p, issues),
        tone_rule: None,
        color_by_sign: false,
        style: None,
        callout_column: opt_string(lobj, "callout_column", p, issues),
    }
}

fn parse_series_layer(
    kind: ChartLayerKind,
    lobj: &Map<String, Value>,
    p: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> ChartLayerSpec {
    check_unknown_fields(
        lobj,
        p,
        "ChartLayerSpec",
        &[
            "kind",
            "label",
            "y_field",
            "tone",
            "tone_column",
            "tone_rule",
            "color_by_sign",
            "style",
            "callout_column",
        ],
        issues,
    );
    ChartLayerSpec {
        kind,
        label: opt_string(lobj, "label", p, issues),
        y_field: Some(require_non_empty_str(lobj, "y_field", p, issues)),
        open_field: None,
        high_field: None,
        low_field: None,
        close_field: None,
        tone: opt_tone(lobj, "tone", p, issues),
        up_tone: None,
        down_tone: None,
        tone_column: opt_string(lobj, "tone_column", p, issues),
        tone_rule: parse_tone_rule(lobj, p, issues),
        color_by_sign: opt_bool(lobj, "color_by_sign", p, issues),
        style: opt_line_style(lobj, "style", p, issues),
        callout_column: opt_string(lobj, "callout_column", p, issues),
    }
}

fn parse_chart_layers(
    obj: &Map<String, Value>,
    path: &str,
    required: bool,
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<ChartLayerSpec> {
    let lpath = format!("{}.layers", path);
    let raw = match obj.get("layers") {
        None | Some(Value::Null) => {
            if required {
                issues.push(err_diag("MISSING_FIELD", lpath, "`layers` must be a non-empty array.".into(), &[], None, None, None));
            }
            return Vec::new();
        }
        Some(v) => v,
    };
    let Some(arr) = raw.as_array() else {
        issues.push(err_diag("INVALID_TYPE", lpath, "`layers` must be an array of layer objects.".into(), &[], None, None, None));
        return Vec::new();
    };
    if arr.is_empty() || arr.len() > MAX_CHART_LAYERS {
        issues.push(err_diag(
            "INVALID_RANGE",
            lpath.clone(),
            format!("`layers` must contain 1..={} items (got {}).", MAX_CHART_LAYERS, arr.len()),
            &[],
            None,
            None,
            None,
        ));
    }
    let allowed_kinds = ["bar", "line", "area", "ohlc"];
    let mut out = Vec::new();
    for (idx, item) in arr.iter().enumerate() {
        let p = format!("{}[{}]", lpath, idx);
        let Some(lobj) = item.as_object() else {
            issues.push(err_diag("INVALID_TYPE", p, "Chart layer must be an object.".into(), &[], None, None, None));
            continue;
        };
        let kind_str = require_non_empty_str(lobj, "kind", &p, issues);
        let kind = match kind_str.as_str() {
            "bar" => ChartLayerKind::Bar,
            "line" => ChartLayerKind::Line,
            "area" => ChartLayerKind::Area,
            "ohlc" => ChartLayerKind::Ohlc,
            _ => {
                if !kind_str.is_empty() {
                    let sug = suggest_closest(&kind_str, &allowed_kinds);
                    issues.push(err_diag("INVALID_ENUM", format!("{}.kind", p), format!("Invalid chart layer kind '{}'.", kind_str), &allowed_kinds, sug, None, None));
                }
                continue;
            }
        };
        out.push(if kind == ChartLayerKind::Ohlc {
            parse_ohlc_layer(lobj, &p, issues)
        } else {
            parse_series_layer(kind, lobj, &p, issues)
        });
    }
    out
}

fn parse_chart_ref_lines(
    obj: &Map<String, Value>,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<ChartRefLineSpec> {
    let Some(raw) = obj.get("ref_lines").filter(|v| !v.is_null()) else {
        return Vec::new();
    };
    let rpath = format!("{}.ref_lines", path);
    let Some(arr) = raw.as_array() else {
        issues.push(err_diag("INVALID_TYPE", rpath, "`ref_lines` must be an array.".into(), &[], None, None, None));
        return Vec::new();
    };
    let mut out = Vec::new();
    for (idx, item) in arr.iter().enumerate() {
        let p = format!("{}[{}]", rpath, idx);
        let Some(robj) = item.as_object() else {
            issues.push(err_diag("INVALID_TYPE", p, "Reference line item must be an object.".into(), &[], None, None, None));
            continue;
        };
        check_unknown_fields(robj, &p, "ChartRefLineSpec", &["value", "label", "tone", "style"], issues);
        out.push(ChartRefLineSpec {
            value: require_finite_f64(robj, "value", &p, issues),
            label: opt_string(robj, "label", &p, issues),
            tone: opt_tone(robj, "tone", &p, issues),
            style: opt_line_style(robj, "style", &p, issues),
        });
    }
    out
}

fn parse_chart_ref_lines_query(
    obj: &Map<String, Value>,
    path: &str,
    query_names: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<ChartRefLinesQuerySpec> {
    let raw = obj.get("ref_lines_query").filter(|v| !v.is_null())?;
    let rpath = format!("{}.ref_lines_query", path);
    let Some(robj) = raw.as_object() else {
        issues.push(err_diag("INVALID_TYPE", rpath, "`ref_lines_query` must be an object.".into(), &[], None, None, None));
        return None;
    };
    check_unknown_fields(
        robj,
        &rpath,
        "ChartRefLinesQuerySpec",
        &["query", "value_field", "label_field", "tone_field", "style_field"],
        issues,
    );
    let query = require_non_empty_str(robj, "query", &rpath, issues);
    check_query_ref(&query, &format!("{}.query", rpath), query_names, issues);
    Some(ChartRefLinesQuerySpec {
        query,
        value_field: require_non_empty_str(robj, "value_field", &rpath, issues),
        label_field: opt_string(robj, "label_field", &rpath, issues),
        tone_field: opt_string(robj, "tone_field", &rpath, issues),
        style_field: opt_string(robj, "style_field", &rpath, issues),
    })
}

fn parse_chart_regions(
    obj: &Map<String, Value>,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<ChartRegionSpec> {
    let Some(raw) = obj.get("regions").filter(|v| !v.is_null()) else {
        return Vec::new();
    };
    let rpath = format!("{}.regions", path);
    let Some(arr) = raw.as_array() else {
        issues.push(err_diag("INVALID_TYPE", rpath, "`regions` must be an array.".into(), &[], None, None, None));
        return Vec::new();
    };
    let mut out = Vec::new();
    for (idx, item) in arr.iter().enumerate() {
        let p = format!("{}[{}]", rpath, idx);
        let Some(robj) = item.as_object() else {
            issues.push(err_diag("INVALID_TYPE", p, "Region item must be an object.".into(), &[], None, None, None));
            continue;
        };
        check_unknown_fields(robj, &p, "ChartRegionSpec", &["x_start", "x_end", "y_min", "y_max", "label", "tone"], issues);
        out.push(ChartRegionSpec {
            x_start: opt_string(robj, "x_start", &p, issues),
            x_end: opt_string(robj, "x_end", &p, issues),
            y_min: require_finite_f64(robj, "y_min", &p, issues),
            y_max: require_finite_f64(robj, "y_max", &p, issues),
            label: opt_string(robj, "label", &p, issues),
            tone: opt_tone(robj, "tone", &p, issues),
        });
    }
    out
}

fn parse_chart_regions_query(
    obj: &Map<String, Value>,
    path: &str,
    query_names: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<ChartRegionsQuerySpec> {
    let raw = obj.get("regions_query").filter(|v| !v.is_null())?;
    let rpath = format!("{}.regions_query", path);
    let Some(robj) = raw.as_object() else {
        issues.push(err_diag("INVALID_TYPE", rpath, "`regions_query` must be an object.".into(), &[], None, None, None));
        return None;
    };
    check_unknown_fields(
        robj,
        &rpath,
        "ChartRegionsQuerySpec",
        &["query", "x_start_field", "x_end_field", "y_min_field", "y_max_field", "label_field", "tone_field"],
        issues,
    );
    let query = require_non_empty_str(robj, "query", &rpath, issues);
    check_query_ref(&query, &format!("{}.query", rpath), query_names, issues);
    Some(ChartRegionsQuerySpec {
        query,
        x_start_field: opt_string(robj, "x_start_field", &rpath, issues),
        x_end_field: opt_string(robj, "x_end_field", &rpath, issues),
        y_min_field: require_non_empty_str(robj, "y_min_field", &rpath, issues),
        y_max_field: require_non_empty_str(robj, "y_max_field", &rpath, issues),
        label_field: opt_string(robj, "label_field", &rpath, issues),
        tone_field: opt_string(robj, "tone_field", &rpath, issues),
    })
}

fn parse_chart_sub_pane(
    obj: &Map<String, Value>,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<ChartSubPaneSpec> {
    let raw = obj.get("sub_pane").filter(|v| !v.is_null())?;
    let spath = format!("{}.sub_pane", path);
    let Some(sobj) = raw.as_object() else {
        issues.push(err_diag("INVALID_TYPE", spath, "`sub_pane` must be an object.".into(), &[], None, None, None));
        return None;
    };
    check_unknown_fields(sobj, &spath, "ChartSubPaneSpec", &["title", "layers", "ref_lines"], issues);
    Some(ChartSubPaneSpec {
        title: opt_string(sobj, "title", &spath, issues),
        layers: parse_chart_layers(sobj, &spath, true, issues),
        ref_lines: parse_chart_ref_lines(sobj, &spath, issues),
    })
}

fn parse_chart_marginal_y(
    obj: &Map<String, Value>,
    path: &str,
    query_names: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<ChartMarginalYSpec> {
    let raw = obj.get("marginal_y").filter(|v| !v.is_null())?;
    let mpath = format!("{}.marginal_y", path);
    let Some(mobj) = raw.as_object() else {
        issues.push(err_diag("INVALID_TYPE", mpath, "`marginal_y` must be an object.".into(), &[], None, None, None));
        return None;
    };
    check_unknown_fields(
        mobj,
        &mpath,
        "ChartMarginalYSpec",
        &["query", "title", "y_low_field", "y_high_field", "value_field", "tone_field", "caption_field"],
        issues,
    );
    let query = require_non_empty_str(mobj, "query", &mpath, issues);
    check_query_ref(&query, &format!("{}.query", mpath), query_names, issues);
    Some(ChartMarginalYSpec {
        query,
        title: opt_string(mobj, "title", &mpath, issues),
        y_low_field: require_non_empty_str(mobj, "y_low_field", &mpath, issues),
        y_high_field: require_non_empty_str(mobj, "y_high_field", &mpath, issues),
        value_field: require_non_empty_str(mobj, "value_field", &mpath, issues),
        tone_field: opt_string(mobj, "tone_field", &mpath, issues),
        caption_field: opt_string(mobj, "caption_field", &mpath, issues),
    })
}

pub(crate) fn parse_chart_block(
    id: String,
    query: String,
    bobj: &Map<String, Value>,
    bpath: &str,
    query_names: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) -> ViewBlock {
    check_unknown_fields(bobj, bpath, "ChartBlock", CHART_BLOCK_FIELDS, issues);
    let layers = parse_chart_layers(bobj, bpath, false, issues);
    let has_layers = !layers.is_empty();
    let chart_type = parse_chart_kind(bobj, bpath, has_layers, issues);
    let x_field = require_non_empty_str(bobj, "x_field", bpath, issues);
    let y_field = if has_layers || chart_type == ChartKind::Composed {
        opt_string(bobj, "y_field", bpath, issues)
    } else {
        let y = require_non_empty_str(bobj, "y_field", bpath, issues);
        (!y.is_empty()).then_some(y)
    };
    if has_layers && matches!(chart_type, ChartKind::Kpi | ChartKind::Hbar) {
        issues.push(err_diag(
            "INVALID_COMBINATION",
            format!("{}.chart_type", bpath),
            "`layers` cannot be combined with `chart_type: 'kpi'` or `'hbar'`.".into(),
            &["composed", "bar", "line", "area"],
            None,
            Some("Omit `chart_type` or set `chart_type: \"composed\"` when using `layers`.".into()),
            None,
        ));
    }
    if !has_layers && chart_type == ChartKind::Composed {
        issues.push(err_diag(
            "MISSING_FIELD",
            format!("{}.layers", bpath),
            "`chart_type: 'composed'` requires a non-empty `layers` array.".into(),
            &[],
            None,
            Some("Add 1..=6 entries under `layers` (`bar`, `line`, `area`, or `ohlc`).".into()),
            None,
        ));
    }
    ViewBlock::Chart {
        id,
        query,
        title: opt_string(bobj, "title", bpath, issues),
        span: opt_span(bobj, bpath, issues),
        chart_type,
        x_field,
        y_field,
        tone: opt_tone(bobj, "tone", bpath, issues),
        tone_column: opt_string(bobj, "tone_column", bpath, issues),
        tone_rule: parse_tone_rule(bobj, bpath, issues),
        color_by_sign: opt_bool(bobj, "color_by_sign", bpath, issues),
        group_by: opt_string(bobj, "group_by", bpath, issues),
        group_label_column: opt_string(bobj, "group_label_column", bpath, issues),
        subtitle_column: opt_string(bobj, "subtitle_column", bpath, issues),
        layers,
        ref_lines: parse_chart_ref_lines(bobj, bpath, issues),
        ref_lines_query: parse_chart_ref_lines_query(bobj, bpath, query_names, issues),
        regions: parse_chart_regions(bobj, bpath, issues),
        regions_query: parse_chart_regions_query(bobj, bpath, query_names, issues),
        sub_pane: parse_chart_sub_pane(bobj, bpath, issues),
        marginal_y: parse_chart_marginal_y(bobj, bpath, query_names, issues),
    }
}
