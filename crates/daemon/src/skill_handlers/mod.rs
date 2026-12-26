mod actions;
mod save;

use crate::handlers::{err_resp, resolve_read_scope};
use crate::state::{AppState, SpaceState};
use axum::http::{HeaderMap, StatusCode};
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

pub(super) fn linked_memories_for_uri(state: &AppState, uri: &str) -> Vec<Value> {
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
        "list" => actions::handle_list(&state, &req, &active_scope, &scope_filter),
        "save" => save::handle_save(&state, &headers, req),
        "use" => actions::handle_use(&state, &req, &scope_filter),
        "push" => actions::handle_push(&state, &headers, &req, &scope_filter),
        "inspect" => actions::handle_inspect(&state, &req, &scope_filter),
        "disable" | "enable" | "deprecate" => {
            actions::handle_lifecycle(&state, &headers, &req, &scope_filter)
        }
        other => err_resp(
            StatusCode::BAD_REQUEST,
            format!("unknown skill action: {}", other),
        ),
    }
}
