use kernel_data::{
    execute_analytical_sql, execute_analytical_sql_with_memory_limit,
    extract_referenced_sql_tables, ingest_tabular_bytes_to_parquet, AnalyticalFormat,
    AnalyticalTableSource,
};
use serde_json::json;
use tempfile::tempdir;

async fn seed_parquet_source(
    dir: &std::path::Path,
    table: &str,
    count: usize,
) -> AnalyticalTableSource {
    let mut lines = String::new();
    for i in 0..count {
        lines.push_str(
            &json!({
                "service": format!("svc-{:04}", i),
                "p99_ms": 100.0 + (i % 500) as f64,
                "payload": format!("demo-lab-payload-{:06}-padding-abcdefgh", i),
            })
            .to_string(),
        );
        lines.push('\n');
    }
    let out = ingest_tabular_bytes_to_parquet(lines.as_bytes(), Some("jsonl"), count + 10, 10_000)
        .await
        .unwrap();
    let path = dir.join(format!("{}.parquet", table));
    std::fs::write(&path, &out.parquet_bytes).unwrap();
    AnalyticalTableSource {
        table_name: table.into(),
        asset_id: None,
        asset_uri: Some(format!("data://shared/demo-lab/{}", table)),
        title: table.into(),
        format: AnalyticalFormat::Parquet,
        location: path.to_string_lossy().to_string(),
        source_kind: "managed_blob".into(),
        publication_id: None,
        content_hash: None,
        narrowed_subpath: false,
    }
}

#[tokio::test]
async fn l1_datafusion_lazy_table_registration_skips_unused_tables_and_enforces_memory_pool() {
    let dir = tempdir().unwrap();
    let small_src = seed_parquet_source(dir.path(), "small_metrics", 10).await;
    let heavy_src = seed_parquet_source(dir.path(), "unused_heavy_metrics", 4_500).await;
    let sources = vec![small_src, heavy_src];

    // 1. AST extraction handles CTEs, quoted identifiers, JOINs, and constant SELECTs
    let refs = extract_referenced_sql_tables(
        "WITH top_svc AS (SELECT service, p99_ms FROM \"small_metrics\") SELECT * FROM top_svc",
    )
    .unwrap();
    assert!(refs.contains("small_metrics"));
    assert!(!refs.contains("unused_heavy_metrics"));
    assert!(extract_referenced_sql_tables("SELECT 1 AS ok").unwrap().is_empty());

    // 2. Querying `small_metrics` MUST bind ONLY `small_metrics` and skip `unused_heavy_metrics`
    let res = execute_analytical_sql(
        &sources,
        "SELECT service, p99_ms FROM small_metrics ORDER BY p99_ms ASC LIMIT 5",
        10,
        10_000,
    )
    .await
    .unwrap();
    assert_eq!(res.row_count, 5);
    assert_eq!(res.bound_tables, vec!["small_metrics".to_string()]);

    // 3. Constant query `SELECT 1` registers zero tables
    let const_res = execute_analytical_sql(&sources, "SELECT 1 AS ok", 10, 10_000)
        .await
        .unwrap();
    assert!(const_res.bound_tables.is_empty());

    // 4. Tight DataFusion memory pool returns a controlled error on memory-intensive sort/group
    //    instead of unbounded allocation / OOM
    let tight = execute_analytical_sql_with_memory_limit(
        &sources,
        "SELECT service, COUNT(*) AS c, MAX(payload) AS p FROM unused_heavy_metrics GROUP BY service ORDER BY p DESC",
        50,
        10_000,
        16 * 1024,
    )
    .await;
    assert!(
        tight.is_err(),
        "16 KiB memory pool must reject heavy GROUP BY / ORDER BY cleanly"
    );
    let err_msg = tight.unwrap_err().to_string().to_ascii_lowercase();
    assert!(
        err_msg.contains("memory") || err_msg.contains("resources exhausted"),
        "expected memory-limit error, got: {}",
        err_msg
    );
}

