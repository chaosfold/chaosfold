use super::assets::{asset_link_edge_kind, existing_virtual_folders, AssetManageBody};
use super::request_ctx::{
    actor_from_headers, commit_with_implicit_cas, err_resp, guard_fields_mut,
    guard_inline_skill_probe, mark_persisted_from_headers, resolve_active_scope,
    revision_conflict_resp, scope_from_headers, HandlerResult,
};
use crate::external_assets::{probe_external_asset_with_creds, ProbeOutcome};
use crate::state::AppState;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::models::{
    new_ulid, now_utc_rfc3339, suggest_virtual_path, AssetDescriptor, AssetRecord,
};
use kernel_core::ops::OpPayload;
use kernel_core::skill_bundle::{
    collect_skill_bundle, derive_skill_cache_slug, extract_inline_skill_files,
    has_inline_skill_content, is_within_skills_cache, sync_bundle_manifest,
};
use kernel_core::url_parser::{derive_asset_uri, ExternalBackend};
use kernel_store::{RevisionCheck, RevisionTarget};
use serde_json::{json, Value};

fn handle_unverified_cloud_probe(
    req: &mut AssetManageBody,
    probe: &mut ProbeOutcome,
) -> HandlerResult<bool> {
    if probe.status != "credentials_required" {
        return Ok(false);
    }
    let agent_supplied_meta = req.allow_unverified.unwrap_or(false)
        || [
            req.description.as_deref(),
            req.when_to_use.as_deref(),
            req.virtual_path.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|s| !s.trim().is_empty())
        || req.object_count.is_some()
        || req.byte_size.is_some()
        || req.schema.is_some();
    if !agent_supplied_meta {
        return Err(Box::new(
            Json(json!({
                "status": "credentials_required",
                "backend": probe.parsed.backend.as_str(),
                "bucket": probe.parsed.bucket,
                "region": probe.parsed.region,
                "hint": probe.hint,
            }))
            .into_response(),
        ));
    }
    probe.object_count = req
        .object_count
        .unwrap_or(if probe.parsed.is_prefix { 0 } else { 1 });
    probe.byte_size = req.byte_size.unwrap_or(0);
    probe.schema = req.schema.take().unwrap_or_else(|| json!({}));
    probe.kind = if probe.parsed.is_prefix {
        "external_prefix".into()
    } else {
        "raw_blob".into()
    };
    Ok(true)
}

fn apply_inline_skill_bundle_probe(
    req: &AssetManageBody,
    probe: &mut ProbeOutcome,
) -> HandlerResult<()> {
    if !req.inline_bundle.unwrap_or(false) || probe.parsed.backend != ExternalBackend::Fs {
        return Ok(());
    }
    let raw_path = std::path::Path::new(&probe.parsed.path);
    let bundle_target = if raw_path.is_file() {
        raw_path.parent().unwrap_or(raw_path)
    } else {
        raw_path
    };
    let bundle = collect_skill_bundle(bundle_target)
        .map_err(|e| Box::new(err_resp(StatusCode::BAD_REQUEST, e.to_string())))?;
    probe.kind = "skill".into();
    probe.mime_type = "text/markdown".into();
    probe.byte_size = bundle.total_bytes;
    probe.object_count = bundle.files.len() as i64;
    probe.etag = format!("bundle:{}", &bundle.bundle_blake3[..16]);
    probe.schema = bundle.to_schema_json(None);
    probe.parsed.path = bundle_target.to_string_lossy().to_string();
    probe.parsed.is_prefix = true;
    Ok(())
}

fn resolve_registered_asset_uri(
    state: &AppState,
    explicit_uri: Option<String>,
    probe: &ProbeOutcome,
    kind: &str,
    is_cache_skill: bool,
) -> String {
    if let Some(explicit) = explicit_uri.filter(|s| !s.trim().is_empty()) {
        return explicit;
    }
    let base_uri = if kind == "skill" && probe.parsed.backend == ExternalBackend::Fs {
        let slug = probe
            .schema
            .get("slug")
            .and_then(|v| v.as_str())
            .map(|s| derive_skill_cache_slug(s, "skill"))
            .unwrap_or_else(|| derive_skill_cache_slug(&probe.parsed.path, "skill"));
        format!("skill://workspace/{}", slug)
    } else {
        derive_asset_uri(&probe.parsed)
    };
    let clean_path = kernel_core::url_parser::strip_presigned_url_query(&probe.parsed.path);
    let disambiguate_needed = match state.store.get_asset_by_uri(&base_uri).ok().flatten() {
        Some(prev) => {
            let allow_cache_reuse =
                kind == "skill" && probe.parsed.backend == ExternalBackend::Fs && is_cache_skill;
            !allow_cache_reuse
                && !prev.remote_prefix.is_empty()
                && prev.remote_prefix != clean_path
        }
        None => false,
    };
    if disambiguate_needed {
        let h = blake3::hash(clean_path.as_bytes()).to_hex();
        format!("{}-{}", base_uri, &h[..8])
    } else {
        base_uri
    }
}

