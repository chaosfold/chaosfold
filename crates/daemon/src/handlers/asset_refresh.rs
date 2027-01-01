use super::asset_commands::AssetRefreshCommand;
use super::assets::authorize_asset_in_scope;
use super::request_ctx::{
    commit_with_implicit_cas, control_plane_err_resp, err_resp, guard_inline_skill_probe,
    DaemonRequestContext,
};
use crate::external_assets::{probe_external_asset_with_creds, ProbeOutcome};
use crate::skill_push::{inactive_asset_error_message, push_skill_from_path, SkillPushMode};
use crate::state::AppState;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::{CallerReadCap, ControlPlaneError, ScopePreset};
use kernel_core::config::{Config, CredentialsFile};
use kernel_core::models::{now_utc_rfc3339, AssetRecord};
use kernel_core::ops::OpPayload;
use kernel_core::skill_bundle::{
    effective_skill_bundle_hash, has_inline_skill_content, resolve_materialized_skill_dir,
};
use kernel_store::{RevisionCheck, RevisionTarget};
use serde_json::json;
use std::path::Path;

enum RefreshCommitOutcome {
    Committed(AssetRecord, bool),
    Missing,
    SourceChanged { current_source: String },
}

fn is_skill_asset(asset: &AssetRecord) -> bool {
    asset.kind == "skill" || has_inline_skill_content(&asset.schema)
}

fn is_non_probeable_skill(asset: &AssetRecord) -> bool {
    is_skill_asset(asset)
        && (asset.storage_mode == "managed"
            || asset.source_url.is_empty()
            || asset.mount_name == "control_plane")
}

