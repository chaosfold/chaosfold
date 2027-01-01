use crate::sql_guard::{arrow_cell_to_json, arrow_cell_to_json_strict};
use crate::*;
use datafusion::arrow::array::{
    ArrayRef, BinaryArray, BooleanArray, Date32Array, Decimal128Array, Decimal256Array,
    Float16Array, Float32Array, Float64Array, Int16Array, Int32Array, Int64Array, Int8Array,
    LargeStringArray, StringArray, StringViewArray, UInt16Array, UInt32Array, UInt64Array,
    UInt8Array,
};
use datafusion::arrow::datatypes::{
    i256, ArrowPrimitiveType, DataType, Field, Float16Type, Schema,
};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::parquet::arrow::ArrowWriter;
use serde_json::{json, Value};
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;

#[test]
fn validates_readonly_sql_names_and_formats() {
    assert!(validate_readonly_sql("SELECT 1").is_ok());
    assert!(validate_readonly_sql("WITH cte AS (SELECT 1 AS a) SELECT * FROM cte").is_ok());
    assert!(validate_readonly_sql("EXPLAIN SELECT 1").is_ok());
    assert!(validate_readonly_sql("   ").is_err());
    assert!(validate_readonly_sql("SELECT FROM").is_err());
    assert!(validate_readonly_sql("SELECT 1; SELECT 2").is_err());
    assert!(validate_readonly_sql("DROP TABLE foo").is_err());
    assert!(validate_readonly_sql("DELETE FROM foo").is_err());
    assert!(validate_readonly_sql("INSERT INTO foo VALUES (1)").is_err());
    assert!(validate_readonly_sql("CREATE TABLE foo (x INT)").is_err());

    assert_eq!(sanitize_sql_table_name("Telemetry Live Parquet (v1)"), "telemetry_live_parquet_v1");
    assert_eq!(sanitize_sql_table_name("2026_metrics.parquet"), "t_2026_metrics_parquet");
    assert_eq!(sanitize_sql_table_name("!!!"), "asset");
    assert_eq!(sanitize_sql_table_name(&"a".repeat(80)).len(), 60);

    assert_eq!(
        detect_analytical_format("s3://bkt/a.parquet?sig=1", "raw_blob"),
        Some(AnalyticalFormat::Parquet)
    );
    assert_eq!(
        detect_analytical_format("/data/prefix/", "parquet_dataset"),
        Some(AnalyticalFormat::Parquet)
    );
    assert_eq!(
        detect_analytical_format("/tmp/a.csv", "raw_blob"),
        Some(AnalyticalFormat::Csv)
    );
    assert_eq!(
        detect_analytical_format("/tmp/a.tsv", "raw_blob"),
        Some(AnalyticalFormat::Tsv)
    );
    assert_eq!(
        detect_analytical_format("/tmp/a.jsonl", "raw_blob"),
        Some(AnalyticalFormat::Jsonl)
    );
    assert_eq!(
        detect_analytical_format("/tmp/a.ndjson", "raw_blob"),
        Some(AnalyticalFormat::Jsonl)
    );
    assert_eq!(detect_analytical_format("/tmp/a.pdf", "raw_blob"), None);
}