fn build_registered_descriptor(
    req: &mut AssetManageBody,
    existing: Option<&AssetRecord>,
    probe: &ProbeOutcome,
    kind: &str,
    uri: &str,
    description: &str,
    virtual_path: String,
) -> AssetDescriptor {
    let default_granularity = if let Some(prev) = existing {
        prev.descriptor.granularity.clone()
    } else if kind == "skill" {
        "artifact".to_string()
    } else {
        String::new()
    };
    let default_when = existing
        .map(|a| a.descriptor.when_to_use.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if kind == "skill" {
                description.to_string()
            } else {
                String::new()
            }
        });
    let default_aliases = existing
        .map(|a| a.descriptor.aliases.clone())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| {
            if kind == "skill" {
                vec![derive_skill_cache_slug(uri, "skill")]
            } else {
                Vec::new()
            }
        });
    let default_recipe = if kind == "skill" && has_inline_skill_content(&probe.schema) {
        format!("chaosfold asset access {} --materialize", uri)
    } else {
        existing
            .map(|a| a.descriptor.access_recipe.clone())
            .unwrap_or_default()
    };
    AssetDescriptor {
        granularity: req.granularity.take().unwrap_or(default_granularity),
        catalog_status: String::new(),
        when_to_use: req.when_to_use.take().unwrap_or(default_when),
        not_for: req
            .not_for
            .take()
            .unwrap_or_else(|| existing.map(|a| a.descriptor.not_for.clone()).unwrap_or_default()),
        aliases: req.aliases.take().unwrap_or(default_aliases),
        entities: req
            .entities
            .take()
            .unwrap_or_else(|| existing.map(|a| a.descriptor.entities.clone()).unwrap_or_default()),
        access_recipe: req.access_recipe.take().unwrap_or(default_recipe),
        coverage: req
            .coverage
            .take()
            .unwrap_or_else(|| existing.map(|a| a.descriptor.coverage.clone()).unwrap_or_default()),
        virtual_path,
    }
    .normalized(kind, probe.object_count, description)
}

