use super::commands::{
    HandlerResult, SkillInspectCommand, SkillLifecycleCommand, SkillListCommand, SkillPushCommand,
    SkillUseCommand,
};
use super::{canonical_skill_cli_target, linked_memories_for_uri};
use crate::handlers::{
    apply_asset_lifecycle_transition, control_plane_err_resp, err_resp,
    inactive_asset_error_message, AssetLifecycleParams, DaemonRequestContext,
};
use crate::skill_push::{push_skill_from_path, SkillPushMode};
use crate::state::AppState;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::CallerReadCap;
use kernel_core::error::CoreError;
use kernel_core::models::AssetRecord;
use kernel_core::scope::ScopeFilter;
use kernel_core::skill_bundle::{
    collect_skill_bundle, derive_skill_cache_slug, extract_inline_skill_files,
    has_inline_skill_content, materialize_skill_bundle, resolve_materialized_skill_dir,
    sanitize_bundle_rel_path,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

fn resolve_skill_target_in_cap(
    state: &AppState,
    target: &str,
    eff_cap: &CallerReadCap,
) -> HandlerResult<AssetRecord> {
    match state.store.resolve_skill_asset(target, eff_cap.filter()) {
        Ok(Some(asset)) => {
            eff_cap
                .ensure_entity_in_scope(&state.store, "skill", target, &asset.scope_id)
                .map_err(|e| Box::new(control_plane_err_resp(e)))?;
            Ok(asset)
        }
        Ok(None) => Err(Box::new(err_resp(
            StatusCode::NOT_FOUND,
            format!("skill not found: {}", target),
        ))),
        Err(e) if matches!(e.downcast_ref::<CoreError>(), Some(CoreError::Conflict(_))) => {
            let clean_key = target.trim();
            let in_scope: Vec<String> = state
                .store
                .list_all_assets_of_kind_in_scope("skill", eff_cap.filter(), true)
                .unwrap_or_default()
                .into_iter()
                .filter(|a| derive_skill_cache_slug(&a.uri, &a.id) == clean_key)
                .map(|a| a.uri)
                .collect();
            if in_scope.is_empty() {
                return Err(Box::new(err_resp(
                    StatusCode::FORBIDDEN,
                    format!(
                        "skill '{}' is outside caller scope '{}'",
                        clean_key,
                        eff_cap.filter().display_label()
                    ),
                )));
            }
            Err(Box::new(err_resp(StatusCode::CONFLICT, e.to_string())))
        }
        Err(e) => Err(Box::new(err_resp(
            StatusCode::INTERNAL_SERVER_ERROR,
            e.to_string(),
        ))),
    }
}

pub(super) fn handle_list(
    state: &AppState,
    cmd: &SkillListCommand,
    active_scope: &str,
    scope_filter: &ScopeFilter,
) -> Response {
    let list = match state.store.list_assets_filtered(
        cmd.query.as_deref(),
        Some("skill"),
        cmd.limit,
        scope_filter,
        cmd.include_inactive,
    ) {
        Ok(items) => items,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let cache_dir = state.store.cache_dir();
    let skills: Vec<Value> = list
        .into_iter()
        .map(|a| {
            let slug = derive_skill_cache_slug(&a.uri, &a.id);
            let mat_dir = resolve_materialized_skill_dir(cache_dir, &a.uri, &a.id);
            let materialized = mat_dir.join("SKILL.md").is_file();
            let linked = linked_memories_for_uri(state, &a.uri, scope_filter);
            json!({
                "skill_id": a.id,
                "uri": a.uri,
                "slug": slug,
                "title": a.title,
                "description": a.description,
                "status": a.verification_status,
                "deprecation_reason": a.provenance.get("deprecation_reason"),
                "disabled_reason": a.provenance.get("disabled_reason"),
                "replaced_by": a.provenance.get("replaced_by"),
                "version": a.current_version,
                "file_count": a.object_count,
                "total_bytes": a.byte_size,
                "inline_portable": has_inline_skill_content(&a.schema),
                "materialized": materialized,
                "local_dir": materialized.then(|| mat_dir.to_string_lossy().to_string()),
                "when_to_use": a.descriptor.when_to_use,
                "access_recipe": a.descriptor.access_recipe,
                "scope_id": a.scope_id,
                "linked_memories": linked,
                "updated_at": a.updated_at,
            })
        })
        .collect();
    Json(json!({
        "skills": skills,
        "total": skills.len(),
        "active_scope": active_scope,
    }))
    .into_response()
}

pub(super) fn handle_use(
    state: &AppState,
    cmd: &SkillUseCommand,
    eff_cap: &CallerReadCap,
) -> Response {
    let _skill_guard = state
        .skill_fs_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let asset = match resolve_skill_target_in_cap(state, &cmd.target, eff_cap) {
        Ok(a) => a,
        Err(resp) => return *resp,
    };
    if let Some(msg) = inactive_asset_error_message(&asset) {
        return err_resp(StatusCode::CONFLICT, msg);
    }
    let slug = derive_skill_cache_slug(&asset.uri, &asset.id);
    let sub = cmd.subpath.as_deref().unwrap_or("");
    let mat = match materialize_skill_bundle(
        state.store.cache_dir(),
        &asset.uri,
        &asset.id,
        &asset.schema,
        sub,
    ) {
        Ok(m) => m,
        Err(CoreError::NotFound(msg)) => return err_resp(StatusCode::NOT_FOUND, msg),
        Err(CoreError::Conflict(msg)) => return err_resp(StatusCode::CONFLICT, msg),
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let linked = linked_memories_for_uri(state, &asset.uri, eff_cap.filter());
    let hint_target = canonical_skill_cli_target(state, &asset.id, &asset.uri, &slug);
    Json(json!({
        "status": "ok",
        "skill_id": asset.id,
        "slug": slug,
        "uri": asset.uri,
        "version": asset.current_version,
        "local_dir": mat.local_dir,
        "local_path": mat.local_path,
        "entry_path": mat.entry_path,
        "cache_hit": mat.cache_hit,
        "bundle_blake3": mat.bundle_blake3,
        "files": mat.files,
        "linked_memories": linked,
        "next_hint": format!("Skill materialized to local cache. Read entry_path (SKILL.md) and run `chaosfold skill push {}` if you edit files in local_dir.", hint_target),
    }))
    .into_response()
}

fn resolve_skill_target_for_mutation(
    state: &AppState,
    target: &str,
    eff_cap: &CallerReadCap,
) -> HandlerResult<AssetRecord> {
    resolve_skill_target_in_cap(state, target, eff_cap)
}

pub(super) fn handle_push(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    cmd: &SkillPushCommand,
    eff_cap: &CallerReadCap,
) -> Response {
    let asset = match resolve_skill_target_for_mutation(state, &cmd.target, eff_cap) {
        Ok(a) => a,
        Err(resp) => return *resp,
    };
    let actor = req_ctx.actor("api");
    let explicit_rev = cmd.precondition.to_optional_revision();
    let out = match push_skill_from_path(
        &state.store,
        &state.skill_fs_lock,
        eff_cap,
        actor,
        &asset.id,
        cmd.path.as_deref(),
        SkillPushMode::SkillPush,
        explicit_rev.as_deref(),
    ) {
        Ok(o) => o,
        Err(err) => return control_plane_err_resp(err),
    };
    if !out.pushed {
        return Json(json!({
            "status": "ok",
            "pushed": false,
            "skill_id": out.asset_id,
            "slug": out.slug,
            "uri": out.uri,
            "version": out.version,
            "bundle_blake3": out.bundle_blake3,
            "skipped_files": out.skipped_files,
            "manifest_warning": out.manifest_warning,
        }))
        .into_response();
    }
    req_ctx.mark_persisted(state);
    state.emit("asset_updated", &out.asset_id, None, out.revision.clone());
    Json(json!({
        "status": "ok",
        "pushed": true,
        "skill_id": out.asset_id,
        "slug": out.slug,
        "uri": out.uri,
        "version": out.version,
        "file_count": out.file_count,
        "total_bytes": out.total_bytes,
        "bundle_blake3": out.bundle_blake3,
        "skipped_files": out.skipped_files,
        "manifest_warning": out.manifest_warning,
    }))
    .into_response()
}

fn resolve_inspect_files_map(asset: &AssetRecord) -> HandlerResult<BTreeMap<String, String>> {
    if let Some(m) = extract_inline_skill_files(&asset.schema) {
        return Ok(m);
    }
    let raw = asset.remote_prefix.trim();
    let p = Path::new(raw);
    let dir = if p.is_file() && p.file_name().and_then(|n| n.to_str()) == Some("SKILL.md") {
        p.parent().unwrap_or(p)
    } else {
        p
    };
    (!raw.is_empty())
        .then(|| collect_skill_bundle(dir).ok())
        .flatten()
        .map(|b| b.files)
        .ok_or_else(|| {
            Box::new(err_resp(
                StatusCode::BAD_REQUEST,
                format!("skill '{}' has no inline bundle content", asset.uri),
            ))
        })
}

pub(super) fn handle_inspect(
    state: &AppState,
    cmd: &SkillInspectCommand,
    eff_cap: &CallerReadCap,
) -> Response {
    let asset = match resolve_skill_target_in_cap(state, &cmd.target, eff_cap) {
        Ok(a) => a,
        Err(resp) => return *resp,
    };
    let files_map = match resolve_inspect_files_map(&asset) {
        Ok(m) => m,
        Err(resp) => return *resp,
    };
    let want_raw = cmd
        .file
        .as_deref()
        .or(cmd.subpath.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("SKILL.md");
    let clean_rel = match sanitize_bundle_rel_path(want_raw) {
        Ok(r) => r,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let Some(content) = files_map.get(&clean_rel) else {
        return err_resp(
            StatusCode::NOT_FOUND,
            format!("file '{}' not found in skill '{}'", clean_rel, asset.uri),
        );
    };
    let slug = derive_skill_cache_slug(&asset.uri, &asset.id);
    let mat_dir = resolve_materialized_skill_dir(state.store.cache_dir(), &asset.uri, &asset.id);
    let materialized = mat_dir.join("SKILL.md").is_file();
    let files: Vec<String> = files_map.keys().cloned().collect();
    let file_sizes: BTreeMap<String, usize> =
        files_map.iter().map(|(k, v)| (k.clone(), v.len())).collect();
    let linked = linked_memories_for_uri(state, &asset.uri, eff_cap.filter());
    Json(json!({
        "status": "ok",
        "skill_id": asset.id,
        "slug": slug,
        "uri": asset.uri,
        "title": asset.title,
        "description": asset.description,
        "lifecycle_status": asset.verification_status,
        "deprecation_reason": asset.provenance.get("deprecation_reason"),
        "disabled_reason": asset.provenance.get("disabled_reason"),
        "replaced_by": asset.provenance.get("replaced_by"),
        "version": asset.current_version,
        "inline_portable": has_inline_skill_content(&asset.schema),
        "materialized": materialized,
        "local_dir": materialized.then(|| mat_dir.to_string_lossy().to_string()),
        "files": files,
        "file_sizes": file_sizes,
        "selected_file": clean_rel,
        "content": content,
        "descriptor": asset.descriptor,
        "scope_id": asset.scope_id,
        "updated_at": asset.updated_at,
        "linked_memories": linked,
    }))
    .into_response()
}

pub(super) fn handle_lifecycle(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    cmd: &SkillLifecycleCommand,
    eff_cap: &CallerReadCap,
) -> Response {
    let asset = match resolve_skill_target_for_mutation(state, &cmd.target, eff_cap) {
        Ok(a) => a,
        Err(resp) => return *resp,
    };
    let next_status = cmd.action.next_status();
    let (updated, cache_purged) = match apply_asset_lifecycle_transition(
        state,
        req_ctx,
        asset,
        eff_cap,
        AssetLifecycleParams {
            next_status,
            reason: cmd.reason.as_deref(),
            replaced_by: cmd.replaced_by.as_deref(),
            precond: &cmd.precondition,
        },
    ) {
        Ok(pair) => pair,
        Err(resp) => return *resp,
    };
    let slug = derive_skill_cache_slug(&updated.uri, &updated.id);
    Json(json!({
        "status": "ok",
        "skill_id": updated.id,
        "slug": slug,
        "uri": updated.uri,
        "lifecycle_status": updated.verification_status,
        "cache_purged": cache_purged,
        "deprecation_reason": updated.provenance.get("deprecation_reason"),
        "disabled_reason": updated.provenance.get("disabled_reason"),
        "replaced_by": updated.provenance.get("replaced_by"),
    }))
    .into_response()
}
