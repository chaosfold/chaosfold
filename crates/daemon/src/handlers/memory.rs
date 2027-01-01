use super::assets::is_active_asset_target;
use super::request_ctx::{
    control_plane_err_resp, err_resp, json_or_500, reconcile_query_scope, DaemonRequestContext,
    HandlerResult,
};
use crate::state::{AppState, SpaceState};
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::{CallerReadCap, ScopeIntersection, ScopePreset};
use kernel_core::models::{now_utc_rfc3339, EdgeKind, MemoryRecord};
use kernel_core::scope::build_scope_filter;
use kernel_search::{LocateRequest, LocateResponse, NavigateRequest, Retriever, WhiteBoxRetriever};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Deserialize)]
pub struct MemoryNavigateBody {
    #[serde(default)]
    pub start_ids: Vec<String>,
    pub depth: Option<u8>,
    #[serde(default)]
    pub include_inactive: bool,
    #[serde(default)]
    pub include_all_children: bool,
    pub trace_id: Option<String>,
    pub session_id: Option<String>,
    pub question: Option<String>,
    pub scope: Option<String>,
}

pub async fn memory_navigate(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Json(req): Json<MemoryNavigateBody>,
) -> Response {
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::ScopedAction, req.scope.as_deref())
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let scope_filter = cap.read_filter().clone();
    let sid = req
        .session_id
        .or_else(|| req_ctx.session_id().map(ToString::to_string));
    let cwd = req_ctx.cwd();
    let nav_req = NavigateRequest {
        start_ids: req.start_ids,
        depth: req.depth,
        include_inactive: req.include_inactive,
        include_all_children: req.include_all_children,
        trace_id: req.trace_id,
        session_id: sid.clone(),
        question: req.question,
        scope: Some(scope_filter),
    };
    let retriever = WhiteBoxRetriever::new(&state.store);
    let res = retriever.navigate(nav_req).inspect(|out| {
        let read_keys: Vec<String> = out.nodes.iter().map(|n| n.key.clone()).collect();
        let router_keys: Vec<String> = out
            .nodes
            .iter()
            .filter(|n| n.is_init || n.layer == "abstract")
            .map(|n| n.key.clone())
            .collect();
        let _ = state.store.record_session_graph_reads(
            sid.as_deref(),
            cwd,
            &read_keys,
            &router_keys,
        );
    });
    json_or_500(res)
}

#[derive(Deserialize)]
pub struct MemoryLocateBody {
    pub query: Option<String>,
    pub file: Option<String>,
    pub symbol: Option<String>,
    pub pattern_key: Option<String>,
    pub asset_uri: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub include_inactive: bool,
    pub limit: Option<usize>,
    pub trace_id: Option<String>,
    pub session_id: Option<String>,
    pub scope: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub from_ts: Option<String>,
    pub to_ts: Option<String>,
    pub tz_offset: Option<i32>,
}

fn resolve_locate_date_bounds(
    req: &MemoryLocateBody,
) -> HandlerResult<(Option<String>, Option<String>)> {
    let tz_offset = req
        .tz_offset
        .unwrap_or_else(kernel_store::daily::default_local_tz_offset_minutes);
    let mut from_ts = req.from_ts.clone();
    let mut to_ts = req.to_ts.clone();
    if req.from.is_some() || req.to.is_some() {
        let now_utc = chrono::Utc::now();
        let from_raw = req.from.as_deref().map(str::trim).unwrap_or("");
        let to_raw = req.to.as_deref().map(str::trim).unwrap_or("");
        let spec = match (from_raw.is_empty(), to_raw.is_empty()) {
            (false, false) => format!("{}..{}", from_raw, to_raw),
            (false, true) => format!("{}..today", from_raw),
            (true, false) => format!("2000-01-01..{}", to_raw),
            (true, true) => String::new(),
        };
        if !spec.is_empty() {
            let (fd, td) = kernel_store::daily::resolve_date_spec(&spec, tz_offset, now_utc)
                .map_err(|e| Box::new(err_resp(StatusCode::BAD_REQUEST, e.to_string())))?;
            let (utc_start, utc_end) =
                kernel_store::daily::local_date_bounds_utc(&fd, &td, tz_offset)
                    .map_err(|e| Box::new(err_resp(StatusCode::BAD_REQUEST, e.to_string())))?;
            if !from_raw.is_empty() && from_ts.is_none() {
                from_ts = Some(utc_start);
            }
            if !to_raw.is_empty() && to_ts.is_none() {
                to_ts = Some(utc_end);
            }
        }
    }
    Ok((from_ts, to_ts))
}

