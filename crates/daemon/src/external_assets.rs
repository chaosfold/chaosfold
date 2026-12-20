use crate::hydrated_cache::{HydrateFetchMeta, HydratedCacheManager};
use anyhow::{anyhow, Result};
use futures_util::TryStreamExt;
use kernel_core::config::{Config, CredentialsFile, MountConfig};
use kernel_core::models::AssetRecord;
use kernel_core::skill_bundle::{collect_skill_bundle, extract_inline_skill_files};
use kernel_core::url_parser::{parse_external_url, ExternalBackend, ParsedAssetUrl};
use kernel_store::Store;
use opendal::services;
use opendal::Operator;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

pub const MAX_REMOTE_PREVIEW_BYTES: u64 = 5 * 1024 * 1024;
const PROBE_READ_BYTES: usize = 65_536;
const JSON_INLINE_MAX_BYTES: u64 = 262_144;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeOutcome {
    pub status: String, // "ok" | "credentials_required"
    pub parsed: ParsedAssetUrl,
    pub mount_name: String,
    pub kind: String,
    pub mime_type: String,
    pub byte_size: i64,
    pub object_count: i64,
    pub etag: String,
    pub schema: Value,
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssetObjectEntry {
    pub path: String,
    pub is_dir: bool,
    pub byte_size: i64,
    pub etag: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssetHealth {
    /// "ready" | "modified" | "missing" | "other_device" | "cloud_ready" | "credentials_required"
    pub status: String,
    pub detail: String,
    pub source_device: String,
}

#[derive(Debug, Clone)]
pub enum ContentPreviewOutcome {
    Bytes {
        bytes: Vec<u8>,
        mime_type: String,
        cache_control: &'static str,
    },
    Error {
        status_code: u16,
        message: String,
    },
}

pub(crate) enum CloudOperatorResult {
    NotCloud,
    Ready { op: Operator, mount_name: String },
    CredentialsRequired { mount_name: String, hint: String },
}

/// Zero-copy probe of an external `file://`, `s3://`, or `https://` URL.
/// Credentials are resolved strictly locally from `config.toml` `[mounts]` or env vars.
pub async fn probe_external_asset(config: &Config, source_url: &str) -> Result<ProbeOutcome> {
    probe_external_asset_with_creds(config, &CredentialsFile::default(), source_url).await
}

/// Zero-copy probe supporting both environment variables and machine-local `0600` `credentials.toml`.
pub async fn probe_external_asset_with_creds(
    config: &Config,
    creds: &CredentialsFile,
    source_url: &str,
) -> Result<ProbeOutcome> {
    let parsed = parse_external_url(source_url)?;

    match parsed.backend {
        ExternalBackend::Fs => {
            let path = PathBuf::from(&parsed.path);
            let parsed_owned = parsed;
            crate::fs_probe::default_fs_probe_guard()
                .run_probe_result(&path, crate::fs_probe::EXPLICIT_FS_PROBE_TIMEOUT, move || {
                    probe_local_fs(&parsed_owned)
                })
                .await
        }
        _ => match build_cloud_operator(config, creds, &parsed)? {
            CloudOperatorResult::Ready { op, mount_name } => {
                probe_with_operator(op, &parsed, mount_name).await
            }
            CloudOperatorResult::CredentialsRequired { mount_name, hint } => Ok(ProbeOutcome {
                status: "credentials_required".into(),
                parsed: parsed.clone(),
                mount_name,
                kind: if parsed.is_prefix { "external_prefix" } else { "raw_blob" }.into(),
                mime_type: guess_mime(&parsed.path),
                byte_size: 0,
                object_count: 0,
                etag: String::new(),
                schema: json!({}),
                hint: Some(hint),
            }),
            CloudOperatorResult::NotCloud => probe_http(&parsed).await,
        },
    }
}

fn probe_local_fs(parsed: &ParsedAssetUrl) -> Result<ProbeOutcome> {
    let path = Path::new(&parsed.path);
    if !path.exists() {
        return Err(anyhow!("local path does not exist: {}", parsed.path));
    }

    if path.is_file() {
        let meta = fs::metadata(path)?;
        let mime = guess_mime(&parsed.path);
        if path.file_name().and_then(|s| s.to_str()) == Some("SKILL.md") {
            let bundle = collect_skill_bundle(path)?;
            return Ok(ProbeOutcome {
                status: "ok".into(),
                parsed: parsed.clone(),
                mount_name: "local_fs".into(),
                kind: "skill".into(),
                mime_type: "text/markdown".into(),
                byte_size: bundle.total_bytes,
                object_count: 1,
                etag: format!("bundle:{}", &bundle.bundle_blake3[..16]),
                schema: bundle.to_schema_json(None),
                hint: None,
            });
        }
        let etag = local_file_etag(&meta);
        let kind = if parsed.path.to_lowercase().ends_with(".parquet") {
            "parquet_dataset"
        } else {
            "raw_blob"
        };
        let schema = probe_local_file_schema(path, meta.len());
        return Ok(ProbeOutcome {
            status: "ok".into(),
            parsed: parsed.clone(),
            mount_name: "local_fs".into(),
            kind: kind.into(),
            mime_type: mime,
            byte_size: meta.len() as i64,
            object_count: 1,
            etag,
            schema,
            hint: None,
        });
    }

    if path.join("SKILL.md").is_file() {
        let bundle = collect_skill_bundle(path)?;
        return Ok(ProbeOutcome {
            status: "ok".into(),
            parsed: parsed.clone(),
            mount_name: "local_fs".into(),
            kind: "skill".into(),
            mime_type: "text/markdown".into(),
            byte_size: bundle.total_bytes,
            object_count: bundle.files.len() as i64,
            etag: format!("bundle:{}", &bundle.bundle_blake3[..16]),
            schema: bundle.to_schema_json(None),
            hint: None,
        });
    }

    // Directory prefix scan (bounded metadata scan, zero file copying)
    let mut total_bytes: i64 = 0;
    let mut count: i64 = 0;
    let mut parquet_count: i64 = 0;
    let mut rel_paths: Vec<String> = Vec::new();
    walk_dir_bounded(path, 5000, &mut |p, len| {
        count += 1;
        total_bytes += len as i64;
        let rel = p
            .strip_prefix(path)
            .unwrap_or(p)
            .to_string_lossy()
            .to_string();
        if rel.to_lowercase().ends_with(".parquet") {
            parquet_count += 1;
        }
        rel_paths.push(rel);
    })?;

    let kind = if parquet_count > 0 {
        "parquet_dataset"
    } else {
        "external_prefix"
    };
    let schema = summarize_prefix_entries(&rel_paths, parquet_count);

    Ok(ProbeOutcome {
        status: "ok".into(),
        parsed: parsed.clone(),
        mount_name: "local_fs".into(),
        kind: kind.into(),
        mime_type: "inode/directory".into(),
        byte_size: total_bytes,
        object_count: count,
        etag: format!("dir:{}:{}", count, total_bytes),
        schema,
        hint: None,
    })
}

fn local_file_etag(meta: &fs::Metadata) -> String {
    format!(
        "mtime:{}:size:{}",
        meta.modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0),
        meta.len()
    )
}

fn read_prefix_utf8(path: &Path, max_bytes: usize) -> String {
    File::open(path)
        .ok()
        .map(|mut f| {
            let mut buf = vec![0u8; max_bytes];
            let n = f.read(&mut buf).unwrap_or(0);
            buf.truncate(n);
            String::from_utf8_lossy(&buf).into_owned()
        })
        .unwrap_or_default()
}

/// Zero-copy bounded header/schema probe directly from a local file without copying bytes.
fn probe_local_file_schema(path: &Path, byte_size: u64) -> Value {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "csv" | "tsv" => {
            let text = read_prefix_utf8(path, PROBE_READ_BYTES);
            let delim = if ext == "tsv" { '\t' } else { ',' };
            let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            let columns: Vec<String> = lines
                .first()
                .map(|hdr| {
                    hdr.split(delim)
                        .map(|c| c.trim().trim_matches('"').to_string())
                        .collect()
                })
                .unwrap_or_default();
            let sample_rows: Vec<Vec<String>> = lines
                .iter()
                .skip(1)
                .take(3)
                .map(|row| {
                    row.split(delim)
                        .map(|c| c.trim().trim_matches('"').to_string())
                        .collect()
                })
                .collect();
            let estimated_rows = if byte_size <= PROBE_READ_BYTES as u64 {
                lines.len().saturating_sub(1) as u64
            } else {
                let avg = (text.len() / lines.len().max(1)).max(1) as u64;
                (byte_size / avg).saturating_sub(1)
            };
            json!({
                "format": ext,
                "delimiter": delim.to_string(),
                "columns": columns,
                "sample_rows": sample_rows,
                "estimated_rows": estimated_rows,
            })
        }
        "jsonl" | "ndjson" => {
            let text = read_prefix_utf8(path, PROBE_READ_BYTES);
            let mut keys = BTreeSet::new();
            let mut sampled = 0usize;
            for line in text.lines().filter(|l| !l.trim().is_empty()).take(5) {
                if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(line) {
                    keys.extend(map.keys().cloned());
                    sampled += 1;
                }
            }
            json!({
                "format": "jsonl",
                "keys": keys.into_iter().collect::<Vec<_>>(),
                "sampled_records": sampled,
            })
        }
        "json" => {
            if byte_size > JSON_INLINE_MAX_BYTES {
                return json!({ "format": "json", "oversized_for_inline_parse": true });
            }
            let text = read_prefix_utf8(path, JSON_INLINE_MAX_BYTES as usize);
            match serde_json::from_str::<Value>(&text) {
                Ok(Value::Object(map)) => json!({
                    "format": "json",
                    "root_type": "object",
                    "keys": map.keys().take(40).cloned().collect::<Vec<_>>(),
                }),
                Ok(Value::Array(arr)) => {
                    let keys = arr
                        .first()
                        .and_then(|v| v.as_object())
                        .map(|m| m.keys().take(40).cloned().collect::<Vec<_>>())
                        .unwrap_or_default();
                    json!({
                        "format": "json",
                        "root_type": "array",
                        "array_len": arr.len(),
                        "keys": keys,
                    })
                }
                _ => json!({ "format": "json", "root_type": "other" }),
            }
        }
        "md" | "markdown" => {
            let text = read_prefix_utf8(path, PROBE_READ_BYTES);
            let mut detected_title = String::new();
            let mut headings = Vec::new();
            let mut line_count = 0usize;
            for line in text.lines() {
                line_count += 1;
                let t = line.trim();
                if let Some(h1) = t.strip_prefix("# ") {
                    if detected_title.is_empty() {
                        detected_title = h1.trim().to_string();
                    }
                }
                if (t.starts_with("# ") || t.starts_with("## ") || t.starts_with("### "))
                    && headings.len() < 12
                {
                    headings.push(t.to_string());
                }
            }
            json!({
                "format": "markdown",
                "detected_title": detected_title,
                "headings": headings,
                "line_count": line_count,
            })
        }
        "parquet" => json!({ "format": "parquet" }),
        "duckdb" => json!({ "format": "duckdb" }),
        "sqlite" | "sqlite3" | "db" => json!({ "format": "sqlite" }),
        "pdf" | "xlsx" | "xls" | "feather" | "arrow" => json!({ "format": ext }),
        _ => json!({}),
    }
}

