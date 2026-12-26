use kernel_core::view::{
    validate_view_spec_value, ViewMount,
    ViewSpec,
};
use kernel_data::view_engine::*;
use kernel_data::ingest_tabular_bytes_to_parquet;
use serde_json::Value;


pub(crate) async fn parquet_source(alias: &str, uri: &str, ver: &str, rows: Value) -> ViewInputSource {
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

pub(crate) fn parse_spec(val: Value) -> ViewSpec {
    validate_view_spec_value(&val, ViewMount::Nav)
        .expect("valid ViewSpec")
        .0
}
