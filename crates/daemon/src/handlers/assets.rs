use super::request_ctx::{
    actor_from_headers, err_resp, guard_opt_mut, guard_text, mark_persisted_from_headers,
    HandlerResult,
};
use crate::state::AppState;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::models::{
    build_virtual_tree, effective_virtual_path, normalize_virtual_path, now_utc_rfc3339,
    AssetRecord, EdgeKind,
};
use kernel_core::ops::OpPayload;
use kernel_core::scope::ScopeFilter;
use kernel_core::skill_bundle::resolve_materialized_skill_dir;
use kernel_store::dataset::{
    build_dataset_upsert_op, DatasetCommand, DatasetDescribePatch, DatasetLifecycleChange,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Deserialize, Clone)]
pub struct AssetClassifyItem {
    pub asset_id: String,
    pub virtual_path: String,
}

#[derive(Deserialize, Clone)]
pub struct RenameFolderSpec {
    pub from: String,
    pub to: String,
}

#[derive(Deserialize, Clone)]
pub struct AssetManageBody {
    #[serde(default = "default_asset_register")]
    pub action: String, // register | describe | discover | access | refresh | tree | classify | candidates | dismiss_candidate | list_objects
    pub source_url: Option<String>,
    pub uri: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub kind: Option<String>,
    pub granularity: Option<String>,
    pub when_to_use: Option<String>,
    pub not_for: Option<String>,
    pub aliases: Option<Vec<String>>,
    pub entities: Option<Vec<String>>,
    pub access_recipe: Option<String>,
    pub coverage: Option<String>,
    pub virtual_path: Option<String>,
    pub derived_from: Option<Vec<String>>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub link_memory_ids: Vec<String>,
    pub query: Option<String>,
    pub asset_id: Option<String>,
    #[serde(default)]
    pub items: Vec<AssetClassifyItem>,
    pub rename_folder: Option<RenameFolderSpec>,
    pub subpath: Option<String>,
    pub prefix: Option<String>,
    pub limit: Option<usize>,
    pub path: Option<String>,
    pub status: Option<String>,
    pub object_count: Option<i64>,
    pub byte_size: Option<i64>,
    pub schema: Option<Value>,
    pub allow_unverified: Option<bool>,
    pub materialize: Option<bool>,
    pub inline_bundle: Option<bool>,
    #[serde(default)]
    pub exclude_skills: bool,
    #[serde(default)]
    pub include_inactive: bool,
    pub reason: Option<String>,
    pub replaced_by: Option<String>,
    pub expected_revision: Option<String>,
    #[serde(alias = "scope")]
    pub scope_id: Option<String>,
}

#[derive(Deserialize)]
pub struct AssetClassifyBody {
    #[serde(default)]
    pub items: Vec<AssetClassifyItem>,
    pub asset_id: Option<String>,
    pub virtual_path: Option<String>,
    pub rename_folder: Option<RenameFolderSpec>,
}

#[derive(Deserialize)]
pub struct DismissCandidateBody {
    pub path: String,
}

fn default_asset_register() -> String {
    "register".into()
}

pub(super) fn is_active_asset_target(store: &kernel_store::store::Store, dst: &str) -> bool {
    store
        .get_asset(dst)
        .ok()
        .flatten()
        .is_none_or(|a| !kernel_core::models::is_asset_inactive(&a.verification_status))
}

