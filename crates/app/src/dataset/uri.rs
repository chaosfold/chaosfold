//! Publication availability & conflict summary enrichment (re-exporting the canonical
//! managed-dataset URI parser from `crate::common::data_uri`).

pub use crate::common::data_uri::{parse_data_uri, ParsedDataUri};
use kernel_core::models::AssetRecord;
use kernel_store::dataset::DatasetView;
use kernel_store::{extract_asset_conflict_branches, Store};
use serde_json::{json, Value};
use std::fs;

pub fn json_str_vec(obj: &Value, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default()
}

pub fn publication_availability(store: &Store, entry: &Value) -> &'static str {
    let local_blob = entry
        .get("local_blob_sha256")
        .and_then(Value::as_str)
        .unwrap_or("");
    let b3 = entry
        .get("blake3")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(local_blob);
    if !local_blob.is_empty() {
        let blob_path = store.managed_blob_path(local_blob);
        if let Ok(bytes) = fs::read(&blob_path) {
            if b3.len() != 64 || blake3::hash(&bytes).to_hex().as_str() == b3 {
                return "local";
            }
        }
    }
    let obj_key = entry
        .get("object_key")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !obj_key.is_empty() {
        "remote"
    } else {
        "missing"
    }
}

pub fn enrich_conflict_branches(store: &Store, asset: &AssetRecord) -> Vec<Value> {
    extract_asset_conflict_branches(&asset.provenance)
        .into_iter()
        .map(|mut item| {
            let avail = publication_availability(store, &item);
            if let Some(obj) = item.as_object_mut() {
                obj.insert("availability".into(), json!(avail));
            }
            item
        })
        .collect()
}

pub fn find_head_summary(store: &Store, asset: &AssetRecord) -> Value {
    let view = DatasetView::from_asset(asset);
    if let Some(mut obj) = view.encoded_head_entry() {
        let avail = publication_availability(store, &obj);
        if let Some(m) = obj.as_object_mut() {
            m.insert("availability".into(), json!(avail));
        }
        return obj;
    }
    json!({
        "publication_id": Value::Null,
        "version": asset.current_version,
        "blake3": asset
            .provenance
            .get("latest_blake3")
            .or_else(|| asset.provenance.get("blake3_hash"))
            .and_then(Value::as_str)
            .unwrap_or(&asset.local_blob_sha256),
        "byte_size": asset.byte_size,
    })
}
