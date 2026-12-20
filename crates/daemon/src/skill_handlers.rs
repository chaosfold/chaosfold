use crate::handlers::{
    actor_from_headers, apply_asset_lifecycle_transition, err_resp, guard_fields_mut,
    guard_skill_bundle_mut, inactive_asset_error_message, mark_persisted_from_headers,
    resolve_active_scope, resolve_read_scope,
};
use crate::state::{AppState, SpaceState};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::error::CoreError;
use kernel_core::models::{new_ulid, now_utc_rfc3339, AssetDescriptor, EdgeKind};
use kernel_core::ops::OpPayload;
use kernel_core::skill_bundle::{
    collect_skill_bundle, derive_skill_cache_slug, detach_host_skill_exposure,
    extract_inline_skill_files, find_host_skill_exposures, has_inline_skill_content,
    infer_host_user_home, is_host_auto_skill_entry, is_within_skills_cache,
    materialize_skill_bundle, resolve_materialized_skill_dir, sanitize_bundle_rel_path,
    sync_bundle_manifest,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize, Default)]
pub struct SkillManageBody {
    pub action: String, // list | save | use | push | inspect
    pub target: Option<String>,
    pub path: Option<String>,
    pub slug: Option<String>,
    pub uri: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub when_to_use: Option<String>,
    #[serde(default)]
    pub link_memory_ids: Vec<String>,
    #[serde(default)]
    pub detach_host: bool,
    pub query: Option<String>,
    pub subpath: Option<String>,
    pub file: Option<String>,
    pub limit: Option<usize>,
    #[serde(default)]
    pub include_inactive: bool,
    pub reason: Option<String>,
    pub replaced_by: Option<String>,
    #[serde(alias = "scope_id")]
    pub scope: Option<String>,
}

pub(crate) fn bump_version_label(prev: Option<&str>, changed: bool) -> String {
    match prev {
        None => "v1".to_string(),
        Some(ver) if !changed => ver.to_string(),
        Some(ver) => {
            let n = ver
                .strip_prefix('v')
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(1);
            format!("v{}", n + 1)
        }
    }
}

fn linked_memories_for_uri(state: &AppState, uri: &str) -> Vec<Value> {
    let graph = state.store.graph();
    graph
        .by_asset_uri
        .get(&uri.to_lowercase())
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|k| graph.nodes_by_key.get(k))
        .map(|m| json!({ "key": m.key, "title": m.title, "description": m.description }))
        .collect()
}