pub(crate) fn inactive_asset_error_message(asset: &AssetRecord) -> Option<String> {
    match asset.verification_status.as_str() {
        "deprecated" => {
            let reason = asset
                .provenance
                .get("deprecation_reason")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            let replaced_by = asset
                .provenance
                .get("replaced_by")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            let mut msg = format!(
                "'{}' ({}) is deprecated and cannot be materialized",
                asset.title, asset.uri
            );
            if let Some(r) = reason {
                msg.push_str(&format!(": {}", r));
            }
            if let Some(rep) = replaced_by {
                msg.push_str(&format!(". Use '{}' instead.", rep));
            } else {
                msg.push_str(
                    ". Run `chaosfold skill enable` / `chaosfold asset enable` only if restoring it.",
                );
            }
            Some(msg)
        }
        "disabled" => {
            let reason = asset
                .provenance
                .get("disabled_reason")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            let mut msg = format!("'{}' ({}) is disabled", asset.title, asset.uri);
            if let Some(r) = reason {
                msg.push_str(&format!(": {}", r));
            }
            msg.push_str(". Run `chaosfold skill enable` / `chaosfold asset enable` to re-enable it.");
            Some(msg)
        }
        _ => None,
    }
}

fn build_asset_lifecycle_upsert_op(
    fresh: AssetRecord,
    next_status: &str,
    clean_reason: Option<&str>,
    clean_replaced: Option<&str>,
) -> anyhow::Result<(String, kernel_store::RevisionCheck, OpPayload)> {
    let now = now_utc_rfc3339();
    let chk = kernel_store::RevisionCheck {
        target: kernel_store::RevisionTarget::Asset(fresh.id.clone()),
        expected_revision: fresh.revision.clone(),
    };
    let op = build_dataset_upsert_op(
        Some(&fresh),
        DatasetCommand::SetLifecycle(DatasetLifecycleChange {
            next_status: next_status.to_string(),
            reason: clean_reason.map(ToString::to_string),
            replaced_by: clean_replaced.map(ToString::to_string),
        }),
        &now,
    )?;
    Ok((fresh.scope_id, chk, op))
}

pub(crate) fn apply_asset_lifecycle_transition(
    state: &AppState,
    headers: &HeaderMap,
    asset: AssetRecord,
    next_status: &str,
    reason: Option<&str>,
    replaced_by: Option<&str>,
) -> HandlerResult<(AssetRecord, bool)> {
    let mut clean_reason = reason.map(str::trim).filter(|s| !s.is_empty()).map(ToString::to_string);
    let mut clean_replaced = replaced_by.map(str::trim).filter(|s| !s.is_empty()).map(ToString::to_string);
    guard_opt_mut(state, &mut clean_reason)?;
    guard_opt_mut(state, &mut clean_replaced)?;

    let asset_id = asset.id.clone();
    let actor = actor_from_headers(headers, "api");
    let _skill_guard = state
        .skill_fs_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    super::request_ctx::commit_with_implicit_cas(None, |_| {
        let fresh = state
            .store
            .get_asset(&asset_id)?
            .ok_or_else(|| anyhow::anyhow!("asset not found during lifecycle transition: {asset_id}"))?;
        let (scope_id, chk, op) = build_asset_lifecycle_upsert_op(
            fresh,
            next_status,
            clean_reason.as_deref(),
            clean_replaced.as_deref(),
        )?;
        state
            .store
            .commit_ops_checked(actor.clone(), Some(&scope_id), vec![op], Some(&chk))?;
        Ok(())
    })
    .map_err(|e| Box::new(err_resp(StatusCode::CONFLICT, e.to_string())))?;
    mark_persisted_from_headers(state, headers);
    let updated = match state.store.get_asset(&asset_id) {
        Ok(Some(a)) => a,
        Ok(None) => {
            tracing::error!(
                "lifecycle transition committed for '{}' but asset disappeared on reload; preserving cache",
                asset_id
            );
            return Err(Box::new(err_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!(
                    "lifecycle transition committed for '{}' but post-commit reload found no record",
                    asset_id
                ),
            )));
        }
        Err(err) => {
            tracing::error!(
                "lifecycle transition committed for '{}' but post-commit reload failed: {err}; preserving cache",
                asset_id
            );
            return Err(Box::new(err_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!(
                    "lifecycle transition committed for '{}' but post-commit reload failed: {err}",
                    asset_id
                ),
            )));
        }
    };
    let cache_purged = maybe_purge_inactive_skill_cache(state, &updated);
    state.emit("asset_updated", &asset_id, None, None);
    Ok((updated, cache_purged))
}