#[tokio::test]
async fn p2_10_view_engine_rejects_unverified_base_coverage_and_non_scalar_sql_assertions() {
    use datafusion::arrow::array::{Int64Array, StringArray};
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    use datafusion::arrow::record_batch::RecordBatch;
    use datafusion::parquet::arrow::ArrowWriter;
    use kernel_core::view::{validate_view_spec_str, ViewMount};
    use kernel_data::view_engine::{compile_and_run_view, ViewInputSource, ViewSourceData};
    use std::sync::Arc;

    let schema = Arc::new(Schema::new(vec![
        Field::new("service", DataType::Utf8, false),
        Field::new("p99_ms", DataType::Int64, false),
    ]));
    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![
            Arc::new(StringArray::from(vec!["svc-a", "svc-b"])),
            Arc::new(Int64Array::from(vec![120, 180])),
        ],
    )
    .unwrap();
    let mut parquet_bytes = Vec::new();
    {
        let mut w = ArrowWriter::try_new(&mut parquet_bytes, schema, None).unwrap();
        w.write(&batch).unwrap();
        w.close().unwrap();
    }
    let sources = vec![ViewInputSource {
        alias: "metrics".into(),
        asset_uri: "data://demo-lab/metrics".into(),
        version: "v1".into(),
        blake3_hash: "0123456789abcdef".into(),
        data: ViewSourceData::ParquetBytes(parquet_bytes),
    }];

    // 1. `base_coverage` with NO bound `data_table` block MUST fail compile (never silently pass green!)
    let missing_rk_json = json!({
        "schema_v": 1,
        "title": "Missing Row Key View",
        "inputs": { "metrics": "data://demo-lab/metrics" },
        "queries": {
            "summary": {
                "sql": "SELECT service, p99_ms FROM metrics",
                "base_coverage": { "input": "metrics" }
            }
        },
        "blocks": [{
            "type": "kpi_strip",
            "id": "kpis",
            "query": "summary",
            "items": [{ "label": "Count", "column": "p99_ms", "agg": "count" }]
        }]
    })
    .to_string();
    let (spec_missing_rk, _) = validate_view_spec_str(&missing_rk_json, ViewMount::Nav).unwrap();
    let err_rep = compile_and_run_view(
        "view://nav/missing-rk",
        "Missing Row Key",
        "",
        1,
        "rev1",
        &spec_missing_rk,
        &sources,
        None,
    )
    .await
    .unwrap_err();
    assert!(
        err_rep
            .diagnostics
            .iter()
            .any(|d| d.code == "BASE_COVERAGE_MISSING_ROW_KEY"),
        "expected BASE_COVERAGE_MISSING_ROW_KEY, got {:?}",
        err_rep.diagnostics
    );

    // 2. `sql_scalar_assert` returning multiple rows OR multiple columns MUST fail (not silently pick cell[0,0])
    let bad_shape_json = json!({
        "schema_v": 1,
        "title": "Scalar Shape Guard View",
        "inputs": { "metrics": "data://demo-lab/metrics" },
        "queries": {
            "summary": {
                "sql": "SELECT service, p99_ms FROM metrics",
                "assertions": [
                    {
                        "id": "multi_row_scalar",
                        "severity": "error",
                        "target": "__result",
                        "rule": {
                            "type": "sql_scalar_assert",
                            "sql": "SELECT p99_ms FROM __result ORDER BY p99_ms ASC",
                            "op": "<=",
                            "value": 150
                        }
                    },
                    {
                        "id": "multi_col_scalar",
                        "severity": "error",
                        "target": "__result",
                        "rule": {
                            "type": "sql_scalar_assert",
                            "sql": "SELECT COUNT(*), MAX(p99_ms) FROM __result",
                            "op": "==",
                            "value": 2
                        }
                    }
                ]
            }
        },
        "blocks": [{
            "type": "data_table",
            "id": "tbl",
            "query": "summary",
            "row_key": ["service"],
            "columns": [
                { "key": "service", "label": "Service" },
                { "key": "p99_ms", "label": "P99 ms" }
            ]
        }]
    })
    .to_string();
    let (spec_shape, _) = validate_view_spec_str(&bad_shape_json, ViewMount::Nav).unwrap();
    let snap = compile_and_run_view(
        "view://nav/scalar-shape",
        "Scalar Shape",
        "",
        1,
        "rev1",
        &spec_shape,
        &sources,
        None,
    )
    .await
    .unwrap();
    assert!(!snap.passed, "multi-row and multi-col scalar assertions must fail");
    assert_eq!(snap.error_failures, 2);
    let assertions = &snap.queries["summary"].assertions;
    let mr = assertions.iter().find(|a| a.id == "multi_row_scalar").unwrap();
    let mc = assertions.iter().find(|a| a.id == "multi_col_scalar").unwrap();
    assert!(!mr.passed && mr.detail.contains("2 row(s), 1 column(s)"));
    assert!(!mc.passed && mc.detail.contains("1 row(s), 2 column(s)"));
}