fn record_locate_session_reads(
    state: &AppState,
    sid: Option<&str>,
    cwd: Option<&str>,
    out: &LocateResponse,
) {
    let g = state.store.graph();
    let hit_keys: Vec<String> = out.hits.iter().map(|h| h.key.clone()).collect();
    let mut parent_routers: Vec<String> = Vec::new();
    for h in &out.hits {
        for p in &h.parents {
            if !parent_routers.contains(p) {
                parent_routers.push(p.clone());
            }
        }
    }
    let _ = state
        .store
        .record_session_graph_reads(sid, cwd, &hit_keys, &parent_routers);
    let conceptual_keys: Vec<String> = out
        .hits
        .iter()
        .filter(|h| {
            g.nodes_by_key
                .get(&h.key)
                .map(|n| n.freshness_profile == "conceptual")
                .unwrap_or(false)
        })
        .map(|h| h.key.clone())
        .collect();
    if !conceptual_keys.is_empty() {
        let _ = state
            .store
            .record_session_recalled_conceptual(sid, cwd, &conceptual_keys);
    }
}

pub async fn memory_locate(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Json(req): Json<MemoryLocateBody>,
) -> Response {
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::ScopedAction, req.scope.as_deref())
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let scope_filter = cap.read_filter().clone();
    let (from_ts, to_ts) = match resolve_locate_date_bounds(&req) {
        Ok(pair) => pair,
        Err(resp) => return *resp,
    };
    let sid = req
        .session_id
        .or_else(|| req_ctx.session_id().map(ToString::to_string));
    let cwd = req_ctx.cwd();
    let loc_req = LocateRequest {
        query: req.query,
        file: req.file,
        symbol: req.symbol,
        pattern_key: req.pattern_key,
        asset_uri: req.asset_uri,
        scopes: req.scopes,
        include_inactive: req.include_inactive,
        limit: req.limit,
        trace_id: req.trace_id,
        session_id: sid.clone(),
        scope: Some(scope_filter),
        from_ts,
        to_ts,
    };
    let retriever = WhiteBoxRetriever::new(&state.store);
    let res = retriever
        .locate(loc_req)
        .inspect(|out| record_locate_session_reads(&state, sid.as_deref(), cwd, out));
    json_or_500(res)
}

fn is_visible_active_asset_target(
    store: &kernel_store::Store,
    dst: &str,
    eff_cap: &CallerReadCap,
) -> bool {
    if !is_active_asset_target(store, dst) {
        return false;
    }
    match store.get_asset(dst) {
        Ok(Some(a)) => eff_cap.matches(&store.resolve_canonical_scope(&a.scope_id)),
        Ok(None) => true,
        Err(_) => false,
    }
}

fn collect_memory_linked_resources(
    state: &AppState,
    mem: &MemoryRecord,
    eff_cap: &CallerReadCap,
) -> (Vec<String>, Vec<String>, Vec<Value>) {
    let linked_assets: Vec<String> = mem
        .edges
        .iter()
        .filter(|e| {
            e.kind == EdgeKind::GovernsAsset
                && is_visible_active_asset_target(&state.store, &e.dst_id, eff_cap)
        })
        .map(|e| e.dst_id.clone())
        .collect();
    let linked_skills: Vec<String> = mem
        .edges
        .iter()
        .filter(|e| {
            e.kind == EdgeKind::RoutesSkill
                && is_visible_active_asset_target(&state.store, &e.dst_id, eff_cap)
        })
        .map(|e| e.dst_id.clone())
        .collect();
    let linked_evals: Vec<Value> = state
        .store
        .list_eval_cases_for_memory(&mem.id, &mem.key)
        .unwrap_or_default()
        .into_iter()
        .filter(|c| eff_cap.matches(&state.store.resolve_canonical_scope(&c.scope_id)))
        .map(|c| {
            json!({
                "id": c.id,
                "case_id": c.case_id,
                "status": c.status,
                "question": c.question,
                "scope_id": c.scope_id,
            })
        })
        .collect();
    (linked_assets, linked_skills, linked_evals)
}

struct MemoryGraphContext {
    activation_score: f64,
    citation_days: u32,
    last_touched_at: String,
    governing_routers: Vec<kernel_store::graph::GoverningRouterBrief>,
    parents: Vec<String>,
    superseded_by: Vec<String>,
    reachable_from_init: bool,
    suggested_init_roots: Vec<String>,
}

