use super::assets::AssetManageBody;
use super::request_ctx::{
    actor_from_headers, commit_with_implicit_cas, err_resp, guard_inline_skill_probe,
    guard_skill_bundle_mut, mark_persisted_from_headers,
};
use crate::external_assets::{probe_external_asset_with_creds, ProbeOutcome};
use crate::state::AppState;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::config::{Config, CredentialsFile};
use kernel_core::models::{now_utc_rfc3339, AssetRecord};
use kernel_core::ops::OpPayload;
use kernel_core::skill_bundle::{
    collect_skill_bundle, has_inline_skill_content, resolve_materialized_skill_dir,
    sync_bundle_manifest, SkillBundle,
};
use kernel_store::{RevisionCheck, RevisionTarget};
use serde_json::json;
use std::path::Path;

fn build_cached_skill_refresh_op(asset: AssetRecord, bundle: &SkillBundle) -> (String, String, OpPayload) {
    let next_schema = bundle.to_schema_json(
        asset
            .schema
            .get("portable_rel_path")
            .and_then(|v| v.as_str()),
    );
    let next_desc = if !bundle.description.is_empty() {
        bundle.description.clone()
    } else {
        asset.description.clone()
    };
    let asset_scope = asset.scope_id.clone();
    let expected_rev = asset.revision.clone();
    let op = OpPayload::AssetUpsert {
        id: asset.id,
        uri: asset.uri,
        title: asset.title,
        description: next_desc,
        kind: "skill".into(),
        storage_mode: asset.storage_mode,
        source_url: asset.source_url,
        mount_name: asset.mount_name,
        remote_prefix: asset.remote_prefix,
        local_blob_sha256: asset.local_blob_sha256,
        mime_type: "text/markdown".into(),
        byte_size: bundle.total_bytes,
        object_count: bundle.files.len() as i64,
        etag: format!("bundle:{}", &bundle.bundle_blake3[..16]),
        schema: next_schema,
        descriptor: asset.descriptor,
        current_version: asset.current_version,
        tags: asset.tags,
        derived_from: asset.derived_from,
        provenance: asset.provenance,
        verification_status: "verified".into(),
        timestamp: now_utc_rfc3339(),
    };
    (asset_scope, expected_rev, op)
}

enum RefreshCommitOutcome {
    Committed,
    Missing,
    SourceChanged { current_source: String },
}

