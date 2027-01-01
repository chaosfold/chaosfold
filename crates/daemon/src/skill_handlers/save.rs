use super::commands::SkillSaveCommand;
use super::{
    bump_version_label, canonical_skill_cli_target, paths_same_location, resolve_bundle_target_dir,
};
use crate::handlers::{
    commit_with_implicit_cas, control_plane_err_resp, err_resp, guard_fields_mut,
    guard_skill_bundle_mut, DaemonRequestContext,
};
use crate::state::AppState;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::error::CoreError;
use kernel_core::models::{new_ulid, now_utc_rfc3339, AssetDescriptor, AssetRecord, EdgeKind};
use kernel_core::ops::OpPayload;
use kernel_core::protocol::WritePrecondition;
use kernel_core::skill_bundle::{
    collect_skill_bundle, derive_skill_cache_slug, detach_verified_host_skill_exposure,
    ensure_no_dual_skill_cache_dirs, ensure_skill_cache_writable, find_host_skill_exposures,
    infer_host_user_home, is_host_auto_skill_entry, is_within_skills_cache,
    materialize_skill_bundle, resolve_materialized_skill_dir, sync_bundle_manifest,
    verify_host_exposure_safe_to_detach, HostDetachSafety, SkillBundle,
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

fn resolve_save_uri(cmd: &SkillSaveCommand, slug: &str) -> String {
    match cmd.uri.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(u) if u.starts_with("skill://") => u.to_string(),
        Some(u) => format!("skill://workspace/{}", derive_skill_cache_slug(u, slug)),
        None => format!("skill://workspace/{}", slug),
    }
}

fn ensure_detach_source_safe(
    bundle_target: &Path,
    files: &std::collections::BTreeMap<String, String>,
) -> HandlerResult<()> {
    match verify_host_exposure_safe_to_detach(bundle_target, files) {
        Ok(HostDetachSafety::SafeSymlink | HostDetachSafety::SafeVerifiedCopy) => Ok(()),
        Ok(HostDetachSafety::Unsafe(reason)) => Err(Box::new(err_resp(
            StatusCode::CONFLICT,
            format!(
                "refusing --detach-host on '{}': {}. Re-run without --detach-host to save supported text files only, or move unbundled files first.",
                bundle_target.display(),
                reason
            ),
        ))),
        Err(e) => Err(Box::new(err_resp(
            StatusCode::INTERNAL_SERVER_ERROR,
            e.to_string(),
        ))),
    }
}

fn resolve_save_bundle_context(
    state: &AppState,
    cmd: &SkillSaveCommand,
) -> HandlerResult<SaveBundleContext> {
    let bundle_target = resolve_bundle_target_dir(&cmd.path);
    let mut bundle = collect_skill_bundle(&bundle_target)
        .map_err(|e| Box::new(err_resp(StatusCode::BAD_REQUEST, e.to_string())))?;

    let raw_slug = cmd
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| derive_skill_cache_slug(s, &bundle.slug))
        .unwrap_or_else(|| bundle.slug.clone());
    let uri = resolve_save_uri(cmd, &raw_slug);
    let slug = derive_skill_cache_slug(&uri, &raw_slug);

    let existing = state
        .store
        .get_asset(&uri)
        .map_err(|e| Box::new(err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())))?;
    let id = existing
        .as_ref()
        .map(|a| a.id.clone())
        .unwrap_or_else(|| format!("ast_{}", new_ulid()));
    let mut title = cmd
        .title
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| bundle.title.clone());
    let mut description = cmd
        .description
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| (!bundle.description.is_empty()).then(|| bundle.description.clone()))
        .or_else(|| existing.as_ref().map(|a| a.description.clone()))
        .unwrap_or_default();
    let mut when_to_use = cmd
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
    if cmd.detach_host && is_host_auto_skill_entry(&bundle_target) {
        ensure_detach_source_safe(&bundle_target, &bundle.files)?;
    }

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
        access_recipe: format!("chaosfold skill use {}", ctx.uri),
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
    cap: &kernel_app::common::CallerScopeCap,
    cmd: &SkillSaveCommand,
    ctx: &SaveBundleContext,
) -> std::result::Result<PreparedSaveOps, Box<Response>> {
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
    let fallback_scope = ctx
        .existing
        .as_ref()
        .map(|a| a.scope_id.as_str())
        .filter(|s| !s.is_empty() && !kernel_core::scope::is_scope_filter_keyword(s))
        .unwrap_or_else(|| cap.active_scope());
    let target_scope = kernel_app::common::WriteScopeTarget::from_candidate_or_fallback(
        &state.store,
        cmd.scope.as_deref(),
        fallback_scope,
    )
    .map_err(|e| Box::new(control_plane_err_resp(e)))?
    .into_string();
    let src_path = portable_rel;
    let mut ops = vec![build_skill_asset_upsert_op(
        state,
        ctx,
        src_path,
        next_etag,
        schema_json.clone(),
        version.clone(),
    )];
    for mem_key in cmd.link_memory_ids.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        ops.push(OpPayload::EdgeAdd {
            src_id: mem_key.to_string(),
            kind: EdgeKind::RoutesSkill,
            dst_id: ctx.uri.clone(),
        });
    }
    Ok(PreparedSaveOps {
        is_cache,
        changed,
        version,
        schema_json,
        target_scope,
        ops,
    })
}

