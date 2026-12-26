use super::{
    bump_version_label, canonical_skill_cli_target, linked_memories_for_uri, paths_same_location,
    SkillManageBody,
};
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
    collect_skill_bundle, derive_skill_cache_slug, effective_skill_bundle_hash,
    ensure_no_dual_skill_cache_dirs, extract_inline_skill_files, has_inline_skill_content,
    inspect_skill_cache_manifest, materialize_skill_bundle,
    resolve_materialized_skill_dir, sanitize_bundle_rel_path, sync_bundle_manifest, SkillBundle,
    SkillManifestStatus, BUNDLE_MANIFEST_FILE,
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
    match state.store.resolve_skill_asset(target, scope_filter) {
        Ok(Some(asset)) => Ok(asset),
        Ok(None) => Err(Box::new(err_resp(
            StatusCode::NOT_FOUND,
            format!("skill not found: {}", target),
        ))),
        Err(e) if matches!(e.downcast_ref::<CoreError>(), Some(CoreError::Conflict(_))) => {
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
    let _skill_guard = state
        .skill_fs_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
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
        Err(CoreError::Conflict(msg)) => return err_resp(StatusCode::CONFLICT, msg),
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let linked = linked_memories_for_uri(state, &asset.uri);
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
    expected_prev_hash: Option<&str>,
    bundle: &kernel_core::skill_bundle::SkillBundle,
) -> Result<String, anyhow::Error> {
    let actor = actor_from_headers(headers, "api");
    crate::handlers::commit_with_implicit_cas(None, |_| {
        let fresh = state
            .store
            .get_asset(asset_id)?
            .ok_or_else(|| anyhow::anyhow!("skill asset disappeared during push: {asset_id}"))?;
        if let Some(msg) = inactive_asset_error_message(&fresh) {
            return Err(CoreError::Conflict(msg).into());
        }
        if effective_skill_bundle_hash(&fresh.schema).as_deref() != expected_prev_hash {
            return Err(CoreError::Conflict(format!(
                "refusing stale skill push for '{}': persisted bundle changed concurrently; reconcile before retrying",
                fresh.uri
            ))
            .into());
        }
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

fn manifest_dir_for_push(source_path: &Path) -> PathBuf {
    if source_path.is_file() {
        match source_path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        }
    } else {
        source_path.to_path_buf()
    }
}

struct PreparedPush {
    manifest_dir: PathBuf,
    is_file_source: bool,
    is_implicit_cache: bool,
    bundle: SkillBundle,
}

fn refresh_skill_cache_manifest_if_eligible(
    state: &AppState,
    prep: &PreparedPush,
    uri: &str,
    asset_id: &str,
    committed: bool,
) -> Option<String> {
    if !prep.manifest_dir.is_dir() {
        return None;
    }
    let can_stamp = match inspect_skill_cache_manifest(&prep.manifest_dir, uri) {
        SkillManifestStatus::Valid(_) => true,
        SkillManifestStatus::Missing => {
            let resolved = resolve_materialized_skill_dir(state.store.cache_dir(), uri, asset_id);
            paths_same_location(&prep.manifest_dir, &resolved)
                && ensure_no_dual_skill_cache_dirs(state.store.cache_dir(), uri, asset_id).is_ok()
        }
        SkillManifestStatus::WrongUri(_) | SkillManifestStatus::Malformed(_) => false,
    };
    if !can_stamp {
        return None;
    }
    if prep.is_file_source
        && !committed
        && !collect_skill_bundle(&prep.manifest_dir).is_ok_and(|dir_b| {
            dir_b.skipped_files.is_empty() && dir_b.bundle_blake3 == prep.bundle.bundle_blake3
        })
    {
        return None;
    }
    if let Err(err) = sync_bundle_manifest(
        &prep.manifest_dir,
        uri,
        &prep.bundle.bundle_blake3,
        &prep.bundle.files,
    ) {
        tracing::warn!("failed to refresh skill cache manifest after push: {err}");
        return Some(format!("failed to refresh skill cache manifest: {err}"));
    }
    None
}

fn hash_prefix(raw: &str) -> String {
    raw.chars().take(12).collect()
}

fn ensure_push_manifest_ownership(
    source_path: &Path,
    manifest_dir: &Path,
    uri: &str,
) -> HandlerResult<()> {
    if let Ok(meta) = std::fs::symlink_metadata(source_path) {
        if meta.file_type().is_symlink() {
            return Err(Box::new(err_resp(
                StatusCode::CONFLICT,
                format!("refusing skill push for '{}': source path is a symlink", uri),
            )));
        }
    }
    if !manifest_dir.exists() {
        return Ok(());
    }
    match inspect_skill_cache_manifest(manifest_dir, uri) {
        SkillManifestStatus::WrongUri(other) => Err(Box::new(err_resp(
            StatusCode::CONFLICT,
            format!(
                "refusing skill push for '{}': directory manifest belongs to '{}'",
                uri, other
            ),
        ))),
        SkillManifestStatus::Malformed(reason) => Err(Box::new(err_resp(
            StatusCode::CONFLICT,
            format!("refusing skill push for '{}': {}", uri, reason),
        ))),
        SkillManifestStatus::Valid(_) | SkillManifestStatus::Missing => Ok(()),
    }
}

fn ensure_push_baseline_current(
    manifest_dir: &Path,
    is_implicit_cache: bool,
    uri: &str,
    prev_hash: Option<&str>,
) -> HandlerResult<()> {
    let Some(prev_hash) = prev_hash.filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    match inspect_skill_cache_manifest(manifest_dir, uri) {
        SkillManifestStatus::Valid(base_hash) if base_hash != prev_hash => {
            Err(Box::new(err_resp(
                StatusCode::CONFLICT,
                format!(
                    "refusing stale skill push for '{}': local directory baseline ({}) differs from persisted bundle ({}). Reconcile with the latest saved version or run `chaosfold skill save <dir> --uri {}` explicitly.",
                    uri,
                    hash_prefix(&base_hash),
                    hash_prefix(prev_hash),
                    uri,
                ),
            )))
        }
        SkillManifestStatus::WrongUri(other) => Err(Box::new(err_resp(
            StatusCode::CONFLICT,
            format!(
                "refusing skill push for '{}': directory manifest belongs to '{}'",
                uri, other
            ),
        ))),
        SkillManifestStatus::Malformed(reason) => Err(Box::new(err_resp(
            StatusCode::CONFLICT,
            format!("refusing skill push for '{}': {}", uri, reason),
        ))),
        SkillManifestStatus::Missing if is_implicit_cache => Err(Box::new(err_resp(
            StatusCode::CONFLICT,
            format!(
                "refusing stale skill push for '{}': materialized cache is missing '{}' baseline manifest; pass `--path <dir>` explicitly or run `chaosfold skill save <dir> --uri {}`.",
                uri, BUNDLE_MANIFEST_FILE, uri
            ),
        ))),
        SkillManifestStatus::Valid(_) | SkillManifestStatus::Missing => Ok(()),
    }
}

fn ensure_no_tracked_files_skipped(asset: &AssetRecord, bundle: &SkillBundle) -> HandlerResult<()> {
    if bundle.skipped_files.is_empty() {
        return Ok(());
    }
    let Some(prev_files) = extract_inline_skill_files(&asset.schema) else {
        return Ok(());
    };
    let dropped: Vec<&str> = prev_files
        .keys()
        .filter(|tracked| {
            bundle.skipped_files.iter().any(|s| {
                tracked.as_str() == s.as_str()
                    || tracked.starts_with(&format!("{}/", s))
            })
        })
        .map(String::as_str)
        .collect();
    if !dropped.is_empty() {
        return Err(Box::new(err_resp(
            StatusCode::BAD_REQUEST,
            format!(
                "refusing to push '{}': previously tracked file(s) [{}] were skipped during collection (oversized, binary, non-UTF-8, or symlink)",
                asset.uri,
                dropped.join(", ")
            ),
        )));
    }
    Ok(())
}

fn resolve_push_source_dir(
    state: &AppState,
    req: &SkillManageBody,
    asset: &AssetRecord,
) -> HandlerResult<(PathBuf, PathBuf, bool)> {
    if let Some(raw) = req.path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let p: PathBuf = Path::new(raw).components().collect();
        if p.is_file() {
            let confirmed_single_file = asset.object_count <= 1
                && extract_inline_skill_files(&asset.schema).is_some_and(|m| m.len() == 1);
            if !confirmed_single_file {
                return Err(Box::new(err_resp(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "skill '{}' tracks multiple or legacy files; pass the skill directory path instead of '{}' so companion files are not dropped",
                        asset.uri, raw
                    ),
                )));
            }
        }
        let manifest_dir = manifest_dir_for_push(&p);
        return Ok((p, manifest_dir, false));
    }
    match ensure_no_dual_skill_cache_dirs(state.store.cache_dir(), &asset.uri, &asset.id) {
        Ok(()) => {}
        Err(CoreError::Conflict(msg)) => {
            return Err(Box::new(err_resp(
                StatusCode::CONFLICT,
                format!("{}; or pass `--path` explicitly", msg),
            )));
        }
        Err(e) => {
            return Err(Box::new(err_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                e.to_string(),
            )));
        }
    }
    let dir = resolve_materialized_skill_dir(state.store.cache_dir(), &asset.uri, &asset.id);
    Ok((dir.clone(), dir, true))
}