#[test]
fn covers_arrow_cell_conversions() {
    let i8_arr: ArrayRef = Arc::new(Int8Array::from(vec![Some(-4)]));
    let i16_arr: ArrayRef = Arc::new(Int16Array::from(vec![Some(-16)]));
    let i32_arr: ArrayRef = Arc::new(Int32Array::from(vec![Some(3)]));
    let i64_arr: ArrayRef = Arc::new(Int64Array::from(vec![Some(7), None]));
    let u8_arr: ArrayRef = Arc::new(UInt8Array::from(vec![Some(8)]));
    let u16_arr: ArrayRef = Arc::new(UInt16Array::from(vec![Some(16)]));
    let u32_arr: ArrayRef = Arc::new(UInt32Array::from(vec![Some(32)]));
    let u64_arr: ArrayRef = Arc::new(UInt64Array::from(vec![Some(9)]));
    let f16_arr: ArrayRef = Arc::new(Float16Array::from(vec![
        Some(<Float16Type as ArrowPrimitiveType>::Native::from_f32(1.5)),
        Some(<Float16Type as ArrowPrimitiveType>::Native::NAN),
    ]));
    let f64_arr: ArrayRef = Arc::new(Float64Array::from(vec![Some(1.5), Some(f64::NAN)]));
    let f32_arr: ArrayRef = Arc::new(Float32Array::from(vec![Some(2.5f32), Some(f32::INFINITY)]));
    let dec_arr: ArrayRef = Arc::new(
        Decimal128Array::from(vec![Some(12345i128)])
            .with_precision_and_scale(10, 2)
            .unwrap(),
    );
    let bool_arr: ArrayRef = Arc::new(BooleanArray::from(vec![Some(true)]));
    let str_arr: ArrayRef = Arc::new(StringArray::from(vec![Some("hi")]));
    let lstr_arr: ArrayRef = Arc::new(LargeStringArray::from(vec![Some("big")]));
    let vstr_arr: ArrayRef = Arc::new(StringViewArray::from(vec![Some("view")]));
    let date_arr: ArrayRef = Arc::new(Date32Array::from(vec![Some(0)]));

    assert_eq!(arrow_cell_to_json(&i8_arr, 0), json!(-4));
    assert_eq!(arrow_cell_to_json(&i16_arr, 0), json!(-16));
    assert_eq!(arrow_cell_to_json(&i32_arr, 0), json!(3));
    assert_eq!(arrow_cell_to_json(&i64_arr, 0), json!(7));
    assert_eq!(arrow_cell_to_json(&i64_arr, 1), Value::Null);
    assert_eq!(arrow_cell_to_json(&u8_arr, 0), json!(8));
    assert_eq!(arrow_cell_to_json(&u16_arr, 0), json!(16));
    assert_eq!(arrow_cell_to_json(&u32_arr, 0), json!(32));
    assert_eq!(arrow_cell_to_json(&u64_arr, 0), json!(9));
    assert_eq!(arrow_cell_to_json(&f16_arr, 0), json!(1.5));
    assert_eq!(arrow_cell_to_json(&f16_arr, 1), Value::Null);
    assert_eq!(arrow_cell_to_json(&f64_arr, 0), json!(1.5));
    assert_eq!(arrow_cell_to_json(&f64_arr, 1), Value::Null);
    assert_eq!(arrow_cell_to_json(&f32_arr, 0), json!(2.5));
    assert_eq!(arrow_cell_to_json(&f32_arr, 1), Value::Null);
    assert_eq!(arrow_cell_to_json(&dec_arr, 0), json!("123.45"));
    assert_eq!(arrow_cell_to_json(&bool_arr, 0), json!(true));
    assert_eq!(arrow_cell_to_json(&str_arr, 0), json!("hi"));
    assert_eq!(arrow_cell_to_json(&lstr_arr, 0), json!("big"));
    assert_eq!(arrow_cell_to_json(&vstr_arr, 0), json!("view"));
    assert_eq!(arrow_cell_to_json(&date_arr, 0), json!("1970-01-01"));

    // Strict lossless conversion preserves finite floats/nulls and rejects NaN/Inf with field+row!
    assert_eq!(arrow_cell_to_json_strict(&i64_arr, "id", 1, 1).unwrap(), Value::Null);
    assert_eq!(arrow_cell_to_json_strict(&f64_arr, "val", 0, 0).unwrap(), json!(1.5));
    assert!(arrow_cell_to_json_strict(&f64_arr, "val", 1, 5000)
        .unwrap_err()
        .contains("at row 5000"));
    assert!(arrow_cell_to_json_strict(&f32_arr, "f32_col", 1, 1)
        .unwrap_err()
        .contains("f32_col"));
    assert!(arrow_cell_to_json_strict(&f16_arr, "f16_col", 1, 1)
        .unwrap_err()
        .contains("f16_col"));
}

fn write_batch_to_parquet(batch: &RecordBatch) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut writer = ArrowWriter::try_new(&mut buf, batch.schema(), None).unwrap();
    writer.write(batch).unwrap();
    writer.close().unwrap();
    buf
}

