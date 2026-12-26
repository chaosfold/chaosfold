use super::{bump_version_label, linked_memories_for_uri, SkillManageBody};
use crate::handlers::{
    actor_from_headers, apply_asset_lifecycle_transition, err_resp, guard_skill_bundle_mut,
    inactive_asset_error_message, mark_persisted_from_headers,
};
use crate::state::AppState;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::error::CoreError;
use kernel_core::models::{now_utc_rfc3339, AssetRecord};
use kernel_core::ops::OpPayload;
use kernel_core::scope::ScopeFilter;
use kernel_core::skill_bundle::{
    collect_skill_bundle, derive_skill_cache_slug, extract_inline_skill_files,
    has_inline_skill_content, materialize_skill_bundle, resolve_materialized_skill_dir,
    sanitize_bundle_rel_path, sync_bundle_manifest, SkillBundle,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

type HandlerResult<T> = std::result::Result<T, Box<Response>>;

fn resolve_skill_target(
    state: &AppState,
    raw_target: Option<&str>,
    scope_filter: &ScopeFilter,
    missing_msg: &str,
) -> HandlerResult<AssetRecord> {
    let Some(target) = raw_target.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(Box::new(err_resp(StatusCode::BAD_REQUEST, missing_msg)));
    };
    state
        .store
        .resolve_skill_asset(target, scope_filter)
        .ok()
        .flatten()
        .ok_or_else(|| {
            Box::new(err_resp(
                StatusCode::NOT_FOUND,
                format!("skill not found: {}", target),
            ))
        })
}

pub(super) fn handle_list(
    state: &AppState,
    req: &SkillManageBody,
    active_scope: &str,
    scope_filter: &ScopeFilter,
) -> Response {
    let limit = req.limit.unwrap_or(100);
    let list = state
        .store
        .list_assets_filtered(
            req.query.as_deref(),
            Some("skill"),
            limit,
            scope_filter,
            req.include_inactive,
        )
        .unwrap_or_default();
    let cache_dir = state.store.cache_dir();
    let skills: Vec<Value> = list
        .into_iter()
        .map(|a| {
            let slug = derive_skill_cache_slug(&a.uri, &a.id);
            let mat_dir = resolve_materialized_skill_dir(cache_dir, &a.uri, &a.id);
            let materialized = mat_dir.join("SKILL.md").is_file();
            let linked = linked_memories_for_uri(state, &a.uri);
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
    req: &SkillManageBody,
    scope_filter: &ScopeFilter,
) -> Response {
    let asset = match resolve_skill_target(
        state,
        req.target.as_deref(),
        scope_filter,
        "target (slug, skill:// URI, or skill_id) is required",
    ) {
        Ok(a) => a,
        Err(resp) => return *resp,
    };
    if let Some(msg) = inactive_asset_error_message(&asset) {
        return err_resp(StatusCode::CONFLICT, msg);
    }
    let slug = derive_skill_cache_slug(&asset.uri, &asset.id);
    let sub = req.subpath.as_deref().unwrap_or("");
    let mat = match materialize_skill_bundle(
        state.store.cache_dir(),
        &asset.uri,
        &asset.id,
        &asset.schema,
        sub,
    ) {
        Ok(m) => m,
        Err(CoreError::NotFound(msg)) => return err_resp(StatusCode::NOT_FOUND, msg),
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let linked = linked_memories_for_uri(state, &asset.uri);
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
        "next_hint": format!("Skill materialized to local cache. Read entry_path (SKILL.md) and run `chaosfold skill push {}` if you edit files in local_dir.", slug),
    }))
    .into_response()
}

fn build_push_upsert_op(
    asset: AssetRecord,
    bundle: &SkillBundle,
    next_ver: &str,
) -> (String, String, OpPayload) {
    let next_schema = bundle.to_schema_json(
        asset
            .schema
            .get("portable_rel_path")
            .and_then(|v| v.as_str()),
    );
    let next_desc = if !bundle.description.is_empty() {
        bundle.description.clone()
    } else {
        asset.description
    };
    let id = asset.id.clone();
    let scope_id = asset.scope_id;
    let op = OpPayload::AssetUpsert {
        id: asset.id,
        uri: asset.uri,
        title: asset.title,
        description: next_desc,
        kind: "skill".into(),
        storage_mode: "managed".into(),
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
        current_version: next_ver.to_string(),
        tags: asset.tags,
        derived_from: asset.derived_from,
        provenance: asset.provenance,
        verification_status: "verified".into(),
        timestamp: now_utc_rfc3339(),
    };
    (id, scope_id, op)
}

