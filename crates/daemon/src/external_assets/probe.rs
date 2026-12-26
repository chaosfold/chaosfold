use super::build_cloud_operator;
use super::local::{
    guess_mime, local_file_etag, probe_local_file_schema, summarize_prefix_entries,
    walk_dir_bounded,
};
use super::{CloudOperatorResult, ProbeOutcome, ReadOnlyCloudAsset};
use anyhow::{anyhow, Result};
use kernel_core::config::{Config, CredentialsFile};
use kernel_core::skill_bundle::collect_skill_bundle;
use kernel_core::url_parser::{parse_external_url, ExternalBackend, ParsedAssetUrl};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};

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
                .run_probe_result(
                    &path,
                    crate::fs_probe::EXPLICIT_FS_PROBE_TIMEOUT,
                    move || probe_local_fs(&parsed_owned),
                )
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
                kind: if parsed.is_prefix {
                    "external_prefix"
                } else {
                    "raw_blob"
                }
                .into(),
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

fn probe_local_skill_bundle(
    path: &Path,
    parsed: &ParsedAssetUrl,
    single_file: bool,
) -> Result<ProbeOutcome> {
    let bundle = collect_skill_bundle(path)?;
    let object_count = if single_file {
        1
    } else {
        bundle.files.len() as i64
    };
    Ok(ProbeOutcome {
        status: "ok".into(),
        parsed: parsed.clone(),
        mount_name: "local_fs".into(),
        kind: "skill".into(),
        mime_type: "text/markdown".into(),
        byte_size: bundle.total_bytes,
        object_count,
        etag: format!("bundle:{}", &bundle.bundle_blake3[..16]),
        schema: bundle.to_schema_json(None),
        hint: None,
    })
}

fn probe_local_file(path: &Path, parsed: &ParsedAssetUrl) -> Result<ProbeOutcome> {
    let meta = fs::metadata(path)?;
    let mime = guess_mime(&parsed.path);
    if path.file_name().and_then(|s| s.to_str()) == Some("SKILL.md") {
        return probe_local_skill_bundle(path, parsed, true);
    }
    let etag = local_file_etag(&meta);
    let kind = if parsed.path.to_lowercase().ends_with(".parquet") {
        "parquet_dataset"
    } else {
        "raw_blob"
    };
    let schema = probe_local_file_schema(path, meta.len());
    Ok(ProbeOutcome {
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
    })
}

fn probe_local_dir(path: &Path, parsed: &ParsedAssetUrl) -> Result<ProbeOutcome> {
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

fn probe_local_fs(parsed: &ParsedAssetUrl) -> Result<ProbeOutcome> {
    let path = Path::new(&parsed.path);
    if !path.exists() {
        return Err(anyhow!("local path does not exist: {}", parsed.path));
    }
    if path.is_file() {
        return probe_local_file(path, parsed);
    }
    if path.join("SKILL.md").is_file() {
        return probe_local_skill_bundle(path, parsed, false);
    }
    probe_local_dir(path, parsed)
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
    op: ReadOnlyCloudAsset,
    parsed: &ParsedAssetUrl,
    mount_name: String,
) -> Result<ProbeOutcome> {
    if !parsed.is_prefix {
        let meta = op.stat(&parsed.path).await?;
        let mime = meta
            .content_type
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
            byte_size: meta.content_length as i64,
            object_count: 1,
            etag: meta.etag.unwrap_or_default(),
            schema: json!({}),
            hint: None,
        });
    }

    probe_prefix_bounded(&op, parsed, mount_name, 1000).await
}

/// Bounded recursive cloud prefix probe that stops after `max_objects` entries so huge
/// multi-thousand-shard buckets stay sub-second during zero-copy registration.
pub async fn probe_prefix_bounded(
    op: &ReadOnlyCloudAsset,
    parsed: &ParsedAssetUrl,
    mount_name: String,
    max_objects: usize,
) -> Result<ProbeOutcome> {
    let cap = max_objects.max(1);
    let (entries, truncated) = op
        .list_recursive_files_bounded(&parsed.path, cap.min(1000), cap, None)
        .await?;
    let mut total_bytes: i64 = 0;
    let mut count: i64 = 0;
    let mut parquet_count: i64 = 0;
    let mut rel_paths = Vec::new();
    let mut etag_hasher = blake3::Hasher::new();

    for e in entries {
        count += 1;
        total_bytes += e.meta.content_length as i64;
        if e.path.to_lowercase().ends_with(".parquet") {
            parquet_count += 1;
        }
        etag_hasher.update(e.path.as_bytes());
        etag_hasher.update(e.meta.etag.as_deref().unwrap_or_default().as_bytes());
        let rel = e.path.strip_prefix(&parsed.path).unwrap_or(&e.path).to_string();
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
