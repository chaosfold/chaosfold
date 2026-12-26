use super::crypto::{
    blob_failure_reason, read_verified_local_blob, require_table_sync_key, resolve_table_sync_key,
    resolve_todo_image_key, resolve_transcript_sync_key,
};
use super::DataPlaneSyncReport;
use anyhow::Result;
use kernel_core::config::Config;
use kernel_core::models::AssetRecord;
use kernel_core::scope::ScopeFilter;
use kernel_store::dataset::DatasetView;
use kernel_store::Store;
use std::collections::HashSet;

fn preflight_transcripts(
    store: &Store,
    cfg: &Config,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    let _ = resolve_transcript_sync_key(store, cfg)?;
    for chunk in store.list_transcript_chunks_for_sync()? {
        let blob_path = kernel_store::apply::safe_transcript_blob_path(
            store.data_store_dir(),
            &chunk.blob_rel_path,
        )
        .unwrap_or_default();
        if !chunk.indexed_local
            || read_verified_local_blob(&blob_path, &chunk.blake3_hash).is_none()
        {
            report.skipped_missing_blobs += 1;
            report.notes.push(format!(
                "local transcript chunk {} {}; rekey preflight failed",
                chunk.chunk_id,
                blob_failure_reason(&blob_path)
            ));
        }
    }
    Ok(())
}

fn preflight_structured_artifact(
    store: &Store,
    cfg: &Config,
    ast: &AssetRecord,
    report: &mut DataPlaneSyncReport,
) -> bool {
    let view = DatasetView::from_asset(ast);
    let pubs = view.all_publications();
    if pubs.is_empty() {
        return false;
    }
    let mut need_key = false;
    for pub_item in pubs {
        let ver_tag = pub_item.version().map(|v| v.as_str()).unwrap_or("v1");
        let b3 = pub_item
            .content_hash()
            .map(|h| h.as_str().to_string())
            .unwrap_or_default();
        let blob_hash = pub_item.effective_blob_sha256().unwrap_or("");
        let blob_path = store.managed_blob_path(blob_hash);
        if blob_hash.is_empty() || read_verified_local_blob(&blob_path, &b3).is_none() {
            report.skipped_missing_blobs += 1;
            report.notes.push(format!(
                "local artifact blob {} for {} ({}); rekey preflight failed",
                blob_failure_reason(&blob_path),
                ast.uri,
                ver_tag
            ));
            continue;
        }
        need_key |= pub_item.encrypted() || cfg.data_plane.encrypt_tables;
    }
    need_key
}

fn preflight_tables_and_assets(
    store: &Store,
    cfg: &Config,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    let opt_key = resolve_table_sync_key(store, cfg)?;
    let all_assets = store.list_all_non_deleted_assets()?;
    let mut need_key = false;

    for ast in &all_assets {
        let is_managed_structured = kernel_core::models::is_structured_data_uri(&ast.uri)
            && matches!(ast.kind.as_str(), "structured_dataset" | "structured_json");
        let is_managed_cryst = ast.storage_mode == "managed" && ast.kind == "parquet_dataset";
        if is_managed_structured || is_managed_cryst {
            need_key |= preflight_structured_artifact(store, cfg, ast, report);
        }
    }
    if need_key {
        require_table_sync_key(&opt_key, "rekey tables/artifacts")?;
    }
    Ok(())
}

fn preflight_todo_images(
    store: &Store,
    cfg: &Config,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    let _ = resolve_todo_image_key(store, cfg)?;
    let check_blobs: Vec<String> = store
        .list_all_todos_in_scope(&ScopeFilter::All)?
        .into_iter()
        .flat_map(|t| t.attachments.into_iter().map(|a| a.blob_file))
        .collect();
    let mut seen_blobs = HashSet::new();
    for bf in check_blobs {
        if !seen_blobs.insert(bf.clone()) {
            continue;
        }
        if let Some((p, _)) = store
            .todo_image_blob_path(&bf)
            .filter(|(p, _)| read_verified_local_blob(p, &bf[..64]).is_none())
        {
            report.skipped_missing_blobs += 1;
            report.notes.push(format!(
                "local todo image {} {}; rekey preflight failed",
                bf,
                blob_failure_reason(&p)
            ));
        }
    }
    Ok(())
}

pub(super) fn preflight_rekey_completeness(
    store: &Store,
    cfg: &Config,
    do_transcripts: bool,
    do_tables: bool,
    do_todo_images: bool,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    if do_transcripts {
        preflight_transcripts(store, cfg, report)?;
    }
    if do_tables {
        preflight_tables_and_assets(store, cfg, report)?;
    }
    if do_todo_images {
        preflight_todo_images(store, cfg, report)?;
    }
    Ok(())
}
