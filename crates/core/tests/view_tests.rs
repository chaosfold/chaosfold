use kernel_core::view::*;
use serde_json::json;

#[test]
fn view_uri_parsing_and_mount_defaults() {
    assert!(parse_view_uri("   ", None).is_err());
    assert!(parse_view_uri("@shared/ops", None).is_err());
    assert!(parse_view_uri("view://shared/../../", None).is_err());
    assert!(parse_view_uri("view://shared/ops/bad..name", None).is_err());
    assert!(parse_view_uri("view://shared/ops/bad\0name", None).is_err());
    assert!(parse_view_uri("@shared/ops/slo monitor", None).is_err());
    assert!(parse_view_uri("@shared/ops/___", None).is_err());
    assert!(parse_view_uri("@shared/ops/αβ", None).is_err());
    assert!(parse_view_uri("@shared/αβ/monitor", None).is_err());
    assert!(parse_view_uri("@ws/board", None).is_err());
    assert!(parse_view_uri("view://ws/onlyslug", None).is_err());
    assert!(parse_view_uri("http://example.com/foo", None).is_err());
    assert!(parse_view_uri("barename", None).is_err());

    let sh = parse_view_uri("@shared/ops/slo_monitor#archived-1", None).unwrap();
    assert_eq!(sh.uri, "view://shared/ops/slo_monitor");
    assert_eq!(sh.namespace, "shared");
    assert_eq!(sh.owner_slug, "ops");
    assert_eq!(sh.name, "slo_monitor");
    assert_eq!(sh.default_mount, ViewMount::Nav);
    assert_eq!(sh.default_mount.as_str(), "nav");

    let ws1 = parse_view_uri("@ws/my-board", Some("alpha-ws")).unwrap();
    assert_eq!(ws1.uri, "view://ws/alpha-ws/my-board");
    assert_eq!(ws1.default_mount, ViewMount::Ws);
    assert_eq!(ws1.default_mount.as_str(), "ws");

    let ws2 = parse_view_uri("view://ws/beta/overview", None).unwrap();
    assert_eq!(ws2.uri, "view://ws/beta/overview");

    let ws3 = parse_view_uri("ws/beta/sub", None).unwrap();
    assert_eq!(ws3.uri, "view://ws/beta/sub");

    let bare = parse_view_uri("quick", Some("gamma")).unwrap();
    assert_eq!(bare.uri, "view://ws/gamma/quick");
}

#[test]
fn helper_identifiers_formats_and_edit_distance() {
    assert!(!is_valid_sql_alias(""));
    assert!(!is_valid_sql_alias("1abc"));
    assert!(!is_valid_sql_alias("__result"));
    assert!(!is_valid_sql_alias("a-b"));
    assert!(is_valid_sql_alias("_v1"));
    assert!(is_valid_sql_alias("metrics_2"));

    assert_eq!(suggest_closest("", &["alpha"]), None);
    assert_eq!(suggest_closest("alpha", &[]), None);
    assert_eq!(
        suggest_closest("ton_rul", &["key", "tone_rule", "align"]),
        Some("tone_rule".into())
    );
    assert_eq!(suggest_closest("zzzzzzzzzz", &["key"]), None);

    assert!(is_valid_column_format("text"));
    assert!(is_valid_column_format("mono"));
    assert!(is_valid_column_format("date"));
    assert!(is_valid_column_format("datetime"));
    assert!(is_valid_column_format("badge"));
    assert!(is_valid_column_format("number:2"));
    assert!(!is_valid_column_format("number:9"));
    assert!(!is_valid_column_format("number:x"));
    assert!(is_valid_column_format("percent:1"));
    assert!(!is_valid_column_format("percent:5"));
    assert!(!is_valid_column_format("currency"));
}

