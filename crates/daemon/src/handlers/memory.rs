use super::assets::is_active_asset_target;
use super::request_ctx::{
    actor_from_headers, cwd_from_headers, err_resp, is_cli_client_request, json_or_500,
    resolve_active_scope, resolve_read_scope, session_id_from_headers, HandlerResult,
};
use crate::state::{AppState, SpaceState};
use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::models::{now_utc_rfc3339, EdgeKind, MemoryRecord};
use kernel_core::scope::build_scope_filter;
use kernel_search::{LocateRequest, LocateResponse, NavigateRequest, Retriever, WhiteBoxRetriever};
use serde::Deserialize;
use serde_json::{json, Value};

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
    headers: HeaderMap,
    Json(req): Json<MemoryNavigateBody>,
) -> Response {
    let (_, scope_filter) = resolve_read_scope(&state, &headers, req.scope.as_deref(), false);
    let sid = req.session_id.or_else(|| session_id_from_headers(&headers));
    let cwd = cwd_from_headers(&headers);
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
            cwd.as_deref(),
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
                    .expect("validated date range");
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
    headers: HeaderMap,
    Json(req): Json<MemoryLocateBody>,
) -> Response {
    let (_, scope_filter) = resolve_read_scope(&state, &headers, req.scope.as_deref(), false);
    let (from_ts, to_ts) = match resolve_locate_date_bounds(&req) {
        Ok(pair) => pair,
        Err(resp) => return *resp,
    };
    let sid = req.session_id.or_else(|| session_id_from_headers(&headers));
    let cwd = cwd_from_headers(&headers);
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
        .inspect(|out| record_locate_session_reads(&state, sid.as_deref(), cwd.as_deref(), out));
    json_or_500(res)
}