fn resolve_registered_source_and_provenance(
    state: &AppState,
    existing: Option<&AssetRecord>,
    source_url: &str,
    probe: &ProbeOutcome,
    uri: &str,
    flags: (bool, bool),
    device_label: &str,
) -> (String, String, Value, Value) {
    let (is_cache_skill, unverified_cloud) = flags;
    let mut schema = probe.schema.clone();
    let (eff_source_url, eff_remote_prefix) = if is_cache_skill {
        let portable_fallback = format!("./skills/{}", derive_skill_cache_slug(uri, "skill"));
        let src = existing
            .map(|a| a.source_url.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| portable_fallback.clone());
        let rem = existing
            .map(|a| a.remote_prefix.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or(portable_fallback);
        if let Some(prev_rel) = existing
            .and_then(|a| a.schema.get("portable_rel_path"))
            .and_then(|v| v.as_str())
        {
            schema["portable_rel_path"] = json!(prev_rel);
        }
        (src, rem)
    } else {
        (
            kernel_core::url_parser::strip_presigned_url_query(source_url),
            kernel_core::url_parser::strip_presigned_url_query(&probe.parsed.path),
        )
    };
    let mut provenance = json!({
        "source_url": eff_source_url,
        "source_replica_id": state.store.replica().replica_id,
        "source_device_label": device_label,
    });
    if unverified_cloud {
        provenance["probed_by"] = json!("agent");
        provenance["credentials_hint"] = json!(probe.hint.clone().unwrap_or_default());
    }
    (eff_source_url, eff_remote_prefix, schema, provenance)
}

struct RegisterFields {
    id: String,
    uri: String,
    expected_revision: String,
    kind: String,
    title: String,
    description: String,
    descriptor: AssetDescriptor,
    target_scope: String,
    next_tags: Vec<String>,
    next_derived: Vec<String>,
    existing_folders: Vec<String>,
    suggested_vp: String,
    eff_source_url: String,
    eff_remote_prefix: String,
    schema: Value,
    provenance: Value,
    is_cache_skill: bool,
    unverified_cloud: bool,
    link_memory_ids: Vec<String>,
}

fn resolve_register_guarded_strings(
    state: &AppState,
    req: &mut AssetManageBody,
    existing: Option<&AssetRecord>,
    probe: &ProbeOutcome,
    uri: &str,
) -> HandlerResult<(String, String, String)> {
    let mut title = req.title.take().unwrap_or_else(|| {
        probe
            .schema
            .get("detected_title")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(ToString::to_string)
            .or_else(|| existing.map(|a| a.title.clone()).filter(|s| !s.is_empty()))
            .unwrap_or_else(|| uri.to_string())
    });
    let mut description = req.description.take().unwrap_or_else(|| {
        probe
            .schema
            .get("detected_description")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(ToString::to_string)
            .or_else(|| existing.map(|a| a.description.clone()))
            .unwrap_or_default()
    });
    let mut virtual_path = req.virtual_path.take().unwrap_or_else(|| {
        existing
            .map(|a| a.descriptor.virtual_path.clone())
            .unwrap_or_default()
    });
    guard_fields_mut(state, &mut [&mut title, &mut description, &mut virtual_path])?;
    Ok((title, description, virtual_path))
}

fn resolve_register_scope_tags_and_path(
    state: &AppState,
    headers: &HeaderMap,
    req: &mut AssetManageBody,
    existing: Option<&AssetRecord>,
    source_url: &str,
    kind: &str,
    descriptor: &AssetDescriptor,
) -> (String, Vec<String>, Vec<String>, Vec<String>, String) {
    let raw_target_scope = req
        .scope_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| scope_from_headers(headers))
        .or_else(|| existing.map(|a| a.scope_id.clone()).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| resolve_active_scope(state, headers));
    let target_scope = state.store.resolve_canonical_scope(&raw_target_scope);
    let next_tags = if !req.tags.is_empty() {
        std::mem::take(&mut req.tags)
    } else if let Some(prev) = existing {
        prev.tags.clone()
    } else if kind == "skill" {
        vec!["skill".to_string()]
    } else {
        Vec::new()
    };
    let next_derived = req
        .derived_from
        .take()
        .unwrap_or_else(|| existing.map(|a| a.derived_from.clone()).unwrap_or_default());
    let existing_folders = existing_virtual_folders(state);
    let suggested_vp = if !descriptor.virtual_path.is_empty() {
        descriptor.virtual_path.clone()
    } else {
        suggest_virtual_path(source_url, kind, &next_tags, &existing_folders)
    };
    (
        target_scope,
        next_tags,
        next_derived,
        existing_folders,
        suggested_vp,
    )
}

fn ensure_registered_asset_uri_immutable(
    state: &AppState,
    asset_id: Option<&str>,
    uri: &str,
) -> std::result::Result<Option<AssetRecord>, Box<Response>> {
    let existing_by_uri = state
        .store
        .get_asset_by_uri(uri)
        .map_err(|e| Box::new(err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())))?;
    let is_managed_ns = kernel_core::models::is_structured_data_uri(uri)
        || uri.starts_with("dataset://crystallized/")
        || uri.starts_with("table://crystallized/");
    if let Some(ref prev) = existing_by_uri {
        if prev.storage_mode == "managed" {
            return Err(Box::new(err_resp(
                StatusCode::BAD_REQUEST,
                format!(
                    "cannot overwrite managed asset '{}' via external asset register",
                    prev.uri
                ),
            )));
        }
    } else if is_managed_ns {
        return Err(Box::new(err_resp(
            StatusCode::BAD_REQUEST,
            format!(
                "cannot register external asset under managed URI namespace '{}'; use `chaosfold data put` or `chaosfold query materialize`",
                uri
            ),
        )));
    }
    if let Some(req_id) = asset_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(existing_by_id) = state
            .store
            .get_asset_by_id(req_id)
            .map_err(|e| Box::new(err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())))?
        {
            if existing_by_id.uri != uri {
                return Err(Box::new(err_resp(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "cannot mutate immutable asset URI '{}' to '{}' on existing asset '{}'",
                        existing_by_id.uri, uri, existing_by_id.id
                    ),
                )));
            }
            if existing_by_id.storage_mode == "managed" {
                return Err(Box::new(err_resp(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "cannot overwrite managed asset '{}' via external asset register",
                        existing_by_id.uri
                    ),
                )));
            }
        }
    }
    Ok(existing_by_uri)
}

