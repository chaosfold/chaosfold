//! Canonical managed-dataset URI parser (`@ws/...`, `data://ws/...`, `data://shared/...`,
//! `dataset://crystallized/...`) and publication availability / conflict summary enrichment.

use anyhow::{anyhow, Result};
use kernel_core::models::{normalize_virtual_path, AssetRecord};
use kernel_data::sanitize_sql_table_name;
use kernel_store::dataset::DatasetView;
use kernel_store::{extract_asset_conflict_branches, Store};
use serde_json::{json, Value};
use std::fs;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDataUri {
    pub base_uri: String,
    pub namespace: String, // "ws" | "shared" | "crystallized"
    pub owner_slug: String,
    pub name: String,
    pub version: Option<String>,
    pub virtual_path: String,
    pub default_sql_table: String,
}

fn clean_segment(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('\0')
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        || !trimmed.chars().any(|c| c.is_ascii_alphanumeric())
    {
        return Err(anyhow!(
            "invalid data path segment '{}': use ASCII letters, digits, '-', '_', or '.' (put non-ASCII or spaced display names in --title)",
            raw
        ));
    }
    Ok(trimmed.to_string())
}

fn ws_sql_table_name(clean_ws: &str, clean_name: &str) -> String {
    let raw = format!("ws_{}_{}", clean_ws, clean_name);
    let base = sanitize_sql_table_name(&raw);
    if base.len() <= 56 {
        return base;
    }
    let suffix = &blake3::hash(raw.as_bytes()).to_hex()[..8];
    format!("{}_{}", &base[..47], suffix)
}

fn split_version_suffix(raw: &str) -> (&str, Option<String>) {
    if let Some((base, sel)) = raw.rsplit_once('@') {
        if !base.is_empty() && !sel.is_empty() {
            let is_ver =
                sel.starts_with('v') && sel.len() > 1 && sel[1..].chars().all(|c| c.is_ascii_digit());
            let is_pub = sel.starts_with("pub_")
                && sel.len() > 4
                && sel[4..]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
            if is_ver || is_pub {
                return (base, Some(sel.to_string()));
            }
        }
    }
    (raw, None)
}

fn build_ws_parsed_uri(
    ws_part: &str,
    name_part: &str,
    version: Option<String>,
) -> Result<ParsedDataUri> {
    let clean_ws = clean_segment(ws_part)?;
    let clean_name = clean_segment(name_part)?;
    let sql_tbl = ws_sql_table_name(&clean_ws, &clean_name);
    Ok(ParsedDataUri {
        base_uri: format!("data://ws/{}/{}", clean_ws, clean_name),
        namespace: "ws".into(),
        owner_slug: clean_ws.clone(),
        name: clean_name,
        version,
        virtual_path: format!("Workstreams/{}", clean_ws),
        default_sql_table: sql_tbl,
    })
}

fn parse_shared_data_uri(
    rest: &str,
    raw: &str,
    version: Option<String>,
) -> Result<ParsedDataUri> {
    let (domain_part, name_part) = rest
        .rsplit_once('/')
        .ok_or_else(|| anyhow!("expected data://shared/<domain>/<name>, got '{}'", raw))?;
    let norm_domain = normalize_virtual_path(domain_part);
    if norm_domain.is_empty() {
        return Err(anyhow!("shared domain folder cannot be empty"));
    }
    for seg in norm_domain.split('/') {
        clean_segment(seg)?;
    }
    let clean_name = clean_segment(name_part)?;
    let sql_tbl = sanitize_sql_table_name(&format!("shared_{}_{}", norm_domain, clean_name));
    Ok(ParsedDataUri {
        base_uri: format!("data://shared/{}/{}", norm_domain, clean_name),
        namespace: "shared".into(),
        owner_slug: norm_domain.clone(),
        name: clean_name,
        version,
        virtual_path: format!("Shared/{}", norm_domain),
        default_sql_table: sql_tbl,
    })
}

pub fn parse_data_uri(raw: &str, bound_ws_slug: Option<&str>) -> Result<ParsedDataUri> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("target URI or @ws/<name> path is required"));
    }
    let (without_ver, version) = split_version_suffix(trimmed);

    if let Some(rest) = without_ver.strip_prefix("@ws/") {
        let ws = bound_ws_slug.filter(|s| !s.is_empty()).ok_or_else(|| {
            anyhow!(
                "'@ws/{}' requires a bound Workstream (run `chaosfold ws bind <slug>`, pass `--workstream <slug>`, or use `data://ws/<slug>/{}`)",
                rest,
                rest
            )
        })?;
        return build_ws_parsed_uri(ws, rest, version);
    }

    if let Some(rest) = without_ver
        .strip_prefix("data://ws/")
        .or_else(|| without_ver.strip_prefix("ws/"))
    {
        let (ws_part, name_part) = rest
            .split_once('/')
            .ok_or_else(|| anyhow!("expected data://ws/<workstream_slug>/<name>, got '{}'", raw))?;
        return build_ws_parsed_uri(ws_part, name_part, version);
    }

    if let Some(rest) = without_ver
        .strip_prefix("data://shared/")
        .or_else(|| without_ver.strip_prefix("@shared/"))
    {
        return parse_shared_data_uri(rest, raw, version);
    }

    if let Some(rest) = without_ver.strip_prefix("dataset://crystallized/") {
        let clean_slug = clean_segment(rest)?;
        let sql_tbl = sanitize_sql_table_name(&clean_slug);
        return Ok(ParsedDataUri {
            base_uri: format!("dataset://crystallized/{}", clean_slug),
            namespace: "crystallized".into(),
            owner_slug: "crystallized".into(),
            name: clean_slug,
            version,
            virtual_path: "Crystallized/Parquet".into(),
            default_sql_table: sql_tbl,
        });
    }

    if !without_ver.contains("://") && !without_ver.contains('/') {
        if let Some(ws) = bound_ws_slug.filter(|s| !s.is_empty()) {
            return parse_data_uri(&format!("@ws/{}", trimmed), Some(ws));
        }
    }

    Err(anyhow!(
        "unsupported data URI '{}': use `@ws/<name>`, `data://ws/<slug>/<name>`, or `data://shared/<domain>/<name>`",
        raw
    ))
}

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