fn collect_memory_linked_resources(
    state: &AppState,
    mem: &MemoryRecord,
) -> (Vec<String>, Vec<String>, Vec<Value>) {
    let linked_assets: Vec<String> = mem
        .edges
        .iter()
        .filter(|e| {
            e.kind == EdgeKind::GovernsAsset && is_active_asset_target(&state.store, &e.dst_id)
        })
        .map(|e| e.dst_id.clone())
        .collect();
    let linked_skills: Vec<String> = mem
        .edges
        .iter()
        .filter(|e| {
            e.kind == EdgeKind::RoutesSkill && is_active_asset_target(&state.store, &e.dst_id)
        })
        .map(|e| e.dst_id.clone())
        .collect();
    let linked_evals: Vec<Value> = state
        .store
        .list_eval_cases_for_memory(&mem.id, &mem.key)
        .unwrap_or_default()
        .into_iter()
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

fn build_memory_get_response(state: &AppState, headers: &HeaderMap, mem: MemoryRecord) -> Response {
    let sid = session_id_from_headers(headers);
    let cwd = cwd_from_headers(headers);
    if mem.status == "active" && is_cli_client_request(headers) {
        state
            .citations
            .record_cli_get(&state.store, &mem.key, &now_utc_rfc3339());
    }
    if mem.freshness_profile == "conceptual" {
        let _ = state.store.record_session_recalled_conceptual(
            sid.as_deref(),
            cwd.as_deref(),
            std::slice::from_ref(&mem.key),
        );
    }
    let (linked_assets, linked_skills, linked_evals) = collect_memory_linked_resources(state, &mem);
    let revision = mem.revision.clone();
    let g = state.store.graph();
    let node_opt = g.nodes_by_key.get(&mem.key);
    let (activation_score, citation_days, last_touched_at) = node_opt
        .map(|n| (n.activation_score, n.citation_days, n.last_touched_at.clone()))
        .unwrap_or((0.0, 0, mem.last_updated_at.clone()));
    let read_filter = state.store.resolve_scope_filter(build_scope_filter(
        &mem.scope_id,
        state.store.live_config().scope_mode,
        None,
    ));
    let governing_routers = g.governing_routers(&mem.key, &read_filter);
    let mut router_keys: Vec<String> = governing_routers.iter().map(|r| r.key.clone()).collect();
    if mem.is_init || mem.layer == "abstract" {
        router_keys.push(mem.key.clone());
    }
    let _ = state.store.record_session_graph_reads(
        sid.as_deref(),
        cwd.as_deref(),
        std::slice::from_ref(&mem.key),
        &router_keys,
    );
    let parents = node_opt
        .map(|n| n.reverse_load_next.clone())
        .unwrap_or_default();
    let superseded_by = node_opt
        .map(|n| n.superseded_by.clone())
        .unwrap_or_default();
    let reachable_from_init = g.reachable_from_init(&read_filter).contains(&mem.key);
    let suggested_init_roots: Vec<String> = g
        .init_keys_for_scope(&read_filter)
        .into_iter()
        .take(12)
        .collect();
    Json(json!({
        "memory": mem,
        "revision": revision,
        "activation_score": activation_score,
        "citation_days": citation_days,
        "last_touched_at": last_touched_at,
        "parents": parents,
        "governing_routers": governing_routers,
        "superseded_by": superseded_by,
        "linked_assets": linked_assets,
        "linked_skills": linked_skills,
        "linked_evals": linked_evals,
        "reachable_from_init": reachable_from_init,
        "suggested_init_roots": suggested_init_roots,
    }))
    .into_response()
}

pub async fn memory_get(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Path(id_or_key): Path<String>,
) -> Response {
    match state.store.get_memory(&id_or_key) {
        Ok(Some(mem)) => build_memory_get_response(&state, &headers, mem),
        Ok(None) => {
            if let Ok(Some(lrn)) = state.store.get_learning(&id_or_key) {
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

pub async fn memory_feedback(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(req): Json<MemoryFeedbackBody>,
) -> Response {
    let mut explicit_targets: Vec<String> = req
        .keys
        .into_iter()
        .chain(req.key)
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
        .collect();
    explicit_targets.sort();
    explicit_targets.dedup();
    // Emit `feedback_target` with `explicit: true` ONLY when the caller explicitly scoped target
    // keys; otherwise leave `step = None` so `activation_trace_feedbacks` joins commutatively
    // against all `activation_trace_targets` for `trace_id` across replicas & arrival orders.
    let step = (!explicit_targets.is_empty()).then(|| {
        json!({ "kind": "feedback_target", "target_keys": explicit_targets, "explicit": true })
    });
    let op = kernel_store::MonotonicOp::RecallTraceUpsert {
        trace_id: req.trace_id.clone(),
        session_id: session_id_from_headers(&headers),
        question: String::new(),
        step,
        outcome: Some(req.outcome.clone()),
        notes: Some(req.notes),
        missing_target: Some(req.missing_target.clone()),
        timestamp: now_utc_rfc3339(),
    };
    let target_scope = resolve_active_scope(&state, &headers);
    let actor = actor_from_headers(&headers, "api");
    match state
        .store
        .append_monotonic_ops(actor.clone(), Some(&target_scope), vec![op])
    {
        Ok(_) => {
            let queued_proposals = if req.outcome == "stale" {
                crate::reflection::enqueue_stale_feedback_proposals(&state, actor, &req.trace_id)
            } else {
                0
            };
            let hint = if req.outcome == "missed" {
                "Missed recall logged. Consider repairing the graph via `chaosfold memory upsert <key>` (add an alias, tighten description, or add a `--load-next` edge)."
            } else if req.outcome == "stale" {
                "Stale feedback recorded and queued for revision. Patch contradicting facts via `chaosfold memory upsert <key>` or review in Inbox / `/chaosfold-dream`."
            } else {
                "Feedback recorded."
            };
            Json(json!({
                "ok": true,
                "trace_id": req.trace_id,
                "queued_proposals": queued_proposals,
                "next_hint": hint
            }))
            .into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}
