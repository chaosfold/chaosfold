use chrono::{Duration as ChronoDuration, Utc};
use datafusion::prelude::SessionContext;
use kernel_core::view::{
    validate_view_spec_value, AssertionSeverity, ViewAssertionRule, ViewAssertionSpec, ViewMount,
    ViewSpec,
};
use kernel_data::view_engine::*;
use kernel_data::{
    execute_analytical_sql, ingest_tabular_bytes_to_parquet, AnalyticalFormat,
};
use kernel_store::tables_db::{ColumnDef, TablesDb};
use serde_json::{json, Value};
use std::fs;
use tempfile::tempdir;

async fn parquet_source(alias: &str, uri: &str, ver: &str, rows: Value) -> ViewInputSource {
    let raw = serde_json::to_vec(&rows).unwrap();
    let out = ingest_tabular_bytes_to_parquet(&raw, Some("json"), 10_000, 5_000)
        .await
        .unwrap();
    ViewInputSource {
        alias: alias.into(),
        asset_uri: uri.into(),
        version: ver.into(),
        blake3_hash: out.blake3_hash,
        data: ViewSourceData::ParquetBytes(out.parquet_bytes),
    }
}

fn parse_spec(val: Value) -> ViewSpec {
    validate_view_spec_value(&val, ViewMount::Nav)
        .expect("valid ViewSpec")
        .0
}

#[tokio::test]
async fn decimal128_arrow_and_schema_degradation_guard() {
    let dir = tempdir().unwrap();
    let tdb = TablesDb::open(dir.path()).unwrap();
    tdb.create_table(
        "ledger",
        &[
            ColumnDef {
                name: "sku".into(),
                col_type: "TEXT".into(),
            },
            ColumnDef {
                name: "raw_ms".into(),
                col_type: "REAL".into(),
            },
        ],
    )
    .unwrap();
    let rows = vec![
        json!({ "sku": "A", "raw_ms": 19.25 }).as_object().unwrap().clone(),
        json!({ "sku": "B", "raw_ms": 42.125 }).as_object().unwrap().clone(),
        json!({ "sku": "C", "raw_ms": null }).as_object().unwrap().clone(),
    ];
    tdb.upsert_rows("ledger", &rows).unwrap();

    let res = execute_analytical_sql(
        &tdb,
        &[],
        "SELECT sku, CAST(raw_ms AS DECIMAL(28, 6)) AS latency_ms, CAST('NaN' AS DOUBLE) AS nan_f64, CAST('Inf' AS FLOAT) AS inf_f32 FROM ledger ORDER BY sku",
        50,
        5_000,
    )
    .await
    .unwrap();
    assert_eq!(res.row_count, 3);
    assert_eq!(res.rows[0]["latency_ms"], json!(19.25));
    assert_eq!(res.rows[1]["latency_ms"], json!(42.125));
    assert!(res.rows[2]["latency_ms"].is_null());
    assert!(res.rows[0]["nan_f64"].is_null());
    assert!(res.rows[0]["inf_f32"].is_null());

    // Schema degradation detection
    assert!(check_dataset_schema_degradation(&json!({}), &json!({})).is_none());
    let prev = json!({
        "fields": [
            { "incomplete": 1 },
            { "name": "service", "data_type": "Utf8" },
            { "name": "latency_ms", "data_type": "Float64" },
            { "name": "replicas", "data_type": "Int64" },
            { "name": "quota", "data_type": "Decimal128(28, 6)" }
        ]
    });
    let ok_next = json!({
        "fields": [
            { "incomplete": 2 },
            { "name": "service", "data_type": "Utf8" },
            { "name": "latency_ms", "data_type": "Decimal128(28, 6)" },
            { "name": "replicas", "data_type": "UInt64" },
            { "name": "extra", "data_type": "Utf8" }
        ]
    });
    assert!(check_dataset_schema_degradation(&prev, &ok_next).is_none());

    let bad_next = json!({
        "fields": [
            { "name": "service", "data_type": "Utf8" },
            { "name": "latency_ms", "data_type": "Utf8" }
        ]
    });
    let msg = check_dataset_schema_degradation(&prev, &bad_next).expect("degradation detected");
    assert!(msg.contains("latency_ms"));

    // Fingerprint determinism regardless of input order
    let s1 = parquet_source("v", "data://shared/ops/v", "v1", json!([{"k": 1}])).await;
    let s2 = parquet_source("q", "data://shared/ops/q", "v2", json!([{"k": 1}])).await;
    assert_eq!(
        compute_view_fingerprint("rev1", &[s1.clone(), s2.clone()]),
        compute_view_fingerprint("rev1", &[s2, s1])
    );
}