fn summarize_prefix_entries(rel_paths: &[String], parquet_count: i64) -> Value {
    let mut sample_files: Vec<String> = Vec::new();
    let mut ext_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut partition_keys: BTreeSet<String> = BTreeSet::new();
    let mut top_subdirs: BTreeSet<String> = BTreeSet::new();

    for rel in rel_paths {
        let norm = rel.trim_start_matches('/');
        if sample_files.len() < 20 {
            sample_files.push(norm.to_string());
        }
        let segs: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
        if segs.len() >= 2 && top_subdirs.len() < 20 {
            top_subdirs.insert(segs[0].to_string());
        }
        for seg in &segs[..segs.len().saturating_sub(1)] {
            if let Some((k, v)) = seg.split_once('=') {
                if !k.is_empty() && !v.is_empty() && k.len() <= 32 {
                    partition_keys.insert(k.to_string());
                }
            }
        }
        if let Some(ext) = Path::new(norm).extension().and_then(|e| e.to_str()) {
            *ext_counts.entry(ext.to_ascii_lowercase()).or_insert(0) += 1;
        }
    }

    json!({
        "sample_files": sample_files,
        "parquet_files": parquet_count,
        "extension_counts": ext_counts,
        "partition_keys": partition_keys.into_iter().collect::<Vec<_>>(),
        "top_subdirs": top_subdirs.into_iter().collect::<Vec<_>>(),
    })
}