struct HostExposureOutcome {
    detached_host_paths: Vec<String>,
    remaining_exposures: Vec<String>,
    skipped_host_detaches: Vec<Value>,
    detach_errors: Vec<Value>,
}

fn discover_exposures_for_save(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    ctx: &SaveBundleContext,
) -> Vec<PathBuf> {
    let store_dir = state.store.store_dir();
    let user_home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| store_dir.starts_with(h))
        .or_else(|| infer_host_user_home(store_dir));
    let req_cwd = req_ctx.raw_cwd().map(PathBuf::from);
    find_host_skill_exposures(
        &ctx.bundle_target,
        &ctx.slug,
        user_home.as_deref(),
        req_cwd.as_deref(),
    )
}

fn preflight_detach_cache_if_needed(
    state: &AppState,
    _req_ctx: &DaemonRequestContext,
    ctx: &SaveBundleContext,
    schema_json: &Value,
    detach_host: bool,
) -> HandlerResult<()> {
    if !detach_host {
        return Ok(());
    }
    match ensure_skill_cache_writable(state.store.cache_dir(), &ctx.uri, &ctx.id, schema_json) {
        Ok(()) => Ok(()),
        Err(CoreError::Conflict(msg)) => Err(Box::new(err_resp(StatusCode::CONFLICT, msg))),
        Err(e) => Err(Box::new(err_resp(
            StatusCode::INTERNAL_SERVER_ERROR,
            e.to_string(),
        ))),
    }
}

fn detach_verified_exposures(
    state: &AppState,
    ctx: &SaveBundleContext,
    schema_json: &Value,
    exposures: Vec<PathBuf>,
) -> HostExposureOutcome {
    let mut detached_host_paths = Vec::new();
    let mut remaining_exposures = Vec::new();
    let mut skipped_host_detaches = Vec::new();
    let mut detach_errors = Vec::new();
    if let Err(e) = materialize_skill_bundle(
        state.store.cache_dir(),
        &ctx.uri,
        &ctx.id,
        schema_json,
        "",
    ) {
        for exp in exposures {
            remaining_exposures.push(exp.to_string_lossy().to_string());
        }
        detach_errors.push(json!({
            "stage": "materialize",
            "error": format!("failed to materialize skill before detaching host copy: {e}"),
        }));
        return HostExposureOutcome {
            detached_host_paths,
            remaining_exposures,
            skipped_host_detaches,
            detach_errors,
        };
    }
    for exp in exposures {
        match detach_verified_host_skill_exposure(&exp, &ctx.bundle.files) {
            Ok(Ok(true)) => detached_host_paths.push(exp.to_string_lossy().to_string()),
            Ok(Ok(false)) => {}
            Ok(Err(reason)) => {
                let p = exp.to_string_lossy().to_string();
                remaining_exposures.push(p.clone());
                skipped_host_detaches.push(json!({ "path": p, "reason": reason }));
            }
            Err(e) => {
                let p = exp.to_string_lossy().to_string();
                remaining_exposures.push(p.clone());
                detach_errors.push(json!({ "path": p, "error": e.to_string() }));
            }
        }
    }
    HostExposureOutcome {
        detached_host_paths,
        remaining_exposures,
        skipped_host_detaches,
        detach_errors,
    }
}

fn process_host_exposures(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    ctx: &SaveBundleContext,
    schema_json: &Value,
    detach_host: bool,
) -> HostExposureOutcome {
    let exposures = discover_exposures_for_save(state, req_ctx, ctx);
    if detach_host {
        return detach_verified_exposures(state, ctx, schema_json, exposures);
    }
    HostExposureOutcome {
        detached_host_paths: Vec::new(),
        remaining_exposures: exposures
            .into_iter()
            .map(|e| e.to_string_lossy().to_string())
            .collect(),
        skipped_host_detaches: Vec::new(),
        detach_errors: Vec::new(),
    }
}

