mod actions;
mod commands;
mod save;

use commands::SkillCommand;

use crate::handlers::DaemonRequestContext;
use crate::state::{AppState, SpaceState};
use axum::response::Response;
use axum::Json;
use kernel_core::scope::ScopeFilter;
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
    pub scope: Option<String>,
    pub scope_id: Option<String>,
    pub expected_revision: Option<String>,
}

pub(crate) use crate::skill_push::bump_version_label;

pub(super) fn resolve_bundle_target_dir(raw_path: &str) -> PathBuf {
    let p = Path::new(raw_path);
    if p.is_file() && p.file_name().and_then(|n| n.to_str()) == Some("SKILL.md") {
        p.parent().unwrap_or(p).to_path_buf()
    } else {
        p.to_path_buf()
    }
}

pub(super) fn paths_same_location(a: &Path, b: &Path) -> bool {
    a == b
        || match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            (Ok(ca), Ok(cb)) => ca == cb,
            _ => false,
        }
}

pub(super) fn canonical_skill_cli_target(
    state: &AppState,
    asset_id: &str,
    uri: &str,
    slug: &str,
) -> String {
    if uri == format!("skill://workspace/{}", slug)
        && matches!(
            state.store.resolve_skill_asset(slug, &ScopeFilter::All),
            Ok(Some(ref r)) if r.id == asset_id
        )
    {
        slug.to_string()
    } else {
        uri.to_string()
    }
}

pub(super) fn linked_memories_for_uri(
    state: &AppState,
    uri: &str,
    scope_filter: &ScopeFilter,
) -> Vec<Value> {
    let graph = state.store.graph();
    graph
        .by_asset_uri
        .get(&uri.to_lowercase())
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|k| graph.nodes_by_key.get(k))
        .filter(|m| scope_filter.matches(&state.store.resolve_canonical_scope(&m.scope_id)))
        .map(|m| json!({ "key": m.key, "title": m.title, "description": m.description }))
        .collect()
}

pub async fn skill_manage(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Json(req): Json<SkillManageBody>,
) -> Response {
    let (scope, cmd) = match req.into_command(&req_ctx) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let cap = match req_ctx
        .resolve_scope_cap(&state, kernel_app::common::ScopePreset::ScopedAction, scope.as_deref())
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let eff_cap = match cap.effective_authority_cap(&state.store) {
        Ok(c) => c,
        Err(err) => return crate::handlers::control_plane_err_resp(err),
    };
    let active_scope = cap.active_scope();

    match cmd {
        SkillCommand::List(c) => actions::handle_list(&state, &c, active_scope, eff_cap.filter()),
        SkillCommand::Save(c) => save::handle_save(&state, &req_ctx, &cap, c),
        SkillCommand::Use(c) => actions::handle_use(&state, &c, &eff_cap),
        SkillCommand::Push(c) => {
            let mut_cap = match req_ctx
                .resolve_scope_cap(
                    &state,
                    kernel_app::common::ScopePreset::CollectionRead,
                    scope.as_deref(),
                )
                .await
            {
                Ok(c) => c,
                Err(resp) => return *resp,
            };
            let mut_eff = match mut_cap.monotonic_mutation_read_cap(&state.store, true) {
                Ok(c) => c,
                Err(err) => return crate::handlers::control_plane_err_resp(err),
            };
            actions::handle_push(&state, &req_ctx, &c, &mut_eff)
        }
        SkillCommand::Inspect(c) => actions::handle_inspect(&state, &c, &eff_cap),
        SkillCommand::Lifecycle(c) => {
            let mut_cap = match req_ctx
                .resolve_scope_cap(
                    &state,
                    kernel_app::common::ScopePreset::CollectionRead,
                    scope.as_deref(),
                )
                .await
            {
                Ok(c) => c,
                Err(resp) => return *resp,
            };
            let eff_cap = match mut_cap.monotonic_mutation_read_cap(&state.store, true) {
                Ok(c) => c,
                Err(err) => return crate::handlers::control_plane_err_resp(err),
            };
            actions::handle_lifecycle(&state, &req_ctx, &c, &eff_cap)
        }
    }
}