pub(crate) fn build_cloud_operator(
    config: &Config,
    creds: &CredentialsFile,
    parsed: &ParsedAssetUrl,
) -> Result<CloudOperatorResult> {
    let (effective_backend, mount_name, mount_cfg) = resolve_cloud_mount(config, parsed);
    match effective_backend {
        ExternalBackend::S3 => {
            let cred_entry = creds.find_mount(&mount_name, &parsed.bucket);
            let region = non_empty(&[
                parsed.region.as_str(),
                mount_cfg.map(|m| m.region.as_str()).unwrap_or(""),
                cred_entry.map(|c| c.region.as_str()).unwrap_or(""),
                &std::env::var("AWS_REGION").unwrap_or_default(),
                "us-east-1",
            ]);
            let ak = resolve_secret_with_creds(
                mount_cfg.map(|m| m.access_key_id_env.as_str()),
                cred_entry.map(|c| c.access_key_id.as_str()),
                &["AWS_ACCESS_KEY_ID"],
            );
            let sk = resolve_secret_with_creds(
                mount_cfg.map(|m| m.secret_access_key_env.as_str()),
                cred_entry.map(|c| c.secret_access_key.as_str()),
                &["AWS_SECRET_ACCESS_KEY"],
            );
            if ak.is_empty() || sk.is_empty() {
                return Ok(CloudOperatorResult::CredentialsRequired {
                    mount_name,
                    hint: format!(
                        "S3 credentials missing for bucket '{}'. Configure [mounts.<name>] in ~/.chaosfold/credentials.toml (mode 0600) or export AWS_ACCESS_KEY_ID & AWS_SECRET_ACCESS_KEY, then retry.",
                        parsed.bucket
                    ),
                });
            }
            let mut builder = services::S3::default()
                .bucket(&parsed.bucket)
                .region(&region)
                .access_key_id(&ak)
                .secret_access_key(&sk);
            let endpoint = non_empty(&[
                parsed.endpoint.as_str(),
                mount_cfg.map(|m| m.endpoint.as_str()).unwrap_or(""),
                cred_entry.map(|c| c.endpoint.as_str()).unwrap_or(""),
            ]);
            if !endpoint.is_empty() {
                builder = builder.endpoint(&endpoint);
            }
            if mount_cfg.is_some_and(|m| m.virtual_host_style) {
                builder = builder.enable_virtual_host_style();
            }
            if mount_cfg.is_some_and(|m| m.disable_write_with_if_match) {
                builder = builder.disable_write_with_if_match();
            }
            Ok(CloudOperatorResult::Ready {
                op: Operator::new(builder)?.finish(),
                mount_name,
            })
        }
        ExternalBackend::Http | ExternalBackend::Fs => Ok(CloudOperatorResult::NotCloud),
    }
}

