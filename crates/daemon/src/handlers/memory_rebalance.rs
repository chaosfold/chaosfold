use super::request_ctx::{control_plane_err_resp, DaemonRequestContext};
use crate::state::SpaceState;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::ScopePreset;
pub use kernel_app::knowledge::RebalanceGroupInput;
use kernel_app::knowledge::{
    rebalance_memories_with_cap, RebalanceMemoriesInput, RebalanceMemoriesOutcome,
};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize, Default)]
pub struct MemoryRebalanceBody {
    #[serde(default)]
    pub dry_run: bool,
    pub scope: Option<String>,
    #[serde(default)]
    pub groups: Vec<RebalanceGroupInput>,
}

pub async fn memory_rebalance(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Json(req): Json<MemoryRebalanceBody>,
) -> Response {
    let facts = req_ctx.request_facts("rebalance");
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::CollectionRead, req.scope.as_deref())
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let input = RebalanceMemoriesInput {
        dry_run: req.dry_run,
        scope: req.scope,
        groups: req.groups,
    };
    let outcome = match rebalance_memories_with_cap(&state.store, &facts, &cap, input) {
        Ok(out) => out,
        Err(err) => return control_plane_err_resp(err),
    };
    match outcome {
        RebalanceMemoriesOutcome::ApplyPlan {
            active_scope,
            dry_run,
            routers_upserted,
            members_moved,
            supersedes_added,
            ops_count,
        } => {
            if !dry_run {
                req_ctx.mark_persisted(&state);
                state.emit("memory_rebalanced", &active_scope, None, None);
            }
            Json(json!({
                "mode": "apply_plan",
                "dry_run": dry_run,
                "routers_upserted": routers_upserted,
                "members_moved": members_moved,
                "supersedes_added": supersedes_added,
                "ops_count": ops_count,
            }))
            .into_response()
        }
        RebalanceMemoriesOutcome::Flatten {
            active_scope,
            dry_run,
            promoted_routers,
            demoted_inits,
            rehomed_edges,
            ops_count,
        } => {
            if !dry_run {
                req_ctx.mark_persisted(&state);
                state.emit("memory_rebalanced", &active_scope, None, None);
            }
            Json(json!({
                "mode": "flatten",
                "dry_run": dry_run,
                "promoted_routers": promoted_routers,
                "demoted_inits": demoted_inits,
                "rehomed_edges": rehomed_edges,
                "ops_count": ops_count,
            }))
            .into_response()
        }
    }
}
