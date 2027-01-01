use chrono::{Duration as ChronoDuration, Utc};
use datafusion::prelude::SessionContext;
use kernel_core::view::{
    AssertionSeverity, ViewAssertionRule, ViewAssertionSpec,
};
use kernel_data::view_engine::*;
use serde_json::json;

use crate::view_fixtures::*;

#[tokio::test]
async fn assertions_invariants_and_red_flip_ban_ratchet() {
    let fresh_ts = (Utc::now() - ChronoDuration::hours(1)).to_rfc3339();
    let future_ts = (Utc::now() + ChronoDuration::hours(2)).to_rfc3339();

    let v_src = parquet_source(
        "v",
        "data://shared/ops/targets",
        "v1",
        json!([
            { "service": "SVC-A", "region": "us-east", "lower_bound": 40.0, "ts": fresh_ts },
            { "service": "SVC-B", "region": "us-east", "lower_bound": 90.0, "ts": fresh_ts },
            { "service": "SVC-D", "region": "eu-west", "lower_bound": 75.0, "ts": fresh_ts },
            { "service": null, "region": "us-east", "lower_bound": 25.0, "ts": fresh_ts }
        ]),
    )
    .await;
    let q_src = parquet_source(
        "q",
        "data://shared/ops/samples",
        "v1",
        json!([
            { "service": "SVC-A", "p99_ms": 38.0 },
            { "service": "SVC-B", "p99_ms": 96.0 }
        ]),
    )
    .await;

    // 1. INNER JOIN drops SVC-D -> base_coverage fails! Also test duplicate/null row_key & warn failure
    let drop_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/ops/targets", "q": "data://shared/ops/samples" },
        "queries": {
            "main": {
                "sql": "SELECT CASE WHEN v.service = 'SVC-A' THEN NULL ELSE 'SVC-B' END AS service, q.p99_ms, v.ts FROM v INNER JOIN q ON v.service = q.service UNION ALL SELECT 'SVC-B' AS service, 96.0 AS p99_ms, '' AS ts",
                "base_coverage": { "input": "v" },
                "assertions": [
                    { "id": "min1", "severity": "error", "rule": { "type": "min_rows", "value": 1 } },
                    { "id": "null_chk", "severity": "warn", "rule": { "type": "max_null_ratio", "column": "service", "max_ratio": 0.0 } },
                    { "id": "uniq_chk", "severity": "warn", "rule": { "type": "unique_keys", "columns": ["service"] } },
                    { "id": "s_eq", "rule": { "type": "sql_scalar_assert", "sql": "SELECT 0 FROM __result", "op": "==", "value": 0.0 } },
                    { "id": "s_ne", "rule": { "type": "sql_scalar_assert", "sql": "SELECT 1 FROM __result", "op": "!=", "value": 0.0 } },
                    { "id": "s_gt", "rule": { "type": "sql_scalar_assert", "sql": "SELECT 2 FROM __result", "op": ">", "value": 1.0 } },
                    { "id": "s_ge", "rule": { "type": "sql_scalar_assert", "sql": "SELECT 2 FROM __result", "op": ">=", "value": 2.0 } },
                    { "id": "s_lt", "rule": { "type": "sql_scalar_assert", "sql": "SELECT 1 FROM __result", "op": "<", "value": 2.0 } },
                    { "id": "s_le", "rule": { "type": "sql_scalar_assert", "sql": "SELECT 2 FROM __result", "op": "<=", "value": 2.0 } },
                    { "id": "s_null", "severity": "warn", "rule": { "type": "sql_scalar_assert", "sql": "SELECT NULL", "op": "=", "value": 0.0 } },
                    { "id": "fresh", "rule": { "type": "freshness_max_hours", "column": "ts", "max_hours": 24.0 } }
                ]
            }
        },
        "blocks": [
            { "id": "t", "type": "data_table", "query": "main", "row_key": "service", "columns": [{ "key": "service", "label": "Service" }] }
        ]
    }));
    let drop_run = compile_and_run_view(
        "view://shared/ops/d",
        "D",
        "",
        1,
        "r1",
        &drop_spec,
        &[v_src.clone(), q_src.clone()],
        None,
    )
    .await
    .unwrap();
    assert!(!drop_run.passed);
    assert!(drop_run.error_failures >= 2); // auto_row_key_t + auto_base_coverage_v
    assert!(drop_run.warn_failures >= 3);

    // 2. Filtered base_coverage (`where_eq: {"region": "us-east"}`) with LEFT JOIN -> passes!
    let us_spec = parse_spec(json!({
        "schema_v": 1,
        "title": "US-East Monitor",
        "description": "US-East coverage",
        "inputs": { "v": "data://shared/ops/targets", "q": "data://shared/ops/samples" },
        "queries": {
            "main": {
                "sql": "SELECT v.service, q.p99_ms, v.ts FROM v LEFT JOIN q ON v.service = q.service WHERE v.region = 'us-east' AND v.service IS NOT NULL",
                "base_coverage": { "input": "v", "where_eq": { "region": "us-east" } },
                "assertions": [
                    { "id": "in_min", "severity": "error", "target": "v", "rule": { "type": "min_rows", "value": 3 } },
                    { "id": "min2", "severity": "error", "rule": { "type": "min_rows", "value": 2 } },
                    { "id": "no_null_latency", "severity": "error", "rule": { "type": "max_null_ratio", "column": "p99_ms", "max_ratio": 0.0 } },
                    { "id": "uniq_t", "severity": "error", "rule": { "type": "unique_keys", "columns": ["service"] } },
                    { "id": "fresh_t", "severity": "error", "rule": { "type": "freshness_max_hours", "column": "ts", "max_hours": 24.0 } },
                    { "id": "warn_only", "severity": "warn", "rule": { "type": "min_rows", "value": 1 } }
                ]
            }
        },
        "blocks": [
            { "id": "t", "type": "data_table", "query": "main", "row_key": "service", "columns": [{ "key": "service", "label": "T" }] }
        ]
    }));
    let us_run = compile_and_run_view(
        "view://shared/ops/us_east",
        "Fallback",
        "",
        1,
        "r1",
        &us_spec,
        &[v_src.clone(), q_src.clone()],
        None,
    )
    .await
    .unwrap();
    assert!(us_run.passed);

    // 3. Red-Flip Ban: suppose new SQL includes eu-west (where p99_ms is NULL), and agent tries to:
    //    (a) drop base_coverage, (b) relax `no_null_latency` from 0.0 -> 0.5, (c) delete query `main`!
    let cheat_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/ops/targets", "q": "data://shared/ops/samples" },
        "queries": {
            "main": {
                "sql": "SELECT v.service, q.p99_ms, v.ts FROM v LEFT JOIN q ON v.service = q.service",
                "assertions": [
                    { "id": "min2", "severity": "error", "rule": { "type": "min_rows", "value": 3 } },
                    { "id": "no_null_latency", "severity": "warn", "rule": { "type": "max_null_ratio", "column": "p99_ms", "max_ratio": 0.5 } },
                    { "id": "uniq_t", "severity": "error", "rule": { "type": "unique_keys", "columns": ["service"] } },
                    { "id": "fresh_t", "severity": "error", "rule": { "type": "freshness_max_hours", "column": "ts", "max_hours": 12.0 } }
                ]
            }
        },
        "blocks": [
            { "id": "t", "type": "data_table", "query": "main", "row_key": "service", "columns": [{ "key": "service", "label": "T" }] }
        ]
    }));
    let cheat_err = compile_and_run_view(
        "view://shared/ops/us_east",
        "US-East",
        "",
        2,
        "r2",
        &cheat_spec,
        &[v_src.clone(), q_src.clone()],
        Some(&us_spec),
    )
    .await
    .unwrap_err();
    assert!(cheat_err.diagnostics.iter().any(|d| d.code == "ASSERTION_RATCHET_BLOCKED" && d.path.contains("base_coverage")));
    assert!(cheat_err.diagnostics.iter().any(|d| d.code == "ASSERTION_RATCHET_BLOCKED" && d.message.contains("no_null_latency")));

    // Deleting a query with error assertions is also blocked
    let rename_query_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/ops/targets" },
        "queries": { "other_name": { "sql": "SELECT service FROM v" } },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "other_name" }]
    }));
    let rq_err = compile_and_run_view(
        "view://shared/ops/us_east",
        "US-East",
        "",
        2,
        "r2",
        &rename_query_spec,
        &[v_src.clone()],
        Some(&us_spec),
    )
    .await
    .unwrap_err();
    assert_eq!(rq_err.diagnostics[0].code, "ASSERTION_RATCHET_BLOCKED");

    // Legitimate non-weakening transition (`service` -> `svc` while preserving passing `p99_ms` + `ms`,
    // and replacing passing `min2` with passing `sql_scalar_assert`) succeeds!
    // (Dropping/renaming a failing `__result` column directly is explicitly blocked by S3_06;
    // upstream input-table schema renames are verified separately on `target != "__result"`.)
    let rebind_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/ops/targets", "q": "data://shared/ops/samples" },
        "queries": {
            "main": {
                "sql": "SELECT v.service, v.service AS svc, q.p99_ms, q.p99_ms AS ms, v.ts FROM v LEFT JOIN q ON v.service = q.service WHERE v.region = 'us-east' AND v.service IS NOT NULL",
                "base_coverage": { "input": "v", "where_eq": { "region": "us-east" } },
                "assertions": [
                    { "id": "in_min", "severity": "error", "target": "v", "rule": { "type": "min_rows", "value": 3 } },
                    { "id": "min2", "label": "At least two rows", "description": "Ensure main query returns at least 2 valid rows", "severity": "error", "rule": { "type": "sql_scalar_assert", "sql": "SELECT COUNT(*) FROM __result", "op": ">=", "value": 2.0 } },
                    { "id": "no_null_latency", "severity": "error", "rule": { "type": "max_null_ratio", "column": "ms", "max_ratio": 0.0 } },
                    { "id": "uniq_t", "severity": "error", "rule": { "type": "unique_keys", "columns": ["svc"] } },
                    { "id": "fresh_t", "severity": "error", "rule": { "type": "freshness_max_hours", "column": "ts", "max_hours": 12.0 } }
                ]
            }
        },
        "blocks": [
            { "id": "t", "type": "data_table", "query": "main", "row_key": "service", "columns": [{ "key": "service", "label": "T" }] }
        ]
    }));
    assert!(compile_and_run_view(
        "view://shared/ops/us_east",
        "US-East",
        "",
        2,
        "r2",
        &rebind_spec,
        &[v_src.clone(), q_src],
        Some(&us_spec),
    )
    .await
    .is_ok());

    // 4. Invalid base_coverage & assertion column errors + naive/future/missing timestamps + unknown scalar op
    let bad_bc1 = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/ops/targets" },
        "queries": {
            "main": {
                "sql": "SELECT service AS rk FROM v",
                "base_coverage": { "input": "v" }
            }
        },
        "blocks": [{ "id": "t", "type": "data_table", "query": "main", "row_key": "rk", "columns": [{ "key": "rk", "label": "RK" }] }]
    }));
    assert_eq!(
        compile_and_run_view("view://shared/ops/bc1", "B", "", 1, "r", &bad_bc1, &[v_src.clone()], None)
            .await
            .unwrap_err()
            .diagnostics[0]
            .code,
        "BASE_COVERAGE_INVALID"
    );

    let bad_bc2 = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/ops/targets" },
        "queries": {
            "main": {
                "sql": "SELECT service FROM v",
                "base_coverage": { "input": "v", "where_eq": { "no_such_col": 1 } },
                "assertions": [
                    { "id": "a1", "rule": { "type": "max_null_ratio", "column": "missing_c", "max_ratio": 0.0 } },
                    { "id": "a2", "rule": { "type": "unique_keys", "columns": ["missing_u"] } },
                    { "id": "a3", "rule": { "type": "freshness_max_hours", "column": "missing_ts", "max_hours": 24.0 } }
                ]
            }
        },
        "blocks": [{ "id": "t", "type": "data_table", "query": "main", "row_key": "service", "columns": [{ "key": "service", "label": "T" }] }]
    }));
    let err_bc2 = compile_and_run_view("view://shared/ops/bc2", "B", "", 1, "r", &bad_bc2, &[v_src], None)
        .await
        .unwrap_err();
    assert_eq!(err_bc2.error_count, 4);

    // Naive timestamp error, future timestamp failure, all-empty timestamp failure, empty max_null_ratio/unique_keys/freshness, boolean scalar, older 2nd row
    let older_fut_ts = (Utc::now() + ChronoDuration::hours(1)).to_rfc3339();
    let ts_src = parquet_source(
        "v",
        "data://shared/ops/ts",
        "v1",
        json!([
            { "k": "1", "naive_ts": "2026-01-23 15:00:00", "fut_ts": future_ts, "blank_ts": "   ", "num_str": "3.5" },
            { "k": "2", "naive_ts": "2026-01-23 15:00:00", "fut_ts": older_fut_ts, "blank_ts": null, "num_str": "3.5" }
        ]),
    )
    .await;
    let naive_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/ops/ts" },
        "queries": {
            "main": {
                "sql": "SELECT k, naive_ts FROM v",
                "assertions": [{ "id": "f", "rule": { "type": "freshness_max_hours", "column": "naive_ts", "max_hours": 24.0 } }]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));
    assert_eq!(
        compile_and_run_view("view://shared/ops/nv", "NV", "", 1, "r", &naive_spec, &[ts_src.clone()], None)
            .await
            .unwrap_err()
            .diagnostics[0]
            .code,
        "ASSERTION_INVALID"
    );

    let fut_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/ops/ts" },
        "queries": {
            "main": {
                "sql": "SELECT k, fut_ts, blank_ts, num_str FROM v ORDER BY k ASC",
                "assertions": [
                    { "id": "fut", "severity": "warn", "rule": { "type": "freshness_max_hours", "column": "fut_ts", "max_hours": 24.0 } },
                    { "id": "blk", "severity": "warn", "rule": { "type": "freshness_max_hours", "column": "blank_ts", "max_hours": 24.0 } },
                    { "id": "bool_sc", "severity": "warn", "rule": { "type": "sql_scalar_assert", "sql": "SELECT TRUE", "op": "==", "value": 1.0 } },
                    { "id": "s_str", "rule": { "type": "sql_scalar_assert", "sql": "SELECT num_str FROM __result ORDER BY k ASC LIMIT 1", "op": "==", "value": 3.5 } }
                ]
            },
            "empty_q": {
                "sql": "SELECT k FROM v WHERE 1 = 0",
                "assertions": [
                    { "id": "emp_null", "rule": { "type": "max_null_ratio", "column": "k", "max_ratio": 0.0 } },
                    { "id": "emp_uniq", "rule": { "type": "unique_keys", "columns": ["k"] } },
                    { "id": "emp_fresh", "severity": "warn", "rule": { "type": "freshness_max_hours", "column": "k", "max_hours": 24.0 } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));
    let fut_run = compile_and_run_view("view://shared/ops/ft", "FT", "", 1, "r", &fut_spec, &[ts_src], None)
        .await
        .unwrap();
    assert!(fut_run.passed);
    assert_eq!(fut_run.warn_failures, 4);

    // Direct compare_op fallback via eval_single_assertion
    let ctx = SessionContext::new();
    let unk_op = eval_single_assertion(
        &ctx,
        &ViewAssertionSpec {
            id: "u".into(),
            label: Some("Custom assertion note".into()),
            description: Some("Observed value should match expected".into()),
            severity: AssertionSeverity::Warn,
            target: "__result".into(),
            rule: ViewAssertionRule::SqlScalarAssert {
                sql: "SELECT 1".into(),
                op: "??".into(),
                value: json!(1),
            },
        },
        &[],
    )
    .await
    .unwrap();
    assert!(!unk_op.passed);
    assert_eq!(unk_op.label.as_deref(), Some("Custom assertion note"));
    assert_eq!(unk_op.description.as_deref(), Some("Observed value should match expected"));
    assert_eq!(unk_op.detail, "observed 1 (expected ?? 1)");
}

#[tokio::test]
async fn p2_05_exact_int64_and_decimal128_scalar_assertions_preserve_precision_without_f64_loss() {
    use datafusion::arrow::array::{Decimal128Array, Int64Array, RecordBatch};
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    use datafusion::parquet::arrow::ArrowWriter;
    use kernel_data::assertions::run_assertion_suite;
    use kernel_data::{AnalyticalFormat, AnalyticalTableSource};
    use std::sync::Arc;

    let schema = Arc::new(Schema::new(vec![
        Field::new("big_id", DataType::Int64, false),
        Field::new("amount", DataType::Decimal128(22, 2), false),
    ]));
    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![
            Arc::new(Int64Array::from(vec![9_007_199_254_740_993i64])),
            Arc::new(
                Decimal128Array::from(vec![1_234_567_890_123_456_789_001i128])
                    .with_precision_and_scale(22, 2)
                    .unwrap(),
            ),
        ],
    )
    .unwrap();
    let mut buf = Vec::new();
    {
        let mut w = ArrowWriter::try_new(&mut buf, schema, None).unwrap();
        w.write(&batch).unwrap();
        w.close().unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("precision.parquet");
    std::fs::write(&path, &buf).unwrap();
    let view_src = ViewInputSource {
        alias: "precision_tbl".into(),
        asset_uri: "data://shared/ops/precision_tbl".into(),
        version: "v1".into(),
        blake3_hash: "hash_prec_1".into(),
        data: ViewSourceData::ParquetBytes(buf),
    };
    let src = AnalyticalTableSource {
        table_name: "precision_tbl".into(),
        asset_id: Some("ast_prec".into()),
        asset_uri: Some("data://shared/ops/precision_tbl".into()),
        title: "precision_tbl".into(),
        format: AnalyticalFormat::Parquet,
        location: path.to_string_lossy().to_string(),
        source_kind: "managed_version".into(),
        publication_id: Some("pub_prec_1".into()),
        content_hash: Some("hash_prec_1".into()),
        narrowed_subpath: false,
    };

    // 1. Standalone AssertionRule::SqlScalarAssert MUST distinguish 2^53+1 from 2^53 and exact Decimal128
    let suite = run_assertion_suite(
        &[src.clone()],
        "precision_tbl",
        &json!([
            { "type": "sql_scalar_assert", "sql": "SELECT big_id FROM precision_tbl", "op": "=", "value": 9_007_199_254_740_992i64 },
            { "type": "sql_scalar_assert", "sql": "SELECT big_id FROM precision_tbl", "op": ">", "value": 9_007_199_254_740_992i64 },
            { "type": "sql_scalar_assert", "sql": "SELECT amount FROM precision_tbl", "op": "=", "value": "12345678901234567890.02" },
            { "type": "sql_scalar_assert", "sql": "SELECT amount FROM precision_tbl", "op": "=", "value": "12345678901234567890.01" }
        ]),
        5000,
    )
    .await
    .unwrap();
    assert!(!suite.checks[0].passed, "2^53+1 must NOT equal 2^53");
    assert_eq!(suite.checks[0].observed, json!(9_007_199_254_740_993i64));
    assert!(suite.checks[1].passed, "2^53+1 must be > 2^53");
    assert!(!suite.checks[2].passed, "Decimal128 .01 must NOT equal .02");
    assert!(suite.checks[3].passed, "Decimal128 .01 must equal .01");
    assert_eq!(suite.checks[3].observed, json!("12345678901234567890.01"));

    // 2. ViewAssertionRule::SqlScalarAssert via compile_and_run_view enforces the same lossless precision
    let view_spec = parse_spec(json!({
        "schema_v": 1,
        "mount": "nav",
        "title": "Exact Precision View",
        "inputs": { "precision_tbl": "data://shared/ops/precision_tbl" },
        "queries": {
            "main": {
                "sql": "SELECT big_id, amount FROM precision_tbl",
                "assertions": [
                    { "id": "eq_off_by_one", "severity": "error", "rule": { "type": "sql_scalar_assert", "sql": "SELECT big_id FROM precision_tbl", "op": "=", "value": 9_007_199_254_740_992i64 } },
                    { "id": "gt_exact", "severity": "error", "rule": { "type": "sql_scalar_assert", "sql": "SELECT big_id FROM precision_tbl", "op": ">", "value": 9_007_199_254_740_992i64 } },
                    { "id": "dec_exact", "severity": "error", "rule": { "type": "sql_scalar_assert", "sql": "SELECT amount FROM precision_tbl", "op": "=", "value": "12345678901234567890.01" } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));
    let run = compile_and_run_view(
        "view://shared/ops/prec",
        "Exact Precision View",
        "",
        1,
        "r1",
        &view_spec,
        &[view_src],
        None,
    )
    .await
    .unwrap();
    assert!(!run.passed);
    assert_eq!(run.error_failures, 1);
    let checks = &run.queries["main"].assertions;
    assert!(!checks[0].passed);
    assert_eq!(checks[0].observed, json!(9_007_199_254_740_993i64));
    assert!(checks[1].passed);
    assert!(checks[2].passed);
    assert_eq!(checks[2].observed, json!("12345678901234567890.01"));
}

#[tokio::test]
async fn composable_multi_query_chart_executes_and_validates_cleanly() {
    let series_src = parquet_source(
        "series",
        "data://shared/ops/samples_ohlc",
        "v1",
        json!([
            { "grp": "svc_a", "grp_lbl": "Service A", "sub": "p99 42ms", "dt": "01-15", "o": 30.0, "h": 45.0, "l": 25.0, "c": 42.0, "ref_v": 38.0, "qps": 120.0, "qps_med": 100.0, "tone": "rose", "note": "" },
            { "grp": "svc_a", "grp_lbl": "Service A", "sub": "p99 42ms", "dt": "01-16", "o": 42.0, "h": 44.0, "l": 28.0, "c": 31.0, "ref_v": 36.0, "qps": 90.0, "qps_med": 105.0, "tone": "emerald", "note": "Recovered" },
            { "grp": "svc_b", "grp_lbl": "Service B", "sub": "p99 88ms", "dt": "01-16", "o": 80.0, "h": 92.0, "l": 75.0, "c": 88.0, "ref_v": 85.0, "qps": 45.0, "qps_med": 50.0, "tone": "amber", "note": "" }
        ]),
    )
    .await;
    let lvls_src = parquet_source(
        "lvls",
        "data://shared/ops/lvls",
        "v1",
        json!([
            { "grp": "svc_a", "val": 40.0, "lbl": "SLO 40ms", "tone": "amber", "st": "dashed" },
            { "grp": "svc_b", "val": 90.0, "lbl": "SLO 90ms", "tone": "rose", "st": "solid" }
        ]),
    )
    .await;
    let regs_src = parquet_source(
        "regs",
        "data://shared/ops/regs",
        "v1",
        json!([
            { "grp": "svc_a", "x0": "01-15", "x1": "01-16", "y0": 25.0, "y1": 45.0, "lbl": "Window", "tone": "indigo" }
        ]),
    )
    .await;
    let dist_src = parquet_source(
        "dist",
        "data://shared/ops/dist",
        "v1",
        json!([
            { "grp": "svc_a", "lo": 25.0, "hi": 35.0, "pct": 35.0, "tone": "emerald", "cap": "Mode 35-45ms" },
            { "grp": "svc_a", "lo": 35.0, "hi": 45.0, "pct": 65.0, "tone": "amber", "cap": "" }
        ]),
    )
    .await;

    let spec = parse_spec(json!({
        "schema_v": 1,
        "title": "Composable Telemetry Board",
        "mount": "nav",
        "inputs": {
            "series": "data://shared/ops/samples_ohlc",
            "lvls": "data://shared/ops/lvls",
            "regs": "data://shared/ops/regs",
            "dist": "data://shared/ops/dist"
        },
        "queries": {
            "series_q": { "sql": "SELECT grp, grp_lbl, sub, dt, o, h, l, c, ref_v, qps, qps_med, tone, note FROM series ORDER BY dt ASC" },
            "lvls_q": { "sql": "SELECT grp, val, lbl, tone, st FROM lvls" },
            "regs_q": { "sql": "SELECT grp, x0, x1, y0, y1, lbl, tone FROM regs" },
            "dist_q": { "sql": "SELECT grp, lo, hi, pct, tone, cap FROM dist ORDER BY lo ASC" }
        },
        "blocks": [
            {
                "id": "main_composed",
                "type": "chart",
                "query": "series_q",
                "title": "Latency + Distribution",
                "span": 2,
                "x_field": "dt",
                "group_by": "grp",
                "group_label_column": "grp_lbl",
                "subtitle_column": "sub",
                "layers": [
                    { "kind": "ohlc", "open_field": "o", "high_field": "h", "low_field": "l", "close_field": "c", "up_tone": "indigo", "down_tone": "amber", "tone_column": "tone", "callout_column": "note" },
                    { "kind": "line", "label": "Ref", "y_field": "ref_v", "tone": "indigo", "style": "solid" }
                ],
                "ref_lines_query": { "query": "lvls_q", "value_field": "val", "label_field": "lbl", "tone_field": "tone", "style_field": "st" },
                "regions_query": { "query": "regs_q", "x_start_field": "x0", "x_end_field": "x1", "y_min_field": "y0", "y_max_field": "y1", "label_field": "lbl", "tone_field": "tone" },
                "sub_pane": {
                    "title": "QPS vs Median",
                    "layers": [
                        { "kind": "bar", "y_field": "qps", "tone_column": "tone" },
                        { "kind": "line", "y_field": "qps_med", "tone": "amber", "style": "dashed" }
                    ]
                },
                "marginal_y": {
                    "query": "dist_q",
                    "title": "Latency Density",
                    "y_low_field": "lo",
                    "y_high_field": "hi",
                    "value_field": "pct",
                    "tone_field": "tone",
                    "caption_field": "cap"
                }
            },
            {
                "id": "half_hbar",
                "type": "chart",
                "query": "series_q",
                "title": "QPS Breakdown",
                "span": 1,
                "chart_type": "hbar",
                "x_field": "grp",
                "y_field": "qps",
                "color_by_sign": true
            },
            {
                "id": "minimal_subqueries",
                "type": "chart",
                "query": "series_q",
                "x_field": "dt",
                "layers": [{ "kind": "line", "y_field": "c" }],
                "ref_lines_query": { "query": "lvls_q", "value_field": "val" },
                "regions_query": { "query": "regs_q", "y_min_field": "y0", "y_max_field": "y1" },
                "marginal_y": { "query": "dist_q", "y_low_field": "lo", "y_high_field": "hi", "value_field": "pct" }
            }
        ]
    }));

    let snap = compile_and_run_view(
        "view://shared/ops/composable",
        "Composable",
        "",
        1,
        "rev_c",
        &spec,
        &[series_src, lvls_src, regs_src, dist_src],
        None,
    )
    .await
    .expect("composable multi-query view must pass");
    assert!(snap.passed);
    assert_eq!(snap.queries.len(), 4);
    assert_eq!(snap.queries["dist_q"].row_count, 2);
}
