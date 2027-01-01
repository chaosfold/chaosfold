use kernel_data::view_engine::*;
use kernel_data::{
    execute_analytical_sql, ingest_tabular_bytes_to_parquet, AnalyticalFormat,
    AnalyticalTableSource,
};
use serde_json::{json, Value};
use std::fs;
use tempfile::tempdir;

use crate::view_fixtures::*;

#[tokio::test]
async fn decimal128_arrow_and_schema_degradation_guard() {
    let dir = tempdir().unwrap();
    let ledger_pq = ingest_tabular_bytes_to_parquet(
        br#"[{"sku":"A","raw_ms":19.25},{"sku":"B","raw_ms":42.125},{"sku":"C","raw_ms":null}]"#,
        Some("json"),
        100,
        5_000,
    )
    .await
    .unwrap();
    let ledger_path = dir.path().join("ledger.parquet");
    fs::write(&ledger_path, &ledger_pq.parquet_bytes).unwrap();
    let ledger_src = AnalyticalTableSource {
        table_name: "ledger".into(),
        asset_id: None,
        asset_uri: Some("data://shared/ops/ledger".into()),
        title: "ledger".into(),
        format: AnalyticalFormat::Parquet,
        location: ledger_path.to_string_lossy().to_string(),
        source_kind: "managed_blob".into(),
        publication_id: None,
        content_hash: None,
        narrowed_subpath: false,
    };

    let res = execute_analytical_sql(
        &[ledger_src],
        "SELECT sku, CAST(raw_ms AS DECIMAL(28, 6)) AS latency_ms, CAST('NaN' AS DOUBLE) AS nan_f64, CAST('Inf' AS FLOAT) AS inf_f32 FROM ledger ORDER BY sku",
        50,
        5_000,
    )
    .await
    .unwrap();
    assert_eq!(res.row_count, 3);
    assert_eq!(res.rows[0]["latency_ms"], json!("19.250000"));
    assert_eq!(res.rows[1]["latency_ms"], json!("42.125000"));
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

    // S3_01: Block built-in DataFusion UDTFs, catalog schemas, file paths, and nested subqueries
    // across BOTH `validate_readonly_sql` and `validate_strict_view_query_sql`.
    let blocked_queries = [
        "SELECT * FROM range(10)",
        "SELECT * FROM generate_series(1, 5)",
        "SELECT * FROM parquet_metadata('/etc/passwd')",
        "SELECT * FROM information_schema.tables",
        "SELECT * FROM pg_catalog.pg_tables",
        "SELECT * FROM \"./secret.parquet\"",
        "SELECT * FROM \"data.csv\"",
        "SELECT (SELECT COUNT(*) FROM range(5)) AS n FROM v",
        "SELECT service FROM v WHERE EXISTS (SELECT 1 FROM generate_series(1, 3))",
        "SELECT service FROM v WHERE service IN (SELECT value FROM range(3))",
        "SELECT service FROM v GROUP BY service HAVING COUNT(*) > (SELECT COUNT(*) FROM range(2))",
        "SELECT v.service FROM v JOIN q ON v.service = q.service AND EXISTS (SELECT 1 FROM range(2))",
        "SELECT service FROM v ORDER BY (SELECT MAX(value) FROM range(2))",
    ];
    for sql in blocked_queries {
        assert!(
            kernel_data::validate_readonly_sql(sql).is_err(),
            "validate_readonly_sql must block: {sql}"
        );
        assert!(
            validate_strict_view_query_sql(sql).is_err(),
            "validate_strict_view_query_sql must block: {sql}"
        );
    }
    // Positive controls: legitimate table/CTE names containing csv/json/reader-fn words & EXPLAIN SELECT
    assert!(kernel_data::validate_readonly_sql("SELECT * FROM csv_metrics").is_ok());
    assert!(kernel_data::validate_readonly_sql("SELECT * FROM json_events").is_ok());
    assert!(kernel_data::validate_readonly_sql("WITH csv_scan AS (SELECT 1 AS n) SELECT n FROM csv_scan").is_ok());
    assert!(kernel_data::validate_readonly_sql("EXPLAIN SELECT * FROM csv_metrics").is_ok());
    assert!(kernel_data::validate_readonly_sql("EXPLAIN ANALYZE SELECT * FROM csv_metrics").is_err());
    assert!(validate_strict_view_query_sql("SELECT * FROM csv_metrics").is_ok());
    assert!(validate_strict_view_query_sql("WITH csv_scan AS (SELECT 1 AS n) SELECT n FROM csv_scan").is_ok());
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
                "sql": "SELECT service FROM pdir"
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

    // Missing input file & corrupt ParquetBytes -> INPUT_BIND_FAILED
    let bad_src = ViewInputSource {
        alias: "v".into(),
        asset_uri: "data://shared/ops/v".into(),
        version: "v1".into(),
        blake3_hash: "bad".into(),
        data: ViewSourceData::ParquetBytes(b"not-parquet".to_vec()),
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
        &kernel_data::view_engine::ViewRunMeta {
            uri: "view://shared/ops/c",
            fallback_title: "C",
            fallback_desc: "",
            version: 1,
            revision: "r",
        },
        &ok_spec,
        &[src.clone()],
        None,
        kernel_data::view_engine::ViewExecLimits {
            timeout_ms: 5_000,
            max_eval_rows: 2,
        },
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
        &kernel_data::view_engine::ViewRunMeta {
            uri: "view://shared/ops/to",
            fallback_title: "TO",
            fallback_desc: "",
            version: 1,
            revision: "r",
        },
        &cross_spec,
        &[big_src],
        None,
        kernel_data::view_engine::ViewExecLimits {
            timeout_ms: 1,
            max_eval_rows: 50_000,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(to_err.diagnostics[0].code, "SQL_TIMEOUT");
}

#[tokio::test]
async fn p1_03_decode_scalar_parquet_rows_fails_closed_at_cap_plus_one_without_truncating() {
    // Construct a 5-row Parquet table where the 5th row modifies PK id=1's value.
    let mat = kernel_data::ingest_tabular_bytes_to_parquet(
        b"id,val\n1,old\n2,b\n3,c\n4,d\n1,updated\n",
        Some("csv"),
        100,
        5_000,
    )
    .await
    .unwrap();

    // cap = 6 (cap - 1 rows): succeeds with all 5 rows
    let ok_above = kernel_data::decode_scalar_parquet_rows(&mat.parquet_bytes, 6)
        .unwrap()
        .expect("5 rows under cap=6 must succeed");
    assert_eq!(ok_above.1.len(), 5);

    // cap = 5 (exact boundary): succeeds with all 5 rows including the trailing PK update!
    let ok_exact = kernel_data::decode_scalar_parquet_rows(&mat.parquet_bytes, 5)
        .unwrap()
        .expect("5 rows at exact cap=5 must succeed");
    assert_eq!(ok_exact.1.len(), 5);
    assert_eq!(ok_exact.1[4]["val"], json!("updated"));

    // cap = 4 (cap + 1 input rows): MUST return explicit Err instead of silently dropping row #5!
    let err_over = kernel_data::decode_scalar_parquet_rows(&mat.parquet_bytes, 4)
        .unwrap()
        .expect_err("P1-03: 5 rows exceeding cap=4 MUST fail closed instead of silently truncating");
    assert!(
        err_over.contains("exceeding the --pk merge limit"),
        "unexpected overflow error: {err_over}"
    );
}

#[tokio::test]
async fn stage_b_kpi_strip_preserves_exact_decimal_precision_for_sum_avg_min_max() {
    let src = parquet_source(
        "d",
        "data://shared/ops/ledger",
        "v1",
        json!([{ "id": 1 }]),
    )
    .await;
    let spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "d": "data://shared/ops/ledger" },
        "queries": {
            "main": {
                "sql": "SELECT CAST('9007199254740993.00' AS DECIMAL(20, 2)) AS amt FROM d UNION ALL SELECT CAST('-9007199254740992.00' AS DECIMAL(20, 2)) AS amt FROM d"
            }
        },
        "blocks": [{
            "id": "k",
            "type": "kpi_strip",
            "query": "main",
            "items": [
                { "label": "Net", "agg": "sum", "column": "amt", "format": "number:2" },
                { "label": "Avg", "agg": "avg", "column": "amt", "format": "number:2" },
                { "label": "Max", "agg": "max", "column": "amt", "format": "number:2" },
                { "label": "Min", "agg": "min", "column": "amt", "format": "number:2" }
            ]
        }]
    }));
    let snap = compile_and_run_view(
        "view://shared/ops/exact_decimal",
        "Exact Decimal KPI",
        "",
        1,
        "rev1",
        &spec,
        &[src],
        None,
    )
    .await
    .unwrap();
    let kpis = &snap.block_kpis["k"];
    assert_eq!(kpis[0].value, json!("1.00"));
    assert_eq!(kpis[1].value, json!("0.50"));
    assert_eq!(kpis[2].value, json!("9007199254740993.00"));
    assert_eq!(kpis[3].value, json!("-9007199254740992.00"));

    // Verify exact sub-cent AVG expansion and half-away-from-zero rounding (0.01 & 0.02 -> "0.015", 0.05/3 -> "0.016667")
    let avg_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "d": "data://shared/ops/ledger" },
        "queries": {
            "half": { "sql": "SELECT CAST('0.01' AS DECIMAL(10, 2)) AS amt FROM d UNION ALL SELECT CAST('0.02' AS DECIMAL(10, 2)) AS amt FROM d" },
            "third": { "sql": "SELECT CAST('0.01' AS DECIMAL(10, 2)) AS amt FROM d UNION ALL SELECT CAST('0.02' AS DECIMAL(10, 2)) AS amt FROM d UNION ALL SELECT CAST('0.02' AS DECIMAL(10, 2)) AS amt FROM d" },
            "neg_third": { "sql": "SELECT CAST('-0.01' AS DECIMAL(10, 2)) AS amt FROM d UNION ALL SELECT CAST('-0.02' AS DECIMAL(10, 2)) AS amt FROM d UNION ALL SELECT CAST('-0.02' AS DECIMAL(10, 2)) AS amt FROM d" }
        },
        "blocks": [
            { "id": "kh", "type": "kpi_strip", "query": "half", "items": [{ "label": "AvgHalf", "agg": "avg", "column": "amt", "format": "percent:2" }] },
            { "id": "kt", "type": "kpi_strip", "query": "third", "items": [{ "label": "AvgThird", "agg": "avg", "column": "amt", "format": "number:2" }] },
            { "id": "kn", "type": "kpi_strip", "query": "neg_third", "items": [{ "label": "AvgNegThird", "agg": "avg", "column": "amt", "format": "number:2" }] }
        ]
    }));
    let src2 = parquet_source("d", "data://shared/ops/ledger", "v1", json!([{ "id": 1 }])).await;
    let avg_snap = compile_and_run_view(
        "view://shared/ops/exact_decimal_avg",
        "Exact Decimal Avg",
        "",
        1,
        "rev2",
        &avg_spec,
        &[src2],
        None,
    )
    .await
    .unwrap();
    assert_eq!(avg_snap.block_kpis["kh"][0].value, json!("0.015"));
    assert_eq!(avg_snap.block_kpis["kt"][0].value, json!("0.016667"));
    assert_eq!(avg_snap.block_kpis["kn"][0].value, json!("-0.016667"));

    // Verify DECIMAL(38, 19) (scale > 18) and huge DECIMAL(38, 2) sums exceeding i128 stay exact without f64 fallback
    let hi_spec = parse_spec(json!({
        "schema_v": 1,
        "inputs": { "d": "data://shared/ops/ledger" },
        "queries": {
            "d38_19": {
                "sql": "SELECT CAST('9007199254740993.0000000000000000000' AS DECIMAL(38, 19)) AS amt FROM d UNION ALL SELECT CAST('-9007199254740992.0000000000000000000' AS DECIMAL(38, 19)) AS amt FROM d"
            },
            "huge_sum": {
                "sql": "SELECT CAST('999999999999999999999999999999999999.99' AS DECIMAL(38, 2)) AS amt FROM d UNION ALL SELECT CAST('999999999999999999999999999999999999.99' AS DECIMAL(38, 2)) AS amt FROM d"
            }
        },
        "blocks": [
            {
                "id": "hi19",
                "type": "kpi_strip",
                "query": "d38_19",
                "items": [
                    { "label": "Net19", "agg": "sum", "column": "amt", "format": "number:2" },
                    { "label": "Avg19", "agg": "avg", "column": "amt", "format": "number:2" },
                    { "label": "Max19", "agg": "max", "column": "amt", "format": "number:2" },
                    { "label": "Min19", "agg": "min", "column": "amt", "format": "number:2" }
                ]
            },
            {
                "id": "huge",
                "type": "kpi_strip",
                "query": "huge_sum",
                "items": [
                    { "label": "HugeSum", "agg": "sum", "column": "amt", "format": "number:2" },
                    { "label": "HugeAvg", "agg": "avg", "column": "amt", "format": "number:2" }
                ]
            }
        ]
    }));
    let src3 = parquet_source("d", "data://shared/ops/ledger", "v1", json!([{ "id": 1 }])).await;
    let hi_snap = compile_and_run_view(
        "view://shared/ops/exact_decimal_38",
        "Exact Decimal 38",
        "",
        1,
        "rev3",
        &hi_spec,
        &[src3],
        None,
    )
    .await
    .unwrap();
    assert_eq!(hi_snap.block_kpis["hi19"][0].value, json!("1.0000000000000000000"));
    assert_eq!(hi_snap.block_kpis["hi19"][1].value, json!("0.5000000000000000000"));
    assert_eq!(hi_snap.block_kpis["hi19"][2].value, json!("9007199254740993.0000000000000000000"));
    assert_eq!(hi_snap.block_kpis["hi19"][3].value, json!("-9007199254740992.0000000000000000000"));
    assert_eq!(hi_snap.block_kpis["huge"][0].value, json!("1999999999999999999999999999999999999.98"));
    assert_eq!(hi_snap.block_kpis["huge"][1].value, json!("999999999999999999999999999999999999.99"));
}