async fn probe_http(parsed: &ParsedAssetUrl) -> Result<ProbeOutcome> {
    // Public or presigned URL: record metadata cleanly without blocking offline tests.
    let mime = guess_mime(&parsed.path);
    Ok(ProbeOutcome {
        status: "ok".into(),
        parsed: parsed.clone(),
        mount_name: "http".into(),
        kind: "raw_blob".into(),
        mime_type: mime,
        byte_size: 0,
        object_count: 1,
        etag: String::new(),
        schema: json!({ "presigned": parsed.is_presigned }),
        hint: None,
    })
}

async fn probe_with_operator(
    op: Operator,
    parsed: &ParsedAssetUrl,
    mount_name: String,
) -> Result<ProbeOutcome> {
    if !parsed.is_prefix {
        let meta = op.stat(&parsed.path).await?;
        let mime = meta
            .content_type()
            .map(|s| s.to_string())
            .unwrap_or_else(|| guess_mime(&parsed.path));
        let kind = if parsed.path.to_lowercase().ends_with(".parquet") {
            "parquet_dataset"
        } else {
            "raw_blob"
        };
        return Ok(ProbeOutcome {
            status: "ok".into(),
            parsed: parsed.clone(),
            mount_name,
            kind: kind.into(),
            mime_type: mime,
            byte_size: meta.content_length() as i64,
            object_count: 1,
            etag: meta.etag().unwrap_or_default().to_string(),
            schema: json!({}),
            hint: None,
        });
    }

    probe_prefix_bounded(&op, parsed, mount_name, 1000).await
}

/// Bounded recursive cloud prefix probe that stops after `max_objects` entries so huge
/// multi-thousand-shard buckets stay sub-second during zero-copy registration.
pub async fn probe_prefix_bounded(
    op: &Operator,
    parsed: &ParsedAssetUrl,
    mount_name: String,
    max_objects: usize,
) -> Result<ProbeOutcome> {
    let cap = max_objects.max(1);
    let mut lister = op
        .lister_with(&parsed.path)
        .recursive(true)
        .limit(cap.min(1000))
        .await?;
    let mut total_bytes: i64 = 0;
    let mut count: i64 = 0;
    let mut parquet_count: i64 = 0;
    let mut rel_paths = Vec::new();
    let mut etag_hasher = blake3::Hasher::new();
    let mut truncated = false;

    while let Some(e) = lister.try_next().await? {
        if e.metadata().is_dir() {
            continue;
        }
        if (count as usize) >= cap {
            truncated = true;
            break;
        }
        count += 1;
        total_bytes += e.metadata().content_length() as i64;
        let p = e.path().to_string();
        if p.to_lowercase().ends_with(".parquet") {
            parquet_count += 1;
        }
        etag_hasher.update(p.as_bytes());
        etag_hasher.update(e.metadata().etag().unwrap_or_default().as_bytes());
        let rel = p.strip_prefix(&parsed.path).unwrap_or(&p).to_string();
        rel_paths.push(rel);
    }

    let kind = if parquet_count > 0 {
        "parquet_dataset"
    } else {
        "external_prefix"
    };
    let mut schema = summarize_prefix_entries(&rel_paths, parquet_count);
    if truncated {
        schema["probe_truncated"] = json!(true);
    }

    Ok(ProbeOutcome {
        status: "ok".into(),
        parsed: parsed.clone(),
        mount_name,
        kind: kind.into(),
        mime_type: "inode/directory".into(),
        byte_size: total_bytes,
        object_count: count,
        etag: etag_hasher.finalize().to_hex()[..16].to_string(),
        schema,
        hint: None,
    })
}

