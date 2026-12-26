use super::config::{resolve_data_plane, ResolveOutcome, ResolvedDataPlane};
use super::crypto::{read_verified_local_blob, resolve_todo_image_key};
use super::{DataPlaneSyncReport, PendingUploadRecord};
use anyhow::{anyhow, Result};
use kernel_core::config::Config;
use kernel_core::scope::ScopeFilter;
use kernel_store::Store;
use kernel_sync::crypto::{decrypt_segment, encrypt_segment, key_fingerprint};
use std::collections::BTreeSet;

fn collect_referenced_todo_image_blobs(store: &Store) -> Result<Vec<String>> {
    let mut referenced = BTreeSet::new();
    for todo in store.list_all_todos_in_scope(&ScopeFilter::All)? {
        for att in todo.attachments {
            referenced.insert(att.blob_file);
        }
    }
    Ok(referenced.into_iter().collect())
}

pub(super) fn todo_image_remote_key(
    key_prefix: &str,
    blob_file: &str,
    key_fp: Option<&str>,
) -> String {
    match key_fp.map(str::trim).filter(|s| !s.is_empty()) {
        Some(fp) => format!("{}todo_images/{}.{}.enc", key_prefix, blob_file, fp),
        None => format!("{}todo_images/{}", key_prefix, blob_file),
    }
}

async fn push_single_todo_image_staged(
    store: &Store,
    dp: &ResolvedDataPlane,
    opt_key: &Option<[u8; 32]>,
    blob_file: &str,
    plain_bytes: &[u8],
    force: bool,
    verify_live: bool,
) -> Result<Option<PendingUploadRecord>> {
    let encrypted = opt_key.is_some();
    let key_fp = opt_key.as_ref().map(key_fingerprint);
    let remote_key = todo_image_remote_key(&dp.key_prefix, blob_file, key_fp.as_deref());
    let local_marker = dp.upload_marker("todo_image", &remote_key);
    if !force && store.is_data_plane_uploaded(&local_marker)? {
        if !verify_live || dp.stat_optional(&remote_key).await?.is_some() {
            return Ok(None);
        }
    }
    let wire = match opt_key {
        Some(k) => encrypt_segment(k, &remote_key, plain_bytes)?,
        None => plain_bytes.to_vec(),
    };
    let sz = wire.len() as i64;
    dp.write(&remote_key, wire).await?;
    Ok(Some(PendingUploadRecord {
        local_key: local_marker,
        remote_key,
        kind: "todo_image".into(),
        blake3_hash: blob_file[..64].to_string(),
        byte_size: sz,
        encrypted,
    }))
}

async fn hydrate_single_todo_image(
    store: &Store,
    dp: &ResolvedDataPlane,
    opt_key: &Option<[u8; 32]>,
    blob_file: &str,
) -> Result<Option<(Vec<u8>, i64)>> {
    let encrypted = opt_key.is_some();
    let key_fp = opt_key.as_ref().map(key_fingerprint);
    let primary_key = todo_image_remote_key(&dp.key_prefix, blob_file, key_fp.as_deref());
    let Some(wire_bytes) = dp.read_optional(&primary_key).await? else {
        return Ok(None);
    };
    let used_key = primary_key;
    let dl_sz = wire_bytes.len() as i64;
    let plain = match opt_key {
        Some(k) => decrypt_segment(k, &used_key, &wire_bytes)?,
        None => wire_bytes,
    };
    let actual_hash = blake3::hash(&plain).to_hex();
    let expected_hash = &blob_file[..64];
    if actual_hash.as_str() != expected_hash {
        return Err(anyhow!("todo image BLAKE3 mismatch for {}", blob_file));
    }
    let ext = &blob_file[65..];
    store.write_todo_image_blob(&plain, ext)?;
    let local_marker = dp.upload_marker("todo_image", &used_key);
    store.record_data_plane_upload(
        &local_marker,
        &used_key,
        "todo_image",
        expected_hash,
        dl_sz,
        encrypted,
    )?;
    Ok(Some((plain, dl_sz)))
}

