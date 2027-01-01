use super::request_ctx::{
    control_plane_err_resp, err_resp, reconcile_query_scope, reconcile_scope_aliases,
    DaemonRequestContext, HandlerResult,
};
use crate::state::{AppState, SpaceState};
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::{CallerReadCap, ScopePreset};
use kernel_app::eval::{
    record_or_update_eval_case_with_cap, EvalUpsertMode, RecordOrUpdateEvalInput,
};
use kernel_core::protocol::WritePrecondition;
use kernel_core::scope::ScopeFilter;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

pub async fn list_evals(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let query = q.get("q").map(String::as_str);
    let status = q.get("status").map(String::as_str);
    let tag = q.get("tag").map(String::as_str);
    let src_targets = state
        .store
        .resolve_memory_ref_targets(q.get("source_memory_id").map(String::as_str));
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(50);
    let offset = q.get("offset").and_then(|s| s.parse().ok()).unwrap_or(0);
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
    let scope_filter = cap.read_filter();
    match state.store.search_eval_cases_filtered(
        &kernel_store::EvalSearchFilter {
            query,
            status,
            tag,
            source_memory_keys: &src_targets,
            limit,
            offset,
        },
        &scope_filter,
    ) {
        Ok((cases, total)) => {
            let case_ids: Vec<String> = cases.iter().map(|c| c.case_id.clone()).collect();
            let latest_runs = match state.store.latest_eval_runs_for_cases(&case_ids) {
                Ok(runs) => runs,
                Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
            };
            let truncated = offset + cases.len() < total;
            Json(json!({
                "eval_cases": cases,
                "total": total,
                "limit": limit.clamp(1, 500),
                "offset": offset,
                "truncated": truncated,
                "latest_runs": latest_runs,
            }))
            .into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn get_eval_case(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Path(case_id): Path<String>,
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
    match state.store.get_eval_case(&case_id) {
        Ok(Some(c)) => {
            if let Err(err) =
                eff_cap.ensure_entity_in_scope(&state.store, "eval case", &c.case_id, &c.scope_id)
            {
                return control_plane_err_resp(err);
            }
            Json(json!({ "eval_case": c })).into_response()
        }
        Ok(None) => err_resp(
            StatusCode::NOT_FOUND,
            format!("eval case not found: {}", case_id),
        ),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Clone, Deserialize)]
pub struct EvalManageBody {
    pub action: String, // list | get | record | update
    pub case_id: Option<String>,
    pub question: Option<String>,
    pub description: Option<String>,
    pub answer: Option<String>,
    #[serde(default)]
    pub required_facts: Option<Vec<String>>,
    #[serde(default)]
    pub forbidden_facts: Option<Vec<String>>,
    #[serde(default)]
    pub source_memory_ids: Vec<String>,
    #[serde(default)]
    pub clear_source_memory_ids: Option<bool>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub clear_tags: Option<bool>,
    pub status: Option<String>,
    pub retire_status: Option<String>,
    #[serde(default)]
    pub retire_claims: Vec<String>,
    pub source_memory_id: Option<String>,
    pub tag: Option<String>,
    pub query: Option<String>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    pub diagnostics: Option<Value>,
    pub scope: Option<String>,
    pub scope_id: Option<String>,
    pub expected_revision: Option<String>,
}

struct EvalListCommand {
    query: Option<String>,
    status: Option<String>,
    tag: Option<String>,
    source_memory_id: Option<String>,
    limit: usize,
    offset: usize,
    scope: Option<String>,
}

struct EvalUpsertCommand {
    mode: EvalUpsertMode,
    case_id: String,
    question: Option<String>,
    description: Option<String>,
    answer: Option<String>,
    required_facts: Option<Vec<String>>,
    forbidden_facts: Option<Vec<String>>,
    source_memory_ids: Vec<String>,
    clear_source_memory_ids: bool,
    tags: Vec<String>,
    clear_tags: bool,
    status: Option<String>,
    retire_status: Option<String>,
    retire_claims: Vec<String>,
    diagnostics: Option<Value>,
    scope: Option<String>,
    precondition: WritePrecondition,
}

enum EvalCommand {
    List(EvalListCommand),
    Get {
        case_id: String,
        scope: Option<String>,
    },
    Upsert(EvalUpsertCommand),
}

impl EvalManageBody {
    fn into_command(self, req_ctx: &DaemonRequestContext) -> HandlerResult<EvalCommand> {
        let scope = reconcile_scope_aliases(self.scope, self.scope_id)?;
        match self.action.as_str() {
            "list" => Ok(EvalCommand::List(EvalListCommand {
                query: self.query,
                status: self.status,
                tag: self.tag,
                source_memory_id: self.source_memory_id,
                limit: self.limit.unwrap_or(50).clamp(1, 500),
                offset: self.offset.unwrap_or(0),
                scope,
            })),
            "get" => {
                let Some(case_id) = self
                    .case_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                else {
                    return Err(Box::new(err_resp(
                        StatusCode::BAD_REQUEST,
                        "case_id is required for get",
                    )));
                };
                Ok(EvalCommand::Get { case_id, scope })
            }
            "record" | "update" => {
                let precondition =
                    req_ctx.resolve_precondition(self.expected_revision.as_deref())?;
                let mode = if self.action == "update" {
                    EvalUpsertMode::Update
                } else {
                    EvalUpsertMode::Record
                };
                Ok(EvalCommand::Upsert(EvalUpsertCommand {
                    mode,
                    case_id: self.case_id.unwrap_or_default(),
                    question: self.question,
                    description: self.description,
                    answer: self.answer,
                    required_facts: self.required_facts,
                    forbidden_facts: self.forbidden_facts,
                    source_memory_ids: self.source_memory_ids,
                    clear_source_memory_ids: self.clear_source_memory_ids.unwrap_or(false),
                    tags: self.tags,
                    clear_tags: self.clear_tags.unwrap_or(false),
                    status: self.status,
                    retire_status: self.retire_status,
                    retire_claims: self.retire_claims,
                    diagnostics: self.diagnostics,
                    scope,
                    precondition,
                }))
            }
            other => Err(Box::new(err_resp(
                StatusCode::BAD_REQUEST,
                format!("unknown eval action: {}", other),
            ))),
        }
    }
}

fn eval_action_list(
    state: &AppState,
    cmd: EvalListCommand,
    scope_filter: &ScopeFilter,
) -> Response {
    let src_targets = state
        .store
        .resolve_memory_ref_targets(cmd.source_memory_id.as_deref());
    match state.store.search_eval_cases_filtered(
        &kernel_store::EvalSearchFilter {
            query: cmd.query.as_deref(),
            status: cmd.status.as_deref(),
            tag: cmd.tag.as_deref(),
            source_memory_keys: &src_targets,
            limit: cmd.limit,
            offset: cmd.offset,
        },
        scope_filter,
    ) {
        Ok((cases, total)) => {
            let case_ids: Vec<String> = cases.iter().map(|c| c.case_id.clone()).collect();
            let latest_runs = match state.store.latest_eval_runs_for_cases(&case_ids) {
                Ok(runs) => runs,
                Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
            };
            let truncated = cmd.offset + cases.len() < total;
            Json(json!({
                "eval_cases": cases,
                "total": total,
                "limit": cmd.limit,
                "offset": cmd.offset,
                "truncated": truncated,
                "latest_runs": latest_runs,
            }))
            .into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn eval_action_record_or_update(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    cmd: EvalUpsertCommand,
    active_scope: &str,
    auth_cap: &CallerReadCap,
) -> Response {
    let input = RecordOrUpdateEvalInput {
        mode: cmd.mode,
        case_id: cmd.case_id,
        question: cmd.question,
        description: cmd.description,
        answer: cmd.answer,
        required_facts: cmd.required_facts,
        forbidden_facts: cmd.forbidden_facts,
        source_memory_ids: cmd.source_memory_ids,
        clear_source_memory_ids: cmd.clear_source_memory_ids,
        tags: cmd.tags,
        clear_tags: cmd.clear_tags,
        status: cmd.status,
        retire_status: cmd.retire_status,
        retire_claims: cmd.retire_claims,
        diagnostics: cmd.diagnostics,
        scope: cmd.scope,
        expected_revision: cmd.precondition.to_optional_revision(),
    };
    let saved = match record_or_update_eval_case_with_cap(
        &state.store,
        req_ctx.actor("api"),
        active_scope,
        auth_cap,
        input,
    ) {
        Ok(v) => v,
        Err(err) => return control_plane_err_resp(err),
    };
    req_ctx.mark_persisted(state);
    state.emit("eval_updated", &saved.case_id, None, None);
    Json(json!({ "ok": true, "eval_case": saved })).into_response()
}

pub async fn eval_manage(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Json(req): Json<EvalManageBody>,
) -> Response {
    let cmd = match req.into_command(&req_ctx) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    match cmd {
        EvalCommand::List(list_cmd) => {
            let cap = match req_ctx
                .resolve_scope_cap(&state, ScopePreset::ScopedAction, list_cmd.scope.as_deref())
                .await
            {
                Ok(c) => c,
                Err(resp) => return *resp,
            };
            let eff_cap = match cap.effective_authority_cap(&state.store) {
                Ok(c) => c,
                Err(err) => return control_plane_err_resp(err),
            };
            eval_action_list(&state, list_cmd, eff_cap.filter())
        }
        EvalCommand::Get { case_id, scope } => {
            let mut q = HashMap::new();
            if let Some(sc) = scope {
                q.insert("scope".into(), sc);
            }
            get_eval_case(SpaceState(state), req_ctx, Path(case_id), Query(q)).await
        }
        EvalCommand::Upsert(upsert_cmd) => {
            let cap = match req_ctx
                .resolve_scope_cap(&state, ScopePreset::ScopedAction, upsert_cmd.scope.as_deref())
                .await
            {
                Ok(c) => c,
                Err(resp) => return *resp,
            };
            if let Err(err) = cap.effective_authority_cap(&state.store) {
                return control_plane_err_resp(err);
            }
            let auth_cap = match cap.ambient_read_cap(&state.store, true) {
                Ok(c) => c,
                Err(err) => return control_plane_err_resp(err),
            };
            eval_action_record_or_update(&state, &req_ctx, upsert_cmd, cap.active_scope(), &auth_cap)
        }
    }
}