#[tokio::test]
async fn p1_06_and_p2_02_arrow_full_scalar_diff_stats_and_non_finite_float_pk_guard() {
    // 1. P2-02: UInt32(7) vs Int64(7) as keyed diff join key MUST match as unchanged,
    //    and narrow integer/float columns produce numeric summary stats & mean shifts!
    let left_schema = Arc::new(Schema::new(vec![
        Field::new("id", DataType::UInt32, false),
        Field::new("score_i16", DataType::Int16, false),
        Field::new("ratio_f16", DataType::Float16, false),
    ]));
    let left_batch = RecordBatch::try_new(
        left_schema,
        vec![
            Arc::new(UInt32Array::from(vec![7u32])),
            Arc::new(Int16Array::from(vec![10i16])),
            Arc::new(Float16Array::from(vec![
                <Float16Type as ArrowPrimitiveType>::Native::from_f32(1.5),
            ])),
        ],
    )
    .unwrap();
    let right_schema = Arc::new(Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("score_i16", DataType::Int16, false),
        Field::new("ratio_f16", DataType::Float16, false),
    ]));
    let right_batch = RecordBatch::try_new(
        right_schema,
        vec![
            Arc::new(Int64Array::from(vec![7i64])),
            Arc::new(Int16Array::from(vec![10i16])),
            Arc::new(Float16Array::from(vec![
                <Float16Type as ArrowPrimitiveType>::Native::from_f32(1.5),
            ])),
        ],
    )
    .unwrap();
    let left_pq = write_batch_to_parquet(&left_batch);
    let right_pq = write_batch_to_parquet(&right_batch);

    let diff = diff_parquet_bytes(&left_pq, &right_pq, &["id".to_string()]).unwrap();
    assert_eq!(diff["keyed_diff"]["added_keys"], 0);
    assert_eq!(diff["keyed_diff"]["removed_keys"], 0);
    assert_eq!(diff["keyed_diff"]["modified_keys"], 0);
    assert_eq!(diff["keyed_diff"]["unchanged_keys"], 1);
    let shifts = diff["numeric_shifts"].as_array().unwrap();
    assert!(shifts.iter().any(|s| s["column"] == "score_i16"));
    assert!(shifts.iter().any(|s| s["column"] == "ratio_f16"));

    // Ingesting UInt32/Int16/Float16 produces numeric min/max stats
    let mat_narrow = ingest_tabular_bytes_to_parquet(&left_pq, Some("parquet"), 100, 5_000)
        .await
        .unwrap();
    let fields = mat_narrow.schema_json["fields"].as_array().unwrap();
    let id_field = fields.iter().find(|f| f["name"] == "id").unwrap();
    assert_eq!(id_field["min"], 7.0);
    assert_eq!(id_field["max"], 7.0);

    // 2. P1-06: Parquet containing NaN/±Inf MUST NOT be silently converted to NULL by
    //    `decode_scalar_parquet_rows` (used by `--pk` merge), and ingest `null_count`
    //    MUST NOT falsely count real NaN values as SQL NULL!
    let nan_schema = Arc::new(Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("value", DataType::Float64, true),
    ]));
    let nan_batch = RecordBatch::try_new(
        nan_schema,
        vec![
            Arc::new(Int64Array::from(vec![1i64, 2i64, 3i64])),
            Arc::new(Float64Array::from(vec![Some(f64::NAN), Some(12.5), None])),
        ],
    )
    .unwrap();
    let nan_pq = write_batch_to_parquet(&nan_batch);
    let mat_nan = ingest_tabular_bytes_to_parquet(&nan_pq, Some("parquet"), 100, 5_000)
        .await
        .unwrap();
    let val_field = mat_nan.schema_json["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "value")
        .unwrap();
    assert_eq!(
        val_field["null_count"], 1,
        "only the true SQL NULL row (id=3) should increment null_count, not NaN (id=1)"
    );
    let pk_err = decode_scalar_parquet_rows(&nan_pq, 100)
        .unwrap()
        .expect_err("P1-06: decode_scalar_parquet_rows MUST reject NaN instead of turning it into NULL");
    assert!(pk_err.contains("non-finite float"));
    assert!(pk_err.contains("value"));

    // 3. Binary columns MUST also fail closed in `ensure_scalar_parquet_schema`
    let bin_schema = Arc::new(Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("raw", DataType::Binary, false),
    ]));
    let bin_batch = RecordBatch::try_new(
        bin_schema,
        vec![
            Arc::new(Int64Array::from(vec![1i64])),
            Arc::new(BinaryArray::from_vec(vec![b"\x01\x02"])),
        ],
    )
    .unwrap();
    let bin_pq = write_batch_to_parquet(&bin_batch);
    let bin_err = decode_scalar_parquet_rows(&bin_pq, 100)
        .unwrap()
        .expect_err("Binary column must fail closed before JSONL round-trip");
    assert!(bin_err.contains("binary column 'raw'"));
}

#[tokio::test]
async fn ensure_scalar_parquet_schema_accepts_scalar_and_rejects_nested() {
    let scalar_pq = ingest_tabular_bytes_to_parquet(
        b"{\"service\":\"api\",\"p99_ms\":12.5}\n",
        Some("jsonl"),
        100,
        5_000,
    )
    .await
    .unwrap();
    assert_eq!(ensure_scalar_parquet_schema(&scalar_pq.parquet_bytes).unwrap(), None);
    let nested_pq = ingest_tabular_bytes_to_parquet(
        b"{\"service\":\"api\",\"tags\":[\"edge\",\"v1\"]}\n",
        Some("jsonl"),
        100,
        5_000,
    )
    .await
    .unwrap();
    let nested_msg = ensure_scalar_parquet_schema(&nested_pq.parquet_bytes)
        .unwrap()
        .expect("nested schema message");
    assert!(nested_msg.contains("only supports scalar columns"));
}