fn resolve_memory_graph_context(
    state: &AppState,
    eff_cap: &CallerReadCap,
    mem: &MemoryRecord,
) -> MemoryGraphContext {
    let g = state.store.graph();
    let node_opt = g.nodes_by_key.get(&mem.key);
    let (activation_score, citation_days, last_touched_at) = node_opt
        .map(|n| (n.activation_score, n.citation_days, n.last_touched_at.clone()))
        .unwrap_or((0.0, 0, mem.last_updated_at.clone()));
    let mem_read_filter = state.store.resolve_scope_filter(build_scope_filter(
        &mem.scope_id,
        state.store.live_config().scope_mode,
        None,
    ));
    let read_filter = match eff_cap.intersect(&state.store, &mem_read_filter) {
        Ok(ScopeIntersection::Allowed(inter)) => inter.filter().clone(),
        _ => eff_cap.filter().clone(),
    };
    let governing_routers = g.governing_routers(&mem.key, &read_filter);
    let filter_visible_keys = |keys: &[String]| -> Vec<String> {
        keys.iter()
            .filter(|k| {
                g.nodes_by_key.get(*k).is_some_and(|n| {
                    eff_cap.matches(&state.store.resolve_canonical_scope(&n.scope_id))
                })
            })
            .cloned()
            .collect()
    };
    let parents = node_opt
        .map(|n| filter_visible_keys(&n.reverse_load_next))
        .unwrap_or_default();
    let superseded_by = node_opt
        .map(|n| filter_visible_keys(&n.superseded_by))
        .unwrap_or_default();
    let reachable_from_init = g.reachable_from_init(&read_filter).contains(&mem.key);
    let suggested_init_roots: Vec<String> = g
        .init_keys_for_scope(&read_filter)
        .into_iter()
        .take(12)
        .collect();
    MemoryGraphContext {
        activation_score,
        citation_days,
        last_touched_at,
        governing_routers,
        parents,
        superseded_by,
        reachable_from_init,
        suggested_init_roots,
    }
}

fn build_memory_get_response(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    eff_cap: &CallerReadCap,
    mut mem: MemoryRecord,
) -> Response {
    let sid = req_ctx.session_id();
    let cwd = req_ctx.cwd();
    if mem.status == "active" && req_ctx.is_cli_client() {
        state
            .citations
            .record_cli_get(&state.store, &mem.key, &now_utc_rfc3339());
    }
    if mem.freshness_profile == "conceptual" {
        let _ = state.store.record_session_recalled_conceptual(
            sid,
            cwd,
            std::slice::from_ref(&mem.key),
        );
    }
    kernel_app::knowledge::filter_visible_memory_edges(&state.store, eff_cap, &mut mem);
    let (linked_assets, linked_skills, linked_evals) =
        collect_memory_linked_resources(state, &mem, eff_cap);
    let revision = mem.revision.clone();
    let gctx = resolve_memory_graph_context(state, eff_cap, &mem);
    let mut router_keys: Vec<String> = gctx
        .governing_routers
        .iter()
        .map(|r| r.key.clone())
        .collect();
    if mem.is_init || mem.layer == "abstract" {
        router_keys.push(mem.key.clone());
    }
    let _ = state.store.record_session_graph_reads(
        sid,
        cwd,
        std::slice::from_ref(&mem.key),
        &router_keys,
    );
    Json(json!({
        "memory": mem,
        "revision": revision,
        "activation_score": gctx.activation_score,
        "citation_days": gctx.citation_days,
        "last_touched_at": gctx.last_touched_at,
        "parents": gctx.parents,
        "governing_routers": gctx.governing_routers,
        "superseded_by": gctx.superseded_by,
        "linked_assets": linked_assets,
        "linked_skills": linked_skills,
        "linked_evals": linked_evals,
        "reachable_from_init": gctx.reachable_from_init,
        "suggested_init_roots": gctx.suggested_init_roots,
    }))
    .into_response()
}