#[test]
fn ast_security_validator_blocks_unsafe_sql() {
    assert!(validate_strict_view_query_sql("  ").is_err());
    assert!(validate_strict_view_query_sql("SELECT FROM").is_err());
    assert!(validate_strict_view_query_sql("SELECT 1; SELECT 2").is_err());
    assert!(validate_strict_view_query_sql("EXPLAIN SELECT 1").is_err());
    assert!(validate_strict_view_query_sql("DROP TABLE v").is_err());
    assert!(validate_strict_view_query_sql("VALUES (1, 2)").is_err());
    assert!(validate_strict_view_query_sql("SELECT read_parquet('/etc/passwd') FROM v").is_err());
    assert!(validate_strict_view_query_sql("SELECT * FROM read_csv('secret.csv')").is_err());
    assert!(validate_strict_view_query_sql("SELECT * FROM information_schema.tables").is_err());
    assert!(validate_strict_view_query_sql("SELECT * FROM \"/tmp/raw.parquet\"").is_err());
    assert!(validate_strict_view_query_sql("SELECT * FROM UNNEST([1, 2])").is_err());
    assert!(validate_strict_view_query_sql(
        "WITH bad AS (SELECT * FROM read_json('x.json')) SELECT * FROM bad"
    )
    .is_err());
    assert!(validate_strict_view_query_sql(
        "SELECT service FROM v WHERE service IN (SELECT service FROM read_parquet('/tmp/x.parquet'))"
    )
    .is_err());
    assert!(validate_strict_view_query_sql(
        "SELECT service FROM v GROUP BY service HAVING COUNT(*) > (SELECT COUNT(*) FROM read_csv('/tmp/x.csv'))"
    )
    .is_err());

    assert!(validate_strict_view_query_sql(
        "SELECT service FROM v WHERE latency_ms > 10 GROUP BY service HAVING COUNT(*) > 0"
    )
    .is_ok());

    assert!(validate_strict_view_query_sql(
        "WITH cte AS (SELECT * FROM v) (SELECT * FROM cte) UNION ALL SELECT * FROM (SELECT * FROM v) sub"
    )
    .is_ok());
    assert!(validate_strict_view_query_sql(
        "SELECT v.service FROM (v JOIN q ON v.service = q.service)"
    )
    .is_ok());
}