fn prepare_register_fields(
    state: &AppState,
    headers: &HeaderMap,
    mut req: AssetManageBody,
    source_url: &str,
    probe: &ProbeOutcome,
    unverified_cloud: bool,
    device_label: &str,
) -> std::result::Result<RegisterFields, Box<Response>> {
    let kind = req.kind.take().unwrap_or_else(|| probe.kind.clone());
    let is_cache_skill = kind == "skill"
        && probe.parsed.backend == ExternalBackend::Fs
        && is_within_skills_cache(state.store.cache_dir(), std::path::Path::new(&probe.parsed.path));
    let uri = resolve_registered_asset_uri(state, req.uri.take(), probe, &kind, is_cache_skill);
    let existing = ensure_registered_asset_uri_immutable(state, req.asset_id.as_deref(), &uri)?;
    let expected_revision = existing
        .as_ref()
        .map(|a| a.revision.clone())
        .unwrap_or_default();
    let id = existing
        .as_ref()
        .map(|a| a.id.clone())
        .unwrap_or_else(|| format!("ast_{}", new_ulid()));
    let (title, description, virtual_path) =
        resolve_register_guarded_strings(state, &mut req, existing.as_ref(), probe, &uri)?;
    let descriptor = build_registered_descriptor(
        &mut req,
        existing.as_ref(),
        probe,
        &kind,
        &uri,
        &description,
        virtual_path,
    );
    let (target_scope, next_tags, next_derived, existing_folders, suggested_vp) =
        resolve_register_scope_tags_and_path(
            state,
            headers,
            &mut req,
            existing.as_ref(),
            source_url,
            &kind,
            &descriptor,
        );
    let (eff_source_url, eff_remote_prefix, schema, provenance) =
        resolve_registered_source_and_provenance(
            state,
            existing.as_ref(),
            source_url,
            probe,
            &uri,
            (is_cache_skill, unverified_cloud),
            device_label,
        );
    Ok(RegisterFields {
        id,
        uri,
        expected_revision,
        kind,
        title,
        description,
        descriptor,
        target_scope,
        next_tags,
        next_derived,
        existing_folders,
        suggested_vp,
        eff_source_url,
        eff_remote_prefix,
        schema,
        provenance,
        is_cache_skill,
        unverified_cloud,
        link_memory_ids: req.link_memory_ids,
    })
}

fn build_register_ops(probe: &ProbeOutcome, fields: &RegisterFields) -> Vec<OpPayload> {
    let verification_status = if fields.unverified_cloud {
        "unverified"
    } else {
        "verified"
    };
    let mut ops = vec![OpPayload::AssetUpsert {
        id: fields.id.clone(),
        uri: fields.uri.clone(),
        title: fields.title.clone(),
        description: fields.description.clone(),
        kind: fields.kind.clone(),
        storage_mode: "external".into(),
        source_url: fields.eff_source_url.clone(),
        mount_name: probe.mount_name.clone(),
        remote_prefix: fields.eff_remote_prefix.clone(),
        local_blob_sha256: String::new(),
        mime_type: probe.mime_type.clone(),
        byte_size: probe.byte_size,
        object_count: probe.object_count,
        etag: probe.etag.clone(),
        schema: fields.schema.clone(),
        descriptor: fields.descriptor.clone(),
        current_version: "v1".into(),
        tags: fields.next_tags.clone(),
        derived_from: fields.next_derived.clone(),
        provenance: fields.provenance.clone(),
        verification_status: verification_status.into(),
        timestamp: now_utc_rfc3339(),
    }];
    let link_kind = asset_link_edge_kind(&fields.kind, &fields.uri);
    for mem_key in &fields.link_memory_ids {
        ops.push(OpPayload::EdgeAdd {
            src_id: mem_key.clone(),
            kind: link_kind,
            dst_id: fields.uri.clone(),
        });
    }
    ops
}