pub async fn push_todo_image_if_configured(store: &Store, blob_file: &str, plain_bytes: &[u8]) {
    let (cfg, creds) = store.live_config_and_credentials();
    if !cfg.data_plane.sync_todo_images {
        return;
    }
    if let (ResolveOutcome::Ready(dp), Ok(opt_key)) = (
        resolve_data_plane(&cfg, &creds),
        resolve_todo_image_key(store, &cfg),
    ) {
        if let Ok(Some(rec)) = push_single_todo_image_staged(
            store, &dp, &opt_key, blob_file, plain_bytes, false, true,
        )
        .await
        {
            let _ = store.record_data_plane_upload(
                &rec.local_key,
                &rec.remote_key,
                &rec.kind,
                &rec.blake3_hash,
                rec.byte_size,
                rec.encrypted,
            );
        }
    }
}

pub async fn hydrate_todo_image_on_demand(store: &Store, blob_file: &str) -> Option<Vec<u8>> {
    let (cfg, creds) = store.live_config_and_credentials();
    if !cfg.data_plane.sync_todo_images {
        return None;
    }
    let ResolveOutcome::Ready(dp) = resolve_data_plane(&cfg, &creds) else {
        return None;
    };
    let opt_key = resolve_todo_image_key(store, &cfg).ok()?;
    let hydrated = hydrate_single_todo_image(store, &dp, &opt_key, blob_file)
        .await
        .ok()
        .flatten();
    hydrated.map(|(plain, _)| plain)
}

pub(super) async fn sync_todo_images(
    store: &Store,
    cfg: &Config,
    dp: &ResolvedDataPlane,
    rekey: bool,
    verify_remote_budget: Option<usize>,
    pending_uploads: &mut Vec<PendingUploadRecord>,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    let opt_img_key = resolve_todo_image_key(store, cfg)?;
    let blobs = collect_referenced_todo_image_blobs(store)?;
    let local_blobs: Vec<(String, std::path::PathBuf, bool)> = blobs
        .into_iter()
        .filter_map(|bf| {
            let (local_path, _) = store.todo_image_blob_path(&bf)?;
            let is_local = local_path.is_file();
            Some((bf, local_path, is_local))
        })
        .collect();
    let local_total = local_blobs.iter().filter(|(_, _, is_local)| *is_local).count();
    let space_key = store.data_store_dir().to_string_lossy();
    let dest_id = dp.destination_id();
    let start_slot = super::advance_verify_rotation_cursor(
        &space_key,
        &dest_id,
        "todo_images",
        local_total,
        verify_remote_budget,
    );
    let mut local_idx = 0usize;
    for (bf, local_path, is_local) in local_blobs {
        if is_local {
            let verify_live = super::should_verify_slot(
                local_idx,
                local_total.max(1),
                start_slot,
                verify_remote_budget,
            );
            local_idx += 1;
            let Some(bytes) = read_verified_local_blob(&local_path, &bf[..64]) else {
                report.skipped_missing_blobs += 1;
                report.notes.push(format!(
                    "local todo image {} corrupted (BLAKE3 mismatch); skipped push",
                    bf
                ));
                continue;
            };
            if let Some(rec) = push_single_todo_image_staged(
                store, dp, &opt_img_key, &bf, &bytes, rekey, verify_live,
            )
            .await?
            {
                report.todo_images_pushed += 1;
                report.bytes_uploaded += rec.byte_size;
                pending_uploads.push(rec);
            }
        } else {
            match hydrate_single_todo_image(store, dp, &opt_img_key, &bf).await? {
                Some((_, dl_sz)) => {
                    report.todo_images_hydrated += 1;
                    report.bytes_downloaded += dl_sz;
                }
                None => {
                    report.skipped_missing_blobs += 1;
                    report
                        .notes
                        .push(format!("remote todo image {} not yet uploaded", bf));
                }
            }
        }
    }
    Ok(())
}