#[tokio::test]
async fn restricted_context_supports_all_file_formats_and_rejects_bad_inputs() {
    let dir = tempdir().unwrap();

    // Parquet directory + Parquet file + CSV + TSV + JSONL
    let pq_dir = dir.path().join("pq_parts");
    fs::create_dir_all(&pq_dir).unwrap();
    let pq_out = ingest_tabular_bytes_to_parquet(
        b"service,latency_ms\nSVC-C,250.0\nSVC-B,410.0\nSVC-A,180.5\n",
        Some("csv"),
        100,
        5_000,
    )
    .await
    .unwrap();
    fs::write(pq_dir.join("part0.parquet"), &pq_out.parquet_bytes).unwrap();
    let pq_file = dir.path().join("single.parquet");
    fs::write(&pq_file, &pq_out.parquet_bytes).unwrap();

    let csv_file = dir.path().join("replicas.csv");
    fs::write(&csv_file, "service,replicas\nSVC-A,10\n").unwrap();

    let tsv_file = dir.path().join("meta.tsv");
    fs::write(&tsv_file, "service\ttier\nSVC-B\tEdge\nSVC-A\tCore\nSVC-C\tBatch\n").unwrap();

    let jsonl_file = dir.path().join("notes.jsonl");
    fs::write(&jsonl_file, "{\"service\":\"SVC-A\",\"ref_id\":\"ref_1\",\"ws\":\"ops\",\"mem\":\"m.svca\"}\n").unwrap();

    let sources = vec![
        ViewInputSource {
            alias: "pdir".into(),
            asset_uri: "data://shared/ops/pdir".into(),
            version: "v1".into(),
            blake3_hash: "h1".into(),
            data: ViewSourceData::File {
                path: pq_dir,
                format: AnalyticalFormat::Parquet,
            },
        },
        ViewInputSource {
            alias: "pfile".into(),
            asset_uri: "data://shared/ops/pfile".into(),
            version: "v1".into(),
            blake3_hash: "h2".into(),
            data: ViewSourceData::File {
                path: pq_file,
                format: AnalyticalFormat::Parquet,
            },
        },
        ViewInputSource {
            alias: "c".into(),
            asset_uri: "data://shared/ops/c".into(),
            version: "v1".into(),
            blake3_hash: "h3".into(),
            data: ViewSourceData::File {
                path: csv_file,
                format: AnalyticalFormat::Csv,
            },
        },
        ViewInputSource {
            alias: "t".into(),
            asset_uri: "data://shared/ops/t".into(),
            version: "v1".into(),
            blake3_hash: "h4".into(),
            data: ViewSourceData::File {
                path: tsv_file,
                format: AnalyticalFormat::Tsv,
            },
        },
        ViewInputSource {
            alias: "j".into(),
            asset_uri: "data://shared/ops/j".into(),
            version: "v1".into(),
            blake3_hash: "h5".into(),
            data: ViewSourceData::File {
                path: jsonl_file,
                format: AnalyticalFormat::Jsonl,
            },
        },
    ];

    let spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": {
            "pdir": "data://shared/ops/pdir",
            "pfile": "data://shared/ops/pfile",
            "c": "data://shared/ops/c",
            "t": "data://shared/ops/t",
            "j": "data://shared/ops/j"
        },
        "queries": {
            "main": {
                "sql": "SELECT pdir.service, pfile.latency_ms, COALESCE(c.replicas, 0) AS replicas, t.tier, j.ref_id, j.ws, j.mem FROM pdir JOIN pfile ON pdir.service = pfile.service LEFT JOIN c ON pdir.service = c.service LEFT JOIN t ON pdir.service = t.service LEFT JOIN j ON pdir.service = j.service ORDER BY pdir.service DESC",
                "max_rows": 1
            },
            "aux": {
                "sql": "SELECT service FROM pdir",
                "base_coverage": { "input": "pdir" }
            }
        },
        "blocks": [
            { "id": "b1", "type": "assertion_banner", "query": "main" },
            { "id": "b2", "type": "kpi_strip", "query": "main", "items": [
                { "label": "Rows", "agg": "count" },
                { "label": "CoreCnt", "agg": "count_where", "column": "tier", "eq": "Core" },
                { "label": "SumLat", "agg": "sum", "column": "latency_ms" },
                { "label": "AvgLat", "agg": "avg", "column": "latency_ms" },
                { "label": "MinLat", "agg": "min", "column": "latency_ms" },
                { "label": "MaxLat", "agg": "max", "column": "latency_ms" },
                { "label": "MinTier", "agg": "min", "column": "tier" },
                { "label": "MaxTier", "agg": "max", "column": "tier" }
            ]},
            { "id": "b3", "type": "data_table", "query": "main", "row_key": "service",
              "default_sort": { "column": "latency_ms", "dir": "desc" },
              "filters": [{ "column": "service", "kind": "search", "also_columns": ["tier"] }],
              "columns": [{ "key": "service", "label": "Service" }, { "key": "latency_ms", "label": "Latency", "format": "number:2" }] },
            { "id": "b4", "type": "chart", "query": "main", "chart_type": "bar", "x_field": "service", "y_field": "latency_ms" }
        ],
        "detail_drawer": {
            "query": "main",
            "title_column": "service",
            "subtitle_column": "tier",
            "ref_link": { "workstream_column": "ws", "ref_id_column": "ref_id" },
            "memory_key_column": "mem",
            "actions": [
                { "when": { "column": "tier", "eq": "Core" }, "kind": "copy_prompt", "label": "Review", "template": "{{service}}" },
                { "kind": "copy_prompt", "label": "Always", "template": "{{service}}" }
            ]
        }
    }));

    let run = compile_and_run_view(
        "view://shared/ops/overview",
        "Fallback Title",
        "Fallback Desc",
        1,
        "rev_1",
        &spec,
        &sources,
        None,
    )
    .await
    .unwrap();
    assert!(run.passed);
    assert_eq!(run.title, "Fallback Title");
    assert_eq!(run.queries["main"].total_rows, 3);
    assert_eq!(run.queries["main"].row_count, 1);
    assert!(run.queries["main"].truncated);
    assert_eq!(run.block_kpis["b2"][0].value, json!(3));
    assert_eq!(run.block_kpis["b2"][4].value, json!(180.5));
    assert_eq!(run.block_kpis["b2"][5].value, json!(410.0));
    assert_eq!(run.block_kpis["b2"][6].value, json!("Batch"));
    assert_eq!(run.block_kpis["b2"][7].value, json!("Edge"));

    // Minimal valid detail_drawer without optional subtitle/ref_link/memory_key_column + numeric row_key
    let num_key_src = parquet_source("v", "data://shared/ops/nk", "v1", json!([{"id": 10}, {"id": 20}])).await;
    let min_drawer_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/ops/nk" },
        "queries": { "main": { "sql": "SELECT id FROM v" } },
        "blocks": [{ "id": "t", "type": "data_table", "query": "main", "row_key": "id", "columns": [{ "key": "id", "label": "ID" }] }],
        "detail_drawer": { "query": "main", "title_column": "id" }
    }));
    assert!(compile_and_run_view("view://shared/ops/nk", "NK", "", 1, "r", &min_drawer_spec, &[num_key_src], None).await.unwrap().passed);

    // Empty KPI edge cases (all-null sum/avg/min/max)
    let empty_src = parquet_source(
        "v",
        "data://shared/ops/v",
        "v1",
        json!([{ "service": "X", "latency_ms": 1.0 }]),
    )
    .await;
    let empty_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/ops/v" },
        "queries": { "main": { "sql": "SELECT service, latency_ms FROM v WHERE 1 = 0" } },
        "blocks": [{
            "id": "k", "type": "kpi_strip", "query": "main", "items": [
                { "label": "S", "agg": "sum", "column": "latency_ms" },
                { "label": "M", "agg": "min", "column": "latency_ms" }
            ]
        }]
    }));
    let empty_run = compile_and_run_view("view://shared/ops/e", "E", "", 1, "r1", &empty_spec, &[empty_src], None)
        .await
        .unwrap();
    assert!(empty_run.block_kpis["k"][0].value.is_null());
    assert!(empty_run.block_kpis["k"][1].value.is_null());

    // SqliteTable input & corrupt ParquetBytes -> INPUT_BIND_FAILED
    let bad_src = ViewInputSource {
        alias: "v".into(),
        asset_uri: "data://shared/ops/v".into(),
        version: "v1".into(),
        blake3_hash: "bad".into(),
        data: ViewSourceData::File {
            path: dir.path().join("x"),
            format: AnalyticalFormat::SqliteTable,
        },
    };
    let err = compile_and_run_view("view://shared/ops/b", "B", "", 1, "r", &empty_spec, &[bad_src], None)
        .await
        .unwrap_err();
    assert_eq!(err.diagnostics[0].code, "INPUT_BIND_FAILED");
}

