use datafusion::arrow::array::{ArrayRef, Decimal128Array, Decimal256Array};
use datafusion::arrow::datatypes::{i256, DataType, Field, Schema};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::parquet::arrow::ArrowWriter;
use kernel_data::{canonical_cell_token, canonicalize_decimal_str, preview_parquet_bytes};
use serde_json::Value;
use std::sync::Arc;

#[tokio::test]
async fn shared_exact_decimal_vectors_verify_canonicalization_and_parquet_decimal128_256() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../../fixtures/exact_decimal_vectors.json"
    ))
    .expect("valid exact decimal fixture");

    for case in fixture["canonical_cmp"].as_array().expect("canonical_cmp") {
        let id = case["id"].as_str().unwrap();
        let a = case["a"].as_str().unwrap();
        let b = case["b"].as_str().unwrap();
        let exp_a = case["canon_a"].as_str().unwrap();
        let exp_b = case["canon_b"].as_str().unwrap();
        let cmp = case["cmp"].as_i64().unwrap();

        let got_a = canonicalize_decimal_str(a)
            .unwrap_or_else(|| panic!("canonicalize_decimal_str failed on a for {id}"));
        let got_b = canonicalize_decimal_str(b)
            .unwrap_or_else(|| panic!("canonicalize_decimal_str failed on b for {id}"));
        assert_eq!(got_a, exp_a, "canon_a mismatch for {id}");
        assert_eq!(got_b, exp_b, "canon_b mismatch for {id}");

        let tok_a = canonical_cell_token(&Value::String(a.to_string()), true);
        let tok_b = canonical_cell_token(&Value::String(b.to_string()), true);
        if cmp == 0 {
            assert_eq!(tok_a, tok_b, "equal canonical token expected for {id}");
        } else {
            assert_ne!(tok_a, tok_b, "distinct canonical tokens expected for {id}");
        }
    }

    // End-to-end Parquet -> DataFusion -> JSON lossless verification for Decimal128 & Decimal256.
    for case in fixture["arrow_decimal128_256"]
        .as_array()
        .expect("arrow_decimal128_256")
    {
        let id = case["id"].as_str().unwrap();
        let kind = case["kind"].as_str().unwrap();
        let precision = case["precision"].as_u64().unwrap() as u8;
        let scale = case["scale"].as_i64().unwrap() as i8;
        let raw_int = case["raw_int"].as_str().unwrap();
        let expect = case["expect"].as_str().unwrap();
        // Parquet format requires scale >= 0 for DECIMAL logical type; negative scale is verified
        // directly in `sql_guard::decimal_arrow_vector_tests`.
        if scale < 0 {
            continue;
        }

        let (dtype, arr): (DataType, ArrayRef) = match kind {
            "decimal128" => {
                let v: i128 = raw_int.parse().expect("valid i128");
                (
                    DataType::Decimal128(precision, scale),
                    Arc::new(
                        Decimal128Array::from(vec![Some(v)])
                            .with_precision_and_scale(precision, scale)
                            .expect("valid decimal128"),
                    ),
                )
            }
            "decimal256" => {
                let v = i256::from_string(raw_int).expect("valid i256");
                (
                    DataType::Decimal256(precision, scale),
                    Arc::new(
                        Decimal256Array::from(vec![Some(v)])
                            .with_precision_and_scale(precision, scale)
                            .expect("valid decimal256"),
                    ),
                )
            }
            other => panic!("unexpected arrow decimal kind {other}"),
        };

        let schema = Arc::new(Schema::new(vec![Field::new("amount", dtype, true)]));
        let batch = RecordBatch::try_new(schema.clone(), vec![arr]).unwrap();
        let mut buf = Vec::new();
        let mut writer = ArrowWriter::try_new(&mut buf, schema, None).unwrap();
        writer.write(&batch).unwrap();
        writer.close().unwrap();

        let preview = preview_parquet_bytes(&buf, 10)
            .unwrap_or_else(|e| panic!("parquet decimal preview failed for {id}: {e}"));
        let rows = preview["rows"].as_array().expect("rows array");
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0]["amount"],
            Value::String(expect.to_string()),
            "parquet->JSON decimal mismatch for {id}"
        );
    }

    for bad in fixture["invalid_or_mixed"]
        .as_array()
        .expect("invalid_or_mixed")
    {
        let id = bad["id"].as_str().unwrap();
        if let Some(s) = bad["input"].as_str() {
            assert!(
                canonicalize_decimal_str(s).is_none(),
                "invalid decimal string {id} must return None"
            );
        }
    }
}