#[tokio::test]
async fn unified_sql_joins_parquet_csv_tsv_jsonl_dir_and_materializes() {
    let dir = tempdir().unwrap();

    // 1. Managed Parquet source
    let scores_pq = ingest_tabular_bytes_to_parquet(
        br#"[{"service":"SVC-A","rank":1,"score":0.95},{"service":"SVC-B","rank":2,"score":0.82}]"#,
        Some("json"),
        100,
        5_000,
    )
    .await
    .unwrap();
    let scores_path = dir.path().join("scores.parquet");
    fs::write(&scores_path, &scores_pq.parquet_bytes).unwrap();

    // 2. Local CSV, TSV, JSONL files
    let csv_path = dir.path().join("latencies.csv");
    fs::write(&csv_path, "service,p99_ms\nSVC-A,142.5\nSVC-B,195.0\nSVC-C,228.0\n").unwrap();
    let csv_dir = dir.path().join("csv_dir");
    fs::create_dir_all(&csv_dir).unwrap();
    fs::write(csv_dir.join("part0.csv"), "service,tier\nSVC-A,Core\nSVC-B,Core\n").unwrap();

    let tsv_path = dir.path().join("notes.tsv");
    fs::write(&tsv_path, "service\ttag\nSVC-A\ttier_one\n").unwrap();

    let jsonl_path = dir.path().join("events.jsonl");
    fs::write(
        &jsonl_path,
        "{\"service\":\"SVC-A\",\"event\":\"deploy\"}\n{\"service\":\"SVC-B\",\"event\":\"scale\"}\n",
    )
    .unwrap();

    let base_sources = vec![
        AnalyticalTableSource {
            table_name: "scores".into(),
            asset_id: None,
            asset_uri: Some("data://shared/demo-lab/scores".into()),
            title: "scores".into(),
            format: AnalyticalFormat::Parquet,
            location: scores_path.to_string_lossy().into(),
            source_kind: "managed_blob".into(),
            publication_id: None,
            content_hash: None,
            narrowed_subpath: false,
        },
        AnalyticalTableSource {
            table_name: "missing_file".into(),
            asset_id: None,
            asset_uri: None,
            title: "missing".into(),
            format: AnalyticalFormat::Csv,
            location: dir.path().join("does_not_exist.csv").to_string_lossy().into(),
            source_kind: "local_fs".into(),
            publication_id: None,
            content_hash: None,
            narrowed_subpath: false,
        },
        AnalyticalTableSource {
            table_name: "latencies".into(),
            asset_id: Some("ast_csv".into()),
            asset_uri: Some("file:///latencies.csv".into()),
            title: "Latencies CSV".into(),
            format: AnalyticalFormat::Csv,
            location: csv_path.to_string_lossy().into(),
            source_kind: "local_fs".into(),
            publication_id: None,
            content_hash: None,
            narrowed_subpath: false,
        },
        AnalyticalTableSource {
            table_name: "tiers".into(),
            asset_id: Some("ast_csv_dir".into()),
            asset_uri: Some("file:///csv_dir".into()),
            title: "Tiers Dir".into(),
            format: AnalyticalFormat::Csv,
            location: csv_dir.to_string_lossy().into(),
            source_kind: "local_fs".into(),
            publication_id: None,
            content_hash: None,
            narrowed_subpath: false,
        },
        AnalyticalTableSource {
            table_name: "notes".into(),
            asset_id: Some("ast_tsv".into()),
            asset_uri: Some("file:///notes.tsv".into()),
            title: "Notes TSV".into(),
            format: AnalyticalFormat::Tsv,
            location: tsv_path.to_string_lossy().into(),
            source_kind: "local_fs".into(),
            publication_id: None,
            content_hash: None,
            narrowed_subpath: false,
        },
        AnalyticalTableSource {
            table_name: "events".into(),
            asset_id: Some("ast_jsonl".into()),
            asset_uri: Some("file:///events.jsonl".into()),
            title: "Events JSONL".into(),
            format: AnalyticalFormat::Jsonl,
            location: jsonl_path.to_string_lossy().into(),
            source_kind: "local_fs".into(),
            publication_id: None,
            content_hash: None,
            narrowed_subpath: false,
        },
    ];

    // 3. Cross-source 5-way JOIN (Parquet + CSV + CSV dir + TSV + JSONL)
    let joined = execute_analytical_sql(
        &base_sources,
        "SELECT s.service, s.score, p.p99_ms, sec.tier, n.tag, e.event
         FROM scores s
         JOIN latencies p ON s.service = p.service
         JOIN tiers sec ON s.service = sec.service
         LEFT JOIN notes n ON s.service = n.service
         JOIN events e ON s.service = e.service
         ORDER BY s.rank ASC",
        10,
        10_000,
    )
    .await
    .unwrap();
    assert_eq!(joined.engine, "datafusion");
    assert_eq!(joined.row_count, 2);
    assert!(!joined.truncated);
    assert_eq!(joined.rows[0]["service"], json!("SVC-A"));
    assert_eq!(joined.rows[0]["p99_ms"], json!(142.5));
    assert_eq!(joined.rows[0]["tag"], json!("tier_one"));
    assert_eq!(joined.rows[1]["tag"], Value::Null);

    // Truncation check (limit = 1 out of 3 rows)
    let trunc = execute_analytical_sql(
        &base_sources,
        "SELECT service FROM latencies ORDER BY service ASC",
        1,
        10_000,
    )
    .await
    .unwrap();
    assert_eq!(trunc.row_count, 1);
    assert!(trunc.truncated);

    // 4. Materialize cross-source JOIN into ZSTD Parquet bytes (both full and capped rows)
    let mat = materialize_sql_to_parquet(
        &base_sources,
        "SELECT s.service, s.score, p.p99_ms FROM scores s JOIN latencies p ON s.service = p.service ORDER BY s.rank ASC",
        100,
        10_000,
    )
    .await
    .unwrap();
    assert_eq!(mat.row_count, 2);
    assert!(!mat.parquet_bytes.is_empty());
    assert_eq!(mat.blake3_hash.len(), 64);

    let mat_overflow = materialize_sql_to_parquet(
        &base_sources,
        "SELECT service FROM latencies ORDER BY service ASC",
        1,
        10_000,
    )
    .await;
    assert!(mat_overflow.is_err());
    assert!(mat_overflow
        .unwrap_err()
        .to_string()
        .contains("exceeds maximum row limit"));

    // Write materialized Parquet into a partitioned directory and query it back via DataFusion!
    let pq_dir = dir.path().join("pq_out");
    fs::create_dir_all(&pq_dir).unwrap();
    let pq_file = pq_dir.join("part-000.parquet");
    fs::write(&pq_file, &mat.parquet_bytes).unwrap();

    let pq_sources = vec![
        AnalyticalTableSource {
            table_name: "pq_single".into(),
            asset_id: None,
            asset_uri: None,
            title: "Parquet Single".into(),
            format: AnalyticalFormat::Parquet,
            location: pq_file.to_string_lossy().into(),
            source_kind: "local_fs".into(),
            publication_id: None,
            content_hash: None,
            narrowed_subpath: false,
        },
        AnalyticalTableSource {
            table_name: "pq_folder".into(),
            asset_id: None,
            asset_uri: None,
            title: "Parquet Folder".into(),
            format: AnalyticalFormat::Parquet,
            location: pq_dir.to_string_lossy().into(),
            source_kind: "local_fs".into(),
            publication_id: None,
            content_hash: None,
            narrowed_subpath: false,
        },
    ];
    let pq_res = execute_analytical_sql(
        &pq_sources,
        "SELECT COUNT(*) AS n, SUM(p99_ms) AS total_p99 FROM pq_folder",
        10,
        10_000,
    )
    .await
    .unwrap();
    assert_eq!(pq_res.rows[0]["n"], json!(2));
    assert_eq!(pq_res.rows[0]["total_p99"], json!(337.5));

    // Exact cap boundary during materialization (2 rows with max_rows = 2)
    let mat_exact = materialize_sql_to_parquet(
        &pq_sources,
        "SELECT service FROM pq_single ORDER BY service ASC",
        2,
        10_000,
    )
    .await
    .unwrap();
    assert_eq!(mat_exact.row_count, 2);

    // In-memory Parquet preview (full, truncated, and invalid bytes)
    let prev_full = preview_parquet_bytes(&mat.parquet_bytes, 50).unwrap();
    assert_eq!(prev_full["preview_kind"], "table");
    assert_eq!(prev_full["total_rows"], 2);
    assert_eq!(prev_full["row_count"], 2);
    assert_eq!(prev_full["truncated"], false);
    let prev_trunc = preview_parquet_bytes(&mat.parquet_bytes, 1).unwrap();
    assert_eq!(prev_trunc["row_count"], 1);
    assert_eq!(prev_trunc["truncated"], true);
    assert!(preview_parquet_bytes(b"not-a-parquet", 10).is_err());

    // Zero-millisecond timeout deterministically covers timeout error closures
    let timeout_sql = execute_analytical_sql(&pq_sources, "SELECT * FROM pq_single", 10, 0).await;
    assert!(timeout_sql.is_err());
    let timeout_mat = materialize_sql_to_parquet(&pq_sources, "SELECT * FROM pq_single", 10, 0).await;
    assert!(timeout_mat.is_err());
}