#[test]
fn schema_doc_example_roundtrips_cleanly() {
    let doc_plain = view_v1_schema_doc(false);
    assert!(doc_plain.get("example").is_none());

    let doc_ex = view_v1_schema_doc(true);
    let ex = doc_ex.get("example").expect("example present");
    let raw = serde_json::to_string_pretty(ex).unwrap();
    let (spec, warnings) = validate_view_spec_str(&raw, ViewMount::Ws).expect("example must be valid");
    assert!(warnings.is_empty());
    assert_eq!(spec.mount, ViewMount::Nav);
    assert_eq!(spec.blocks.len(), 4);

    // Full variant coverage: composite row_key, all aggs, all chart/filter/align/assertion variants
    let rich = json!({
        "schema_v": 1,
        "title": "   ",
        "description": "Rich coverage spec",
        "mount": "ws",
        "inputs": { "v": "data://shared/ops/ledger" },
        "params": {},
        "queries": {
            "main": {
                "sql": "SELECT sku, wh, amt, ts FROM v",
                "max_rows": 100,
                "base_coverage": {
                    "input": "v",
                    "where_eq": { "zone": "zone-a", "active": true, "tier": 1, "deleted_at": null }
                },
                "assertions": [
                    { "id": "a1", "severity": "error", "rule": { "type": "min_rows", "value": 1 } },
                    { "id": "a2", "severity": "warn", "target": "v", "rule": { "type": "max_null_ratio", "column": "amt", "max_ratio": 0.1 } },
                    { "id": "a3", "rule": { "type": "unique_keys", "columns": ["sku", "wh"] } },
                    { "id": "a4", "rule": { "type": "sql_scalar_assert", "sql": "SELECT 0 FROM __result", "op": "==", "value": 0.0 } },
                    { "id": "a5", "rule": { "type": "freshness_max_hours", "column": "ts", "max_hours": 48.0 } }
                ]
            }
        },
        "blocks": [
            { "id": "b1", "type": "assertion_banner", "query": "main", "title": "Health" },
            { "id": "b2", "type": "kpi_strip", "query": "main", "items": [
                { "label": "All", "agg": "count", "tone": "slate" },
                { "label": "Sum", "agg": "sum", "column": "amt", "format": "number:2", "tone": "indigo" },
                { "label": "Avg", "agg": "avg", "column": "amt", "tone": "amber" },
                { "label": "Min", "agg": "min", "column": "amt" },
                { "label": "Max", "agg": "max", "column": "amt" }
            ]},
            { "id": "b3", "type": "data_table", "query": "main", "title": "Grid", "row_key": ["sku", "wh"],
              "default_sort": { "column": "amt", "dir": "desc" },
              "filters": [
                { "column": "wh", "kind": "select", "label": "Warehouse" }
              ],
              "columns": [
                { "key": "sku", "label": "SKU", "align": "left", "tone_rule": null, "badge_map": null },
                { "key": "wh", "label": "WH", "align": "center" },
                { "key": "amt", "label": "Amount", "align": "right", "tone_rule": { "lt": 0.0, "tone": "rose" } },
                { "key": "ts", "label": "Updated", "tone_rule": { "gt": 10.0, "tone_hi": "emerald" } }
              ]
            },
            { "id": "b3_nulls", "type": "data_table", "query": "main", "row_key": "sku",
              "default_sort": null,
              "filters": null,
              "columns": [{ "key": "sku", "label": "SKU" }]
            },
            { "id": "b4", "type": "chart", "query": "main", "span": 1, "chart_type": "line", "x_field": "sku", "y_field": "amt", "tone": "indigo", "color_by_sign": true },
            { "id": "b5", "type": "chart", "query": "main", "span": 2, "chart_type": "area", "x_field": "sku", "y_field": "amt", "tone_column": "sku", "tone_rule": { "lt": 0.0, "tone": "rose", "gt": 10.0, "tone_hi": "emerald" } },
            { "id": "b6", "type": "chart", "query": "main", "chart_type": "kpi", "x_field": "sku", "y_field": "amt" },
            { "id": "b7", "type": "chart", "query": "main", "span": 1, "chart_type": "hbar", "x_field": "sku", "y_field": "amt", "ref_lines": [{ "value": 5.0, "label": "Mid", "tone": "amber", "style": "dotted" }] },
            {
                "id": "b8",
                "type": "chart",
                "query": "main",
                "title": "Composable Multi-Layer",
                "span": 2,
                "x_field": "sku",
                "group_by": "wh",
                "group_label_column": "wh",
                "subtitle_column": "ts",
                "layers": [
                    {
                        "kind": "ohlc",
                        "label": "Range",
                        "open_field": "amt",
                        "high_field": "amt",
                        "low_field": "amt",
                        "close_field": "amt",
                        "up_tone": "indigo",
                        "down_tone": "amber",
                        "tone_column": "sku",
                        "callout_column": "sku"
                    },
                    {
                        "kind": "line",
                        "label": "Ref",
                        "y_field": "amt",
                        "tone": "indigo",
                        "style": "solid",
                        "callout_column": "sku"
                    },
                    {
                        "kind": "area",
                        "y_field": "amt",
                        "tone": "slate",
                        "style": "dashed"
                    },
                    {
                        "kind": "bar",
                        "y_field": "amt",
                        "color_by_sign": true,
                        "tone_rule": { "lt": 0.0, "tone": "rose" }
                    }
                ],
                "ref_lines": [
                    { "value": 10.0, "label": "Target", "tone": "emerald", "style": "solid" }
                ],
                "ref_lines_query": {
                    "query": "main",
                    "value_field": "amt",
                    "label_field": "sku",
                    "tone_field": "wh",
                    "style_field": "ts"
                },
                "regions": [
                    { "x_start": "A", "x_end": "B", "y_min": 1.0, "y_max": 9.0, "label": "Band", "tone": "indigo" }
                ],
                "regions_query": {
                    "query": "main",
                    "x_start_field": "sku",
                    "x_end_field": "sku",
                    "y_min_field": "amt",
                    "y_max_field": "amt",
                    "label_field": "wh",
                    "tone_field": "wh"
                },
                "sub_pane": {
                    "title": "Sub Metrics",
                    "layers": [
                        { "kind": "bar", "y_field": "amt", "tone": "emerald" },
                        { "kind": "line", "y_field": "amt", "tone": "amber", "style": "dashed" }
                    ],
                    "ref_lines": [{ "value": 2.0, "label": "Baseline", "tone": "slate", "style": "dotted" }]
                },
                "marginal_y": {
                    "query": "main",
                    "title": "Y Density",
                    "y_low_field": "amt",
                    "y_high_field": "amt",
                    "value_field": "amt",
                    "tone_field": "wh",
                    "caption_field": "ts"
                }
            },
            {
                "id": "b9",
                "type": "chart",
                "query": "main",
                "chart_type": "composed",
                "x_field": "sku",
                "layers": [{ "kind": "line", "y_field": "amt" }]
            }
        ],
        "detail_drawer": {
            "query": "main",
            "title_column": "sku",
            "actions": [
                { "kind": "copy_prompt", "label": "Copy Always", "template": "Check {{sku}}", "when": null }
            ]
        }
    });
    let (parsed_rich, _) = validate_view_spec_value(&rich, ViewMount::Nav).unwrap();
    assert!(parsed_rich.title.is_none());
    assert_eq!(parsed_rich.mount, ViewMount::Ws);
    let reserialized = serde_json::to_string(&parsed_rich).unwrap();
    let _roundtrip: ViewSpec = serde_json::from_str(&reserialized).unwrap();

    // Also test explicit `"detail_drawer": null` and detail_drawer without actions
    let mut rich_null_drawer = rich.clone();
    rich_null_drawer["detail_drawer"] = json!(null);
    assert!(validate_view_spec_value(&rich_null_drawer, ViewMount::Nav).is_ok());
    rich_null_drawer["detail_drawer"] = json!({ "query": "main", "title_column": "sku" });
    assert!(validate_view_spec_value(&rich_null_drawer, ViewMount::Nav).is_ok());
}