#[tokio::test]
async fn schema_binding_diagnostics_runtime_errors_caps_and_timeouts() {
    let src = parquet_source(
        "v",
        "data://shared/ops/v",
        "v1",
        json!([
            { "service": "SVC-A", "name": "Gateway", "latency_ms": 180.0 },
            { "service": "SVC-B", "name": "AuthEdge", "latency_ms": 410.0 },
            { "service": "SVC-C", "name": "SearchIndex", "latency_ms": 175.0 }
        ]),
    )
    .await;

    // 1. SQL security error inside compile_and_run_view
    let sec_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/ops/v" },
        "queries": { "main": { "sql": "EXPLAIN SELECT * FROM v" } },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));
    let sec_err = compile_and_run_view("view://shared/ops/s", "S", "", 1, "r", &sec_spec, &[src.clone()], None)
        .await
        .unwrap_err();
    assert_eq!(sec_err.diagnostics[0].code, "SQL_SECURITY_REJECTED");

    // 2. SQL compile error + blocks referencing uncompiled query + missing columns & TYPE_MISMATCH on valid query
    let bind_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/ops/v" },
        "queries": {
            "broken_q": { "sql": "SELECT nonexistent_col FROM v" },
            "main": { "sql": "SELECT service, name, latency_ms FROM v" }
        },
        "blocks": [
            { "id": "bk", "type": "kpi_strip", "query": "broken_q", "items": [{ "label": "C", "agg": "count" }] },
            { "id": "bt", "type": "data_table", "query": "broken_q", "row_key": "service", "columns": [{ "key": "service", "label": "T" }] },
            { "id": "bc", "type": "chart", "query": "broken_q", "chart_type": "bar", "x_field": "service", "y_field": "latency_ms" },
            { "id": "mk", "type": "kpi_strip", "query": "main", "items": [
                { "label": "TypoCol", "agg": "sum", "column": "latency_m" },
                { "label": "CompletelyMissing", "agg": "sum", "column": "zzzzzzzzz" },
                { "label": "StringSum", "agg": "sum", "column": "name" }
            ]},
            { "id": "mt", "type": "data_table", "query": "main", "row_key": "miss_rk",
              "default_sort": { "column": "miss_sort", "dir": "asc" },
              "filters": [{ "column": "miss_f", "kind": "search", "also_columns": ["miss_also"] }],
              "columns": [
                  { "key": "miss_col", "label": "M" },
                  { "key": "name", "label": "BadFmt", "format": "number:2" }
              ]
            },
            { "id": "mc", "type": "chart", "query": "main", "chart_type": "bar", "x_field": "miss_x", "y_field": "name", "tone_column": "miss_tc", "group_by": "miss_gb", "group_label_column": "miss_gl", "subtitle_column": "miss_sub" },
            { "id": "mc2", "type": "chart", "query": "main", "chart_type": "bar", "x_field": "service", "y_field": "miss_y" },
            {
                "id": "mc3",
                "type": "chart",
                "query": "main",
                "x_field": "service",
                "layers": [
                    { "kind": "ohlc", "open_field": "name", "high_field": "miss_h", "low_field": "latency_ms", "close_field": "latency_ms", "tone_column": "miss_lt", "callout_column": "miss_co" }
                ],
                "sub_pane": {
                    "layers": [{ "kind": "bar", "y_field": "name" }]
                },
                "ref_lines_query": {
                    "query": "main",
                    "value_field": "name",
                    "label_field": "miss_rl_lbl",
                    "tone_field": "miss_rl_tone",
                    "style_field": "miss_rl_style"
                },
                "regions_query": {
                    "query": "main",
                    "x_start_field": "miss_xs",
                    "x_end_field": "miss_xe",
                    "y_min_field": "name",
                    "y_max_field": "miss_ymax",
                    "label_field": "miss_r_lbl",
                    "tone_field": "miss_r_tone"
                },
                "marginal_y": {
                    "query": "main",
                    "y_low_field": "name",
                    "y_high_field": "miss_yh",
                    "value_field": "miss_mv",
                    "tone_field": "miss_mt",
                    "caption_field": "miss_mc"
                }
            },
            {
                "id": "mc_broken_subq",
                "type": "chart",
                "query": "broken_q",
                "x_field": "service",
                "layers": [{ "kind": "line", "y_field": "latency_ms" }],
                "ref_lines_query": { "query": "broken_q", "value_field": "latency_ms" },
                "regions_query": { "query": "broken_q", "y_min_field": "latency_ms", "y_max_field": "latency_ms" },
                "marginal_y": { "query": "broken_q", "y_low_field": "latency_ms", "y_high_field": "latency_ms", "value_field": "latency_ms" }
            }
        ],
        "detail_drawer": {
            "query": "main",
            "title_column": "miss_title",
            "subtitle_column": "miss_sub",
            "ref_link": { "workstream_column": "miss_ws", "ref_id_column": "miss_ref" },
            "memory_key_column": "miss_mem",
            "actions": [{ "when": { "column": "miss_when", "eq": "X" }, "kind": "copy_prompt", "label": "L", "template": "T" }]
        }
    }));
    let bind_err = compile_and_run_view("view://shared/ops/b", "B", "", 1, "r", &bind_spec, &[src.clone()], None)
        .await
        .unwrap_err();
    assert!(bind_err.error_count >= 15);
    assert!(bind_err.diagnostics.iter().any(|d| d.code == "SQL_COMPILE_ERROR"));
    assert!(bind_err.diagnostics.iter().any(|d| d.code == "MISSING_SQL_COLUMN" && d.did_you_mean.as_deref() == Some("latency_ms")));
    assert!(bind_err.diagnostics.iter().any(|d| d.code == "TYPE_MISMATCH"));

    // Also cover drawer referencing broken_q
    let broken_drawer_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/ops/v" },
        "queries": { "broken_q": { "sql": "SELECT missing_x FROM v" } },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "broken_q" }],
        "detail_drawer": { "query": "broken_q", "title_column": "t" }
    }));
    assert!(compile_and_run_view("view://shared/ops/bd", "BD", "", 1, "r", &broken_drawer_spec, &[src.clone()], None).await.is_err());

    // 3. Row cap exceeded
    let ok_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/ops/v" },
        "queries": { "main": { "sql": "SELECT service, latency_ms FROM v" } },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));
    let cap_err = compile_and_run_view_with_limits(
        "view://shared/ops/c",
        "C",
        "",
        1,
        "r",
        &ok_spec,
        &[src.clone()],
        None,
        5_000,
        2,
    )
    .await
    .unwrap_err();
    assert_eq!(cap_err.diagnostics[0].code, "QUERY_ROW_CAP_EXCEEDED");

    // 4. SQL runtime cast error
    let rt_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/ops/v" },
        "queries": { "main": { "sql": "SELECT CAST(name AS BIGINT) AS bad_int FROM v" } },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));
    let rt_err = compile_and_run_view("view://shared/ops/rt", "RT", "", 1, "r", &rt_spec, &[src.clone()], None)
        .await
        .unwrap_err();
    assert_eq!(rt_err.diagnostics[0].code, "SQL_RUNTIME_ERROR");

    // 5. SQL timeout (1ms timeout on unoptimizable filtered cross-join)
    let big_rows: Vec<Value> = (0..22)
        .map(|i| json!({ "service": format!("T{}", i), "latency_ms": i as f64 }))
        .collect();
    let big_src = parquet_source("v", "data://shared/ops/v", "v1", Value::Array(big_rows)).await;
    let cross_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/ops/v" },
        "queries": {
            "main": {
                "sql": "SELECT SUM(a.latency_ms + b.latency_ms + c.latency_ms + d.latency_ms + e.latency_ms) AS total FROM v a CROSS JOIN v b CROSS JOIN v c CROSS JOIN v d CROSS JOIN v e WHERE a.latency_ms + b.latency_ms + c.latency_ms + d.latency_ms + e.latency_ms >= 0.0"
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    }));
    let to_err = compile_and_run_view_with_limits(
        "view://shared/ops/to",
        "TO",
        "",
        1,
        "r",
        &cross_spec,
        &[big_src],
        None,
        1,
        50_000,
    )
    .await
    .unwrap_err();
    assert_eq!(to_err.diagnostics[0].code, "SQL_TIMEOUT");
}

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

    // Legitimate non-weakening column rename (`service` -> `svc`, `p99_ms` -> `ms`) + replacing passing `min2` with passing `sql_scalar_assert` succeeds!
    let rebind_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/ops/targets", "q": "data://shared/ops/samples" },
        "queries": {
            "main": {
                "sql": "SELECT v.service, v.service AS svc, q.p99_ms AS ms, v.ts FROM v LEFT JOIN q ON v.service = q.service WHERE v.region = 'us-east' AND v.service IS NOT NULL",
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
                    { "id": "s_str", "rule": { "type": "sql_scalar_assert", "sql": "SELECT num_str FROM __result", "op": "==", "value": 3.5 } }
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
                value: 1.0,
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