/// Sanitize a relative `subpath`/`sub_prefix`, rejecting absolute paths or `..` traversal.
pub fn validate_relative_subpath(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_start_matches('/');
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let mut clean = Vec::new();
    for seg in trimmed.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(anyhow!("invalid relative subpath containing '..'"));
        }
        clean.push(seg);
    }
    Ok(clean.join("/"))
}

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

/// Canonicalize `base` and `base.join(clean_sub)` and reject any symlink escape outside `base`.
pub fn resolve_confined_local_path(base: &Path, clean_sub: &str) -> Result<PathBuf> {
    let canon_base = fs::canonicalize(base)
        .map_err(|_| anyhow!("local path does not exist: {}", base.display()))?;
    let candidate = if clean_sub.is_empty() {
        canon_base.clone()
    } else {
        canon_base.join(clean_sub)
    };
    let canon_target = fs::canonicalize(&candidate)
        .map_err(|_| anyhow!("local subpath does not exist: {}", candidate.display()))?;
    if !canon_target.starts_with(&canon_base) {
        return Err(anyhow!(
            "path '{}' escapes registered asset root via symlink",
            clean_sub
        ));
    }
    Ok(canon_target)
}

/// Read at most `max_bytes` from a local file, returning an error if the file exceeds the preview cap.
pub fn read_bounded_local_file(path: &Path, max_bytes: u64) -> Result<Vec<u8>> {
    let file = File::open(path)?;
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1)).read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(anyhow!(
            "local file exceeds {} MiB inline preview limit",
            max_bytes / (1024 * 1024)
        ));
    }
    Ok(buf)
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
    let mut out = Vec::new();
    for entry in fs::read_dir(&target)? {
        let entry = entry?;
        let p = entry.path();
        let Ok(canon_entry) = fs::canonicalize(&p) else {
            continue;
        };
        if !canon_entry.starts_with(&canon_base) {
            continue;
        }
        let meta = fs::metadata(&canon_entry)?;
        let rel = p
            .strip_prefix(&canon_base)
            .unwrap_or(&p)
            .to_string_lossy()
            .to_string();
        out.push(AssetObjectEntry {
            path: rel,
            is_dir: meta.is_dir(),
            byte_size: if meta.is_dir() { 0 } else { meta.len() as i64 },
            etag: if meta.is_dir() { String::new() } else { local_file_etag(&meta) },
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
    let parsed = parse_external_url(&asset.source_url)?;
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
    let mut lister = op.lister_with(&full_prefix).limit(cap).await?;
    let mut out = Vec::new();
    while let Some(e) = lister.try_next().await? {
        let p = e.path().to_string();
        let rel = p
            .strip_prefix(&parsed.path)
            .unwrap_or(&p)
            .trim_start_matches('/')
            .trim_end_matches('/')
            .to_string();
        if p == full_prefix || rel.is_empty() {
            continue;
        }
        let meta = e.metadata();
        out.push(AssetObjectEntry {
            path: rel,
            is_dir: meta.is_dir(),
            byte_size: meta.content_length() as i64,
            etag: meta.etag().unwrap_or_default().to_string(),
        });
        if out.len() >= cap {
            break;
        }
    }
    out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.path.cmp(&b.path)));
    Ok(out)
}

/// Zero-copy content preview reader for managed blobs, local files (or subpaths inside indexed
/// local folders), and bounded (<= 5 MiB) on-demand cloud object reads.
pub async fn read_asset_content_preview(
    config: &Config,
    creds: &CredentialsFile,
    asset: &AssetRecord,
    subpath: Option<&str>,
    managed_blob_path: Option<PathBuf>,
) -> ContentPreviewOutcome {
    read_asset_content_preview_with_cache(config, creds, asset, subpath, managed_blob_path, None)
        .await
}