pub async fn memory_get(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Path(id_or_key): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let req_scope = match reconcile_query_scope(&q) {
        Ok(s) => s,
        Err(resp) => return *resp,
    };
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::CollectionRead, req_scope.as_deref())
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let eff_cap = match cap.effective_authority_cap(&state.store) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    match state.store.get_memory(&id_or_key) {
        Ok(Some(mem)) => {
            if let Err(err) =
                eff_cap.ensure_entity_in_scope(&state.store, "memory", &id_or_key, &mem.scope_id)
            {
                return control_plane_err_resp(err);
            }
            build_memory_get_response(&state, &req_ctx, &eff_cap, mem)
        }
        Ok(None) => {
            if let Ok(Some(lrn)) = state.store.get_learning(&id_or_key) {
                if let Err(err) =
                    eff_cap.ensure_entity_in_scope(&state.store, "learning", &id_or_key, &lrn.scope_id)
                {
                    return control_plane_err_resp(err);
                }
                return Json(json!({
                    "entity_type": "learning",
                    "learning": lrn,
                }))
                .into_response();
            }
            err_resp(
                StatusCode::NOT_FOUND,
                format!("memory not found: {}", id_or_key),
            )
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct MemoryFeedbackBody {
    pub trace_id: String,
    pub outcome: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub missing_target: String,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub keys: Vec<String>,
}

const MAX_PROMOTED_STEP_BYTES: usize = 6 * 1024;

struct FeedbackPromotionPlan {
    question: String,
    session_id: Option<String>,
    step: Option<Value>,
    event_targets: Option<Vec<String>>,
    targets_truncated: bool,
}

fn cap_target_keys_for_step(raw: &[String], max_json_bytes: usize) -> (Vec<String>, bool) {
    let mut out = Vec::new();
    let mut truncated = false;
    let mut bytes = 2usize;
    for k in raw {
        if k.len() > kernel_store::telemetry::MAX_LOCAL_TRACE_TARGET_LEN {
            truncated = true;
            continue;
        }
        if out.len() >= kernel_store::telemetry::MAX_LOCAL_TRACE_TARGETS {
            truncated = true;
            break;
        }
        let enc = serde_json::to_string(k).map_or(k.len() + 2, |s| s.len());
        let sep = usize::from(!out.is_empty());
        if bytes + sep + enc > max_json_bytes {
            truncated = true;
            break;
        }
        bytes += sep + enc;
        out.push(k.clone());
    }
    (out, truncated)
}

fn build_promoted_missed_step(loc: &kernel_store::LocalRecallTraceRecord) -> (Value, bool) {
    let prov = loc.provenance.to_json_value();
    if let Some(mut locate_step) = loc.latest_locate_step.clone() {
        if let Some(obj) = locate_step.as_object_mut() {
            obj.insert("origin_provenance".into(), prov.clone());
            let base_bytes = serde_json::to_string(obj).map_or(usize::MAX, |s| s.len());
            if base_bytes <= MAX_PROMOTED_STEP_BYTES {
                if !loc.target_keys.is_empty() && !obj.contains_key("keys") {
                    let budget = MAX_PROMOTED_STEP_BYTES.saturating_sub(base_bytes + 16);
                    let (capped, trim) = cap_target_keys_for_step(&loc.target_keys, budget);
                    obj.insert("keys".into(), json!(capped));
                    return (locate_step, loc.targets_truncated || trim);
                }
                return (locate_step, loc.targets_truncated);
            }
        }
    }
    let (capped, trim) = cap_target_keys_for_step(&loc.target_keys, MAX_PROMOTED_STEP_BYTES - 512);
    let truncated = loc.targets_truncated || trim;
    (
        json!({
            "kind": "promoted_targets",
            "keys": capped,
            "origin_provenance": prov,
            "targets_truncated": truncated,
        }),
        truncated,
    )
}

fn promote_local_trace_plan(
    trace_id: &str,
    outcome: &str,
    loc: kernel_store::LocalRecallTraceRecord,
) -> Result<FeedbackPromotionPlan, Box<Response>> {
    if outcome == "missed" {
        let (step, truncated) = build_promoted_missed_step(&loc);
        return Ok(FeedbackPromotionPlan {
            question: loc.question,
            session_id: loc.session_id,
            step: Some(step),
            event_targets: None,
            targets_truncated: truncated,
        });
    }
    if matches!(outcome, "helpful" | "stale") && loc.target_keys.is_empty() {
        return Err(Box::new((
            StatusCode::CONFLICT,
            Json(json!({
                "error": "trace_has_no_targets",
                "code": "trace_has_no_targets",
                "trace_id": trace_id,
                "hint": "This trace recorded no target memories. Supply explicit `keys` to score specific memories."
            })),
        )
        .into_response()));
    }
    let (capped_keys, trim) =
        cap_target_keys_for_step(&loc.target_keys, MAX_PROMOTED_STEP_BYTES - 512);
    let truncated = loc.targets_truncated || trim;
    Ok(FeedbackPromotionPlan {
        question: loc.question,
        session_id: loc.session_id,
        step: Some(json!({
            "kind": "promoted_targets",
            "keys": capped_keys,
            "origin_provenance": loc.provenance.to_json_value(),
            "targets_truncated": truncated,
        })),
        event_targets: Some(capped_keys),
        targets_truncated: truncated,
    })
}

fn trace_context_unavailable_resp(trace_id: &str) -> Box<Response> {
    Box::new(
        (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "trace_context_unavailable",
                "code": "trace_context_unavailable",
                "trace_id": trace_id,
                "hint": "Supply explicit `keys` or submit feedback from the originating replica before local telemetry expires."
            })),
        )
            .into_response(),
    )
}

