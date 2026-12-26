use crate::*;
use serde_json::json;

#[tokio::test]
async fn tabular_ingest_and_parquet_diff_cover_all_formats_stats_and_errors() {
    // Error branches
    assert!(ingest_tabular_bytes_to_parquet(b"", None, 100, 5000).await.is_err());
    assert!(ingest_tabular_bytes_to_parquet(&[0xff, 0x00, 0xfe], None, 100, 5000)
        .await
        .is_err());
    assert!(ingest_tabular_bytes_to_parquet(&[0xff, 0xfe], Some("json"), 100, 5000)
        .await
        .is_err());
    assert!(ingest_tabular_bytes_to_parquet(b"not-json", Some("json"), 100, 5000)
        .await
        .is_err());
    assert!(ingest_tabular_bytes_to_parquet(b"[bad", None, 100, 5000)
        .await
        .is_err());
    assert!(ingest_tabular_bytes_to_parquet(b"[]", None, 100, 5000)
        .await
        .is_err());
    assert!(ingest_tabular_bytes_to_parquet(b"[1, 2]", None, 100, 5000)
        .await
        .is_err());

    // 1. JSON array -> Parquet v1 (with null_count & numeric min/max)
    let v1_json = br#"[
        {"service": "ALPHA", "p99_ms": 1.2, "note": "base"},
        {"service": "BETA", "p99_ms": 1.8, "note": null},
        {"service": "DELTA", "p99_ms": 0.9, "note": "drop"}
    ]"#;
    let p_v1 = ingest_tabular_bytes_to_parquet(v1_json, None, 100, 5000)
        .await
        .unwrap();
    assert_eq!(p_v1.row_count, 3);

    // Exact row cap succeeds; overflowing row cap errors (never silently drops rows) + 0ms timeout error
    let exact = ingest_tabular_bytes_to_parquet(v1_json, Some("json"), 3, 5000)
        .await
        .unwrap();
    assert_eq!(exact.row_count, 3);
    let overflow = ingest_tabular_bytes_to_parquet(v1_json, Some("json"), 2, 5000).await;
    assert!(overflow.is_err());
    assert!(overflow
        .unwrap_err()
        .to_string()
        .contains("exceeds maximum row limit"));
    assert!(ingest_tabular_bytes_to_parquet(v1_json, None, 100, 0)
        .await
        .is_err());
    // Diff fails closed when either snapshot exceeds row limit instead of returning row_delta = 0
    let diff_overflow =
        diff_parquet_bytes_with_limit(&p_v1.parquet_bytes, &p_v1.parquet_bytes, &[], 2);
    assert!(diff_overflow.is_err());
    assert!(diff_overflow
        .unwrap_err()
        .to_string()
        .contains("exceeds maximum row limit"));

    // 2. Auto-detected CSV, explicit CSV, auto-detected TSV, explicit TSV, JSONL, and Parquet re-ingest
    let csv_auto = ingest_tabular_bytes_to_parquet(b"service,p99_ms\nALPHA,1.5\n", None, 100, 5000)
        .await
        .unwrap();
    assert_eq!(csv_auto.row_count, 1);
    let csv_exp =
        ingest_tabular_bytes_to_parquet(b"service,p99_ms\nALPHA,1.5\n", Some("csv"), 100, 5000)
            .await
            .unwrap();
    assert_eq!(csv_exp.row_count, 1);
    let tsv_auto = ingest_tabular_bytes_to_parquet(b"service\tp99_ms\nALPHA\t1.5\n", None, 100, 5000)
        .await
        .unwrap();
    assert_eq!(tsv_auto.row_count, 1);
    let tsv_exp =
        ingest_tabular_bytes_to_parquet(b"service\tp99_ms\nALPHA\t1.5\n", Some("tsv"), 100, 5000)
            .await
            .unwrap();
    assert_eq!(tsv_exp.row_count, 1);
    let pq_re = ingest_tabular_bytes_to_parquet(&p_v1.parquet_bytes, None, 100, 5000)
        .await
        .unwrap();
    assert_eq!(pq_re.row_count, 3);

    // 3. JSONL -> Parquet v2 (ALPHA modified, BETA unchanged, DELTA removed, GAMMA added, +cache_hit_rate added, -note removed)
    let v2_jsonl = concat!(
        "{\"service\":\"ALPHA\",\"p99_ms\":2.4,\"cache_hit_rate\":0.91}\n",
        "{\"service\":\"BETA\",\"p99_ms\":1.8,\"cache_hit_rate\":0.88}\n",
        "{\"service\":\"GAMMA\",\"p99_ms\":2.1,\"cache_hit_rate\":0.95}\n"
    );
    let p_v2 = ingest_tabular_bytes_to_parquet(v2_jsonl.as_bytes(), None, 100, 5000)
        .await
        .unwrap();
    assert_eq!(p_v2.row_count, 3);

    // Keyed diff, unkeyed diff, and missing join-key error
    assert!(
        diff_parquet_bytes(&p_v1.parquet_bytes, &p_v2.parquet_bytes, &["missing".into()])
            .is_err()
    );
    let unkeyed = diff_parquet_bytes(&p_v1.parquet_bytes, &p_v2.parquet_bytes, &[]).unwrap();
    assert!(unkeyed["keyed_diff"].is_null());
    assert_eq!(unkeyed["added_columns"], json!(["cache_hit_rate"]));
    assert_eq!(unkeyed["removed_columns"], json!(["note"]));

    let keyed =
        diff_parquet_bytes(&p_v1.parquet_bytes, &p_v2.parquet_bytes, &["service".into()]).unwrap();
    assert_eq!(keyed["keyed_diff"]["added_keys"], json!(1));
    assert_eq!(keyed["keyed_diff"]["removed_keys"], json!(1));
    assert_eq!(keyed["keyed_diff"]["modified_keys"], json!(1));
    assert_eq!(keyed["keyed_diff"]["unchanged_keys"], json!(1));
    assert!(!keyed["numeric_shifts"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn readonly_sql_sandbox_blocks_explain_analyze_copy_and_where_file_readers() {
    let dir = tempfile::tempdir().unwrap();
    let escape_file = dir.path().join("must_not_exist.csv");
    let copy_sql = format!(
        "EXPLAIN ANALYZE COPY (SELECT 1 AS a) TO '{}'",
        escape_file.display()
    );
    assert!(validate_readonly_sql(&copy_sql).is_err());
    assert!(execute_analytical_sql(&[], &copy_sql, 10, 5000).await.is_err());
    assert!(!escape_file.exists());

    let explain_copy = format!(
        "EXPLAIN COPY (SELECT 1 AS a) TO '{}'",
        escape_file.display()
    );
    assert!(validate_readonly_sql(&explain_copy).is_err());
    assert!(validate_readonly_sql("EXPLAIN SELECT 1 AS a").is_ok());

    // View AST security also blocks read_parquet / read_csv inside WHERE & HAVING
    assert!(view_engine::validate_strict_view_query_sql(
        "SELECT id FROM t WHERE id IN (SELECT id FROM read_parquet('/tmp/x.parquet'))",
    )
    .is_err());
    assert!(view_engine::validate_strict_view_query_sql(
        "SELECT id FROM t GROUP BY id HAVING COUNT(*) > (SELECT COUNT(*) FROM read_csv('/tmp/x.csv'))",
    )
    .is_err());
}

#[tokio::test]
async fn keyed_diff_rejects_duplicate_keys_and_deduplicates_duplicate_sources() {
    // 1. Keyed diff rejects duplicate join keys in left OR right inputs and handles delimiter chars cleanly
    let unique_pq = ingest_tabular_bytes_to_parquet(
        br#"[{"a":"x|y","b":"z","v":1},{"a":"x","b":"y|z","v":2}]"#,
        Some("json"),
        100,
        5000,
    )
    .await
    .unwrap();
    let unique_v2 = ingest_tabular_bytes_to_parquet(
        br#"[{"a":"x|y","b":"z","v":10},{"a":"x","b":"y|z","v":2}]"#,
        Some("json"),
        100,
        5000,
    )
    .await
    .unwrap();
    let diff_ok = diff_parquet_bytes(
        &unique_pq.parquet_bytes,
        &unique_v2.parquet_bytes,
        &["a".into(), "b".into()],
    )
    .unwrap();
    assert_eq!(diff_ok["keyed_diff"]["modified_keys"], json!(1));
    assert_eq!(diff_ok["keyed_diff"]["unchanged_keys"], json!(1));

    let dup_pq = ingest_tabular_bytes_to_parquet(
        br#"[{"a":"k1","b":"z","v":1},{"a":"k1","b":"z","v":2}]"#,
        Some("json"),
        100,
        5000,
    )
    .await
    .unwrap();
    let err_left = diff_parquet_bytes(
        &dup_pq.parquet_bytes,
        &unique_pq.parquet_bytes,
        &["a".into(), "b".into()],
    )
    .unwrap_err();
    assert!(err_left.to_string().contains("duplicate join key"));
    let err_right = diff_parquet_bytes(
        &unique_pq.parquet_bytes,
        &dup_pq.parquet_bytes,
        &["a".into(), "b".into()],
    )
    .unwrap_err();
    assert!(err_right.to_string().contains("duplicate join key"));

    // 2. Duplicate AnalyticalTableSource entries with the same table_name register cleanly (first wins)
    let dir = tempfile::tempdir().unwrap();
    let pq_path = dir.path().join("mat.parquet");
    let mat_pq = ingest_tabular_bytes_to_parquet(
        br#"[{"val":42}]"#,
        Some("json"),
        100,
        5000,
    )
    .await
    .unwrap();
    std::fs::write(&pq_path, &mat_pq.parquet_bytes).unwrap();
    let src = AnalyticalTableSource {
        table_name: "crystallized_output".into(),
        asset_id: None,
        asset_uri: Some("data://ws/test/out".into()),
        title: "Materialized Output".into(),
        format: AnalyticalFormat::Parquet,
        location: pq_path.to_string_lossy().to_string(),
        source_kind: "local_fs".into(),
        publication_id: None,
        content_hash: None,
        narrowed_subpath: false,
    };
    let res = execute_analytical_sql(&[src.clone(), src], "SELECT val FROM crystallized_output", 10, 5000)
        .await
        .unwrap();
    assert_eq!(res.rows, vec![json!({"val": 42})]);
}

#[test]
fn p2_06_keyed_diff_distinguishes_null_nan_and_signed_infinities() {
    use datafusion::arrow::array::{Float64Array, RecordBatch, StringArray};
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    use datafusion::parquet::arrow::ArrowWriter;
    use std::sync::Arc;

    let write_pq = |vals: Vec<Option<f64>>| -> Vec<u8> {
        let schema = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Utf8, false),
            Field::new("metric", DataType::Float64, true),
        ]));
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![
                Arc::new(StringArray::from(vec!["k1", "k2", "k3"])),
                Arc::new(Float64Array::from(vals)),
            ],
        )
        .unwrap();
        let mut buf = Vec::new();
        let mut w = ArrowWriter::try_new(&mut buf, schema, None).unwrap();
        w.write(&batch).unwrap();
        w.close().unwrap();
        buf
    };

    let left = write_pq(vec![None, Some(f64::INFINITY), Some(f64::NAN)]);
    let right = write_pq(vec![Some(f64::NAN), Some(f64::NEG_INFINITY), Some(f64::NAN)]);
    let diff = diff_parquet_bytes(&left, &right, &["id".into()]).unwrap();
    assert_eq!(diff["keyed_diff"]["modified_keys"], json!(2));
    assert_eq!(diff["keyed_diff"]["unchanged_keys"], json!(1));
}