fn commit_register_with_cas(
    state: &AppState,
    headers: &HeaderMap,
    req: &AssetManageBody,
    source_url: &str,
    probe: &ProbeOutcome,
    unverified_cloud: bool,
    device_label: &str,
) -> std::result::Result<(RegisterFields, kernel_store::CommitOutcome), Box<Response>> {
    // R12-P1-10: Guard partial field inheritance (tags/description/descriptor/derived_from) with
    // implicit CAS so concurrent `describe`/`classify` updates are never clobbered on re-register.
    let mut prep_err: Option<Box<Response>> = None;
    let mut last_uri = String::new();
    let committed = commit_with_implicit_cas(None, |_| {
        let fields = match prepare_register_fields(
            state,
            headers,
            req.clone(),
            source_url,
            probe,
            unverified_cloud,
            device_label,
        ) {
            Ok(f) => f,
            Err(r) => {
                prep_err = Some(r);
                return Ok(None);
            }
        };
        last_uri = fields.uri.clone();
        let ops = build_register_ops(probe, &fields);
        let chk = RevisionCheck {
            target: RevisionTarget::Asset(fields.uri.clone()),
            expected_revision: fields.expected_revision.clone(),
        };
        let outcome = state.store.commit_ops_checked_with_outcome(
            actor_from_headers(headers, "api"),
            Some(&fields.target_scope),
            ops,
            Some(&chk),
        )?;
        Ok(Some((fields, outcome)))
    });
    if let Some(resp) = prep_err {
        return Err(resp);
    }
    match committed {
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

fn build_register_success_response(
    state: &AppState,
    headers: &HeaderMap,
    source_url: &str,
    probe: ProbeOutcome,
    fields: RegisterFields,
    outcome: kernel_store::CommitOutcome,
) -> Response {
    let canonical_id = outcome
        .canonical_asset_id(&fields.id)
        .unwrap_or(&fields.id)
        .to_string();
    if fields.is_cache_skill {
        let files = extract_inline_skill_files(&fields.schema).unwrap_or_default();
        let b_hash = fields
            .schema
            .get("bundle_blake3")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let _ = sync_bundle_manifest(
            std::path::Path::new(&probe.parsed.path),
            &fields.uri,
            b_hash,
            &files,
        );
    }
    let _ = state.store.mark_candidates_indexed_for_source(&probe.parsed.path);
    let _ = state.store.mark_candidates_indexed_for_source(source_url);
    mark_persisted_from_headers(state, headers);
    state.emit("asset_registered", &canonical_id, None, None);
    let mut resp_body = json!({
        "status": "ok",
        "asset_id": canonical_id,
        "uri": fields.uri,
        "kind": fields.kind,
        "descriptor": fields.descriptor,
        "suggested_virtual_path": fields.suggested_vp,
        "existing_folders": fields.existing_folders,
        "object_count": probe.object_count,
        "total_bytes": probe.byte_size,
        "schema": fields.schema,
        "linked_memories": fields.link_memory_ids,
        "next_hint": "External asset indexed zero-copy without moving/copying original files. Set virtual_path via `chaosfold asset classify` or `chaosfold asset describe` to place it in the Data Panel smart virtual tree."
    });
    if fields.unverified_cloud {
        resp_body["credentials_required_for_preview"] = json!(true);
        resp_body["hint"] = json!(probe.hint);
    }
    Json(resp_body).into_response()
}

pub(super) async fn asset_action_register(
    state: &AppState,
    headers: &HeaderMap,
    mut req: AssetManageBody,
) -> Response {
    let Some(source_url) = req
        .source_url
        .clone()
        .filter(|s| !s.trim().is_empty())
    else {
        return err_resp(StatusCode::BAD_REQUEST, "source_url is required");
    };
    let (live_cfg, live_creds) = state.store.live_config_and_credentials();
    let mut probe = match probe_external_asset_with_creds(&live_cfg, &live_creds, &source_url).await {
        Ok(p) => p,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let unverified_cloud = match handle_unverified_cloud_probe(&mut req, &mut probe) {
        Ok(v) => v,
        Err(r) => return *r,
    };
    if let Err(r) = apply_inline_skill_bundle_probe(&req, &mut probe) {
        return *r;
    }
    if let Err(r) = guard_inline_skill_probe(state, &mut probe) {
        return *r;
    }
    let (fields, outcome) = match commit_register_with_cas(
        state,
        headers,
        &req,
        &source_url,
        &probe,
        unverified_cloud,
        &live_cfg.device_label,
    ) {
        Ok(v) => v,
        Err(r) => return *r,
    };
    build_register_success_response(state, headers, &source_url, probe, fields, outcome)
}