fn authorize_explicit_feedback_keys(
    state: &AppState,
    caller_cap: &CallerReadCap,
    explicit_targets: &[String],
) -> Result<(), Box<Response>> {
    let g = state.store.graph();
    for raw_key in explicit_targets.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let target = g
            .resolve_key(raw_key)
            .and_then(|k| g.nodes_by_key.get(k))
            .map(|n| (n.key.clone(), n.scope_id.clone()));
        let target = match target {
            Some(v) => Some(v),
            None => state
                .store
                .get_memory(raw_key)
                .map_err(|e| Box::new(err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())))?
                .map(|m| (m.key, m.scope_id)),
        };
        if let Some((_, scope_id)) = target {
            caller_cap
                .ensure_entity_in_scope(&state.store, "memory", raw_key, &scope_id)
                .map_err(|e| Box::new(control_plane_err_resp(e)))?;
        }
    }
    Ok(())
}

fn build_explicit_feedback_plan(
    state: &AppState,
    caller_cap: &CallerReadCap,
    outcome: &str,
    explicit_targets: &[String],
) -> Result<FeedbackPromotionPlan, Box<Response>> {
    authorize_explicit_feedback_keys(state, caller_cap, explicit_targets)?;
    let prov = kernel_store::TraceProvenance::from_scope_filter(caller_cap.filter()).to_json_value();
    let (capped, truncated) =
        cap_target_keys_for_step(explicit_targets, MAX_PROMOTED_STEP_BYTES - 512);
    if capped.is_empty() {
        return Err(Box::new(err_resp(
            StatusCode::BAD_REQUEST,
            "explicit target key exceeds maximum length (256 bytes)",
        )));
    }
    Ok(FeedbackPromotionPlan {
        question: String::new(),
        session_id: None,
        step: Some(json!({
            "kind": "feedback_target",
            "target_keys": capped,
            "explicit": true,
            "feedback_outcome": outcome,
            "origin_provenance": prov,
        })),
        event_targets: Some(capped),
        targets_truncated: truncated,
    })
}

fn resolve_feedback_promotion_plan(
    state: &AppState,
    caller_cap: &CallerReadCap,
    trace_id: &str,
    outcome: &str,
    explicit_targets: &[String],
) -> Result<FeedbackPromotionPlan, Box<Response>> {
    let caller_filter = caller_cap.filter();
    let resolve = |raw: &str| state.store.resolve_canonical_scope(raw);
    let cp_existing = state
        .store
        .resolve_control_plane_recall_targets(trace_id, outcome)
        .map_err(|e| Box::new(err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())))?;
    if let Some((ref cp_prov, _)) = cp_existing {
        if !cp_prov.is_visible_under(caller_filter, &resolve) {
            return Err(trace_context_unavailable_resp(trace_id));
        }
    }
    let local_opt = state
        .store
        .get_local_recall_trace(trace_id)
        .map_err(|e| Box::new(err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())))?;
    if let Some(ref loc) = local_opt {
        if !loc.provenance.is_visible_under(caller_filter, &resolve) {
            return Err(trace_context_unavailable_resp(trace_id));
        }
    }
    if !explicit_targets.is_empty() {
        return build_explicit_feedback_plan(state, caller_cap, outcome, explicit_targets);
    }

    if let Some((_, cp_targets)) = cp_existing {
        if !cp_targets.is_empty() && matches!(outcome, "helpful" | "stale") {
            authorize_explicit_feedback_keys(state, caller_cap, &cp_targets)?;
            return Ok(FeedbackPromotionPlan {
                question: String::new(),
                session_id: None,
                step: None,
                event_targets: Some(cp_targets),
                targets_truncated: false,
            });
        }
    }

    let Some(loc) = local_opt else {
        if matches!(outcome, "helpful" | "stale") {
            return Err(trace_context_unavailable_resp(trace_id));
        }
        return Ok(FeedbackPromotionPlan {
            question: String::new(),
            session_id: None,
            step: None,
            event_targets: None,
            targets_truncated: false,
        });
    };
    if matches!(outcome, "helpful" | "stale") && !loc.target_keys.is_empty() {
        authorize_explicit_feedback_keys(state, caller_cap, &loc.target_keys)?;
    }
    promote_local_trace_plan(trace_id, outcome, loc)
}

