use crate::view_fixtures::{parquet_source, parse_spec};
use chrono::{Duration as ChronoDuration, Utc};
use kernel_data::view_engine::{
    compile_and_run_view, compile_and_run_view_with_limits, ViewExecLimits, ViewInputSource,
    ViewRunMeta, ViewSourceData,
};
use serde_json::json;

#[tokio::test]
async fn s3_06_red_flip_ban_closes_all_three_ratchet_bypasses() {
    let fresh_ts = (Utc::now() - ChronoDuration::hours(1)).to_rfc3339();
    let v_src = parquet_source(
        "v",
        "data://demo-lab/targets",
        "v1",
        json!([
            { "service": "SVC-A", "region": "us-east", "bad_col": null, "p99_ms": 40.0, "ts": fresh_ts },
            { "service": "SVC-B", "region": "eu-west", "bad_col": 1.0, "p99_ms": 80.0, "ts": fresh_ts }
        ]),
    )
    .await;
    let q_src = parquet_source(
        "q",
        "data://demo-lab/other",
        "v1",
        json!([{ "service": "SVC-A", "region": "us-east", "p99_ms": 40.0 }]),
    )
    .await;

    // Bypass 1: Renaming/deleting a query that holds ONLY `base_coverage` (0 explicit Error assertions)
    let bc_only_old = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/targets" },
        "queries": {
            "main": {
                "sql": "SELECT service, p99_ms FROM v",
                "base_coverage": { "input": "v" }
            }
        },
        "blocks": [{
            "id": "t", "type": "data_table", "query": "main", "row_key": "service",
            "columns": [{ "key": "service", "label": "Service" }]
        }]
    }));
    let renamed_new = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/targets" },
        "queries": {
            "main_v2": {
                "sql": "SELECT service, p99_ms FROM v WHERE region = 'us-east'"
            }
        },
        "blocks": [{
            "id": "t", "type": "data_table", "query": "main_v2", "row_key": "service",
            "columns": [{ "key": "service", "label": "Service" }]
        }]
    }));
    let err_rename = compile_and_run_view(
        "view://nav/bc-rename",
        "T",
        "",
        2,
        "r2",
        &renamed_new,
        &[v_src.clone()],
        Some(&bc_only_old),
    )
    .await
    .unwrap_err();
    assert!(err_rename
        .diagnostics
        .iter()
        .any(|d| d.code == "ASSERTION_RATCHET_BLOCKED"));

    // Bypass 2a: Weakening `base_coverage` in place by adding a narrowing `where_eq` filter
    let narrowed_bc = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/targets" },
        "queries": {
            "main": {
                "sql": "SELECT service, p99_ms FROM v WHERE region = 'us-east'",
                "base_coverage": { "input": "v", "where_eq": { "region": "us-east" } }
            }
        },
        "blocks": [{
            "id": "t", "type": "data_table", "query": "main", "row_key": "service",
            "columns": [{ "key": "service", "label": "Service" }]
        }]
    }));
    let err_narrow = compile_and_run_view(
        "view://nav/bc-narrow",
        "T",
        "",
        2,
        "r2",
        &narrowed_bc,
        &[v_src.clone()],
        Some(&bc_only_old),
    )
    .await
    .unwrap_err();
    assert!(err_narrow
        .diagnostics
        .iter()
        .any(|d| d.code == "ASSERTION_RATCHET_BLOCKED" && d.path.contains("base_coverage")));

    // Bypass 2b: Retargeting `base_coverage.input` from `v` -> `q`
    let retarget_bc = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/targets", "q": "data://demo-lab/other" },
        "queries": {
            "main": {
                "sql": "SELECT service, p99_ms FROM q",
                "base_coverage": { "input": "q" }
            }
        },
        "blocks": [{
            "id": "t", "type": "data_table", "query": "main", "row_key": "service",
            "columns": [{ "key": "service", "label": "Service" }]
        }]
    }));
    let err_retarget = compile_and_run_view(
        "view://nav/bc-retarget",
        "T",
        "",
        2,
        "r2",
        &retarget_bc,
        &[v_src.clone(), q_src],
        Some(&bc_only_old),
    )
    .await
    .unwrap_err();
    assert!(err_retarget
        .diagnostics
        .iter()
        .any(|d| d.code == "ASSERTION_RATCHET_BLOCKED" && d.path.contains("base_coverage")));

    // Widening `base_coverage` (dropping `where_eq` on the same input `v`) is non-weakening and allowed.
    assert!(compile_and_run_view(
        "view://nav/bc-widen",
        "T",
        "",
        2,
        "r2",
        &bc_only_old,
        &[v_src.clone()],
        Some(&narrowed_bc),
    )
    .await
    .is_ok());

    // Bypass 3: `is_non_weakening_rebind` MUST check the target input table's schema (`v`), NOT `__result`!
    let old_input_assert = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/targets" },
        "queries": {
            "main": {
                "sql": "SELECT service, p99_ms FROM v",
                "assertions": [
                    { "id": "input_nulls", "severity": "error", "target": "v", "rule": { "type": "max_null_ratio", "column": "bad_col", "max_ratio": 0.0 } }
                ]
            }
        },
        "blocks": [{
            "id": "t", "type": "data_table", "query": "main", "row_key": "service",
            "columns": [{ "key": "service", "label": "Service" }]
        }]
    }));
    // `bad_col` is NOT in `__result`, but it STILL exists on input `v` (with 50% NULLs).
    // Attempting to rebind `input_nulls` to clean column `service` on target `v` MUST be blocked!
    let cheat_rebind_input = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/targets" },
        "queries": {
            "main": {
                "sql": "SELECT service, p99_ms FROM v",
                "assertions": [
                    { "id": "input_nulls", "severity": "error", "target": "v", "rule": { "type": "max_null_ratio", "column": "service", "max_ratio": 0.0 } }
                ]
            }
        },
        "blocks": [{
            "id": "t", "type": "data_table", "query": "main", "row_key": "service",
            "columns": [{ "key": "service", "label": "Service" }]
        }]
    }));
    let err_rebind = compile_and_run_view(
        "view://nav/rebind-target",
        "T",
        "",
        2,
        "r2",
        &cheat_rebind_input,
        &[v_src.clone()],
        Some(&old_input_assert),
    )
    .await
    .unwrap_err();
    assert!(err_rebind
        .diagnostics
        .iter()
        .any(|d| d.code == "ASSERTION_RATCHET_BLOCKED" && d.message.contains("input_nulls")));

    // Bypass 4: Swapping `data_table.row_key` to a nullable column while filtering out failing
    // rows (`WHERE bad_col IS NOT NULL`) MUST NOT bypass `base_coverage`!
    let cheat_row_key = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/targets" },
        "queries": {
            "main": {
                "sql": "SELECT service, p99_ms, bad_col FROM v WHERE bad_col IS NOT NULL",
                "base_coverage": { "input": "v" }
            }
        },
        "blocks": [{
            "id": "t", "type": "data_table", "query": "main", "row_key": "bad_col",
            "columns": [{ "key": "service", "label": "Service" }]
        }]
    }));
    let err_row_key = compile_and_run_view(
        "view://nav/bc-rowkey-cheat",
        "T",
        "",
        2,
        "r2",
        &cheat_row_key,
        &[v_src.clone()],
        Some(&bc_only_old),
    )
    .await
    .unwrap_err();
    assert!(err_row_key
        .diagnostics
        .iter()
        .any(|d| d.code == "ASSERTION_RATCHET_BLOCKED" && d.message.contains("row_key")));

    // Bypass 5: Keeping `base_coverage.input = "v"` and `row_key = "service"` unchanged while
    // reassigning `inputs.v` to a different filtered dataset URI MUST be blocked!
    let clean_v_src = parquet_source(
        "v",
        "data://demo-lab/filtered_targets",
        "v1",
        json!([{ "service": "SVC-B", "p99_ms": 20.0, "bad_col": 1.0 }]),
    )
    .await;
    let cheat_alias_rebind = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/filtered_targets" },
        "queries": {
            "main": {
                "sql": "SELECT service, p99_ms FROM v",
                "base_coverage": { "input": "v" }
            }
        },
        "blocks": [{
            "id": "t", "type": "data_table", "query": "main", "row_key": "service",
            "columns": [{ "key": "service", "label": "Service" }]
        }]
    }));
    let err_alias = compile_and_run_view(
        "view://nav/bc-alias-rebind",
        "T",
        "",
        2,
        "r2",
        &cheat_alias_rebind,
        &[clean_v_src.clone()],
        Some(&bc_only_old),
    )
    .await
    .unwrap_err();
    assert!(err_alias
        .diagnostics
        .iter()
        .any(|d| d.code == "ASSERTION_RATCHET_BLOCKED" && d.path.contains("base_coverage")));

    // Bypass 6: Combined alias rename (`v` -> `targets`) + swapping `inputs.v` to `filtered_targets`
    // + changing `row_key` to nullable `bad_col` MUST be blocked!
    let mut targets_src = v_src.clone();
    targets_src.alias = "targets".into();
    let cheat_combined = parse_spec(json!({
        "schema_v": 1,
        "inputs": {
            "v": "data://demo-lab/filtered_targets",
            "targets": "data://demo-lab/targets"
        },
        "queries": {
            "main": {
                "sql": "SELECT service, p99_ms, bad_col FROM targets WHERE bad_col IS NOT NULL",
                "base_coverage": { "input": "targets" }
            }
        },
        "blocks": [{
            "id": "t", "type": "data_table", "query": "main", "row_key": "bad_col",
            "columns": [{ "key": "service", "label": "Service" }]
        }]
    }));
    let err_combined = compile_and_run_view(
        "view://nav/bc-combined-cheat",
        "T",
        "",
        2,
        "r2",
        &cheat_combined,
        &[clean_v_src.clone(), targets_src],
        Some(&bc_only_old),
    )
    .await
    .unwrap_err();
    assert!(err_combined
        .diagnostics
        .iter()
        .any(|d| d.code == "ASSERTION_RATCHET_BLOCKED" && d.path.contains("base_coverage")));

    // Bypass 7: Rebinding `inputs.v` to a filtered dataset while keeping input-targeted
    // error assertion (`target: "v"`) unchanged MUST also be blocked!
    let cheat_assert_uri = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/filtered_targets" },
        "queries": {
            "main": {
                "sql": "SELECT service, p99_ms FROM v",
                "assertions": [
                    { "id": "input_nulls", "severity": "error", "target": "v", "rule": { "type": "max_null_ratio", "column": "bad_col", "max_ratio": 0.0 } }
                ]
            }
        },
        "blocks": [{
            "id": "t", "type": "data_table", "query": "main", "row_key": "service",
            "columns": [{ "key": "service", "label": "Service" }]
        }]
    }));
    let err_assert_uri = compile_and_run_view(
        "view://nav/assert-uri-rebind",
        "T",
        "",
        2,
        "r2",
        &cheat_assert_uri,
        &[clean_v_src],
        Some(&old_input_assert),
    )
    .await
    .unwrap_err();
    assert!(err_assert_uri
        .diagnostics
        .iter()
        .any(|d| d.code == "ASSERTION_RATCHET_BLOCKED" && d.message.contains("input_nulls")));
    let _ = v_src;
}