fn write_decimal_parquet(batch: &RecordBatch) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut writer = ArrowWriter::try_new(&mut buf, batch.schema(), None).unwrap();
    writer.write(batch).unwrap();
    writer.close().unwrap();
    buf
}

#[tokio::test]
async fn decimal128_and_decimal256_preserve_exact_precision_across_json_ingest_diff_and_pk() {
    // 1. All 6 Decimal boundary cases in arrow_cell_to_json
    let d_safe_plus1: ArrayRef = Arc::new(
        Decimal128Array::from(vec![Some(9_007_199_254_740_993i128)])
            .with_precision_and_scale(20, 0)
            .unwrap(),
    );
    let d_gt_i64: ArrayRef = Arc::new(
        Decimal128Array::from(vec![Some(9_223_372_036_854_775_809i128)])
            .with_precision_and_scale(20, 0)
            .unwrap(),
    );
    let d_gt_u64: ArrayRef = Arc::new(
        Decimal128Array::from(vec![Some(99_999_999_999_999_999_999i128)])
            .with_precision_and_scale(20, 0)
            .unwrap(),
    );
    let d_high_scale: ArrayRef = Arc::new(
        Decimal128Array::from(vec![
            Some(12_345_678_901_234_567_890_123_456i128),
            Some(-5i128),
            Some(0i128),
        ])
        .with_precision_and_scale(30, 6)
        .unwrap(),
    );
    let d256_pos = i256::from_string("1234567890123456789012345678901234567890123456").unwrap();
    let d256_neg = i256::from_string("-987654321098765432109876543210987654321000001").unwrap();
    let d256_arr: ArrayRef = Arc::new(
        Decimal256Array::from(vec![Some(d256_pos), Some(d256_neg)])
            .with_precision_and_scale(76, 6)
            .unwrap(),
    );
    // Arrow-layer negative scale (scale = -2)
    let d_neg_scale: ArrayRef = Arc::new(
        Decimal128Array::from(vec![Some(123i128), Some(-45i128), Some(0i128)])
            .with_precision_and_scale(10, -2)
            .unwrap(),
    );

    assert_eq!(arrow_cell_to_json(&d_safe_plus1, 0), json!("9007199254740993"));
    assert_eq!(arrow_cell_to_json(&d_gt_i64, 0), json!("9223372036854775809"));
    assert_eq!(arrow_cell_to_json(&d_gt_u64, 0), json!("99999999999999999999"));
    assert_eq!(
        arrow_cell_to_json(&d_high_scale, 0),
        json!("12345678901234567890.123456")
    );
    assert_eq!(arrow_cell_to_json(&d_high_scale, 1), json!("-0.000005"));
    assert_eq!(arrow_cell_to_json(&d_high_scale, 2), json!("0.000000"));
    assert_eq!(
        arrow_cell_to_json(&d256_arr, 0),
        json!("1234567890123456789012345678901234567890.123456")
    );
    assert_eq!(
        arrow_cell_to_json(&d256_arr, 1),
        json!("-987654321098765432109876543210987654321.000001")
    );
    assert_eq!(arrow_cell_to_json(&d_neg_scale, 0), json!("12300"));
    assert_eq!(arrow_cell_to_json(&d_neg_scale, 1), json!("-4500"));
    assert_eq!(arrow_cell_to_json(&d_neg_scale, 2), json!("0"));

    // 2. Canonical decimal normalization vs Utf8 lexical preservation
    assert_eq!(canonicalize_decimal_str("1.0").as_deref(), Some("1"));
    assert_eq!(canonicalize_decimal_str("1.00").as_deref(), Some("1"));
    assert_eq!(canonicalize_decimal_str("+001.000").as_deref(), Some("1"));
    assert_eq!(canonicalize_decimal_str("-0.00").as_deref(), Some("0"));
    assert_eq!(canonicalize_decimal_str("1.23e2").as_deref(), Some("123"));
    assert_eq!(canonicalize_decimal_str("123e-2").as_deref(), Some("1.23"));
    assert_eq!(canonicalize_decimal_str("not-a-num"), None);
    assert_eq!(canonicalize_decimal_str("1.2.3"), None);
    assert_eq!(canonicalize_decimal_str("1e5000"), None);
    assert_eq!(
        canonical_cell_token(&json!("1.0"), true),
        canonical_cell_token(&json!("1.00"), true)
    );
    assert_ne!(
        canonical_cell_token(&json!("001"), false),
        canonical_cell_token(&json!("1"), false)
    );

    // 3. Keyed Parquet diff on DECIMAL(20,0) (9007199254740992 vs 9007199254740993)
    let schema = Arc::new(Schema::new(vec![
        Field::new("service", DataType::Utf8, false),
        Field::new("batch_id", DataType::Decimal128(20, 0), false),
        Field::new("p99_ms", DataType::Int64, false),
    ]));
    let b_v1 = RecordBatch::try_new(
        schema.clone(),
        vec![
            Arc::new(StringArray::from(vec!["api"])),
            Arc::new(
                Decimal128Array::from(vec![9_007_199_254_740_992i128])
                    .with_precision_and_scale(20, 0)
                    .unwrap(),
            ),
            Arc::new(Int64Array::from(vec![20i64])),
        ],
    )
    .unwrap();
    let b_v2 = RecordBatch::try_new(
        schema,
        vec![
            Arc::new(StringArray::from(vec!["api"])),
            Arc::new(
                Decimal128Array::from(vec![9_007_199_254_740_993i128])
                    .with_precision_and_scale(20, 0)
                    .unwrap(),
            ),
            Arc::new(Int64Array::from(vec![20i64])),
        ],
    )
    .unwrap();
    let pq_v1 = write_decimal_parquet(&b_v1);
    let pq_v2 = write_decimal_parquet(&b_v2);

    let diff_by_svc = diff_parquet_bytes(&pq_v1, &pq_v2, &["service".into()]).unwrap();
    assert_eq!(diff_by_svc["keyed_diff"]["modified_keys"], json!(1));
    assert_eq!(diff_by_svc["keyed_diff"]["unchanged_keys"], json!(0));
    let shifts = diff_by_svc["numeric_shifts"].as_array().unwrap();
    assert!(shifts.iter().any(|s| s["column"] == "batch_id"));

    let diff_by_batch = diff_parquet_bytes(&pq_v1, &pq_v2, &["batch_id".into()]).unwrap();
    assert_eq!(diff_by_batch["keyed_diff"]["removed_keys"], json!(1));
    assert_eq!(diff_by_batch["keyed_diff"]["added_keys"], json!(1));
    assert_eq!(diff_by_batch["keyed_diff"]["unchanged_keys"], json!(0));

    // 4. Scale-invariant Decimal equality (1.0 == 1.00) vs Utf8 lexical difference ("001" != "1")
    let s_l = Arc::new(Schema::new(vec![
        Field::new("id", DataType::Utf8, false),
        Field::new("code", DataType::Utf8, false),
        Field::new("amount", DataType::Decimal128(10, 1), false),
    ]));
    let s_r = Arc::new(Schema::new(vec![
        Field::new("id", DataType::Utf8, false),
        Field::new("code", DataType::Utf8, false),
        Field::new("amount", DataType::Decimal128(10, 2), false),
    ]));
    let pq_scale_l = write_decimal_parquet(
        &RecordBatch::try_new(
            s_l,
            vec![
                Arc::new(StringArray::from(vec!["k1", "k2"])),
                Arc::new(StringArray::from(vec!["001", "same"])),
                Arc::new(
                    Decimal128Array::from(vec![10i128, 25i128])
                        .with_precision_and_scale(10, 1)
                        .unwrap(),
                ),
            ],
        )
        .unwrap(),
    );
    let pq_scale_r = write_decimal_parquet(
        &RecordBatch::try_new(
            s_r,
            vec![
                Arc::new(StringArray::from(vec!["k1", "k2"])),
                Arc::new(StringArray::from(vec!["1", "same"])),
                Arc::new(
                    Decimal128Array::from(vec![100i128, 250i128])
                        .with_precision_and_scale(10, 2)
                        .unwrap(),
                ),
            ],
        )
        .unwrap(),
    );
    let scale_diff = diff_parquet_bytes(&pq_scale_l, &pq_scale_r, &["id".into()]).unwrap();
    // k1 modified because Utf8 "001" != "1"; k2 unchanged because Decimal 2.5 == 2.50!
    assert_eq!(scale_diff["keyed_diff"]["modified_keys"], json!(1));
    assert_eq!(scale_diff["keyed_diff"]["unchanged_keys"], json!(1));

    // 5. Schema-preserving JSONL ingest for Decimal128(20,0), Decimal128(30,6), and Decimal256(76,6)
    let mut dec_map = std::collections::BTreeMap::new();
    dec_map.insert(
        "batch_id".into(),
        PreservedDecimalType::Decimal128 {
            precision: 20,
            scale: 0,
        },
    );
    dec_map.insert(
        "amount".into(),
        PreservedDecimalType::Decimal128 {
            precision: 30,
            scale: 6,
        },
    );
    dec_map.insert(
        "big_val".into(),
        PreservedDecimalType::Decimal256 {
            precision: 76,
            scale: 6,
        },
    );
    let jsonl = concat!(
        "{\"service\":\"api\",\"batch_id\":\"9007199254740993\",\"amount\":\"12345678901234567890.123456\",\"big_val\":\"1234567890123456789012345678901234567890.123456\",\"p99_ms\":22}\n",
        "{\"service\":\"worker\",\"batch_id\":\"99999999999999999999\",\"amount\":\"9223372036854775809.000000\",\"big_val\":\"-987654321098765432109876543210987654321.000001\",\"p99_ms\":40}\n"
    );
    let mat = ingest_jsonl_bytes_preserving_decimals(jsonl.as_bytes(), &dec_map, 100, 5_000)
        .await
        .unwrap();
    let extracted = extract_parquet_decimal_types(&mat.parquet_bytes).unwrap();
    assert_eq!(extracted, dec_map);
    let (_, decoded) = decode_parquet_rows(&mat.parquet_bytes, 100).unwrap();
    assert_eq!(decoded[0]["batch_id"], json!("9007199254740993"));
    assert_eq!(decoded[0]["amount"], json!("12345678901234567890.123456"));
    assert_eq!(
        decoded[0]["big_val"],
        json!("1234567890123456789012345678901234567890.123456")
    );
    assert_eq!(decoded[1]["batch_id"], json!("99999999999999999999"));
    assert_eq!(decoded[1]["amount"], json!("9223372036854775809.000000"));
    assert_eq!(
        decoded[1]["big_val"],
        json!("-987654321098765432109876543210987654321.000001")
    );
    assert!(parquet_satisfies_pk(&mat.parquet_bytes, &["batch_id".into()], 100).unwrap());
    assert!(!parquet_satisfies_pk(&mat.parquet_bytes, &["missing".into()], 100).unwrap());
    assert!(!parquet_satisfies_pk(&mat.parquet_bytes, &[], 100).unwrap());

    // Merge widening helper
    let mut base_dec = std::collections::BTreeMap::new();
    base_dec.insert(
        "x".into(),
        PreservedDecimalType::Decimal128 {
            precision: 10,
            scale: 2,
        },
    );
    let mut inc_dec = std::collections::BTreeMap::new();
    inc_dec.insert(
        "x".into(),
        PreservedDecimalType::Decimal128 {
            precision: 38,
            scale: 6,
        },
    );
    let widened = merge_preserved_decimal_types(&base_dec, &inc_dec);
    assert!(matches!(
        widened.get("x"),
        Some(PreservedDecimalType::Decimal128 {
            precision: 38,
            scale: 6
        })
    ));
}