fn commit_cached_skill_refresh(
    state: &AppState,
    headers: &HeaderMap,
    asset: AssetRecord,
    mat_dir: &Path,
    mut bundle: SkillBundle,
    live_cfg: &Config,
    live_creds: &CredentialsFile,
) -> Response {
    if let Err(r) = guard_skill_bundle_mut(state, &mut bundle) {
        return *r;
    }
    let _ = sync_bundle_manifest(mat_dir, &asset.uri, &bundle.bundle_blake3, &bundle.files);
    let asset_id = asset.id.clone();
    let commit_res = commit_with_implicit_cas(None, |_| {
        let Some(fresh) = state.store.get_asset(&asset_id)? else {
            return Ok(RefreshCommitOutcome::Missing);
        };
        let (asset_scope, expected_revision, op) = build_cached_skill_refresh_op(fresh, &bundle);
        let chk = RevisionCheck {
            target: RevisionTarget::Asset(asset_id.clone()),
            expected_revision,
        };
        state.store.commit_ops_checked(
            actor_from_headers(headers, "api"),
            Some(&asset_scope),
            vec![op],
            Some(&chk),
        )?;
        Ok(RefreshCommitOutcome::Committed)
    });
    match commit_res {
        Ok(RefreshCommitOutcome::Committed) => {}
        Ok(RefreshCommitOutcome::Missing) => {
            return err_resp(StatusCode::NOT_FOUND, format!("asset not found: {}", asset_id));
        }
        Ok(RefreshCommitOutcome::SourceChanged { .. }) => unreachable!(),
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
    mark_persisted_from_headers(state, headers);
    state.emit("asset_updated", &asset_id, None, None);
    let refreshed = state.store.get_asset(&asset_id).ok().flatten();
    let health = refreshed.as_ref().map(|a| {
        crate::asset_store::inspect_unified_asset_health(&state.store, live_cfg, live_creds, a)
    });
    Json(json!({
        "status": "ok",
        "asset": refreshed,
        "refreshed": true,
        "source": "materialized_cache",
        "health": health
    }))
    .into_response()
}

fn find_dirty_cached_skill_bundle(state: &AppState, asset: &AssetRecord) -> Option<(std::path::PathBuf, SkillBundle)> {
    if asset.kind != "skill" && !has_inline_skill_content(&asset.schema) {
        return None;
    }
    let mat_dir = resolve_materialized_skill_dir(state.store.cache_dir(), &asset.uri, &asset.id);
    let source_missing = asset.source_url.is_empty()
        || (asset.mount_name == "local_fs" && !Path::new(&asset.remote_prefix).exists());
    let prev_hash = asset
        .schema
        .get("bundle_blake3")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let bundle = mat_dir
        .join("SKILL.md")
        .is_file()
        .then(|| collect_skill_bundle(&mat_dir).ok())
        .flatten()
        .filter(|b| source_missing || b.bundle_blake3 != prev_hash)?;
    Some((mat_dir, bundle))
}

fn is_managed_dataset_asset(asset: &AssetRecord) -> bool {
    asset.storage_mode == "managed"
        && (kernel_core::models::is_structured_data_uri(&asset.uri)
            || asset.uri.starts_with("dataset://crystallized/")
            || kernel_store::dataset::DatasetKind::parse(&asset.kind).is_some())
}

fn build_probe_refresh_op(
    asset: AssetRecord,
    probe: &ProbeOutcome,
) -> (String, String, OpPayload) {
    let next_kind = if matches!(asset.kind.as_str(), "" | "external_prefix" | "raw_blob") {
        probe.kind.clone()
    } else {
        asset.kind
    };
    let next_verif = if asset.verification_status == "unverified" {
        "verified".to_string()
    } else {
        asset.verification_status
    };
    let mut next_prov = asset.provenance;
    let _ = next_prov
        .as_object_mut()
        .and_then(|obj| obj.remove("credentials_hint"));
    let asset_scope = asset.scope_id.clone();
    let expected_rev = asset.revision.clone();
    let op = OpPayload::AssetUpsert {
        id: asset.id,
        uri: asset.uri,
        title: asset.title,
        description: asset.description,
        kind: next_kind,
        storage_mode: asset.storage_mode,
        source_url: asset.source_url,
        mount_name: probe.mount_name.clone(),
        remote_prefix: asset.remote_prefix,
        local_blob_sha256: asset.local_blob_sha256,
        mime_type: probe.mime_type.clone(),
        byte_size: probe.byte_size,
        object_count: probe.object_count,
        etag: probe.etag.clone(),
        schema: probe.schema.clone(),
        descriptor: asset.descriptor,
        current_version: asset.current_version,
        tags: asset.tags,
        derived_from: asset.derived_from,
        provenance: next_prov,
        verification_status: next_verif,
        timestamp: now_utc_rfc3339(),
    };
    (asset_scope, expected_rev, op)
}

async fn refresh_asset_from_probe(
    state: &AppState,
    headers: &HeaderMap,
    asset: AssetRecord,
    live_cfg: &Config,
    live_creds: &CredentialsFile,
) -> Response {
    let probed_source_url = asset.source_url.clone();
    let mut probe =
        match probe_external_asset_with_creds(live_cfg, live_creds, &probed_source_url).await {
            Ok(p) => p,
            Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
        };
    if probe.status == "credentials_required" {
        return Json(json!({ "status": "credentials_required", "hint": probe.hint }))
            .into_response();
    }
    if let Err(r) = guard_inline_skill_probe(state, &mut probe) {
        return *r;
    }
    let asset_id = asset.id.clone();
    let commit_res = commit_with_implicit_cas(None, |_| {
        let Some(fresh) = state.store.get_asset(&asset_id)? else {
            return Ok(RefreshCommitOutcome::Missing);
        };
        // R12-P1-09 & P1-04: Verify the probed source identity has not changed and that the asset
        // did not become a managed dataset during the async probe before applying probe metadata.
        if is_managed_dataset_asset(&fresh) {
            return Ok(RefreshCommitOutcome::SourceChanged {
                current_source: format!("managed dataset {}", fresh.uri),
            });
        }
        if fresh.source_url != probed_source_url {
            return Ok(RefreshCommitOutcome::SourceChanged {
                current_source: fresh.source_url,
            });
        }
        let (asset_scope, expected_revision, op) = build_probe_refresh_op(fresh, &probe);
        let chk = RevisionCheck {
            target: RevisionTarget::Asset(asset_id.clone()),
            expected_revision,
        };
        state.store.commit_ops_checked(
            actor_from_headers(headers, "api"),
            Some(&asset_scope),
            vec![op],
            Some(&chk),
        )?;
        Ok(RefreshCommitOutcome::Committed)
    });
    match commit_res {
        Ok(RefreshCommitOutcome::Committed) => {}
        Ok(RefreshCommitOutcome::Missing) => {
            return err_resp(StatusCode::NOT_FOUND, format!("asset not found: {}", asset_id));
        }
        Ok(RefreshCommitOutcome::SourceChanged { current_source }) => {
            return err_resp(
                StatusCode::CONFLICT,
                format!(
                    "asset source_url changed during refresh (probed '{}', current '{}'); retry refresh",
                    probed_source_url, current_source
                ),
            );
        }
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
    mark_persisted_from_headers(state, headers);
    state.emit("asset_updated", &asset_id, None, None);
    let refreshed = state.store.get_asset(&asset_id).ok().flatten();
    let health = refreshed.as_ref().map(|a| {
        crate::asset_store::inspect_unified_asset_health(&state.store, live_cfg, live_creds, a)
    });
    Json(json!({ "status": "ok", "asset": refreshed, "refreshed": true, "health": health }))
        .into_response()
}

pub(super) async fn asset_action_refresh(
    state: &AppState,
    headers: &HeaderMap,
    req: AssetManageBody,
) -> Response {
    let key = req.asset_id.or(req.uri).unwrap_or_default();
    let Some(asset) = state.store.get_asset(&key).ok().flatten() else {
        return err_resp(StatusCode::NOT_FOUND, format!("asset not found: {}", key));
    };
    let (live_cfg, live_creds) = state.store.live_config_and_credentials();
    if let Some((mat_dir, bundle)) = find_dirty_cached_skill_bundle(state, &asset) {
        return commit_cached_skill_refresh(
            state,
            headers,
            asset,
            &mat_dir,
            bundle,
            &live_cfg,
            &live_creds,
        );
    }
    if asset.source_url.is_empty() || is_managed_dataset_asset(&asset) {
        return Json(json!({ "status": "ok", "asset": asset, "refreshed": false })).into_response();
    }
    refresh_asset_from_probe(state, headers, asset, &live_cfg, &live_creds).await
}