/// Content preview reader that additionally caches remote cloud object reads in the L3 bounded
/// disk LRU cache (`~/.chaosfold/cache/hydrated/`) when `cache_ctx` is supplied.
pub async fn read_asset_content_preview_with_cache(
    config: &Config,
    creds: &CredentialsFile,
    asset: &AssetRecord,
    subpath: Option<&str>,
    managed_blob_path: Option<PathBuf>,
    cache_ctx: Option<(&Store, &HydratedCacheManager)>,
) -> ContentPreviewOutcome {
    let clean_sub = match validate_relative_subpath(subpath.unwrap_or("")) {
        Ok(s) => s,
        Err(e) => {
            return ContentPreviewOutcome::Error {
                status_code: 400,
                message: e.to_string(),
            }
        }
    };

    if let Some(blob) = managed_blob_path {
        let blob_read = blob.clone();
        return match tokio::task::spawn_blocking(move || {
            read_bounded_local_file(&blob_read, MAX_REMOTE_PREVIEW_BYTES)
        })
        .await
        .expect("managed blob bounded preview task")
        {
            Ok(bytes) => ContentPreviewOutcome::Bytes {
                mime_type: if !asset.mime_type.is_empty() {
                    asset.mime_type.clone()
                } else {
                    guess_mime(&blob.to_string_lossy())
                },
                cache_control: "public, max-age=31536000, immutable",
                bytes,
            },
            Err(e) => {
                let msg = e.to_string();
                let status_code = if msg.contains("inline preview limit") {
                    413
                } else {
                    404
                };
                ContentPreviewOutcome::Error {
                    status_code,
                    message: msg,
                }
            }
        };
    }

    if asset.mount_name == "local_fs" {
        let base = PathBuf::from(&asset.remote_prefix);
        let probe_path = if clean_sub.is_empty() {
            base.clone()
        } else {
            base.join(&clean_sub)
        };
        let sub_owned = clean_sub.clone();
        let is_skill = asset.kind == "skill";
        return match crate::fs_probe::default_fs_probe_guard()
            .run_probe_result(
                &probe_path,
                crate::fs_probe::EXPLICIT_FS_PROBE_TIMEOUT,
                move || {
                    let mut target = resolve_confined_local_path(&base, &sub_owned)?;
                    if target.is_dir() && sub_owned.is_empty() && is_skill {
                        target = resolve_confined_local_path(&base, "SKILL.md")?;
                    }
                    if target.is_dir() {
                        return Err(anyhow!(
                            "asset points to a directory; pass ?subpath=<relative_file> or use list_objects"
                        ));
                    }
                    let bytes = read_bounded_local_file(&target, MAX_REMOTE_PREVIEW_BYTES)?;
                    Ok((target, bytes))
                },
            )
            .await
        {
            Ok((target, bytes)) => {
                let mime = if clean_sub.is_empty() && !asset.mime_type.is_empty() {
                    asset.mime_type.clone()
                } else {
                    guess_mime(&target.to_string_lossy())
                };
                ContentPreviewOutcome::Bytes {
                    bytes,
                    mime_type: mime,
                    cache_control: "no-cache",
                }
            }
            Err(e) => {
                let msg = e.to_string();
                if msg.contains("escapes registered asset root") {
                    return ContentPreviewOutcome::Error {
                        status_code: 403,
                        message: msg,
                    };
                }
                if msg.contains("inline preview limit") {
                    return ContentPreviewOutcome::Error {
                        status_code: 413,
                        message: msg,
                    };
                }
                if msg.contains("points to a directory") {
                    return ContentPreviewOutcome::Error {
                        status_code: 400,
                        message: msg,
                    };
                }
                if let Some(files) = extract_inline_skill_files(&asset.schema) {
                    let key = if clean_sub.is_empty() { "SKILL.md" } else { clean_sub.as_str() };
                    if let Some(text) = files.get(key) {
                        return ContentPreviewOutcome::Bytes {
                            bytes: text.as_bytes().to_vec(),
                            mime_type: guess_mime(key),
                            cache_control: "no-cache",
                        };
                    }
                }
                ContentPreviewOutcome::Error {
                    status_code: 404,
                    message: msg,
                }
            }
        };
    }

    if let Some(files) = extract_inline_skill_files(&asset.schema) {
        let key = if clean_sub.is_empty() {
            "SKILL.md"
        } else {
            clean_sub.as_str()
        };
        return match files.get(key) {
            Some(text) => ContentPreviewOutcome::Bytes {
                bytes: text.as_bytes().to_vec(),
                mime_type: guess_mime(key),
                cache_control: "no-cache",
            },
            None => ContentPreviewOutcome::Error {
                status_code: 404,
                message: format!("file '{}' not found in inline skill bundle", key),
            },
        };
    }

    let Ok(parsed) = parse_external_url(&asset.source_url) else {
        return ContentPreviewOutcome::Error {
            status_code: 501,
            message: "remote content streaming not yet hydrated".into(),
        };
    };

    let op = match build_cloud_operator(config, creds, &parsed) {
        Ok(CloudOperatorResult::Ready { op, .. }) => op,
        Ok(CloudOperatorResult::NotCloud) => {
            return ContentPreviewOutcome::Error {
                status_code: 501,
                message: "remote content streaming not yet hydrated".into(),
            }
        }
        Ok(CloudOperatorResult::CredentialsRequired { hint, .. }) => {
            return ContentPreviewOutcome::Error {
                status_code: 403,
                message: hint,
            }
        }
        Err(e) => {
            return ContentPreviewOutcome::Error {
                status_code: 500,
                message: e.to_string(),
            }
        }
    };
    let obj_key = if clean_sub.is_empty() {
        if parsed.is_prefix {
            return ContentPreviewOutcome::Error {
                status_code: 400,
                message: "cloud prefix asset requires ?subpath=<relative_key> to preview an object".into(),
            };
        }
        parsed.path.clone()
    } else if parsed.path.is_empty() || parsed.path.ends_with('/') {
        format!("{}{}", parsed.path, clean_sub)
    } else {
        format!("{}/{}", parsed.path, clean_sub)
    };

    match op.stat(&obj_key).await {
        Ok(meta) => {
            if meta.content_length() > MAX_REMOTE_PREVIEW_BYTES {
                return ContentPreviewOutcome::Error {
                    status_code: 413,
                    message: format!(
                        "remote object '{}' is {} bytes, exceeding {} MiB inline preview limit",
                        obj_key,
                        meta.content_length(),
                        MAX_REMOTE_PREVIEW_BYTES / (1024 * 1024)
                    ),
                };
            }
            let read_res: Result<Vec<u8>> = if let Some((store, cache)) = cache_ctx {
                let etag = meta.etag().unwrap_or_default().to_string();
                let max_bytes = config.data_plane.max_cache_bytes();
                cache
                    .get_or_fetch(
                        store,
                        HydrateFetchMeta {
                            asset_id: &asset.id,
                            source_url: &asset.source_url,
                            bucket: &parsed.bucket,
                            object_key: &obj_key,
                            etag: &etag,
                        },
                        max_bytes,
                        || async {
                            op.read(&obj_key)
                                .await
                                .map(|b| b.to_vec())
                                .map_err(Into::into)
                        },
                    )
                    .await
                    .map(|(bytes, _hit)| bytes)
            } else {
                op.read(&obj_key)
                    .await
                    .map(|b| b.to_vec())
                    .map_err(Into::into)
            };
            match read_res {
                Ok(bytes) => ContentPreviewOutcome::Bytes {
                    bytes,
                    mime_type: meta
                        .content_type()
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| guess_mime(&obj_key)),
                    cache_control: "no-cache",
                },
                Err(e) => ContentPreviewOutcome::Error {
                    status_code: 502,
                    message: e.to_string(),
                },
            }
        }
        Err(e) => ContentPreviewOutcome::Error {
            status_code: 404,
            message: e.to_string(),
        },
    }
}