#[test]
fn validator_collects_batch_diagnostics_across_all_error_branches() {
    // 1. Oversized & malformed JSON & non-object root
    let huge = " ".repeat(MAX_VIEW_SPEC_BYTES + 10);
    assert_eq!(
        validate_view_spec_str(&huge, ViewMount::Nav).unwrap_err().diagnostics[0].code,
        "SPEC_TOO_LARGE"
    );
    assert_eq!(
        validate_view_spec_str("{bad json", ViewMount::Nav).unwrap_err().diagnostics[0].code,
        "INVALID_JSON"
    );
    assert_eq!(
        validate_view_spec_value(&json!([1, 2]), ViewMount::Nav).unwrap_err().diagnostics[0].code,
        "INVALID_TYPE"
    );

    // 2. Empty / missing top-level fields & non-object params/inputs/queries/blocks/drawer
    let bad_root = json!({
        "unknown_top": 1,
        "tilte": "CloseTypoToTitle",
        "schema_v": 2,
        "title": 123,
        "mount": "floating",
        "inputs": {},
        "params": { "region": "us-east" },
        "queries": {},
        "blocks": [],
        "detail_drawer": "not_obj"
    });
    let err = validate_view_spec_value(&bad_root, ViewMount::Nav).unwrap_err();
    assert!(err.error_count >= 8);
    assert!(err.diagnostics.iter().any(|d| d.did_you_mean.as_deref() == Some("title")));

    // Missing required string fields & omitted enum type keys (`{}`, missing chart_type/agg/kind/rule.type)
    let missing_enums = json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/a/b" },
        "queries": {
            "q3": {
                "sql": "SELECT 1",
                "assertions": [{ "rule": {} }]
            }
        },
        "blocks": [
            {},
            { "id": "k0", "type": "kpi_strip", "query": "q3", "items": [{}] },
            { "id": "t0", "type": "data_table", "query": "q3", "row_key": "c", "filters": [{}], "columns": [{}] },
            { "id": "c0", "type": "chart", "query": "q3" }
        ]
    });
    let me_err = validate_view_spec_value(&missing_enums, ViewMount::Nav).unwrap_err();
    assert!(me_err.diagnostics.iter().any(|d| d.code == "MISSING_FIELD"));

    // 3. Missing schema_v, non-object inputs/params/queries/blocks, too many queries, bad SQL & assertions & blocks & drawer
    let deep_bad = json!({
        "mount": null,
        "inputs": {
            "1bad": "",
            "v": "data://shared/ops/service_metrics"
        },
        "params": "bad",
        "queries": {
            "__result": "not_obj",
            "q2": { "sql": "" },
            "q3": { "sql": "SELECT 1", "max_rows": 0, "base_coverage": "bad", "assertions": "bad" },
            "q4": {
                "sql": "x".repeat(MAX_VIEW_SQL_CHARS + 5),
                "max_rows": "bad",
                "base_coverage": {
                    "extra": 1,
                    "input": "missing_in",
                    "where_eq": { "bad-col": 1, "arr_col": [1, 2] }
                },
                "assertions": [
                    "not_obj",
                    { "id": "dup", "severity": "fatal", "target": "nope", "rule": "not_obj" },
                    { "id": "dup", "rule": { "type": "min_rows", "value": -1, "extra": 1 } },
                    { "id": "r2", "rule": { "type": "max_null_ratio", "column": "c", "max_ratio": 1.5 } },
                    { "id": "r3", "rule": { "type": "unique_keys", "columns": [] } },
                    { "id": "r3b", "rule": { "type": "unique_keys", "columns": [""] } },
                    { "id": "r4", "rule": { "type": "sql_scalar_assert", "sql": "SELECT 1", "op": "~=", "value": "nan" } },
                    { "id": "r5", "rule": { "type": "freshness_max_hours", "column": "ts", "max_hours": 0.0 } },
                    { "id": "r6", "rule": { "type": "unknown_rule" } }
                ]
            },
            "q5": { "sql": "SELECT 1", "base_coverage": { "input": "v", "where_eq": "bad" } },
            "q6": { "sql": "SELECT 1" },
            "q7": { "sql": "SELECT 1" },
            "q8": { "sql": "SELECT 1" },
            "q9": { "sql": "SELECT 1" }
        },
        "blocks": [
            "not_obj",
            { "id": "dup_b", "type": "kpi_strip", "query": "missing_q", "span": 3, "items": "not_arr" },
            { "id": "dup_b", "type": "kpi_strip", "query": "q3", "items": [
                "not_obj",
                { "label": "Bad", "agg": "median", "format": "bad_fmt", "tone": 123 },
                { "label": "SumMissingCol", "agg": "sum", "tone": "green" },
                { "label": "CntWhereMissingEq", "agg": "count_where", "column": "c" }
            ]},
            { "id": "b_tbl_empty", "type": "data_table", "query": "q3", "row_key": "", "default_sort": "bad", "filters": "bad", "columns": "bad" },
            { "id": "b_tbl2", "type": "data_table", "query": "q3", "row_key": [123],
              "default_sort": { "column": "c", "dir": "sideways" },
              "filters": [
                "not_obj",
                { "column": "c", "kind": "slider", "also_columns": "bad" },
                { "column": "c", "kind": "search", "also_columns": [""] }
              ],
              "columns": [
                "not_obj",
                {
                    "key": "c",
                    "label": "Col",
                    "color": "red",
                    "format": "bad",
                    "align": "top",
                    "tone_rule": "bad",
                    "badge_map": "bad"
                },
                {
                    "key": "c2",
                    "label": "Col2",
                    "tone_rule": { "lt": "bad", "gt": "bad" },
                    "badge_map": {
                        "A": "bad",
                        "B": { "label": "B" }
                    }
                }
              ]
            },
            { "id": "b_chart", "type": "chart", "query": "q3", "chart_type": "pie", "x_field": "x", "y_field": "y", "color_by_sign": "yes", "layers": "bad", "ref_lines": "bad", "ref_lines_query": "bad", "regions": "bad", "regions_query": "bad", "sub_pane": "bad", "marginal_y": "bad" },
            { "id": "b_chart_empty_composed", "type": "chart", "query": "q3", "chart_type": "composed", "x_field": "x", "layers": [], "sub_pane": {} },
            { "id": "b_chart_bad_combo", "type": "chart", "query": "q3", "chart_type": "hbar", "x_field": "x",
              "layers": [
                "not_obj",
                { "kind": "" },
                { "kind": "scatter" },
                { "kind": "line", "y_field": "y", "style": "wavy" },
                { "kind": "line", "y_field": "y", "style": 123 }
              ],
              "ref_lines": ["not_obj", { "value": "bad" }],
              "ref_lines_query": { "query": "missing_rq", "value_field": "v" },
              "regions": ["not_obj", { "y_min": "bad", "y_max": "bad" }],
              "regions_query": { "query": "missing_rg", "y_min_field": "lo", "y_max_field": "hi" },
              "marginal_y": { "query": "missing_my", "y_low_field": "lo", "y_high_field": "hi", "value_field": "v" }
            },
            { "id": "b_unknown", "type": "magic_grid", "query": "q3" }
        ],
        "detail_drawer": {
            "query": "missing_q",
            "title_column": 123,
            "ref_link": "bad",
            "actions": [
                "not_obj",
                { "kind": "exec_shell", "label": "Bad", "template": "x", "when": "bad" },
                { "kind": "copy_prompt", "label": "Ok", "template": "x", "when": { "column": "c" } }
            ]
        }
    });
    let err2 = validate_view_spec_value(&deep_bad, ViewMount::Nav).unwrap_err();
    assert!(!err2.ok);
    assert!(err2.error_count >= 25);

    // Check empty kpi items, empty columns array, non-object inputs/queries/blocks/actions
    let edge_bad = json!({
        "schema_v": 1,
        "inputs": "bad",
        "queries": "bad",
        "blocks": "bad",
        "detail_drawer": {
            "query": "main",
            "title_column": "t",
            "actions": "bad"
        }
    });
    assert!(validate_view_spec_value(&edge_bad, ViewMount::Nav).is_err());

    let edge_bad2 = json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/a/b" },
        "queries": { "main": { "sql": "SELECT 1", "base_coverage": null, "assertions": null } },
        "blocks": [
            { "id": "k", "type": "kpi_strip", "query": "main", "items": [] },
            { "id": "t", "type": "data_table", "query": "main", "row_key": "id", "default_sort": { "column": "id" }, "columns": [] }
        ]
    });
    assert!(validate_view_spec_value(&edge_bad2, ViewMount::Nav).is_err());

    // Warning handling in ViewValidationReport::from_issues
    let rep = ViewValidationReport::from_issues(vec![ViewDiagnostic {
        severity: "warning".into(),
        code: "WARN_TEST".into(),
        path: "$".into(),
        message: "warn".into(),
        allowed: vec![],
        available_columns: vec![],
        did_you_mean: None,
        fix_hint: None,
        example: None,
    }]);
    assert!(rep.ok);
    assert_eq!(rep.error_count, 0);
    assert_eq!(rep.warnings.len(), 1);

    // Smart category normalization & ViewSpec.category validation
    use kernel_core::view::normalize_view_category;
    assert_eq!(
        normalize_view_category(" /Engineering\\Benchmarks/ ").unwrap(),
        "Engineering/Benchmarks"
    );
    assert!(normalize_view_category("///").is_err());
    assert!(normalize_view_category(&"a".repeat(121)).is_err());
    assert!(normalize_view_category("L1/L2/L3/L4/L5").is_err());

    let ok_cat_spec = json!({
        "schema_v": 1,
        "category": "Engineering/Benchmarks",
        "inputs": { "v": "data://shared/a/b" },
        "queries": { "main": { "sql": "SELECT 1" } },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    });
    let (parsed_cat, _) = validate_view_spec_value(&ok_cat_spec, ViewMount::Ws).unwrap();
    assert_eq!(parsed_cat.category.as_deref(), Some("Engineering/Benchmarks"));

    let bad_cat_spec = json!({
        "schema_v": 1,
        "category": "L1/L2/L3/L4/L5",
        "inputs": { "v": "data://shared/a/b" },
        "queries": { "main": { "sql": "SELECT 1" } },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    });
    let bad_cat_rep = validate_view_spec_value(&bad_cat_spec, ViewMount::Ws).unwrap_err();
    assert!(bad_cat_rep
        .diagnostics
        .iter()
        .any(|d| d.code == "INVALID_CATEGORY"));
}

