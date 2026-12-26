use super::{bump_version_label, SkillManageBody};
use crate::handlers::{
    actor_from_headers, commit_with_implicit_cas, err_resp, guard_fields_mut,
    guard_skill_bundle_mut, mark_persisted_from_headers, resolve_active_scope,
    revision_conflict_resp,
};
use crate::state::AppState;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::models::{new_ulid, now_utc_rfc3339, AssetDescriptor, AssetRecord, EdgeKind};
use kernel_core::ops::OpPayload;
use kernel_core::skill_bundle::{
    collect_skill_bundle, derive_skill_cache_slug, detach_host_skill_exposure,
    find_host_skill_exposures, infer_host_user_home, is_host_auto_skill_entry,
    is_within_skills_cache, materialize_skill_bundle, sync_bundle_manifest, SkillBundle,
};
use kernel_store::{RevisionCheck, RevisionTarget};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

type HandlerResult<T> = std::result::Result<T, Box<Response>>;

struct SaveBundleContext {
    bundle_target: PathBuf,
    bundle: SkillBundle,
    slug: String,
    uri: String,
    existing: Option<AssetRecord>,
    id: String,
    title: String,
    description: String,
    when_to_use: String,
}

fn resolve_bundle_target_dir(raw_path: &str) -> PathBuf {
    let p = Path::new(raw_path);
    if p.is_file() && p.file_name().and_then(|n| n.to_str()) == Some("SKILL.md") {
        p.parent().unwrap_or(p).to_path_buf()
    } else {
        p.to_path_buf()
    }
}

fn resolve_save_uri(req: &SkillManageBody, slug: &str) -> String {
    match req.uri.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(u) if u.starts_with("skill://") => u.to_string(),
        Some(u) => format!("skill://workspace/{}", derive_skill_cache_slug(u, slug)),
        None => format!("skill://workspace/{}", slug),
    }
}

fn resolve_save_bundle_context(
    state: &AppState,
    req: &SkillManageBody,
) -> HandlerResult<SaveBundleContext> {
    let Some(raw_path) = req.path.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(Box::new(err_resp(
            StatusCode::BAD_REQUEST,
            "path is required for skill save",
        )));
    };
    let bundle_target = resolve_bundle_target_dir(raw_path);
    let mut bundle = collect_skill_bundle(&bundle_target)
        .map_err(|e| Box::new(err_resp(StatusCode::BAD_REQUEST, e.to_string())))?;

    let slug = req
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| derive_skill_cache_slug(s, &bundle.slug))
        .unwrap_or_else(|| bundle.slug.clone());
    let uri = resolve_save_uri(req, &slug);

    let existing = state
        .store
        .get_asset(&uri)
        .map_err(|e| Box::new(err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())))?;
    let id = existing
        .as_ref()
        .map(|a| a.id.clone())
        .unwrap_or_else(|| format!("ast_{}", new_ulid()));
    let mut title = req
        .title
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| bundle.title.clone());
    let mut description = req
        .description
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| (!bundle.description.is_empty()).then(|| bundle.description.clone()))
        .or_else(|| existing.as_ref().map(|a| a.description.clone()))
        .unwrap_or_default();
    let mut when_to_use = req
        .when_to_use
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            existing
                .as_ref()
                .map(|a| a.descriptor.when_to_use.clone())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| description.clone());

    guard_skill_bundle_mut(state, &mut bundle)?;
    guard_fields_mut(state, &mut [&mut title, &mut description, &mut when_to_use])?;

    Ok(SaveBundleContext {
        bundle_target,
        bundle,
        slug,
        uri,
        existing,
        id,
        title,
        description,
        when_to_use,
    })
}

struct PreparedSaveOps {
    is_cache: bool,
    changed: bool,
    version: String,
    schema_json: Value,
    target_scope: String,
    ops: Vec<OpPayload>,
}