/// Fast non-destructive health check for any local or cloud asset (stat/credential check only).
pub fn inspect_asset_health(
    config: &Config,
    creds: &CredentialsFile,
    local_replica_id: &str,
    asset: &AssetRecord,
) -> AssetHealth {
    let source_device = asset
        .provenance
        .get("source_device_label")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let source_replica = asset
        .provenance
        .get("source_replica_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    if asset.mount_name == "local_fs" && !asset.remote_prefix.is_empty() {
        let p = Path::new(&asset.remote_prefix);
        if !p.exists() {
            if let Some(files) = extract_inline_skill_files(&asset.schema) {
                let count = files.len();
                return AssetHealth {
                    status: "ready".into(),
                    detail: format!(
                        "Portable inline skill bundle ({} file{}) synced across replicas",
                        count,
                        if count == 1 { "" } else { "s" }
                    ),
                    source_device,
                };
            }
            if !source_replica.is_empty() && source_replica != local_replica_id {
                return AssetHealth {
                    status: "other_device".into(),
                    detail: format!(
                        "Indexed on device '{}' at {}",
                        if source_device.is_empty() { source_replica } else { &source_device },
                        asset.remote_prefix
                    ),
                    source_device,
                };
            }
            return AssetHealth {
                status: "missing".into(),
                detail: format!("Local path not found: {}", asset.remote_prefix),
                source_device,
            };
        }
        if p.is_file() {
            let cur_etag = fs::metadata(p).map(|m| local_file_etag(&m)).unwrap_or_default();
            if !asset.etag.is_empty() && !cur_etag.is_empty() && asset.etag != cur_etag {
                return AssetHealth {
                    status: "modified".into(),
                    detail: "Local file modified since last index; run refresh to update metadata".into(),
                    source_device,
                };
            }
        }
        return AssetHealth {
            status: "ready".into(),
            detail: "Local path available zero-copy".into(),
            source_device,
        };
    }

    if let Ok(parsed) = parse_external_url(&asset.source_url) {
        let (eff_backend, _, _) = resolve_cloud_mount(config, &parsed);
        match build_cloud_operator(config, creds, &parsed) {
            Ok(CloudOperatorResult::Ready { .. }) => {
                return AssetHealth {
                    status: "cloud_ready".into(),
                    detail: format!(
                        "{} bucket '{}' credentials configured",
                        eff_backend.as_str().to_uppercase(),
                        parsed.bucket
                    ),
                    source_device,
                };
            }
            Ok(CloudOperatorResult::CredentialsRequired { hint, .. }) => {
                return AssetHealth {
                    status: "credentials_required".into(),
                    detail: hint,
                    source_device,
                };
            }
            Ok(CloudOperatorResult::NotCloud) => {}
            Err(e) => {
                return AssetHealth {
                    status: "credentials_required".into(),
                    detail: e.to_string(),
                    source_device,
                };
            }
        }
    }

    AssetHealth {
        status: "ready".into(),
        detail: "Available".into(),
        source_device,
    }
}

