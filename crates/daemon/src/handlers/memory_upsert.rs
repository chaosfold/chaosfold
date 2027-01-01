use super::request_ctx::{control_plane_err_resp, DaemonRequestContext};
use crate::state::SpaceState;
use axum::extract::Path;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::ScopePreset;
pub use kernel_app::knowledge::EdgeInput;
use kernel_app::knowledge::{upsert_memory_with_cap, UpsertMemoryInput};
use serde::Deserialize;
use serde_json::json;

#[derive(Clone, Deserialize)]
pub struct MemoryUpsertBody {
    pub key: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub body: Option<String>,
    pub layer: Option<String>,
    pub status: Option<String>,
    pub is_init: Option<bool>,
    pub freshness_profile: Option<String>,
    pub pattern_key: Option<String>,
    #[serde(default)]
    pub add_edges: Vec<EdgeInput>,
    #[serde(default)]
    pub remove_edges: Vec<EdgeInput>,
    #[serde(default)]
    pub add_parents: Vec<String>,
    #[serde(default)]
    pub add_load_next: Vec<String>,
    #[serde(default)]
    pub add_related: Vec<String>,
    #[serde(default)]
    pub add_aliases: Vec<String>,
    #[serde(default)]
    pub remove_aliases: Vec<String>,
    #[serde(default)]
    pub add_tags: Vec<String>,
    #[serde(default)]
    pub remove_tags: Vec<String>,
    #[serde(default)]
    pub add_related_files: Vec<String>,
    #[serde(default)]
    pub remove_related_files: Vec<String>,
    #[serde(default)]
    pub add_related_symbols: Vec<String>,
    #[serde(default)]
    pub source_learning_ids: Vec<String>,
    #[serde(default)]
    pub promote_learning_ids: Vec<String>,
    #[serde(default)]
    pub promote_append: bool,
    pub scope_id: Option<String>,
    pub expected_revision: Option<String>,
    #[serde(default)]
    pub resolve_conflicts: bool,
}

impl From<MemoryUpsertBody> for UpsertMemoryInput {
    fn from(b: MemoryUpsertBody) -> Self {
        Self {
            key: b.key,
            title: b.title,
            description: b.description,
            body: b.body,
            layer: b.layer,
            status: b.status,
            is_init: b.is_init,
            freshness_profile: b.freshness_profile,
            pattern_key: b.pattern_key,
            add_edges: b.add_edges,
            remove_edges: b.remove_edges,
            add_parents: b.add_parents,
            add_load_next: b.add_load_next,
            add_related: b.add_related,
            add_aliases: b.add_aliases,
            remove_aliases: b.remove_aliases,
            add_tags: b.add_tags,
            remove_tags: b.remove_tags,
            add_related_files: b.add_related_files,
            remove_related_files: b.remove_related_files,
            add_related_symbols: b.add_related_symbols,
            source_learning_ids: b.source_learning_ids,
            promote_learning_ids: b.promote_learning_ids,
            promote_append: b.promote_append,
            scope_id: b.scope_id,
            expected_revision: b.expected_revision,
            resolve_conflicts: b.resolve_conflicts,
        }
    }
}

pub async fn memory_upsert(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Path(path_key): Path<String>,
    Json(req): Json<MemoryUpsertBody>,
) -> Response {
    let facts = req_ctx.request_facts("api");
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::ScopedAction, None)
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let outcome = match upsert_memory_with_cap(&state.store, &facts, &cap, &path_key, req.into()) {
        Ok(out) => out,
        Err(err) => return control_plane_err_resp(err),
    };
    req_ctx.mark_persisted(&state);
    let upsert_sid = req_ctx.session_id();
    let upsert_cwd = req_ctx.cwd();
    let _ = state.store.record_session_graph_self_write(
        upsert_sid,
        upsert_cwd,
        &outcome.key,
    );
    let anchor_keys: &[String] = if outcome.is_active_status {
        std::slice::from_ref(&outcome.key)
    } else {
        &[]
    };
    let _ = state.store.record_session_recalled_conceptual(
        upsert_sid,
        upsert_cwd,
        anchor_keys,
    );
    state.emit("memory_upserted", &outcome.key, None, outcome.revision.clone());
    let gc = outcome.graph_connectivity;
    Json(json!({
        "id": outcome.id,
        "key": outcome.key,
        "revision": outcome.revision,
        "memory": outcome.memory,
        "graph_connectivity": {
            "reachable_from_init": gc.reachable_from_init,
            "warning": gc.warning,
            "suggested_init_roots": gc.suggested_init_roots,
            "rehomed_parents": gc.rehomed_parents,
            "parents": gc.parents,
        },
    }))
    .into_response()
}