fn try_refresh_cached_skill_via_push_service(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    auth_cap: &kernel_app::common::CallerReadCap,
    asset: &AssetRecord,
    live_cfg: &Config,
    live_creds: &CredentialsFile,
    explicit_rev: Option<&str>,
) -> Option<Response> {
    if !is_skill_asset(asset) {
        return None;
    }
    if let Some(msg) = inactive_asset_error_message(asset) {
        return Some(err_resp(StatusCode::CONFLICT, msg));
    }
    let mat_dir = resolve_materialized_skill_dir(state.store.cache_dir(), &asset.uri, &asset.id);
    if !mat_dir.join("SKILL.md").is_file() {
        return None;
    }
    let source_missing = asset.storage_mode == "managed"
        || asset.source_url.is_empty()
        || asset.mount_name == "control_plane"
        || (asset.mount_name == "local_fs" && !Path::new(&asset.remote_prefix).exists());
    let actor = req_ctx.actor("api");
    // S4_01: Delegate cached skill refresh through the single-lock skill push service so
    // baseline manifest checks, symlink/skipped-file guards, SecretGuard, and CAS are enforced
    // identically to `skill push` with zero `skill_fs_lock` reentry.
    let out = match push_skill_from_path(
        &state.store,
        &state.skill_fs_lock,
        auth_cap,
        actor,
        &asset.id,
        None,
        SkillPushMode::CachedAssetRefresh,
        explicit_rev,
    ) {
        Ok(o) => o,
        Err(err) => return Some(control_plane_err_resp(err)),
    };
    if !out.pushed && !source_missing {
        return None;
    }
    if out.pushed {
        req_ctx.mark_persisted(state);
        state.emit("asset_updated", &out.asset_id, None, out.revision.clone());
    }
    let refreshed = out.asset;
    let health = refreshed.as_ref().map(|a| {
        crate::asset_store::inspect_unified_asset_health(&state.store, live_cfg, live_creds, a)
    });
    Some(
        Json(json!({
            "status": "ok",
            "asset": refreshed,
            "refreshed": out.pushed,
            "source": "materialized_cache",
            "health": health
        }))
        .into_response(),
    )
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

struct ProbeRefreshBaseline {
    source_url: String,
    is_skill: bool,
    storage_mode: String,
    bundle_hash: Option<String>,
}

fn probe_refresh_conflict_reason(
    fresh: &AssetRecord,
    base: &ProbeRefreshBaseline,
) -> Option<String> {
    if is_managed_dataset_asset(fresh) {
        return Some(format!("managed dataset {}", fresh.uri));
    }
    if fresh.source_url != base.source_url {
        return Some(fresh.source_url.clone());
    }
    if base.is_skill
        && (inactive_asset_error_message(fresh).is_some()
            || fresh.storage_mode == "managed"
            || fresh.storage_mode != base.storage_mode
            || fresh.mount_name == "control_plane"
            || effective_skill_bundle_hash(&fresh.schema) != base.bundle_hash)
    {
        return Some(format!(
            "concurrently modified skill '{}' ({}/{})",
            fresh.uri, fresh.storage_mode, fresh.verification_status
        ));
    }
    None
}

fn commit_probe_refresh_with_cas(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    auth_cap: &CallerReadCap,
    asset_id: &str,
    baseline: &ProbeRefreshBaseline,
    probe: &ProbeOutcome,
    explicit_rev: Option<&str>,
) -> anyhow::Result<RefreshCommitOutcome> {
    let _skill_guard = baseline.is_skill.then(|| {
        state
            .skill_fs_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    });
    commit_with_implicit_cas(explicit_rev, |exp_rev| {
        let Some(fresh) = state.store.get_asset(asset_id)? else {
            return Ok(RefreshCommitOutcome::Missing);
        };
        auth_cap
            .ensure_entity_in_scope(&state.store, "asset", asset_id, &fresh.scope_id)
            .map_err(|e| match e {
                ControlPlaneError::Forbidden(msg) => {
                    anyhow::Error::new(kernel_core::error::CoreError::Forbidden(msg))
                }
                other => anyhow::anyhow!("{}", other),
            })?;
        if let Some(exp) = exp_rev {
            if fresh.revision != exp {
                return Err(anyhow::Error::new(kernel_store::RevisionConflictError {
                    target: fresh.id.clone(),
                    expected: exp.to_string(),
                    actual: fresh.revision.clone(),
                }));
            }
        }
        if let Some(current_source) = probe_refresh_conflict_reason(&fresh, baseline) {
            return Ok(RefreshCommitOutcome::SourceChanged { current_source });
        }
        let (asset_scope, implicit_rev, op) = build_probe_refresh_op(fresh, probe);
        let expected_revision = exp_rev.map(ToString::to_string).unwrap_or(implicit_rev);
        let chk = RevisionCheck {
            target: RevisionTarget::Asset(asset_id.to_string()),
            expected_revision,
        };
        let mut outcome = state.store.commit_ops_checked_with_outcome(
            req_ctx.actor("api"),
            Some(&asset_scope),
            vec![op],
            &chk,
        )?;
        let changed = outcome.assets.iter().any(|a| a.changed);
        let canonical_id = outcome
            .canonical_asset_id(asset_id)
            .unwrap_or(asset_id)
            .to_string();
        let committed = outcome
            .asset_records
            .remove(&canonical_id)
            .or_else(|| outcome.asset_records.remove(asset_id))
            .ok_or_else(|| {
                kernel_core::error::CoreError::Conflict(format!(
                    "asset refresh for '{asset_id}' was superseded by a newer revision or tombstone"
                ))
            })?;
        Ok(RefreshCommitOutcome::Committed(committed, changed))
    })
}

async fn refresh_asset_from_probe(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    auth_cap: &CallerReadCap,
    asset: AssetRecord,
    live_cfg: &Config,
    live_creds: &CredentialsFile,
    explicit_rev: Option<&str>,
) -> Response {
    let is_skill = is_skill_asset(&asset);
    let baseline = ProbeRefreshBaseline {
        source_url: asset.source_url.clone(),
        is_skill,
        storage_mode: asset.storage_mode.clone(),
        bundle_hash: is_skill
            .then(|| effective_skill_bundle_hash(&asset.schema))
            .flatten(),
    };
    let mut probe =
        match probe_external_asset_with_creds(live_cfg, live_creds, &baseline.source_url).await {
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
    let (refreshed, changed) = match commit_probe_refresh_with_cas(
        state,
        req_ctx,
        auth_cap,
        &asset_id,
        &baseline,
        &probe,
        explicit_rev,
    ) {
        Ok(RefreshCommitOutcome::Committed(rec, changed)) => (rec, changed),
        Ok(RefreshCommitOutcome::Missing) => {
            return err_resp(StatusCode::NOT_FOUND, format!("asset not found: {}", asset_id));
        }
        Ok(RefreshCommitOutcome::SourceChanged { current_source }) => {
            return err_resp(
                StatusCode::CONFLICT,
                format!(
                    "asset source_url changed during refresh (probed '{}', current '{}'); retry refresh",
                    baseline.source_url, current_source
                ),
            );
        }
        Err(err) => {
            return super::assets::map_asset_commit_err(&state.store, auth_cap, &asset_id, err);
        }
    };
    if changed {
        req_ctx.mark_persisted(state);
        state.emit(
            "asset_updated",
            &refreshed.id,
            None,
            Some(refreshed.revision.clone()),
        );
    }
    let health =
        crate::asset_store::inspect_unified_asset_health(&state.store, live_cfg, live_creds, &refreshed);
    Json(json!({ "status": "ok", "asset": refreshed, "refreshed": changed, "health": health }))
        .into_response()
}

pub(super) async fn asset_action_refresh(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    cmd: AssetRefreshCommand,
) -> Response {
    let cap = match req_ctx
        .resolve_scope_cap(state, ScopePreset::ScopedAction, None)
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let eff_cap = match cap.effective_authority_cap(&state.store) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    let asset = match state.store.get_asset(&cmd.key) {
        Ok(Some(a)) => a,
        Ok(None) => return err_resp(StatusCode::NOT_FOUND, format!("asset not found: {}", cmd.key)),
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    if let Err(resp) = authorize_asset_in_scope(state, &eff_cap, &asset) {
        return *resp;
    }
    if let Err(mm) = cmd.precondition.check_revision(Some(&asset.revision)) {
        return control_plane_err_resp(ControlPlaneError::RevisionConflict {
            expected: mm.expected,
            actual: mm.actual,
            current: json!(asset),
        });
    }
    let explicit_rev = cmd.precondition.to_optional_revision();
    let (live_cfg, live_creds) = state.store.live_config_and_credentials();
    if let Some(resp) = try_refresh_cached_skill_via_push_service(
        state,
        req_ctx,
        &eff_cap,
        &asset,
        &live_cfg,
        &live_creds,
        explicit_rev.as_deref(),
    ) {
        return resp;
    }
    if asset.source_url.is_empty()
        || is_managed_dataset_asset(&asset)
        || is_non_probeable_skill(&asset)
    {
        return Json(json!({ "status": "ok", "asset": asset, "refreshed": false })).into_response();
    }
    refresh_asset_from_probe(
        state,
        req_ctx,
        &eff_cap,
        asset,
        &live_cfg,
        &live_creds,
        explicit_rev.as_deref(),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use kernel_core::ops::ActorRef;
    use kernel_store::Store;
    use std::sync::Arc;

    #[tokio::test]
    async fn w2_r1_probe_refresh_rejects_concurrent_skill_push_mode_transition_with_409() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let state = AppState::new(store.clone(), 0).unwrap();

        let src = dir.path().join("ext-skill");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(
            src.join("SKILL.md"),
            "---\nname: ext-race\ndescription: v1\n---\n# v1\n",
        )
        .unwrap();
        let src_url = format!("file://{}", src.display());
        let (cfg, creds) = store.live_config_and_credentials();
        let initial_probe = probe_external_asset_with_creds(&cfg, &creds, &src_url)
            .await
            .unwrap();
        let op = OpPayload::AssetUpsert {
            id: "ast_ext_race".into(),
            uri: "skill://workspace/ext-race".into(),
            title: "ext-race".into(),
            description: "v1".into(),
            kind: "skill".into(),
            storage_mode: "external".into(),
            source_url: src_url.clone(),
            mount_name: "local_fs".into(),
            remote_prefix: src.to_string_lossy().into(),
            local_blob_sha256: String::new(),
            mime_type: "text/markdown".into(),
            byte_size: initial_probe.byte_size,
            object_count: initial_probe.object_count,
            etag: initial_probe.etag,
            schema: initial_probe.schema,
            descriptor: Default::default(),
            current_version: "v1".into(),
            tags: vec!["skill".into()],
            derived_from: vec![],
            provenance: json!({}),
            verification_status: "verified".into(),
            timestamp: now_utc_rfc3339(),
        };
        store
            .commit_ops(ActorRef::default(), Some("personal"), vec![op])
            .unwrap();
        let stale_before_push = store.get_asset("ast_ext_race").unwrap().unwrap();

        // Simulate concurrent `skill push` migrating the asset to `managed`/`control_plane` while
        // `refresh_asset_from_probe` is holding the pre-probe `stale_before_push` snapshot.
        let mut pushed_op = build_probe_refresh_op(stale_before_push.clone(), &probe_external_asset_with_creds(&cfg, &creds, &src_url).await.unwrap()).2;
        if let OpPayload::AssetUpsert {
            storage_mode,
            mount_name,
            ..
        } = &mut pushed_op
        {
            *storage_mode = "managed".into();
            *mount_name = "control_plane".into();
        }
        store
            .commit_ops(ActorRef::default(), Some("personal"), vec![pushed_op])
            .unwrap();

        let cap = kernel_app::common::CallerScopeCap::derive(
            &store,
            &kernel_app::common::RequestFacts::default(),
            ScopePreset::CollectionRead,
            None,
        )
        .unwrap();
        let resp = refresh_asset_from_probe(
            &state,
            &DaemonRequestContext::default(),
            cap.read_cap(),
            stale_before_push,
            &cfg,
            &creds,
            None,
        )
        .await;
        assert_eq!(
            resp.status(),
            StatusCode::CONFLICT,
            "probe refresh must fail closed with 409 when concurrent skill push flipped storage_mode/mount_name"
        );
    }
}