/// Compute ETag-aware local hydration cache path for external assets.
pub fn hydrated_cache_path(
    cache_dir: &Path,
    backend: &str,
    bucket: &str,
    key: &str,
    etag: &str,
) -> PathBuf {
    let mut hasher = blake3::Hasher::new();
    hasher.update(format!("{}:{}:{}:{}", backend, bucket, key, etag).as_bytes());
    let h = hasher.finalize().to_hex().to_string();
    let ext = Path::new(key)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    cache_dir.join("hydrated").join(format!("{}{}", h, ext))
}

/// Resolve the physical cloud backend, mount name, and `MountConfig` for a parsed URL.
/// Resolve an S3-compatible mount configuration by bucket name (`backend = "s3"` or `"r2"`).
pub(crate) fn resolve_cloud_mount<'a>(
    config: &'a Config,
    parsed: &ParsedAssetUrl,
) -> (ExternalBackend, String, Option<&'a MountConfig>) {
    if matches!(parsed.backend, ExternalBackend::Http | ExternalBackend::Fs) {
        return (parsed.backend.clone(), String::new(), None);
    }
    for (name, cfg) in &config.mounts {
        if cfg.bucket == parsed.bucket
            && matches!(cfg.backend.trim().to_ascii_lowercase().as_str(), "s3" | "r2")
        {
            return (ExternalBackend::S3, name.clone(), Some(cfg));
        }
    }
    (
        parsed.backend.clone(),
        format!("{}:{}", parsed.backend.as_str(), parsed.bucket),
        None,
    )
}

pub(crate) fn resolve_secret_with_creds(
    configured_env: Option<&str>,
    cred_val: Option<&str>,
    defaults: &[&str],
) -> String {
    if let Some(env_name) = configured_env.filter(|s| !s.trim().is_empty()) {
        if let Ok(val) = std::env::var(env_name) {
            if !val.trim().is_empty() {
                return val;
            }
        }
    }
    if let Some(val) = cred_val.filter(|s| !s.trim().is_empty()) {
        return val.trim().to_string();
    }
    for env_name in defaults {
        if let Ok(val) = std::env::var(env_name) {
            if !val.trim().is_empty() {
                return val;
            }
        }
    }
    String::new()
}

pub(crate) fn non_empty(candidates: &[&str]) -> String {
    for c in candidates {
        if !c.trim().is_empty() {
            return c.trim().to_string();
        }
    }
    String::new()
}

#[doc(hidden)]
pub fn walk_dir_bounded(
    dir: &Path,
    max_entries: usize,
    cb: &mut dyn FnMut(&Path, u64),
) -> Result<()> {
    let mut stack = vec![dir.to_path_buf()];
    let mut seen = 0usize;
    while let Some(cur) = stack.pop() {
        for entry in fs::read_dir(&cur)? {
            if seen >= max_entries {
                return Ok(());
            }
            let entry = entry?;
            let path = entry.path();
            let meta = entry.metadata()?;
            if meta.is_dir() {
                stack.push(path);
            } else {
                seen += 1;
                cb(&path, meta.len());
            }
        }
    }
    Ok(())
}

pub fn guess_mime(path: &str) -> String {
    let lower = path.to_lowercase();
    if lower.ends_with(".md") {
        "text/markdown"
    } else if lower.ends_with(".json") || lower.ends_with(".jsonl") || lower.ends_with(".ndjson") {
        "application/json"
    } else if lower.ends_with(".pdf") {
        "application/pdf"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".csv") || lower.ends_with(".tsv") {
        "text/csv"
    } else if lower.ends_with(".parquet") {
        "application/vnd.apache.parquet"
    } else if lower.ends_with(".py") {
        "text/x-python"
    } else if lower.ends_with(".sh") {
        "text/x-shellscript"
    } else if lower.ends_with(".yaml") || lower.ends_with(".yml") {
        "text/yaml"
    } else if lower.ends_with(".toml") {
        "application/toml"
    } else if lower.ends_with(".txt") {
        "text/plain"
    } else {
        "application/octet-stream"
    }
    .to_string()
}