pub async fn skill_manage(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(req): Json<SkillManageBody>,
) -> Response {
    let (active_scope, scope_filter) =
        resolve_read_scope(&state, &headers, req.scope.as_deref(), false);

    match req.action.as_str() {
        "list" => {
            let limit = req.limit.unwrap_or(100);
            let list = state
                .store
                .list_assets_filtered(
                    req.query.as_deref(),
                    Some("skill"),
                    limit,
                    &scope_filter,
                    req.include_inactive,
                )
                .unwrap_or_default();
            let cache_dir = state.store.cache_dir();
            let skills: Vec<Value> = list
                .into_iter()
                .map(|a| {
                    let slug = derive_skill_cache_slug(&a.uri, &a.id);
                    let mat_dir = resolve_materialized_skill_dir(&cache_dir, &a.uri, &a.id);
                    let materialized = mat_dir.join("SKILL.md").is_file();
                    let linked = linked_memories_for_uri(&state, &a.uri);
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
        "save" => {
            let Some(raw_path) = req.path.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "path is required for skill save");
            };
            let p = Path::new(raw_path);
            let bundle_target = if p.is_file()
                && p.file_name().and_then(|n| n.to_str()) == Some("SKILL.md")
            {
                p.parent().unwrap_or(p)
            } else {
                p
            };
            let mut bundle = match collect_skill_bundle(bundle_target) {
                Ok(b) => b,
                Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
            };

            let slug = req
                .slug
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| derive_skill_cache_slug(s, &bundle.slug))
                .unwrap_or_else(|| bundle.slug.clone());
            let uri = match req.uri.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(u) if u.starts_with("skill://") => u.to_string(),
                Some(u) => format!("skill://workspace/{}", derive_skill_cache_slug(u, &slug)),
                None => format!("skill://workspace/{}", slug),
            };

            let existing = state.store.get_asset(&uri).ok().flatten();
            let id = existing
                .as_ref()
                .map(|a| a.id.clone())
                .unwrap_or_else(|| format!("ast_{}", new_ulid()));
            let mut title = req
                .title
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| bundle.title.clone());
            let mut description = req
                .description
                .filter(|s| !s.trim().is_empty())
                .or_else(|| (!bundle.description.is_empty()).then(|| bundle.description.clone()))
                .or_else(|| existing.as_ref().map(|a| a.description.clone()))
                .unwrap_or_default();
            let mut when_to_use = req
                .when_to_use
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    existing
                        .as_ref()
                        .map(|a| a.descriptor.when_to_use.clone())
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or_else(|| description.clone());

            if let Err(r) = guard_skill_bundle_mut(&state, &mut bundle).and_then(|_| {
                guard_fields_mut(
                    &state,
                    &mut [&mut title, &mut description, &mut when_to_use],
                )
            }) {
                return r;
            }

            let next_etag = format!("bundle:{}", &bundle.bundle_blake3[..16]);
            let changed = existing.as_ref().is_none_or(|a| a.etag != next_etag);
            let version = bump_version_label(
                existing.as_ref().map(|a| a.current_version.as_str()),
                changed,
            );
            let is_cache = is_within_skills_cache(&state.store.cache_dir(), bundle_target);
            let portable_rel = existing
                .as_ref()
                .and_then(|a| a.schema.get("portable_rel_path"))
                .and_then(|v| v.as_str())
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("./skills/{}", slug));
            let schema_json = bundle.to_schema_json(Some(&portable_rel));

            let descriptor = AssetDescriptor {
                granularity: "artifact".into(),
                catalog_status: "described".into(),
                when_to_use,
                not_for: existing
                    .as_ref()
                    .map(|a| a.descriptor.not_for.clone())
                    .unwrap_or_default(),
                aliases: vec![slug.clone()],
                entities: existing
                    .as_ref()
                    .map(|a| a.descriptor.entities.clone())
                    .unwrap_or_default(),
                access_recipe: format!("chaosfold skill use {}", slug),
                coverage: String::new(),
                virtual_path: existing
                    .as_ref()
                    .map(|a| a.descriptor.virtual_path.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Skills".into()),
            }
            .normalized("skill", bundle.files.len() as i64, &description);

            let target_scope = req
                .scope
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "all")
                .map(ToString::to_string)
                .or_else(|| {
                    existing
                        .as_ref()
                        .map(|a| a.scope_id.clone())
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or_else(|| resolve_active_scope(&state, &headers));

            let is_host_dir = is_host_auto_skill_entry(bundle_target);
            let src_path = if is_cache || is_host_dir || req.detach_host {
                portable_rel.clone()
            } else {
                bundle_target.to_string_lossy().to_string()
            };
            let rep = state.store.replica();
            let live_cfg = state.store.live_config();
            let mut ops = vec![OpPayload::AssetUpsert {
                id: id.clone(),
                uri: uri.clone(),
                title: title.clone(),
                description: description.clone(),
                kind: "skill".into(),
                storage_mode: "managed".into(),
                source_url: src_path.clone(),
                mount_name: "control_plane".into(),
                remote_prefix: src_path,
                local_blob_sha256: String::new(),
                mime_type: "text/markdown".into(),
                byte_size: bundle.total_bytes,
                object_count: bundle.files.len() as i64,
                etag: next_etag,
                schema: schema_json.clone(),
                descriptor,
                current_version: version.clone(),
                tags: vec!["skill".into()],
                derived_from: Vec::new(),
                provenance: json!({
                    "source_replica_id": rep.replica_id,
                    "source_device_label": live_cfg.device_label,
                }),
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            }];
            for mem_key in &req.link_memory_ids {
                ops.push(OpPayload::EdgeAdd {
                    src_id: mem_key.clone(),
                    kind: EdgeKind::RoutesSkill,
                    dst_id: uri.clone(),
                });
            }
            state
                .store
                .commit_ops(actor_from_headers(&headers, "api"), Some(&target_scope), ops)
                .expect("commit skill save ops");
            if is_cache {
                let _ = sync_bundle_manifest(
                    bundle_target,
                    &uri,
                    &bundle.bundle_blake3,
                    &bundle.files,
                );
            }

            let store_dir = state.store.store_dir();
            let user_home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|h| store_dir.starts_with(h))
                .or_else(|| infer_host_user_home(store_dir));
            let req_cwd = headers
                .get(kernel_core::protocol::HEADER_CWD)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            let exposures = find_host_skill_exposures(
                bundle_target,
                &slug,
                user_home.as_deref(),
                req_cwd.as_deref(),
            );
            let mut detached_host_paths = Vec::new();
            let mut remaining_exposures = Vec::new();
            if req.detach_host && !exposures.is_empty() {
                let _ = materialize_skill_bundle(
                    &state.store.cache_dir(),
                    &uri,
                    &id,
                    &schema_json,
                    "",
                );
                for exp in exposures {
                    let _ = detach_host_skill_exposure(&exp);
                    detached_host_paths.push(exp.to_string_lossy().to_string());
                }
            } else {
                for exp in exposures {
                    remaining_exposures.push(exp.to_string_lossy().to_string());
                }
            }

            let all_routed_keys: Vec<String> = state
                .store
                .graph()
                .by_asset_uri
                .get(&uri.to_lowercase())
                .cloned()
                .unwrap_or_default();
            let host_pollution_warning = if remaining_exposures.is_empty() {
                None
            } else {
                Some(format!(
                    "Host skill auto-scan exposure detected at [{}]: host agents load every skill description on startup, polluting context as skills accumulate. Re-run `chaosfold skill save <dir> --detach-host` (or unlink the host symlink/folder) to keep skills strictly on-demand via Memory Graph.",
                    remaining_exposures.join(", ")
                ))
            };
            let routing_warning = if all_routed_keys.is_empty() {
                Some(format!(
                    "No Memory `RoutesSkill` edge points to '{}' yet; attach it via `chaosfold skill save <dir> --link-memory <router_or_memory_key>` so agents discover it on-demand during `chaosfold navigate` / `chaosfold locate`.",
                    uri
                ))
            } else {
                None
            };
            let mut next_hint = format!(
                "Portable skill saved inline in Control Plane. Run `chaosfold skill use {}` on any machine to materialize SKILL.md and scripts into ~/.chaosfold/cache/skills/{} (never symlink domain skills into host skills/ dirs).",
                slug, slug
            );
            if let Some(ref w) = host_pollution_warning {
                next_hint.push(' ');
                next_hint.push_str(w);
            }
            if let Some(ref w) = routing_warning {
                next_hint.push(' ');
                next_hint.push_str(w);
            }

            mark_persisted_from_headers(&state, &headers);
            state.emit("asset_registered", &id, None, None);
            Json(json!({
                "status": "ok",
                "skill_id": id,
                "slug": slug,
                "uri": uri,
                "title": title,
                "description": description,
                "version": version,
                "changed": changed,
                "file_count": bundle.files.len(),
                "total_bytes": bundle.total_bytes,
                "bundle_blake3": bundle.bundle_blake3,
                "linked_memories": all_routed_keys,
                "detached_host_paths": detached_host_paths,
                "host_pollution_warning": host_pollution_warning,
                "routing_warning": routing_warning,
                "next_hint": next_hint,
            }))
            .into_response()
        }
        "use" => {
            let Some(target) = req.target.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    "target (slug, skill:// URI, or skill_id) is required",
                );
            };
            let Some(asset) = state
                .store
                .resolve_skill_asset(target, &scope_filter)
                .ok()
                .flatten()
            else {
                return err_resp(StatusCode::NOT_FOUND, format!("skill not found: {}", target));
            };
            if let Some(msg) = inactive_asset_error_message(&asset) {
                return err_resp(StatusCode::CONFLICT, msg);
            }
            let slug = derive_skill_cache_slug(&asset.uri, &asset.id);
            let sub = req.subpath.as_deref().unwrap_or("");
            let mat = match materialize_skill_bundle(
                &state.store.cache_dir(),
                &asset.uri,
                &asset.id,
                &asset.schema,
                sub,
            ) {
                Ok(m) => m,
                Err(CoreError::NotFound(msg)) => return err_resp(StatusCode::NOT_FOUND, msg),
                Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
            };
            let linked = linked_memories_for_uri(&state, &asset.uri);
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
        "push" => {
            let Some(target) = req.target.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "target is required for skill push");
            };
            let Some(asset) = state
                .store
                .resolve_skill_asset(target, &scope_filter)
                .ok()
                .flatten()
            else {
                return err_resp(StatusCode::NOT_FOUND, format!("skill not found: {}", target));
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
                    resolve_materialized_skill_dir(&state.store.cache_dir(), &asset.uri, &asset.id)
                });
            let mut bundle = match collect_skill_bundle(&mat_dir) {
                Ok(b) => b,
                Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
            };
            if let Err(r) = guard_skill_bundle_mut(&state, &mut bundle) {
                return r;
            }
            let prev_hash = asset
                .schema
                .get("bundle_blake3")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if bundle.bundle_blake3 == prev_hash {
                return Json(json!({
                    "status": "ok",
                    "pushed": false,
                    "skill_id": asset.id,
                    "slug": slug,
                    "uri": asset.uri,
                    "version": asset.current_version,
                    "bundle_blake3": bundle.bundle_blake3,
                }))
                .into_response();
            }
            let next_ver = bump_version_label(Some(&asset.current_version), true);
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
            let _ = sync_bundle_manifest(&mat_dir, &asset.uri, &bundle.bundle_blake3, &bundle.files);
            let op = OpPayload::AssetUpsert {
                id: asset.id.clone(),
                uri: asset.uri.clone(),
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
                current_version: next_ver.clone(),
                tags: asset.tags,
                derived_from: asset.derived_from,
                provenance: asset.provenance,
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            };
            state
                .store
                .commit_ops(
                    actor_from_headers(&headers, "api"),
                    Some(&asset.scope_id),
                    vec![op],
                )
                .expect("commit skill push ops");
            mark_persisted_from_headers(&state, &headers);
            state.emit("asset_updated", &asset.id, None, None);
            Json(json!({
                "status": "ok",
                "pushed": true,
                "skill_id": asset.id,
                "slug": slug,
                "uri": asset.uri,
                "version": next_ver,
                "file_count": bundle.files.len(),
                "total_bytes": bundle.total_bytes,
                "bundle_blake3": bundle.bundle_blake3,
            }))
            .into_response()
        }
        "inspect" => {
            let Some(target) = req.target.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "target is required for skill inspect");
            };
            let Some(asset) = state
                .store
                .resolve_skill_asset(target, &scope_filter)
                .ok()
                .flatten()
            else {
                return err_resp(StatusCode::NOT_FOUND, format!("skill not found: {}", target));
            };
            let files_map = match extract_inline_skill_files(&asset.schema) {
                Some(m) => m,
                None => {
                    let raw = asset.remote_prefix.trim();
                    let p = Path::new(raw);
                    let dir = if p.is_file()
                        && p.file_name().and_then(|n| n.to_str()) == Some("SKILL.md")
                    {
                        p.parent().unwrap_or(p)
                    } else {
                        p
                    };
                    match (!raw.is_empty())
                        .then(|| collect_skill_bundle(dir).ok())
                        .flatten()
                    {
                        Some(bundle) => bundle.files,
                        None => {
                            return err_resp(
                                StatusCode::BAD_REQUEST,
                                format!("skill '{}' has no inline bundle content", asset.uri),
                            );
                        }
                    }
                }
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
            let mat_dir =
                resolve_materialized_skill_dir(&state.store.cache_dir(), &asset.uri, &asset.id);
            let materialized = mat_dir.join("SKILL.md").is_file();
            let files: Vec<String> = files_map.keys().cloned().collect();
            let file_sizes: std::collections::BTreeMap<String, usize> = files_map
                .iter()
                .map(|(k, v)| (k.clone(), v.len()))
                .collect();
            let linked = linked_memories_for_uri(&state, &asset.uri);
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
        "disable" | "enable" | "deprecate" => {
            let Some(target) = req.target.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                return err_resp(StatusCode::BAD_REQUEST, "target is required");
            };
            let Some(asset) = state
                .store
                .resolve_skill_asset(target, &scope_filter)
                .ok()
                .flatten()
            else {
                return err_resp(StatusCode::NOT_FOUND, format!("skill not found: {}", target));
            };
            let next_status = match req.action.as_str() {
                "disable" => "disabled",
                "deprecate" => "deprecated",
                _ => "verified",
            };
            let (updated, cache_purged) = match apply_asset_lifecycle_transition(
                &state,
                &headers,
                asset,
                next_status,
                req.reason.as_deref(),
                req.replaced_by.as_deref(),
            ) {
                Ok(pair) => pair,
                Err(resp) => return resp,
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
        other => err_resp(
            StatusCode::BAD_REQUEST,
            format!("unknown skill action: {}", other),
        ),
    }
}