fn maybe_purge_inactive_skill_cache(state: &AppState, updated: &AssetRecord) -> bool {
    if !kernel_core::models::is_asset_inactive(&updated.verification_status)
        || (updated.kind != "skill" && !updated.uri.starts_with("skill://"))
    {
        return false;
    }
    let mat_dir = resolve_materialized_skill_dir(state.store.cache_dir(), &updated.uri, &updated.id);
    if !kernel_core::skill_bundle::is_owned_skill_cache_dir(&mat_dir, &updated.uri) {
        return false;
    }
    match kernel_core::skill_bundle::ensure_skill_cache_writable(
        state.store.cache_dir(),
        &updated.uri,
        &updated.id,
        &updated.schema,
    ) {
        Ok(()) => std::fs::remove_dir_all(&mat_dir).is_ok(),
        Err(err) => {
            let reason = match err {
                kernel_core::error::CoreError::Conflict(_) => "dirty_or_duplicate_cache",
                kernel_core::error::CoreError::Validation(_) => "non_inline_skill",
                _ => "io_error",
            };
            tracing::warn!(
                "preserving local skill cache for '{}' during lifecycle transition to '{}' (reason={})",
                updated.id,
                updated.verification_status,
                reason
            );
            false
        }
    }
}

pub(super) fn asset_link_edge_kind(kind: &str, uri: &str) -> EdgeKind {
    if kind == "skill" || uri.starts_with("skill://") {
        EdgeKind::RoutesSkill
    } else {
        EdgeKind::GovernsAsset
    }
}

pub(super) fn existing_virtual_folders(state: &AppState) -> Vec<String> {
    let assets = state
        .store
        .list_assets(None, None, 500, &ScopeFilter::All)
        .unwrap_or_default();
    let (_, folders, _) = build_virtual_tree(&assets);
    folders
}

pub(super) fn build_asset_tree_payload(
    state: &AppState,
    query: Option<&str>,
    kind: Option<&str>,
    exclude_skills: bool,
    include_inactive: bool,
    scope_filter: &ScopeFilter,
) -> Value {
    let mut assets = state
        .store
        .list_assets_filtered(query, kind, 500, scope_filter, include_inactive)
        .unwrap_or_default();
    if exclude_skills && kind.is_none() {
        assets.retain(|a| a.kind != "skill");
    }
    let (root, folders, unclassified_count) = build_virtual_tree(&assets);
    let graph = state.store.graph();
    let (live_cfg, live_creds) = state.store.live_config_and_credentials();
    let mut linked_by_uri: HashMap<String, Vec<String>> = HashMap::new();
    let mut health_by_id: HashMap<String, Value> = HashMap::new();
    for a in &assets {
        if let Some(mems) = graph.by_asset_uri.get(&a.uri.to_lowercase()) {
            linked_by_uri.insert(a.uri.clone(), mems.clone());
        }
        let health =
            crate::asset_store::inspect_unified_asset_health(&state.store, &live_cfg, &live_creds, a);
        health_by_id.insert(a.id.clone(), json!(health));
    }
    let pending_candidates_count = state
        .store
        .list_asset_candidates(Some("pending"), 200)
        .map(|v| v.len())
        .unwrap_or(0);
    json!({
        "root": root,
        "folders": folders,
        "total_assets": assets.len(),
        "unclassified_count": unclassified_count,
        "pending_candidates_count": pending_candidates_count,
        "linked_memories_by_uri": linked_by_uri,
        "health_by_id": health_by_id,
    })
}