fn build_save_warnings_and_hint(
    hint_target: &str,
    cache_dir_name: &str,
    uri: &str,
    slug: &str,
    remaining_exposures: &[String],
    all_routed_keys: &[String],
) -> (Option<String>, Option<String>, String) {
    let uri_flag = if uri == format!("skill://workspace/{}", slug) {
        String::new()
    } else {
        format!(" --uri {}", uri)
    };
    let host_pollution_warning = if remaining_exposures.is_empty() {
        None
    } else {
        Some(format!(
            "Host skill auto-scan exposure detected at [{}]: host agents load every skill description on startup, polluting context as skills accumulate. Re-run `chaosfold skill save <dir>{} --detach-host` (or unlink the host symlink/folder) to keep skills strictly on-demand via Memory Graph.",
            remaining_exposures.join(", "),
            uri_flag
        ))
    };
    let routing_warning = if all_routed_keys.is_empty() {
        Some(format!(
            "No Memory `RoutesSkill` edge points to '{}' yet; attach it via `chaosfold skill save <dir>{} --link-memory <router_or_memory_key>` so agents discover it on-demand during `chaosfold navigate` / `chaosfold locate`.",
            uri, uri_flag
        ))
    } else {
        None
    };
    let mut next_hint = format!(
        "Portable skill saved inline in Control Plane. Run `chaosfold skill use {}` on any machine to materialize SKILL.md and scripts into ~/.chaosfold/cache/skills/{} (never symlink domain skills into host skills/ dirs).",
        hint_target, cache_dir_name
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

fn preflight_cache_target_ownership(state: &AppState, ctx: &SaveBundleContext) -> HandlerResult<()> {
    match ensure_no_dual_skill_cache_dirs(state.store.cache_dir(), &ctx.uri, &ctx.id) {
        Ok(()) => {}
        Err(CoreError::Conflict(msg)) => return Err(Box::new(err_resp(StatusCode::CONFLICT, msg))),
        Err(e) => return Err(Box::new(err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))),
    }
    let expected = resolve_materialized_skill_dir(state.store.cache_dir(), &ctx.uri, &ctx.id);
    if !paths_same_location(&ctx.bundle_target, &expected) {
        return Err(Box::new(err_resp(
            StatusCode::CONFLICT,
            format!(
                "refusing skill save from '{}' for '{}': canonical cache directory '{}' already owns or resolves for this skill",
                ctx.bundle_target.display(),
                ctx.uri,
                expected.display()
            ),
        )));
    }
    Ok(())
}

struct CommittedSaveReceipt {
    ctx: SaveBundleContext,
    prepared: PreparedSaveOps,
    asset_changed: bool,
    revision_changed: bool,
    committed_changed: bool,
    committed_revision: Option<String>,
}

fn verify_committed_skill_save(
    outcome: &kernel_store::CommitOutcome,
    ctx: &mut SaveBundleContext,
) -> std::result::Result<(bool, Option<String>), Box<Response>> {
    let asset_changed = outcome.assets.iter().any(|a| a.changed);
    if let Some(canonical_id) = outcome.canonical_asset_id(&ctx.id) {
        ctx.id = canonical_id.to_string();
    }
    let committed_asset = outcome.asset_record(&ctx.id);
    let hash_matches = committed_asset.is_some_and(|a| {
        kernel_core::skill_bundle::effective_skill_bundle_hash(&a.schema).as_deref()
            == Some(ctx.bundle.bundle_blake3.as_str())
    });
    if !asset_changed || !hash_matches {
        return Err(Box::new(err_resp(
            StatusCode::CONFLICT,
            format!(
                "skill save for '{}' was superseded by a newer revision or tombstone",
                ctx.uri
            ),
        )));
    }
    Ok((asset_changed, committed_asset.map(|a| a.revision.clone())))
}

fn ensure_skill_save_within_caller_scope(
    state: &AppState,
    cap: &kernel_app::common::CallerScopeCap,
    ctx: &SaveBundleContext,
    target_scope: &str,
    link_memory_ids: &[String],
) -> std::result::Result<(), Box<Response>> {
    let ambient_cap = cap
        .ambient_read_cap(&state.store, true)
        .map_err(|e| Box::new(control_plane_err_resp(e)))?;
    if let Some(ex) = ctx.existing.as_ref() {
        ambient_cap
            .ensure_entity_in_scope(&state.store, "skill", &ctx.uri, &ex.scope_id)
            .map_err(|e| Box::new(control_plane_err_resp(e)))?;
    }
    ambient_cap
        .ensure_entity_in_scope(&state.store, "skill", &ctx.uri, target_scope)
        .map_err(|e| Box::new(control_plane_err_resp(e)))?;
    let graph = state.store.graph();
    for mem_key in link_memory_ids.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let target = graph
            .resolve_key(mem_key)
            .and_then(|k| graph.nodes_by_key.get(k))
            .map(|n| (n.key.clone(), n.scope_id.clone()));
        let target = match target {
            Some(v) => Some(v),
            None => state
                .store
                .get_memory(mem_key)
                .map_err(|e| Box::new(err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())))?
                .map(|m| (m.key, m.scope_id)),
        };
        if let Some((canon_key, scope_id)) = target {
            ambient_cap
                .ensure_entity_in_scope(&state.store, "memory", &canon_key, &scope_id)
                .map_err(|e| Box::new(control_plane_err_resp(e)))?;
        }
    }
    Ok(())
}