#[test]
fn data_table_default_collapsed_and_visual_quality_lint_rules() {
    // 1. High-craft cockpit spec (with explicit table-first ordering + charts + KPIs + real title) -> 0 warnings
    let ex = view_v1_schema_doc(true).get("example").unwrap().clone();
    let (ex_spec, _) = validate_view_spec_value(&ex, ViewMount::Nav).unwrap();
    assert!(lint_view_visual_quality(&ex_spec).is_empty());

    // 2. DataTable default_collapsed roundtrip (false omitted, true preserved) + raw zero-chart shell triggers all 3 advisory warnings
    let raw_multi = json!({
        "schema_v": 1,
        "title": "auto-generated_view",
        "inputs": { "a": "data://ws/demo/a", "b": "data://ws/demo/b", "c": "data://ws/demo/c" },
        "queries": {
            "a": { "sql": "SELECT * FROM a" },
            "b": { "sql": "SELECT ROW_NUMBER() OVER () AS _row_id, * FROM b" },
            "c": { "sql": "SELECT * FROM c" }
        },
        "blocks": [
            { "id": "h", "type": "assertion_banner", "query": "a" },
            { "id": "t1", "type": "data_table", "query": "a", "row_key": "id", "columns": [{ "key": "id", "label": "ID" }] },
            { "id": "t2", "type": "data_table", "query": "b", "row_key": "_row_id", "default_collapsed": false, "columns": [{ "key": "_row_id", "label": "Row" }] },
            { "id": "t3", "type": "data_table", "query": "c", "row_key": "id", "default_collapsed": true, "columns": [{ "key": "id", "label": "ID" }] }
        ]
    });
    let (parsed, _) = validate_view_spec_value(&raw_multi, ViewMount::Ws).unwrap();
    let serialized = serde_json::to_value(&parsed).unwrap();
    assert!(serialized["blocks"][1].get("default_collapsed").is_none());
    assert!(serialized["blocks"][2].get("default_collapsed").is_none());
    assert_eq!(serialized["blocks"][3]["default_collapsed"], true);

    let lint = lint_view_visual_quality(&parsed);
    let codes: Vec<&str> = lint.iter().map(|w| w.code.as_str()).collect();
    assert_eq!(
        codes,
        vec![
            "VISUAL_RAW_TABLE_SHELL",
            "VISUAL_NO_CHARTS_MULTI_TABLE",
            "VISUAL_DEFAULT_TITLE"
        ]
    );
    assert!(lint.iter().all(|w| w.severity == "warning"));

    // 3. Analytical SQL (GROUP BY) avoids VISUAL_RAW_TABLE_SHELL even without charts; missing title still flags VISUAL_DEFAULT_TITLE
    let agg_only = json!({
        "schema_v": 1,
        "inputs": { "a": "data://ws/demo/a" },
        "queries": { "main": { "sql": "SELECT status, COUNT(*) AS cnt FROM a GROUP BY status" } },
        "blocks": [
            { "id": "t1", "type": "data_table", "query": "main", "row_key": "status", "columns": [{ "key": "status", "label": "Status" }] }
        ]
    });
    let (agg_spec, _) = validate_view_spec_value(&agg_only, ViewMount::Ws).unwrap();
    let agg_lint = lint_view_visual_quality(&agg_spec);
    let agg_codes: Vec<&str> = agg_lint.iter().map(|w| w.code.as_str()).collect();
    assert_eq!(agg_codes, vec!["VISUAL_DEFAULT_TITLE"]);
}