fn commit_skill_push_cas(
    state: &AppState,
    headers: &HeaderMap,
    asset_id: &str,
    bundle: &kernel_core::skill_bundle::SkillBundle,
) -> Result<String, anyhow::Error> {
    let actor = actor_from_headers(headers, "api");
    crate::handlers::commit_with_implicit_cas(None, |_| {
        let fresh = state
            .store
            .get_asset(asset_id)?
            .ok_or_else(|| anyhow::anyhow!("skill asset disappeared during push: {asset_id}"))?;
        let next_ver = bump_version_label(Some(&fresh.current_version), true);
        let chk = kernel_store::RevisionCheck {
            target: kernel_store::RevisionTarget::Asset(fresh.id.clone()),
            expected_revision: fresh.revision.clone(),
        };
        let (_, scope_id, op) = build_push_upsert_op(fresh, bundle, &next_ver);
        state
            .store
            .commit_ops_checked(actor.clone(), Some(&scope_id), vec![op], Some(&chk))?;
        Ok(next_ver)
    })
}

pub(super) fn handle_push(
    state: &AppState,
    headers: &HeaderMap,
    req: &SkillManageBody,
    scope_filter: &ScopeFilter,
) -> Response {
    let asset = match resolve_skill_target(
        state,
        req.target.as_deref(),
        scope_filter,
        "target is required for skill push",
    ) {
        Ok(a) => a,
        Err(resp) => return *resp,
    };
    if let Some(msg) = inactive_asset_error_message(&asset) {
        return err_resp(StatusCode::CONFLICT, msg);
    }
    let slug = derive_skill_cache_slug(&asset.uri, &asset.id);
    let mat_dir = req
        .path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            resolve_materialized_skill_dir(state.store.cache_dir(), &asset.uri, &asset.id)
        });
    let mut bundle = match collect_skill_bundle(&mat_dir) {
        Ok(b) => b,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    };
    if let Err(r) = guard_skill_bundle_mut(state, &mut bundle) {
        return *r;
    }
    let prev_hash = asset.schema.get("bundle_blake3").and_then(|v| v.as_str()).unwrap_or_default();
    if bundle.bundle_blake3 == prev_hash {
        return Json(json!({
            "status": "ok", "pushed": false, "skill_id": asset.id, "slug": slug,
            "uri": asset.uri, "version": asset.current_version, "bundle_blake3": bundle.bundle_blake3,
        }))
        .into_response();
    }
    let _ = sync_bundle_manifest(&mat_dir, &asset.uri, &bundle.bundle_blake3, &bundle.files);
    let asset_id = asset.id.clone();
    let uri = asset.uri.clone();
    let next_ver = match commit_skill_push_cas(state, headers, &asset_id, &bundle) {
        Ok(v) => v,
        Err(e) => return err_resp(StatusCode::CONFLICT, e.to_string()),
    };
    mark_persisted_from_headers(state, headers);
    state.emit("asset_updated", &asset_id, None, None);
    Json(json!({
        "status": "ok", "pushed": true, "skill_id": asset_id, "slug": slug, "uri": uri,
        "version": next_ver, "file_count": bundle.files.len(),
        "total_bytes": bundle.total_bytes, "bundle_blake3": bundle.bundle_blake3,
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
    req: &SkillManageBody,
    scope_filter: &ScopeFilter,
) -> Response {
    let asset = match resolve_skill_target(
        state,
        req.target.as_deref(),
        scope_filter,
        "target is required for skill inspect",
    ) {
        Ok(a) => a,
        Err(resp) => return *resp,
    };
    let files_map = match resolve_inspect_files_map(&asset) {
        Ok(m) => m,
        Err(resp) => return *resp,
    };
    let want_raw = req
        .file
        .as_deref()
        .or(req.subpath.as_deref())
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
    let linked = linked_memories_for_uri(state, &asset.uri);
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
    headers: &HeaderMap,
    req: &SkillManageBody,
    scope_filter: &ScopeFilter,
) -> Response {
    let asset = match resolve_skill_target(
        state,
        req.target.as_deref(),
        scope_filter,
        "target is required",
    ) {
        Ok(a) => a,
        Err(resp) => return *resp,
    };
    let next_status = match req.action.as_str() {
        "disable" => "disabled",
        "deprecate" => "deprecated",
        _ => "verified",
    };
    let (updated, cache_purged) = match apply_asset_lifecycle_transition(
        state,
        headers,
        asset,
        next_status,
        req.reason.as_deref(),
        req.replaced_by.as_deref(),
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