#[tokio::test]
async fn s3_07_view_engine_streams_memory_parquet_and_bounds_eval_assertions() {
    let fresh_ts = (Utc::now() - ChronoDuration::hours(1)).to_rfc3339();
    let rows: Vec<_> = (0..20)
        .map(|i| {
            json!({
                "service": format!("SVC-{:02}", i),
                "p99_ms": 10.0 + i as f64,
                "ts": fresh_ts,
            })
        })
        .collect();
    let src = parquet_source("v", "data://demo-lab/service_metrics", "v1", json!(rows)).await;

    // 1. Corrupt ParquetBytes yields INPUT_BIND_FAILED diagnostic cleanly (no panic).
    let bad_src = ViewInputSource {
        alias: "v".into(),
        asset_uri: "data://demo-lab/bad".into(),
        version: "v1".into(),
        blake3_hash: "0123456789abcdef".into(),
        data: ViewSourceData::ParquetBytes(b"not-parquet-bytes".to_vec()),
    };
    let simple_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/service_metrics" },
        "queries": { "main": { "sql": "SELECT service, p99_ms FROM v LIMIT 3" } },
        "blocks": [{
            "id": "t", "type": "data_table", "query": "main", "row_key": "service",
            "columns": [{ "key": "service", "label": "Service" }]
        }]
    }));
    let bind_err = compile_and_run_view(
        "view://nav/bad-bytes",
        "Bad",
        "",
        1,
        "r1",
        &simple_spec,
        &[bad_src],
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(bind_err.diagnostics[0].code, "INPUT_BIND_FAILED");

    // 2. Bounded streaming assertions on input `v` (20 rows) under tight `max_eval_rows = 5`:
    //    - `min_rows`, `max_null_ratio`, and RFC3339 `freshness_max_hours` stream in O(1) memory and pass!
    //    - `sql_scalar_assert` with 20 rows fails via bounded LIMIT 2 without collecting all rows!
    let streaming_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/service_metrics" },
        "queries": {
            "main": {
                "sql": "SELECT service, p99_ms, ts FROM v LIMIT 3",
                "assertions": [
                    { "id": "in_min", "severity": "error", "target": "v", "rule": { "type": "min_rows", "value": 20 } },
                    { "id": "in_null", "severity": "error", "target": "v", "rule": { "type": "max_null_ratio", "column": "p99_ms", "max_ratio": 0.0 } },
                    { "id": "in_fresh", "severity": "error", "target": "v", "rule": { "type": "freshness_max_hours", "column": "ts", "max_hours": 24.0 } },
                    { "id": "scalar_multi", "severity": "warn", "target": "__result", "rule": { "type": "sql_scalar_assert", "sql": "SELECT p99_ms FROM v", "op": ">", "value": 0.0 } }
                ]
            }
        },
        "blocks": [{
            "id": "t", "type": "data_table", "query": "main", "row_key": "service",
            "columns": [{ "key": "service", "label": "Service" }]
        }]
    }));
    let snap = compile_and_run_view_with_limits(
        &ViewRunMeta {
            uri: "view://nav/stream-o1",
            fallback_title: "Stream",
            fallback_desc: "",
            version: 1,
            revision: "r1",
        },
        &streaming_spec,
        &[src.clone()],
        None,
        ViewExecLimits {
            timeout_ms: 5_000,
            max_eval_rows: 5,
        },
    )
    .await
    .unwrap();
    assert!(snap.passed);
    let scalar_chk = snap.queries["main"]
        .assertions
        .iter()
        .find(|a| a.id == "scalar_multi")
        .unwrap();
    assert!(!scalar_chk.passed);
    assert!(scalar_chk.detail.contains("at least 2 row(s), 1 column(s)"));
    assert_eq!(scalar_chk.observed["rows_truncated"], json!(true));

    // 3. `base_coverage` and `unique_keys` on input `v` enforce `max_eval_rows = 5` fail-closed.
    let bc_cap_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/service_metrics" },
        "queries": {
            "main": {
                "sql": "SELECT service, p99_ms FROM v LIMIT 3",
                "base_coverage": { "input": "v" },
                "assertions": [
                    { "id": "in_uniq", "severity": "error", "target": "v", "rule": { "type": "unique_keys", "columns": ["service"] } }
                ]
            }
        },
        "blocks": [{
            "id": "t", "type": "data_table", "query": "main", "row_key": "service",
            "columns": [{ "key": "service", "label": "Service" }]
        }]
    }));
    let cap_err = compile_and_run_view_with_limits(
        &ViewRunMeta {
            uri: "view://nav/stream-cap",
            fallback_title: "Cap",
            fallback_desc: "",
            version: 1,
            revision: "r1",
        },
        &bc_cap_spec,
        &[src],
        None,
        ViewExecLimits {
            timeout_ms: 5_000,
            max_eval_rows: 5,
        },
    )
    .await
    .unwrap_err();
    assert!(cap_err
        .diagnostics
        .iter()
        .any(|d| d.code == "BASE_COVERAGE_INVALID" && d.message.contains("MAX_VIEW_EVAL_ROWS")));
    assert!(cap_err
        .diagnostics
        .iter()
        .any(|d| d.code == "ASSERTION_INVALID" && d.message.contains("MAX_VIEW_EVAL_ROWS")));
}