fn check_skill_save_revision_precond(
    precond: &WritePrecondition,
    existing: Option<&AssetRecord>,
) -> std::result::Result<(), Box<Response>> {
    if let Err(mm) = precond.check_revision(existing.map(|a| a.revision.as_str())) {
        return Err(Box::new(control_plane_err_resp(
            kernel_app::common::ControlPlaneError::RevisionConflict {
                expected: mm.expected,
                actual: mm.actual,
                current: json!(existing),
            },
        )));
    }
    Ok(())
}

fn attempt_commit_save_once(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    cap: &kernel_app::common::CallerScopeCap,
    cmd: &SkillSaveCommand,
    precond: &WritePrecondition,
    exp_rev: Option<&str>,
    last_uri: &mut String,
) -> anyhow::Result<std::result::Result<CommittedSaveReceipt, Box<Response>>> {
    let mut ctx = match resolve_save_bundle_context(state, cmd) {
        Ok(c) => c,
        Err(resp) => return Ok(Err(resp)),
    };
    *last_uri = ctx.uri.clone();
    let prepared = match prepare_save_ops(state, cap, cmd, &ctx) {
        Ok(p) => p,
        Err(resp) => return Ok(Err(resp)),
    };
    if let Err(resp) = ensure_skill_save_within_caller_scope(
        state,
        cap,
        &ctx,
        &prepared.target_scope,
        &cmd.link_memory_ids,
    ) {
        return Ok(Err(resp));
    }
    if let Err(resp) = check_skill_save_revision_precond(precond, ctx.existing.as_ref()) {
        return Ok(Err(resp));
    }
    let expected_revision = exp_rev.map(ToString::to_string).unwrap_or_else(|| {
        ctx.existing
            .as_ref()
            .map(|a| a.revision.clone())
            .unwrap_or_default()
    });
    if prepared.is_cache {
        if let Err(resp) = preflight_cache_target_ownership(state, &ctx) {
            return Ok(Err(resp));
        }
    }
    if let Err(resp) = preflight_detach_cache_if_needed(
        state,
        req_ctx,
        &ctx,
        &prepared.schema_json,
        cmd.detach_host,
    ) {
        return Ok(Err(resp));
    }
    let chk = RevisionCheck {
        target: RevisionTarget::Asset(ctx.uri.clone()),
        expected_revision,
    };
    let outcome = state.store.commit_ops_checked_with_outcome(
        req_ctx.actor("api"),
        Some(&prepared.target_scope),
        prepared.ops.clone(),
        &chk,
    )?;
    let (asset_changed, committed_revision) = match verify_committed_skill_save(&outcome, &mut ctx) {
        Ok(v) => v,
        Err(resp) => return Ok(Err(resp)),
    };
    let revision_changed =
        ctx.existing.as_ref().map(|a| a.revision.as_str()) != committed_revision.as_deref();
    let committed_changed = (asset_changed && (prepared.changed || revision_changed))
        || !cmd.link_memory_ids.is_empty();
    Ok(Ok(CommittedSaveReceipt {
        ctx,
        prepared,
        asset_changed,
        revision_changed,
        committed_changed,
        committed_revision,
    }))
}