struct FeedbackSuccessCtx<'a> {
    actor: kernel_core::ops::ActorRef,
    trace_id: &'a str,
    outcome: &'a str,
    event_targets: Option<&'a [String]>,
    event_ts: &'a str,
    notes: &'a str,
    targets_truncated: bool,
}

fn feedback_success_response(state: &AppState, ctx: FeedbackSuccessCtx<'_>) -> Response {
    let queued_proposals = if ctx.outcome == "stale" {
        crate::reflection::enqueue_stale_feedback_proposals_for_event(
            state,
            ctx.actor,
            ctx.trace_id,
            ctx.event_targets,
            ctx.event_ts,
            ctx.notes,
        )
    } else {
        0
    };
    let hint = if ctx.outcome == "missed" {
        "Missed recall logged. Consider repairing the graph via `chaosfold memory upsert <key>` (add an alias, tighten description, or add a `--load-next` edge)."
    } else if ctx.outcome == "stale" {
        "Stale feedback recorded and queued for revision. Patch contradicting facts via `chaosfold memory upsert <key>` or review in Inbox / `/chaosfold-dream`."
    } else {
        "Feedback recorded."
    };
    let mut body = json!({
        "ok": true,
        "trace_id": ctx.trace_id,
        "queued_proposals": queued_proposals,
        "next_hint": hint
    });
    if ctx.targets_truncated {
        body["targets_truncated"] = json!(true);
    }
    Json(body).into_response()
}

fn parse_feedback_request(
    req: MemoryFeedbackBody,
) -> Result<(String, String, Vec<String>, String, String), Box<Response>> {
    let trace_id = kernel_core::redact_ops::validate_trace_token(
        "trace_id",
        &req.trace_id,
        kernel_store::telemetry::MAX_TRACE_ID_LEN,
        false,
    )
    .map_err(|e| Box::new(err_resp(StatusCode::BAD_REQUEST, e.to_string())))?;
    let outcome =
        kernel_core::redact_ops::validate_trace_token("outcome", &req.outcome, 32, false)
            .map_err(|e| Box::new(err_resp(StatusCode::BAD_REQUEST, e.to_string())))?;
    let mut explicit_targets: Vec<String> = req
        .keys
        .into_iter()
        .chain(req.key)
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
        .collect();
    explicit_targets.sort();
    explicit_targets.dedup();
    Ok((trace_id, outcome, explicit_targets, req.notes, req.missing_target))
}

pub async fn memory_feedback(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Json(req): Json<MemoryFeedbackBody>,
) -> Response {
    let (trace_id, outcome, explicit_targets, notes, missing_target) =
        match parse_feedback_request(req) {
            Ok(v) => v,
            Err(resp) => return *resp,
        };
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::CollectionRead, None)
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let eff_cap = match cap.effective_authority_cap(&state.store) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    let plan = match resolve_feedback_promotion_plan(
        &state,
        &eff_cap,
        &trace_id,
        &outcome,
        &explicit_targets,
    ) {
        Ok(p) => p,
        Err(resp) => return *resp,
    };
    let eff_session_id = req_ctx
        .session_id()
        .map(ToString::to_string)
        .or(plan.session_id);
    let event_ts = now_utc_rfc3339();
    let op = kernel_store::MonotonicOp::RecallTraceUpsert {
        trace_id: trace_id.clone(),
        session_id: eff_session_id,
        question: plan.question,
        step: plan.step,
        outcome: Some(outcome.clone()),
        notes: Some(notes.clone()),
        missing_target: Some(missing_target),
        timestamp: event_ts.clone(),
    };
    let target_scope = cap.active_scope();
    let actor = req_ctx.actor("api");
    match state
        .store
        .append_monotonic_ops(actor.clone(), Some(target_scope), vec![op])
    {
        Ok(_) => feedback_success_response(
            &state,
            FeedbackSuccessCtx {
                actor,
                trace_id: &trace_id,
                outcome: &outcome,
                event_targets: plan.event_targets.as_deref(),
                event_ts: &event_ts,
                notes: &notes,
                targets_truncated: plan.targets_truncated,
            },
        ),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}