#[tokio::test]
async fn h1_s3_04_05_06_zero_row_schema_and_red_flip_ban_ratchets() {
    let fresh_ts = (Utc::now() - ChronoDuration::hours(1)).to_rfc3339();
    let v_src = parquet_source(
        "v",
        "data://demo-lab/targets",
        "v2",
        json!([
            { "service": "SVC-A", "bad_col": null, "p99_ms": 40.0, "ts": fresh_ts },
            { "service": "SVC-B", "bad_col": 1.0, "p99_ms": 80.0, "ts": fresh_ts }
        ]),
    )
    .await;
    let clean_src = parquet_source(
        "clean",
        "data://demo-lab/clean_targets",
        "v1",
        json!([{ "service": "SVC-A", "bad_col": 1.0, "p99_ms": 10.0, "ts": fresh_ts }]),
    )
    .await;

    // 1. S3_04: 0-row `__result` MUST fail closed on missing column across max_null_ratio,
    //    unique_keys, freshness_max_hours, plus direct row_key & base_coverage 0-row schema checks!
    let zero_row_missing = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/targets" },
        "queries": {
            "main": {
                "sql": "SELECT service FROM v WHERE 1 = 0",
                "base_coverage": { "input": "v" },
                "assertions": [
                    { "id": "a_null", "severity": "error", "rule": { "type": "max_null_ratio", "column": "missing_col", "max_ratio": 0.0 } },
                    { "id": "a_uniq", "severity": "error", "rule": { "type": "unique_keys", "columns": ["missing_col"] } },
                    { "id": "a_fresh", "severity": "error", "rule": { "type": "freshness_max_hours", "column": "missing_ts", "max_hours": 24.0 } }
                ]
            }
        },
        "blocks": [{
            "id": "t", "type": "data_table", "query": "main", "row_key": "service",
            "columns": [{ "key": "service", "label": "Service" }]
        }]
    }));
    let err_zero = compile_and_run_view(
        "view://nav/s3-04-zero-row",
        "Zero",
        "",
        1,
        "r1",
        &zero_row_missing,
        &[v_src.clone()],
        None,
    )
    .await
    .unwrap_err();
    for path in [
        "$.queries.main.assertions[0]",
        "$.queries.main.assertions[1]",
        "$.queries.main.assertions[2]",
    ] {
        assert!(
            err_zero
                .diagnostics
                .iter()
                .any(|d| d.code == "ASSERTION_INVALID" && d.path == path),
            "S3_04: 0-row missing column assertion at {path} must fail closed: {:?}",
            err_zero.diagnostics
        );
    }
    // 0-row query with valid schema still fails base_coverage closed!
    let zero_row_bc = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/targets" },
        "queries": {
            "main": {
                "sql": "SELECT service FROM v WHERE 1 = 0",
                "base_coverage": { "input": "v" }
            }
        },
        "blocks": [{
            "id": "t", "type": "data_table", "query": "main", "row_key": "service",
            "columns": [{ "key": "service", "label": "Service" }]
        }]
    }));
    let snap_bc = compile_and_run_view(
        "view://nav/s3-04-zero-bc",
        "ZeroBC",
        "",
        1,
        "r1",
        &zero_row_bc,
        &[v_src.clone()],
        None,
    )
    .await
    .unwrap();
    assert!(!snap_bc.passed);
    assert!(
        !snap_bc.queries["main"]
            .assertions
            .iter()
            .find(|x| x.id == "auto_base_coverage_v")
            .unwrap()
            .passed,
        "S3_04: 0-row base_coverage must fail closed"
    );
    // Missing row_key on a 0-row query is caught at compile time with MISSING_SQL_COLUMN
    let zero_row_missing_rk = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/targets" },
        "queries": { "main": { "sql": "SELECT service FROM v WHERE 1 = 0" } },
        "blocks": [{
            "id": "t", "type": "data_table", "query": "main", "row_key": "missing_rk",
            "columns": [{ "key": "service", "label": "Service" }]
        }]
    }));
    let err_missing_rk = compile_and_run_view(
        "view://nav/s3-04-zero-rk",
        "ZeroRK",
        "",
        1,
        "r1",
        &zero_row_missing_rk,
        &[v_src.clone()],
        None,
    )
    .await
    .unwrap_err();
    assert!(err_missing_rk
        .diagnostics
        .iter()
        .any(|d| d.code == "MISSING_SQL_COLUMN"));

    // 2. S3_05: Numeric/immutable/conservative selector checks + reachable CTE + SqlScalarAssert
    let old_head_view = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/targets" },
        "queries": {
            "main": {
                "sql": "SELECT service, bad_col FROM v",
                "assertions": [
                    { "id": "res_null", "severity": "error", "rule": { "type": "max_null_ratio", "column": "bad_col", "max_ratio": 0.0 } },
                    { "id": "scalar_ok", "severity": "error", "rule": { "type": "sql_scalar_assert", "sql": "SELECT COUNT(*) FROM v WHERE bad_col IS NULL", "op": "==", "value": 0.0 } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));

    // 2a. Pinning Head -> @v1 backward MUST be blocked!
    let pin_head_back = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/targets@v1" },
        "queries": {
            "main": {
                "sql": "SELECT service, bad_col FROM v",
                "assertions": [
                    { "id": "res_null", "severity": "error", "rule": { "type": "max_null_ratio", "column": "bad_col", "max_ratio": 0.0 } },
                    { "id": "scalar_ok", "severity": "error", "rule": { "type": "sql_scalar_assert", "sql": "SELECT COUNT(*) FROM v WHERE bad_col IS NULL", "op": "==", "value": 0.0 } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));
    let err_pin = compile_and_run_view(
        "view://nav/s3-05-pin",
        "T",
        "",
        2,
        "r2",
        &pin_head_back,
        &[parquet_source("v", "data://demo-lab/targets", "v1", json!([{"service":"SVC-A","bad_col":1.0}])).await],
        Some(&old_head_view),
    )
    .await
    .unwrap_err();
    assert!(err_pin
        .diagnostics
        .iter()
        .any(|d| d.code == "ASSERTION_RATCHET_BLOCKED"));

    // 2b. Hiding `v` inside an unused dead CTE while returning synthetic rows MUST be blocked!
    let dead_cte_cheat = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/targets", "clean": "data://demo-lab/clean_targets" },
        "queries": {
            "main": {
                "sql": "WITH dead AS (SELECT * FROM v) SELECT service, bad_col FROM clean",
                "assertions": [
                    { "id": "res_null", "severity": "error", "rule": { "type": "max_null_ratio", "column": "bad_col", "max_ratio": 0.0 } },
                    { "id": "scalar_ok", "severity": "error", "rule": { "type": "sql_scalar_assert", "sql": "SELECT 0", "op": "==", "value": 0.0 } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));
    let err_dead_cte = compile_and_run_view(
        "view://nav/s3-05-dead-cte",
        "T",
        "",
        2,
        "r2",
        &dead_cte_cheat,
        &[v_src.clone(), clean_src.clone()],
        Some(&old_head_view),
    )
    .await
    .unwrap_err();
    assert!(err_dead_cte
        .diagnostics
        .iter()
        .any(|d| d.code == "ASSERTION_RATCHET_BLOCKED" && d.message.contains("res_null")));
    assert!(err_dead_cte
        .diagnostics
        .iter()
        .any(|d| d.code == "ASSERTION_RATCHET_BLOCKED" && d.message.contains("scalar_ok")));

    // 2c. Numeric version ratchet: @v2 -> @v10 allowed; @v10 -> @v2 blocked; @pub_a -> @pub_b blocked
    let v2_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/targets@v2" },
        "queries": {
            "main": {
                "sql": "SELECT service, bad_col FROM v",
                "assertions": [
                    { "id": "res_null", "severity": "error", "rule": { "type": "max_null_ratio", "column": "bad_col", "max_ratio": 0.0 } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));
    let v10_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/targets@v10" },
        "queries": {
            "main": {
                "sql": "SELECT service, bad_col FROM v",
                "assertions": [
                    { "id": "res_null", "severity": "error", "rule": { "type": "max_null_ratio", "column": "bad_col", "max_ratio": 0.0 } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));
    let v10_green_src = parquet_source(
        "v",
        "data://demo-lab/targets",
        "v10",
        json!([{ "service": "SVC-A", "bad_col": 1.0 }]),
    )
    .await;
    assert!(compile_and_run_view(
        "view://nav/s3-05-v2-to-v10",
        "T",
        "",
        2,
        "r2",
        &v10_spec,
        &[v10_green_src.clone()],
        Some(&v2_spec),
    )
    .await
    .is_ok());
    let err_v10_to_v2 = compile_and_run_view(
        "view://nav/s3-05-v10-to-v2",
        "T",
        "",
        3,
        "r3",
        &v2_spec,
        &[v10_green_src.clone()],
        Some(&v10_spec),
    )
    .await
    .unwrap_err();
    assert!(err_v10_to_v2
        .diagnostics
        .iter()
        .any(|d| d.code == "ASSERTION_RATCHET_BLOCKED"));

    // 3. S3_06: Dropping/renaming a failing `__result` column and rebinding onto a clean alias MUST be blocked!
    let cheat_result_rebind = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/targets" },
        "queries": {
            "main": {
                "sql": "SELECT service, service AS clean_alias FROM v",
                "assertions": [
                    { "id": "res_null", "severity": "error", "rule": { "type": "max_null_ratio", "column": "clean_alias", "max_ratio": 0.0 } },
                    { "id": "scalar_ok", "severity": "error", "rule": { "type": "sql_scalar_assert", "sql": "SELECT COUNT(*) FROM v WHERE bad_col IS NULL", "op": "==", "value": 0.0 } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));
    let err_res_rebind = compile_and_run_view(
        "view://nav/s3-06-result-rebind",
        "T",
        "",
        2,
        "r2",
        &cheat_result_rebind,
        &[v_src],
        Some(&old_head_view),
    )
    .await
    .unwrap_err();
    assert!(err_res_rebind
        .diagnostics
        .iter()
        .any(|d| d.code == "ASSERTION_RATCHET_BLOCKED" && d.message.contains("res_null")));

    // 4. Transitive SqlScalarAssert querying `FROM __result`:
    //    pinning backward, dead-CTE dropping `v`, or deleting the scalar assertion while laundering
    //    `__result` MUST all be blocked by Red-Flip Ban!
    let old_scalar_on_result = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/targets" },
        "queries": {
            "main": {
                "sql": "SELECT service, bad_col FROM v",
                "assertions": [
                    { "id": "scalar_res", "severity": "error", "rule": { "type": "sql_scalar_assert", "sql": "SELECT COUNT(*) FROM __result WHERE bad_col IS NULL", "op": "==", "value": 0.0 } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));
    let scalar_res_pin_back = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/targets@v1" },
        "queries": {
            "main": {
                "sql": "SELECT service, bad_col FROM v",
                "assertions": [
                    { "id": "scalar_res", "severity": "error", "rule": { "type": "sql_scalar_assert", "sql": "SELECT COUNT(*) FROM __result WHERE bad_col IS NULL", "op": "==", "value": 0.0 } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));
    let err_scalar_res_pin = compile_and_run_view(
        "view://nav/s3-05-scalar-res-pin",
        "T",
        "",
        2,
        "r2",
        &scalar_res_pin_back,
        &[parquet_source("v", "data://demo-lab/targets", "v1", json!([{"service":"SVC-A","bad_col":1.0}])).await],
        Some(&old_scalar_on_result),
    )
    .await
    .unwrap_err();
    assert!(err_scalar_res_pin
        .diagnostics
        .iter()
        .any(|d| d.code == "ASSERTION_RATCHET_BLOCKED" && d.message.contains("scalar_res")));

    let scalar_res_deleted_launder = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://demo-lab/targets", "clean": "data://demo-lab/clean_targets" },
        "queries": {
            "main": {
                "sql": "WITH dead AS (SELECT * FROM v) SELECT service, bad_col FROM clean",
                "assertions": []
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));
    let err_scalar_res_del = compile_and_run_view(
        "view://nav/s3-05-scalar-res-del",
        "T",
        "",
        2,
        "r2",
        &scalar_res_deleted_launder,
        &[
            parquet_source("v", "data://demo-lab/targets", "v2", json!([{"service":"SVC-A","bad_col":null}])).await,
            clean_src,
        ],
        Some(&old_scalar_on_result),
    )
    .await
    .unwrap_err();
    assert!(err_scalar_res_del
        .diagnostics
        .iter()
        .any(|d| d.code == "ASSERTION_RATCHET_BLOCKED" && d.message.contains("scalar_res")));
}