#[test]
fn w2_2_extract_external_sql_tables_respects_cte_scoping_and_ignores_literals() {
    let tables = extract_external_sql_tables(
        "/* fake_comment_tbl */
         WITH cte_a AS (SELECT * FROM real_a),
              shadow AS (SELECT * FROM shadow WHERE note = 'fake_literal_tbl')
         SELECT * FROM cte_a
         JOIN shadow ON cte_a.id = shadow.id
         WHERE EXISTS (SELECT 1 FROM real_b WHERE real_b.k LIKE (SELECT max(k) FROM real_c))",
    )
    .unwrap();
    assert!(tables.contains("real_a"));
    assert!(tables.contains("shadow"));
    assert!(tables.contains("real_b"));
    assert!(tables.contains("real_c"));
    assert!(!tables.contains("cte_a"));
    assert!(!tables.contains("fake_comment_tbl"));
    assert!(!tables.contains("fake_literal_tbl"));

    let rec = extract_external_sql_tables(
        "WITH RECURSIVE seq AS (SELECT 1 AS n UNION ALL SELECT n + 1 FROM seq WHERE n < 3)
         SELECT seq.n FROM seq JOIN real_d ON 1=1",
    )
    .unwrap();
    assert!(rec.contains("real_d"));
    assert!(!rec.contains("seq"));

    // Schema-qualified table (`public.service_metrics`) MUST NOT be suppressed by an
    // unqualified CTE of the same name (`service_metrics`).
    let qualified = extract_external_sql_tables(
        "WITH service_metrics AS (SELECT 1 AS x)
         SELECT * FROM public.service_metrics JOIN service_metrics ON 1=1",
    )
    .unwrap();
    assert!(
        qualified.contains("service_metrics"),
        "schema-qualified table must not be shadowed by CTE name: {qualified:?}"
    );

    // Quoted CTE alias preserves case in DataFusion (`"Service_Metrics"` != `service_metrics`).
    let quoted_cte_unquoted_tbl = extract_external_sql_tables(
        "WITH \"Service_Metrics\" AS (SELECT 1 AS n)
         SELECT COUNT(*) FROM service_metrics",
    )
    .unwrap();
    assert!(
        quoted_cte_unquoted_tbl.contains("service_metrics"),
        "quoted CTE must NOT shadow unquoted lowercase physical table: {quoted_cte_unquoted_tbl:?}"
    );
    let quoted_cte_quoted_ref = extract_external_sql_tables(
        "WITH \"Service_Metrics\" AS (SELECT 1 AS n)
         SELECT COUNT(*) FROM \"Service_Metrics\"",
    )
    .unwrap();
    assert!(
        !quoted_cte_quoted_ref.contains("service_metrics"),
        "exact-case quoted CTE reference must still be recognized as CTE: {quoted_cte_quoted_ref:?}"
    );
}