fn prepare_push_bundle(
    state: &AppState,
    req: &SkillManageBody,
    asset: &AssetRecord,
) -> HandlerResult<PreparedPush> {
    let (source_path, manifest_dir, is_implicit_cache) =
        resolve_push_source_dir(state, req, asset)?;
    let is_file_source = source_path.is_file();
    ensure_push_manifest_ownership(&source_path, &manifest_dir, &asset.uri)?;
    let mut bundle = collect_skill_bundle(&source_path)
        .map_err(|e| Box::new(err_resp(StatusCode::BAD_REQUEST, e.to_string())))?;
    ensure_push_manifest_ownership(&source_path, &manifest_dir, &asset.uri)?;
    ensure_no_tracked_files_skipped(asset, &bundle)?;
    guard_skill_bundle_mut(state, &mut bundle)?;
    Ok(PreparedPush {
        manifest_dir,
        is_file_source,
        is_implicit_cache,
        bundle,
    })
}

pub(super) fn handle_push(
    state: &AppState,
    headers: &HeaderMap,
    req: &SkillManageBody,
    scope_filter: &ScopeFilter,
) -> Response {
    let _skill_guard = state
        .skill_fs_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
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
    let prep = match prepare_push_bundle(state, req, &asset) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let prev_hash = effective_skill_bundle_hash(&asset.schema);
    if prev_hash.as_deref() == Some(prep.bundle.bundle_blake3.as_str()) {
        let manifest_warning =
            refresh_skill_cache_manifest_if_eligible(state, &prep, &asset.uri, &asset.id, false);
        return Json(json!({
            "status": "ok", "pushed": false, "skill_id": asset.id, "slug": slug,
            "uri": asset.uri, "version": asset.current_version, "bundle_blake3": prep.bundle.bundle_blake3,
            "skipped_files": prep.bundle.skipped_files, "manifest_warning": manifest_warning,
        }))
        .into_response();
    }
    if let Err(resp) = ensure_push_baseline_current(
        &prep.manifest_dir,
        prep.is_implicit_cache,
        &asset.uri,
        prev_hash.as_deref(),
    ) {
        return *resp;
    }
    let next_ver = match commit_skill_push_cas(
        state,
        headers,
        &asset.id,
        prev_hash.as_deref(),
        &prep.bundle,
    ) {
        Ok(v) => v,
        Err(e) => return err_resp(StatusCode::CONFLICT, e.to_string()),
    };
    let manifest_warning =
        refresh_skill_cache_manifest_if_eligible(state, &prep, &asset.uri, &asset.id, true);
    mark_persisted_from_headers(state, headers);
    state.emit("asset_updated", &asset.id, None, None);
    Json(json!({
        "status": "ok", "pushed": true, "skill_id": asset.id, "slug": slug, "uri": asset.uri,
        "version": next_ver, "file_count": prep.bundle.files.len(),
        "total_bytes": prep.bundle.total_bytes, "bundle_blake3": prep.bundle.bundle_blake3,
        "skipped_files": prep.bundle.skipped_files, "manifest_warning": manifest_warning,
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
