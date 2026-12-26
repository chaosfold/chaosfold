use super::build_cloud_operator;
use super::local::{local_file_etag, resolve_confined_local_path, validate_relative_subpath};
use super::{AssetObjectEntry, CloudOperatorResult};
use anyhow::{anyhow, Result};
use kernel_core::config::{Config, CredentialsFile};
use kernel_core::models::AssetRecord;
use kernel_core::skill_bundle::extract_inline_skill_files;
use kernel_core::url_parser::parse_external_url;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

fn list_inline_skill_objects(
    files: &BTreeMap<String, String>,
    clean_sub: &str,
    cap: usize,
) -> Result<Vec<AssetObjectEntry>> {
    let prefix = if clean_sub.is_empty() {
        String::new()
    } else {
        format!("{}/", clean_sub)
    };
    let mut seen_dirs = BTreeSet::new();
    let mut out = Vec::new();
    for (rel, content) in files {
        let rest = if prefix.is_empty() {
            rel.as_str()
        } else if let Some(r) = rel.strip_prefix(&prefix) {
            r
        } else {
            continue;
        };
        if let Some((dir_seg, _)) = rest.split_once('/') {
            let dir_path = if prefix.is_empty() {
                dir_seg.to_string()
            } else {
                format!("{}{}", prefix, dir_seg)
            };
            if seen_dirs.insert(dir_path.clone()) {
                out.push(AssetObjectEntry {
                    path: dir_path,
                    is_dir: true,
                    byte_size: 0,
                    etag: String::new(),
                });
            }
        } else {
            let h = blake3::hash(content.as_bytes()).to_hex();
            out.push(AssetObjectEntry {
                path: rel.clone(),
                is_dir: false,
                byte_size: content.len() as i64,
                etag: h[..16].to_string(),
            });
        }
        if out.len() >= cap {
            break;
        }
    }
    if !clean_sub.is_empty() && out.is_empty() {
        return Err(anyhow!("subpath directory not found: {}", clean_sub));
    }
    out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.path.cmp(&b.path)));
    Ok(out)
}

fn collect_local_dir_entries(
    canon_base: &Path,
    target: &Path,
    cap: usize,
) -> Result<Vec<AssetObjectEntry>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(target)? {
        let entry = entry?;
        let p = entry.path();
        let Ok(canon_entry) = fs::canonicalize(&p) else {
            continue;
        };
        if !canon_entry.starts_with(canon_base) {
            continue;
        }
        let meta = fs::metadata(&canon_entry)?;
        let rel = p
            .strip_prefix(canon_base)
            .unwrap_or(&p)
            .to_string_lossy()
            .to_string();
        out.push(AssetObjectEntry {
            path: rel,
            is_dir: meta.is_dir(),
            byte_size: if meta.is_dir() { 0 } else { meta.len() as i64 },
            etag: if meta.is_dir() {
                String::new()
            } else {
                local_file_etag(&meta)
            },
        });
        if out.len() >= cap {
            break;
        }
    }
    out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.path.cmp(&b.path)));
    Ok(out)
}

fn list_local_fs_objects(
    base: &Path,
    remote_prefix: &str,
    schema: &Value,
    clean_sub: &str,
    cap: usize,
) -> Result<Vec<AssetObjectEntry>> {
    if !base.is_dir() {
        if let Some(files) = extract_inline_skill_files(schema) {
            if !base.exists() || files.len() > 1 {
                return list_inline_skill_objects(&files, clean_sub, cap);
            }
        }
    }
    if !base.exists() {
        return Err(anyhow!("local path does not exist: {}", remote_prefix));
    }
    if base.is_file() {
        let meta = fs::metadata(base)?;
        let name = base
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(remote_prefix)
            .to_string();
        return Ok(vec![AssetObjectEntry {
            path: name,
            is_dir: false,
            byte_size: meta.len() as i64,
            etag: local_file_etag(&meta),
        }]);
    }
    let canon_base = fs::canonicalize(base)?;
    let target = resolve_confined_local_path(base, clean_sub)?;
    if !target.is_dir() {
        return Err(anyhow!("subpath directory not found: {}", clean_sub));
    }
    collect_local_dir_entries(&canon_base, &target, cap)
}

async fn list_cloud_objects(
    config: &Config,
    creds: &CredentialsFile,
    source_url: &str,
    clean_sub: &str,
    cap: usize,
) -> Result<Vec<AssetObjectEntry>> {
    let parsed = parse_external_url(source_url)?;
    let op = match build_cloud_operator(config, creds, &parsed)? {
        CloudOperatorResult::Ready { op, .. } => op,
        CloudOperatorResult::CredentialsRequired { hint, .. } => return Err(anyhow!(hint)),
        CloudOperatorResult::NotCloud => return Ok(Vec::new()),
    };
    let mut full_prefix = if clean_sub.is_empty() {
        parsed.path.clone()
    } else if parsed.path.is_empty() || parsed.path.ends_with('/') {
        format!("{}{}", parsed.path, clean_sub)
    } else {
        format!("{}/{}", parsed.path, clean_sub)
    };
    if !full_prefix.is_empty() && !full_prefix.ends_with('/') {
        full_prefix.push('/');
    }
    let entries = op.list_bounded(&full_prefix, cap).await?;
    let mut out = Vec::new();
    for e in entries {
        let p = e.path;
        let rel = p
            .strip_prefix(&parsed.path)
            .unwrap_or(&p)
            .trim_start_matches('/')
            .trim_end_matches('/')
            .to_string();
        if p == full_prefix || rel.is_empty() {
            continue;
        }
        out.push(AssetObjectEntry {
            path: rel,
            is_dir: e.meta.is_dir,
            byte_size: e.meta.content_length as i64,
            etag: e.meta.etag.unwrap_or_default(),
        });
        if out.len() >= cap {
            break;
        }
    }
    out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.path.cmp(&b.path)));
    Ok(out)
}

/// Uniform zero-copy bounded listing of entries inside a local directory OR cloud object-storage prefix.
pub async fn list_asset_objects(
    config: &Config,
    creds: &CredentialsFile,
    asset: &AssetRecord,
    sub_prefix: Option<&str>,
    limit: usize,
) -> Result<Vec<AssetObjectEntry>> {
    let cap = limit.clamp(1, 500);
    let clean_sub = validate_relative_subpath(sub_prefix.unwrap_or(""))?;

    if asset.mount_name == "local_fs" {
        let probe_base = PathBuf::from(&asset.remote_prefix);
        let base = probe_base.clone();
        let remote_prefix = asset.remote_prefix.clone();
        let schema = asset.schema.clone();
        let sub = clean_sub;
        return crate::fs_probe::default_fs_probe_guard()
            .run_probe_result(
                &probe_base,
                crate::fs_probe::EXPLICIT_FS_PROBE_TIMEOUT,
                move || list_local_fs_objects(&base, &remote_prefix, &schema, &sub, cap),
            )
            .await;
    }

    if let Some(files) = extract_inline_skill_files(&asset.schema) {
        return list_inline_skill_objects(&files, &clean_sub, cap);
    }

    if asset.source_url.is_empty() {
        return Ok(Vec::new());
    }
    list_cloud_objects(config, creds, &asset.source_url, &clean_sub, cap).await
}