fn commit_save_with_cas(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    cap: &kernel_app::common::CallerScopeCap,
    cmd: &SkillSaveCommand,
    precond: &WritePrecondition,
) -> std::result::Result<CommittedSaveReceipt, Box<Response>> {
    let explicit_rev = precond.to_optional_revision();
    let mut last_uri = String::new();
    match commit_with_implicit_cas(explicit_rev.as_deref(), |exp_rev| {
        attempt_commit_save_once(state, req_ctx, cap, cmd, precond, exp_rev, &mut last_uri)
    }) {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(resp)) => Err(resp),
        Err(e) => {
            let ambient_cap = cap.ambient_read_cap(&state.store, true).ok();
            let current = state
                .store
                .get_asset(&last_uri)
                .ok()
                .flatten()
                .filter(|a| {
                    ambient_cap
                        .as_ref()
                        .is_some_and(|c| c.matches(&state.store.resolve_canonical_scope(&a.scope_id)))
                });
            Err(Box::new(control_plane_err_resp(
                kernel_app::common::ControlPlaneError::from_commit_error(e, json!(current)),
            )))
        }
    }
}

fn build_save_response(
    state: &AppState,
    ctx: &SaveBundleContext,
    prepared: &PreparedSaveOps,
    reported_changed: bool,
    exp_outcome: HostExposureOutcome,
    all_routed_keys: Vec<String>,
) -> Response {
    if !exp_outcome.detach_errors.is_empty() {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "error": "skill committed to Control Plane, but one or more host detach operations failed",
                "committed": true,
                "skill_id": ctx.id,
                "slug": ctx.slug,
                "uri": ctx.uri,
                "version": prepared.version,
                "detached_host_paths": exp_outcome.detached_host_paths,
                "skipped_host_detaches": exp_outcome.skipped_host_detaches,
                "detach_errors": exp_outcome.detach_errors,
            })),
        )
            .into_response();
    }
    let hint_target = canonical_skill_cli_target(state, &ctx.id, &ctx.uri, &ctx.slug);
    let mat_dir = resolve_materialized_skill_dir(state.store.cache_dir(), &ctx.uri, &ctx.id);
    let cache_dir_name = mat_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&ctx.slug);
    let (host_pollution_warning, routing_warning, next_hint) = build_save_warnings_and_hint(
        &hint_target,
        cache_dir_name,
        &ctx.uri,
        &ctx.slug,
        &exp_outcome.remaining_exposures,
        &all_routed_keys,
    );
    Json(json!({
        "status": "ok",
        "skill_id": ctx.id,
        "slug": ctx.slug,
        "uri": ctx.uri,
        "title": ctx.title,
        "description": ctx.description,
        "version": prepared.version,
        "changed": reported_changed,
        "file_count": ctx.bundle.files.len(),
        "total_bytes": ctx.bundle.total_bytes,
        "bundle_blake3": ctx.bundle.bundle_blake3,
        "skipped_files": ctx.bundle.skipped_files,
        "linked_memories": all_routed_keys,
        "detached_host_paths": exp_outcome.detached_host_paths,
        "skipped_host_detaches": exp_outcome.skipped_host_detaches,
        "host_pollution_warning": host_pollution_warning,
        "routing_warning": routing_warning,
        "next_hint": next_hint,
    }))
    .into_response()
}

pub(super) fn handle_save(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    cap: &kernel_app::common::CallerScopeCap,
    cmd: SkillSaveCommand,
) -> Response {
    let _skill_guard = state
        .skill_fs_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let receipt = match commit_save_with_cas(state, req_ctx, cap, &cmd, &cmd.precondition) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let ctx = receipt.ctx;
    let prepared = receipt.prepared;
    if receipt.committed_changed {
        req_ctx.mark_persisted(state);
        state.emit("asset_registered", &ctx.id, None, receipt.committed_revision);
    }

    if prepared.is_cache && receipt.asset_changed {
        if let Err(err) = sync_bundle_manifest(
            &ctx.bundle_target,
            &ctx.uri,
            &ctx.bundle.bundle_blake3,
            &ctx.bundle.files,
        ) {
            tracing::warn!("failed to refresh skill cache manifest after save: {err}");
        }
    }

    let exp_outcome = process_host_exposures(
        state,
        req_ctx,
        &ctx,
        &prepared.schema_json,
        cmd.detach_host,
    );
    let ambient_cap = match cap.ambient_read_cap(&state.store, true) {
        Ok(c) => c,
        Err(e) => return control_plane_err_resp(e),
    };
    let graph = state.store.graph();
    let all_routed_keys: Vec<String> = graph
        .by_asset_uri
        .get(&ctx.uri.to_lowercase())
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|k| {
            graph.nodes_by_key.get(k).is_some_and(|m| {
                ambient_cap.matches(&state.store.resolve_canonical_scope(&m.scope_id))
            })
        })
        .collect();
    build_save_response(
        state,
        &ctx,
        &prepared,
        prepared.changed || receipt.revision_changed,
        exp_outcome,
        all_routed_keys,
    )
}