fn build_skill_descriptor(ctx: &SaveBundleContext) -> AssetDescriptor {
    AssetDescriptor {
        granularity: "artifact".into(),
        catalog_status: "described".into(),
        when_to_use: ctx.when_to_use.clone(),
        not_for: ctx
            .existing
            .as_ref()
            .map(|a| a.descriptor.not_for.clone())
            .unwrap_or_default(),
        aliases: vec![ctx.slug.clone()],
        entities: ctx
            .existing
            .as_ref()
            .map(|a| a.descriptor.entities.clone())
            .unwrap_or_default(),
        access_recipe: format!("chaosfold skill use {}", ctx.slug),
        coverage: String::new(),
        virtual_path: ctx
            .existing
            .as_ref()
            .map(|a| a.descriptor.virtual_path.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Skills".into()),
    }
    .normalized("skill", ctx.bundle.files.len() as i64, &ctx.description)
}

fn build_skill_asset_upsert_op(
    state: &AppState,
    ctx: &SaveBundleContext,
    src_path: String,
    next_etag: String,
    schema_json: Value,
    version: String,
) -> OpPayload {
    let rep = state.store.replica();
    let live_cfg = state.store.live_config();
    OpPayload::AssetUpsert {
        id: ctx.id.clone(),
        uri: ctx.uri.clone(),
        title: ctx.title.clone(),
        description: ctx.description.clone(),
        kind: "skill".into(),
        storage_mode: "managed".into(),
        source_url: src_path.clone(),
        mount_name: "control_plane".into(),
        remote_prefix: src_path,
        local_blob_sha256: String::new(),
        mime_type: "text/markdown".into(),
        byte_size: ctx.bundle.total_bytes,
        object_count: ctx.bundle.files.len() as i64,
        etag: next_etag,
        schema: schema_json,
        descriptor: build_skill_descriptor(ctx),
        current_version: version,
        tags: vec!["skill".into()],
        derived_from: Vec::new(),
        provenance: json!({
            "source_replica_id": rep.replica_id,
            "source_device_label": live_cfg.device_label,
        }),
        verification_status: "verified".into(),
        timestamp: now_utc_rfc3339(),
    }
}

fn prepare_save_ops(
    state: &AppState,
    headers: &HeaderMap,
    req: &SkillManageBody,
    ctx: &SaveBundleContext,
) -> PreparedSaveOps {
    let next_etag = format!("bundle:{}", &ctx.bundle.bundle_blake3[..16]);
    let changed = ctx.existing.as_ref().is_none_or(|a| a.etag != next_etag);
    let version = bump_version_label(
        ctx.existing.as_ref().map(|a| a.current_version.as_str()),
        changed,
    );
    let is_cache = is_within_skills_cache(state.store.cache_dir(), &ctx.bundle_target);
    let portable_rel = ctx
        .existing
        .as_ref()
        .and_then(|a| a.schema.get("portable_rel_path"))
        .and_then(|v| v.as_str())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("./skills/{}", ctx.slug));
    let schema_json = ctx.bundle.to_schema_json(Some(&portable_rel));
    let raw_target_scope = req
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all")
        .map(ToString::to_string)
        .or_else(|| {
            ctx.existing
                .as_ref()
                .map(|a| a.scope_id.clone())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| resolve_active_scope(state, headers));
    let target_scope = state.store.resolve_canonical_scope(&raw_target_scope);
    let is_host_dir = is_host_auto_skill_entry(&ctx.bundle_target);
    let src_path = if is_cache || is_host_dir || req.detach_host {
        portable_rel
    } else {
        ctx.bundle_target.to_string_lossy().to_string()
    };
    let mut ops = vec![build_skill_asset_upsert_op(
        state,
        ctx,
        src_path,
        next_etag,
        schema_json.clone(),
        version.clone(),
    )];
    for mem_key in &req.link_memory_ids {
        ops.push(OpPayload::EdgeAdd {
            src_id: mem_key.clone(),
            kind: EdgeKind::RoutesSkill,
            dst_id: ctx.uri.clone(),
        });
    }
    PreparedSaveOps {
        is_cache,
        changed,
        version,
        schema_json,
        target_scope,
        ops,
    }
}

fn process_host_exposures(
    state: &AppState,
    headers: &HeaderMap,
    ctx: &SaveBundleContext,
    schema_json: &Value,
    detach_host: bool,
) -> (Vec<String>, Vec<String>) {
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
        &ctx.bundle_target,
        &ctx.slug,
        user_home.as_deref(),
        req_cwd.as_deref(),
    );
    let mut detached_host_paths = Vec::new();
    let mut remaining_exposures = Vec::new();
    if detach_host && !exposures.is_empty() {
        let _ = materialize_skill_bundle(
            state.store.cache_dir(),
            &ctx.uri,
            &ctx.id,
            schema_json,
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
    (detached_host_paths, remaining_exposures)
}

fn build_save_warnings_and_hint(
    slug: &str,
    uri: &str,
    remaining_exposures: &[String],
    all_routed_keys: &[String],
) -> (Option<String>, Option<String>, String) {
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
    (host_pollution_warning, routing_warning, next_hint)
}

fn commit_save_with_cas(
    state: &AppState,
    headers: &HeaderMap,
    req: &SkillManageBody,
) -> std::result::Result<(SaveBundleContext, PreparedSaveOps), Box<Response>> {
    let mut prep_err: Option<Box<Response>> = None;
    let mut last_uri = String::new();
    let res = commit_with_implicit_cas(None, |_| {
        let mut ctx = match resolve_save_bundle_context(state, req) {
            Ok(c) => c,
            Err(resp) => {
                prep_err = Some(resp);
                return Ok(None);
            }
        };
        last_uri = ctx.uri.clone();
        let expected_revision = ctx
            .existing
            .as_ref()
            .map(|a| a.revision.clone())
            .unwrap_or_default();
        let prepared = prepare_save_ops(state, headers, req, &ctx);
        let chk = RevisionCheck {
            target: RevisionTarget::Asset(ctx.uri.clone()),
            expected_revision,
        };
        let outcome = state.store.commit_ops_checked_with_outcome(
            actor_from_headers(headers, "api"),
            Some(&prepared.target_scope),
            prepared.ops.clone(),
            Some(&chk),
        )?;
        if let Some(canonical_id) = outcome.canonical_asset_id(&ctx.id) {
            ctx.id = canonical_id.to_string();
        }
        Ok(Some((ctx, prepared)))
    });
    if let Some(resp) = prep_err {
        return Err(resp);
    }
    match res {
        Ok(Some(v)) => Ok(v),
        Ok(None) => unreachable!("prep_err always set when None"),
        Err(e) => {
            if let Some(resp) = revision_conflict_resp(
                &e,
                json!(state.store.get_asset(&last_uri).ok().flatten()),
            ) {
                return Err(Box::new(resp));
            }
            Err(Box::new(err_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                e.to_string(),
            )))
        }
    }
}

pub(super) fn handle_save(state: &AppState, headers: &HeaderMap, req: SkillManageBody) -> Response {
    let (ctx, prepared) = match commit_save_with_cas(state, headers, &req) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    if prepared.is_cache {
        let _ = sync_bundle_manifest(
            &ctx.bundle_target,
            &ctx.uri,
            &ctx.bundle.bundle_blake3,
            &ctx.bundle.files,
        );
    }

    let (detached_host_paths, remaining_exposures) =
        process_host_exposures(state, headers, &ctx, &prepared.schema_json, req.detach_host);
    let all_routed_keys: Vec<String> = state
        .store
        .graph()
        .by_asset_uri
        .get(&ctx.uri.to_lowercase())
        .cloned()
        .unwrap_or_default();
    let (host_pollution_warning, routing_warning, next_hint) = build_save_warnings_and_hint(
        &ctx.slug,
        &ctx.uri,
        &remaining_exposures,
        &all_routed_keys,
    );

    mark_persisted_from_headers(state, headers);
    state.emit("asset_registered", &ctx.id, None, None);
    Json(json!({
        "status": "ok",
        "skill_id": ctx.id,
        "slug": ctx.slug,
        "uri": ctx.uri,
        "title": ctx.title,
        "description": ctx.description,
        "version": prepared.version,
        "changed": prepared.changed,
        "file_count": ctx.bundle.files.len(),
        "total_bytes": ctx.bundle.total_bytes,
        "bundle_blake3": ctx.bundle.bundle_blake3,
        "linked_memories": all_routed_keys,
        "detached_host_paths": detached_host_paths,
        "host_pollution_warning": host_pollution_warning,
        "routing_warning": routing_warning,
        "next_hint": next_hint,
    }))
    .into_response()
}