fn collect_rename_folder_updates(
    state: &AppState,
    rf: RenameFolderSpec,
    updates: &mut Vec<(AssetRecord, String)>,
) -> HandlerResult<()> {
    let from = normalize_virtual_path(&rf.from);
    let to = normalize_virtual_path(&rf.to);
    if from.is_empty() || to.is_empty() {
        return Err(Box::new(err_resp(
            StatusCode::BAD_REQUEST,
            "rename_folder requires non-empty 'from' and 'to' paths",
        )));
    }
    let to = guard_text(state, &to)?;
    let all_assets = state
        .store
        .list_assets_filtered(None, None, 500, &ScopeFilter::All, true)
        .unwrap_or_default();
    let prefix = format!("{}/", from);
    for a in all_assets {
        let eff = effective_virtual_path(&a);
        if eff == from {
            updates.push((a, to.clone()));
        } else if let Some(rest) = eff.strip_prefix(&prefix) {
            updates.push((a, format!("{}/{}", to, rest)));
        }
    }
    Ok(())
}

fn collect_item_classify_updates(
    state: &AppState,
    items: Vec<AssetClassifyItem>,
    updates: &mut Vec<(AssetRecord, String)>,
) -> HandlerResult<()> {
    for item in items {
        let Some(asset) = state.store.get_asset(&item.asset_id).ok().flatten() else {
            return Err(Box::new(err_resp(
                StatusCode::NOT_FOUND,
                format!("asset not found: {}", item.asset_id),
            )));
        };
        let norm_vp = normalize_virtual_path(&item.virtual_path);
        let norm_vp = guard_text(state, &norm_vp)?;
        updates.push((asset, norm_vp));
    }
    Ok(())
}

fn commit_asset_classification_updates(
    state: &AppState,
    headers: &HeaderMap,
    updates: Vec<(AssetRecord, String)>,
) -> HandlerResult<Vec<String>> {
    let now = now_utc_rfc3339();
    let actor = actor_from_headers(headers, "api");
    let mut updated_ids = Vec::with_capacity(updates.len());
    for (asset, new_vp) in updates {
        let asset_id = asset.id;
        if let Err(e) = super::request_ctx::commit_with_implicit_cas(None, |_| {
            let Some(fresh) = state.store.get_asset(&asset_id)? else {
                return Ok(());
            };
            let mut next_desc = fresh.descriptor.clone();
            next_desc.virtual_path = new_vp.clone();
            let chk = kernel_store::RevisionCheck {
                target: kernel_store::RevisionTarget::Asset(fresh.id.clone()),
                expected_revision: fresh.revision.clone(),
            };
            let op = build_dataset_upsert_op(
                Some(&fresh),
                DatasetCommand::Describe(DatasetDescribePatch {
                    title: None,
                    description: None,
                    descriptor: Some(next_desc),
                    tags: None,
                    derived_from: None,
                }),
                &now,
            )?;
            state
                .store
                .commit_ops_checked(actor.clone(), Some(&fresh.scope_id), vec![op], Some(&chk))?;
            Ok(())
        }) {
            return Err(Box::new(err_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                e.to_string(),
            )));
        }
        state.emit("asset_updated", &asset_id, None, None);
        updated_ids.push(asset_id);
    }
    Ok(updated_ids)
}

pub(super) fn classify_assets_inner(
    state: &AppState,
    headers: &HeaderMap,
    items: Vec<AssetClassifyItem>,
    rename_folder: Option<RenameFolderSpec>,
) -> Response {
    if items.is_empty() && rename_folder.is_none() {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "classify requires 'items' (or asset_id + virtual_path) or 'rename_folder'",
        );
    }
    let mut updates = Vec::new();
    if let Some(rf) = rename_folder {
        if let Err(r) = collect_rename_folder_updates(state, rf, &mut updates) {
            return *r;
        }
    }
    if let Err(r) = collect_item_classify_updates(state, items, &mut updates) {
        return *r;
    }
    let updated_ids = match commit_asset_classification_updates(state, headers, updates) {
        Ok(ids) => ids,
        Err(r) => return *r,
    };
    Json(json!({
        "status": "ok",
        "updated_count": updated_ids.len(),
        "updated_ids": updated_ids,
    }))
    .into_response()
}
