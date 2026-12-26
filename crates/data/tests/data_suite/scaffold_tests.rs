use kernel_data::view_engine::*;
use serde_json::json;

use crate::view_fixtures::*;

#[tokio::test]
async fn scaffold_view_spec_covers_all_schema_shapes_and_runs_cleanly() {
    use kernel_core::view::{validate_view_spec_str, ChartKind, ViewBlock, ViewMount};
    use kernel_data::ingest_tabular_bytes_to_parquet;
    use kernel_data::view_engine::{
        build_scaffold_view_spec, inspect_parquet_for_scaffold, ScaffoldCategoryCol,
        ScaffoldDatasetInput,
    };

    // 1. Rich single table with PK, temporal/int/float/percent/bool/string types
    let rich_jsonl = serde_json::to_vec(&json!([
        { "id": "svc_a", "latency_ms": 42.5, "error_rate": 0.012, "requests": 1200, "healthy": true },
        { "id": "svc_b", "latency_ms": 18.2, "error_rate": 0.004, "requests": 950, "healthy": false }
    ]))
    .unwrap();
    let rich_mat = ingest_tabular_bytes_to_parquet(&rich_jsonl, Some("json"), 1000, 5000)
        .await
        .unwrap();
    let rich_meta =
        inspect_parquet_for_scaffold(&rich_mat.parquet_bytes, &["id".into()]).unwrap();
    assert_eq!(rich_meta.row_count, 2);
    assert!(rich_meta.pk_is_valid_unique);
    assert!(rich_meta.unique_single_col.is_none());

    let ds_rich = ScaffoldDatasetInput {
        uri: "data://ws/bench/latency_summary".into(),
        name: "latency_summary".into(),
        title: "Latency Summary Custom".into(),
        pk_columns: vec!["id".into()],
        columns: rich_meta.columns,
        row_count: rich_meta.row_count,
        unique_single_col: rich_meta.unique_single_col,
        pk_is_valid_unique: rich_meta.pk_is_valid_unique,
        category_col: rich_meta.category_col,
    };
    let spec_rich = build_scaffold_view_spec(
        &[ds_rich.clone()],
        ViewMount::Ws,
        None,
        Some("Latency summary"),
        Some("Engineering/Benchmarks"),
    )
    .unwrap();
    assert_eq!(spec_rich.category.as_deref(), Some("Engineering/Benchmarks"));
    assert!(build_scaffold_view_spec(
        &[ds_rich.clone()],
        ViewMount::Ws,
        None,
        None,
        Some("L1/L2/L3/L4/L5"),
    )
    .is_err());
    assert_eq!(spec_rich.title.as_deref(), Some("Latency Summary Custom"));
    assert_eq!(spec_rich.description.as_deref(), Some("Latency summary"));
    let raw_rich = serde_json::to_string(&spec_rich).unwrap();
    let (validated, _) = validate_view_spec_str(&raw_rich, ViewMount::Ws).unwrap();
    let src_rich = ViewInputSource {
        alias: "latency_summary".into(),
        asset_uri: "data://ws/bench/latency_summary".into(),
        version: "v1".into(),
        blake3_hash: rich_mat.blake3_hash.clone(),
        data: ViewSourceData::ParquetBytes(rich_mat.parquet_bytes.clone()),
    };
    let snap_rich = compile_and_run_view(
        "view://ws/bench/latency_view",
        "Latency",
        "",
        1,
        "r1",
        &validated,
        &[src_rich],
        None,
    )
    .await
    .unwrap();
    assert!(snap_rich.passed);

    // 2. Duplicate rows & null PK -> synthetic ROW_NUMBER() OVER () AS _row_id executes cleanly!
    let null_pk_jsonl = serde_json::to_vec(&json!([
        { "grp": "A", "score": 1.0 },
        { "grp": null, "score": 2.0 }
    ]))
    .unwrap();
    let null_pk_mat = ingest_tabular_bytes_to_parquet(&null_pk_jsonl, Some("json"), 1000, 5000)
        .await
        .unwrap();
    let null_pk_meta =
        inspect_parquet_for_scaffold(&null_pk_mat.parquet_bytes, &["grp".into()]).unwrap();
    assert!(!null_pk_meta.pk_is_valid_unique);

    let dup_jsonl = serde_json::to_vec(&json!([
        { "grp": "A", "score": 1.0 },
        { "grp": "A", "score": 1.0 },
        { "grp": null, "score": 2.0 }
    ]))
    .unwrap();
    let dup_mat = ingest_tabular_bytes_to_parquet(&dup_jsonl, Some("json"), 1000, 5000)
        .await
        .unwrap();
    let dup_meta =
        inspect_parquet_for_scaffold(&dup_mat.parquet_bytes, &["grp".into()]).unwrap();
    assert_eq!(dup_meta.row_count, 3);
    assert!(!dup_meta.pk_is_valid_unique);
    assert!(dup_meta.unique_single_col.is_none());

    let ds_dup = ScaffoldDatasetInput {
        uri: "data://ws/bench/2026_dup".into(),
        name: "2026_dup".into(),
        title: "2026_dup".into(),
        pk_columns: vec!["grp".into()],
        columns: dup_meta.columns,
        row_count: dup_meta.row_count,
        unique_single_col: dup_meta.unique_single_col,
        pk_is_valid_unique: dup_meta.pk_is_valid_unique,
        category_col: dup_meta.category_col,
    };
    let spec_dup = build_scaffold_view_spec(&[ds_dup], ViewMount::Ws, None, None, None).unwrap();
    assert!(spec_dup.queries["d_2026_dup"]
        .sql
        .contains("ROW_NUMBER() OVER () AS _row_id"));
    let src_dup = ViewInputSource {
        alias: "d_2026_dup".into(),
        asset_uri: "data://ws/bench/2026_dup".into(),
        version: "v1".into(),
        blake3_hash: dup_mat.blake3_hash.clone(),
        data: ViewSourceData::ParquetBytes(dup_mat.parquet_bytes.clone()),
    };
    let snap_dup = compile_and_run_view(
        "view://ws/bench/dup_view",
        "Dup",
        "",
        1,
        "r2",
        &spec_dup,
        &[src_dup],
        None,
    )
    .await
    .unwrap();
    assert!(snap_dup.passed);

    // 3. Pure categorical/status table (0 numeric cols) -> auto-detects semantic category_col, generates GROUP BY COUNT(*) hbar + CountWhere KPI, and executes cleanly on DataFusion!
    let cat_jsonl = serde_json::to_vec(&json!([
        { "ticket": "T-1", "owner": "alice", "status": "open", "priority": "P0" },
        { "ticket": "T-2", "owner": "alice", "status": "open", "priority": "P1" },
        { "ticket": "T-3", "owner": "bob", "status": "done", "priority": "P1" },
        { "ticket": "T-4", "owner": "bob", "status": "blocked", "priority": "P2" },
        { "ticket": "T-5", "owner": "", "status": "open", "priority": "P2" }
    ]))
    .unwrap();
    let cat_mat = ingest_tabular_bytes_to_parquet(&cat_jsonl, Some("json"), 1000, 5000)
        .await
        .unwrap();
    let cat_meta =
        inspect_parquet_for_scaffold(&cat_mat.parquet_bytes, &["ticket".into()]).unwrap();
    assert!(cat_meta.pk_is_valid_unique);
    let cat_col = cat_meta.category_col.clone().expect("semantic category col detected");
    assert!(matches!(cat_col.column.as_str(), "status" | "priority"));
    assert_eq!(cat_col.distinct_count, 3);

    let ds_cat = ScaffoldDatasetInput {
        uri: "data://ws/eng/backlog".into(),
        name: "backlog".into(),
        title: "Engineering Backlog".into(),
        pk_columns: vec!["ticket".into()],
        columns: cat_meta.columns,
        row_count: cat_meta.row_count,
        unique_single_col: cat_meta.unique_single_col,
        pk_is_valid_unique: cat_meta.pk_is_valid_unique,
        category_col: cat_meta.category_col,
    };
    let spec_cat = build_scaffold_view_spec(&[ds_cat], ViewMount::Ws, None, None, None).unwrap();
    assert!(spec_cat.queries.contains_key("backlog_dist"));
    assert!(spec_cat.blocks.iter().any(|b| matches!(
        b,
        ViewBlock::Chart {
            chart_type: ChartKind::Hbar,
            y_field: Some(y),
            ..
        } if y == "row_count"
    )));
    let src_cat = ViewInputSource {
        alias: "backlog".into(),
        asset_uri: "data://ws/eng/backlog".into(),
        version: "v1".into(),
        blake3_hash: cat_mat.blake3_hash.clone(),
        data: ViewSourceData::ParquetBytes(cat_mat.parquet_bytes.clone()),
    };
    let snap_cat = compile_and_run_view(
        "view://ws/eng/backlog_board",
        "Engineering Backlog",
        "",
        1,
        "rcat",
        &spec_cat,
        &[src_cat],
        None,
    )
    .await
    .unwrap();
    assert!(snap_cat.passed);
    assert_eq!(snap_cat.queries["backlog_dist"].rows.len(), 3);

    // 4. Unique single col discovery without PK + single-row no-category + invalid parquet error
    let uniq_jsonl = serde_json::to_vec(&json!([
        { "metric": 1.5, "ok": true, "code": "k1" },
        { "metric": 2.5, "ok": false, "code": "k2" }
    ]))
    .unwrap();
    let uniq_mat = ingest_tabular_bytes_to_parquet(&uniq_jsonl, Some("json"), 1000, 5000)
        .await
        .unwrap();
    let uniq_meta =
        inspect_parquet_for_scaffold(&uniq_mat.parquet_bytes, &[]).unwrap();
    assert!(!uniq_meta.pk_is_valid_unique);
    assert_eq!(uniq_meta.unique_single_col.as_deref(), Some("code"));
    let one_row = serde_json::to_vec(&json!([{ "status": "open" }])).unwrap();
    let one_mat = ingest_tabular_bytes_to_parquet(&one_row, Some("json"), 1000, 5000)
        .await
        .unwrap();
    assert!(inspect_parquet_for_scaffold(&one_mat.parquet_bytes, &[])
        .unwrap()
        .category_col
        .is_none());
    assert!(inspect_parquet_for_scaffold(b"not_parquet", &[]).is_err());

    // 5. Multi-dataset layout (3 datasets: KPI + 2 charts side-by-side + 3rd table default_collapsed=true)
    let ds_temporal = ScaffoldDatasetInput {
        uri: "data://shared/ops/metrics".into(),
        name: "metrics".into(),
        title: "metrics".into(),
        pk_columns: vec![],
        columns: vec![
            ("day".into(), "Date32".into()),
            ("updated_at".into(), "Timestamp(Microsecond, Some(\"UTC\"))".into()),
            ("count".into(), "Int64".into()),
        ],
        row_count: 2,
        unique_single_col: Some("day".into()),
        pk_is_valid_unique: false,
        category_col: None,
    };
    let ds_dup_alias_2 = ScaffoldDatasetInput {
        uri: "data://shared/ops/metrics_v2".into(),
        name: "metrics".into(),
        title: "".into(),
        pk_columns: vec![],
        columns: vec![("___".into(), "Utf8".into()), ("pct".into(), "Float64".into())],
        row_count: 2,
        unique_single_col: None,
        pk_is_valid_unique: false,
        category_col: None,
    };
    let ds_dup_alias_3 = ScaffoldDatasetInput {
        uri: "data://shared/ops/metrics_v3".into(),
        name: "metrics".into(),
        title: "".into(),
        pk_columns: vec![],
        columns: vec![("x".into(), "Float64".into()), ("y".into(), "Float64".into())],
        row_count: 0,
        unique_single_col: None,
        pk_is_valid_unique: false,
        category_col: None,
    };
    let spec_multi = build_scaffold_view_spec(
        &[ds_temporal.clone(), ds_dup_alias_2.clone(), ds_dup_alias_3.clone()],
        ViewMount::Nav,
        Some("Multi Ops"),
        None,
        None,
    )
    .unwrap();
    assert!(spec_multi.inputs.contains_key("metrics"));
    assert!(spec_multi.inputs.contains_key("metrics_2"));
    assert!(spec_multi.inputs.contains_key("metrics_3"));
    assert!(spec_multi.queries["metrics_3"].assertions.is_empty());
    let chart_spans: Vec<Option<u8>> = spec_multi
        .blocks
        .iter()
        .filter_map(|b| match b {
            ViewBlock::Chart { span, .. } => Some(*span),
            _ => None,
        })
        .collect();
    assert_eq!(chart_spans, vec![Some(1), Some(1)]);
    let collapsed_flags: Vec<bool> = spec_multi
        .blocks
        .iter()
        .filter_map(|b| match b {
            ViewBlock::DataTable { default_collapsed, .. } => Some(*default_collapsed),
            _ => None,
        })
        .collect();
    assert_eq!(collapsed_flags, vec![false, false, true]);

    // 6. 6 numeric datasets -> visual-first cap keeps 3 charts + KPI + 6 tables (<= 12 blocks), collapsing tables #3..#6
    let six_num_ds: Vec<ScaffoldDatasetInput> = (0..6)
        .map(|i| ScaffoldDatasetInput {
            uri: format!("data://ws/b/n{}", i),
            name: format!("n{}", i),
            title: format!("n{}", i),
            pk_columns: vec![],
            columns: vec![("label".into(), "Utf8".into()), ("val".into(), "Float64".into())],
            row_count: 2,
            unique_single_col: Some("label".into()),
            pk_is_valid_unique: false,
            category_col: None,
        })
        .collect();
    let spec_six_num = build_scaffold_view_spec(&six_num_ds, ViewMount::Ws, None, None, None).unwrap();
    assert_eq!(spec_six_num.blocks.len(), 11); // 1 banner + 1 KPI + 3 charts + 6 tables
    assert_eq!(
        spec_six_num
            .blocks
            .iter()
            .filter(|b| matches!(b, ViewBlock::Chart { .. }))
            .count(),
        3
    );

    // 7. 8 categorical-only datasets -> base queries fill MAX_VIEW_QUERIES (8), so extra dist queries are skipped safely within limits
    let eight_cat_ds: Vec<ScaffoldDatasetInput> = (0..8)
        .map(|i| ScaffoldDatasetInput {
            uri: format!("data://ws/b/t{}", i),
            name: format!("t{}", i),
            title: format!("t{}", i),
            pk_columns: vec![],
            columns: vec![("k".into(), "Utf8".into())],
            row_count: 2,
            unique_single_col: Some("k".into()),
            pk_is_valid_unique: false,
            category_col: Some(ScaffoldCategoryCol {
                column: "k".into(),
                distinct_count: 2,
                top_value: "open".into(),
            }),
        })
        .collect();
    let spec_eight = build_scaffold_view_spec(&eight_cat_ds, ViewMount::Ws, None, None, None).unwrap();
    assert_eq!(spec_eight.queries.len(), 8);
    assert!(spec_eight
        .blocks
        .iter()
        .all(|b| !matches!(b, ViewBlock::Chart { .. })));

    // Single dataset with string-only column and no category_col -> 0 charts, 1 KPI item
    let str_only = ScaffoldDatasetInput {
        uri: "data://ws/b/s0".into(),
        name: "s0".into(),
        title: "s0".into(),
        pk_columns: vec![],
        columns: vec![("k".into(), "Utf8".into())],
        row_count: 1,
        unique_single_col: Some("k".into()),
        pk_is_valid_unique: false,
        category_col: None,
    };
    let spec_str_only = build_scaffold_view_spec(&[str_only], ViewMount::Ws, None, None, None).unwrap();
    assert!(spec_str_only
        .blocks
        .iter()
        .all(|b| !matches!(b, ViewBlock::Chart { .. })));

    // Error paths: empty, > MAX_VIEW_QUERIES (9), 0-column dataset
    assert!(build_scaffold_view_spec(&[], ViewMount::Ws, None, None, None).is_err());
    let nine_ds: Vec<ScaffoldDatasetInput> = (0..9).map(|_| ds_temporal.clone()).collect();
    assert!(build_scaffold_view_spec(&nine_ds, ViewMount::Ws, None, None, None).is_err());
    let empty_cols = ScaffoldDatasetInput {
        uri: "data://ws/b/empty".into(),
        name: "empty".into(),
        title: "empty".into(),
        pk_columns: vec![],
        columns: vec![],
        row_count: 0,
        unique_single_col: None,
        pk_is_valid_unique: false,
        category_col: None,
    };
    assert!(build_scaffold_view_spec(&[empty_cols], ViewMount::Ws, None, None, None).is_err());

    // 6. SQL reserved-word dataset names (`table`, `order`, `group`) scaffold into valid, executable ViewSpecs
    let reserved_rows = serde_json::to_vec(&json!([
        { "status": "open", "val": 10.5 },
        { "status": "closed", "val": 25.0 }
    ]))
    .unwrap();
    let reserved_pq = ingest_tabular_bytes_to_parquet(&reserved_rows, Some("json"), 1000, 5000)
        .await
        .unwrap();
    let reserved_meta = inspect_parquet_for_scaffold(&reserved_pq.parquet_bytes, &[]).unwrap();
    let reserved_ds = ScaffoldDatasetInput {
        uri: "data://ws/kw-ws/table".into(),
        name: "table".into(),
        title: "table".into(),
        pk_columns: vec![],
        columns: reserved_meta.columns.clone(),
        row_count: reserved_meta.row_count,
        unique_single_col: reserved_meta.unique_single_col.clone(),
        pk_is_valid_unique: reserved_meta.pk_is_valid_unique,
        category_col: reserved_meta.category_col.clone(),
    };
    let reserved_spec =
        build_scaffold_view_spec(&[reserved_ds], ViewMount::Ws, None, None, None).unwrap();
    assert!(
        reserved_spec.inputs.contains_key("d_table"),
        "reserved keyword dataset name must be prefixed cleanly: {:?}",
        reserved_spec.inputs
    );
    let reserved_json = serde_json::to_string(&reserved_spec).unwrap();
    let (validated, _) = validate_view_spec_str(&reserved_json, ViewMount::Ws).unwrap();
    for q in validated.queries.values() {
        validate_strict_view_query_sql(&q.sql).unwrap();
    }
    let kw_snap = compile_and_run_view(
        "view://ws/kw-ws/table_view",
        "Table",
        "",
        1,
        "r1",
        &validated,
        &[ViewInputSource {
            alias: "d_table".into(),
            asset_uri: "data://ws/kw-ws/table".into(),
            version: "v1".into(),
            blake3_hash: reserved_pq.blake3_hash.clone(),
            data: ViewSourceData::ParquetBytes(reserved_pq.parquet_bytes.clone()),
        }],
        None,
    )
    .await
    .unwrap();
    assert!(kw_snap.passed);

    // 7. Red-Flip Ban MUST reject cheating column swaps on still-present failing columns
    //    (MaxNullRatio, FreshnessMaxHours, UniqueKeys), while allowing stricter subset rebinds!
    let fresh_now = chrono::Utc::now().to_rfc3339();
    let src_failing = parquet_source(
        "d",
        "data://shared/ops/rebind",
        "v2",
        json!([
            { "id": 1, "service": "SVC-A", "report_date": "2026-02-12", "latency_ms": null, "ts": "2020-01-01T00:00:00Z", "alt_ts": fresh_now },
            { "id": 2, "service": "SVC-A", "report_date": "2026-02-12", "latency_ms": 200.0, "ts": "2020-01-01T00:00:00Z", "alt_ts": fresh_now }
        ]),
    )
    .await;
    let old_rebind_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "d": "data://shared/ops/rebind" },
        "queries": {
            "main": {
                "sql": "SELECT id, service, report_date, latency_ms, ts, alt_ts FROM d",
                "assertions": [
                    { "id": "a_null", "label": "Latency not null", "severity": "error", "rule": { "type": "max_null_ratio", "column": "latency_ms", "max_ratio": 0.0 } },
                    { "id": "a_fresh", "label": "Fresh ts", "severity": "error", "rule": { "type": "freshness_max_hours", "column": "ts", "max_hours": 24.0 } },
                    { "id": "a_uniq", "label": "Unique service+date", "severity": "error", "rule": { "type": "unique_keys", "columns": ["service", "report_date"] } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));
    let swapped_rebind_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "d": "data://shared/ops/rebind" },
        "queries": {
            "main": {
                "sql": "SELECT id, service, report_date, latency_ms, ts, alt_ts FROM d",
                "assertions": [
                    { "id": "a_null", "label": "Swapped col", "severity": "error", "rule": { "type": "max_null_ratio", "column": "id", "max_ratio": 0.0 } },
                    { "id": "a_fresh", "label": "Swapped ts", "severity": "error", "rule": { "type": "freshness_max_hours", "column": "alt_ts", "max_hours": 24.0 } },
                    { "id": "a_uniq", "label": "Non-subset key", "severity": "error", "rule": { "type": "unique_keys", "columns": ["id"] } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));
    let rebind_err = compile_and_run_view(
        "view://shared/ops/rebind_v",
        "Rebind",
        "",
        2,
        "r2",
        &swapped_rebind_spec,
        &[src_failing],
        Some(&old_rebind_spec),
    )
    .await
    .unwrap_err();
    assert_eq!(rebind_err.diagnostics.len(), 3);
    assert!(rebind_err
        .diagnostics
        .iter()
        .all(|d| d.code == "ASSERTION_RATCHET_BLOCKED"));

    // Valid stricter subset rebind on healthy data (same column + subset UniqueKeys ["service"] ⊆ ["service", "report_date"]) succeeds!
    let src_healthy = parquet_source(
        "d",
        "data://shared/ops/rebind",
        "v3",
        json!([
            { "id": 1, "service": "SVC-A", "report_date": "2026-02-12", "latency_ms": 100.0, "ts": fresh_now, "alt_ts": fresh_now },
            { "id": 2, "service": "SVC-B", "report_date": "2026-02-12", "latency_ms": 200.0, "ts": fresh_now, "alt_ts": fresh_now }
        ]),
    )
    .await;
    let valid_rebind_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "d": "data://shared/ops/rebind" },
        "queries": {
            "main": {
                "sql": "SELECT id, service, report_date, latency_ms, ts, alt_ts FROM d",
                "assertions": [
                    { "id": "a_null", "label": "Same col", "severity": "error", "rule": { "type": "max_null_ratio", "column": "latency_ms", "max_ratio": 0.0 } },
                    { "id": "a_fresh", "label": "Same ts", "severity": "error", "rule": { "type": "freshness_max_hours", "column": "ts", "max_hours": 12.0 } },
                    { "id": "a_uniq", "label": "Stricter subset", "severity": "error", "rule": { "type": "unique_keys", "columns": ["service"] } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));
    let ok_rebind = compile_and_run_view(
        "view://shared/ops/rebind_v",
        "Rebind",
        "",
        2,
        "r2",
        &valid_rebind_spec,
        &[src_healthy],
        Some(&old_rebind_spec),
    )
    .await
    .unwrap();
    assert!(ok_rebind.passed);

    // Composite UniqueKeys must encode columns unambiguously so ["a¦b","c"] != ["a","b¦c"]
    let src_sep = parquet_source(
        "d",
        "data://shared/ops/sep",
        "v1",
        json!([
            { "k1": "a¦b", "k2": "c", "v": 1 },
            { "k1": "a", "k2": "b¦c", "v": 2 }
        ]),
    )
    .await;
    let sep_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "d": "data://shared/ops/sep" },
        "queries": {
            "main": {
                "sql": "SELECT k1, k2, v FROM d",
                "assertions": [
                    { "id": "a_u", "label": "Unique composite key", "severity": "error", "rule": { "type": "unique_keys", "columns": ["k1", "k2"] } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));
    let sep_snap = compile_and_run_view(
        "view://shared/ops/sep_v",
        "Sep",
        "",
        1,
        "r1",
        &sep_spec,
        &[src_sep],
        None,
    )
    .await
    .unwrap();
    assert!(sep_snap.passed);
}
