use super::taxonomy::{is_inactive_status, view_workstream_slug};
use crate::data_handlers::parse_data_uri;
use crate::state::AppState;
use kernel_app::dataset::{DatasetError, LocalViewRunStatusUpdate};
use kernel_core::branding::APP_NAME;
use kernel_core::scope::ScopeFilter;
use kernel_core::view::{validate_view_spec_str, ViewMount};
use kernel_store::{compute_active_views_set_token, RevisionCheck, RevisionTarget, Store};
use serde_json::Value;
use std::collections::BTreeSet;

pub(super) fn view_shorthand_from_uri(uri: &str) -> String {
    if let Some(rest) = uri.strip_prefix("view://ws/") {
        let name = rest.rsplit('/').next().unwrap_or(rest);
        format!("@ws/{}", name)
    } else {
        format!("@{}", uri.trim_start_matches("view://"))
    }
}

pub use kernel_app::dataset::data_shorthand_from_uri;

pub(super) fn suggested_view_target_for_data(uri: &str, mount: ViewMount) -> String {
    let name = uri.rsplit('/').next().unwrap_or("report");
    if mount == ViewMount::Ws {
        format!("@ws/{}_view", name)
    } else if let Some(rest) = kernel_core::models::strip_structured_data_scheme(uri)
        .and_then(|s| s.strip_prefix("shared/"))
    {
        format!("@shared/{}_view", rest)
    } else {
        format!("@shared/general/{}_view", name)
    }
}

pub fn apply_post_commit_view_status_updates(
    state: &AppState,
    ws_id: Option<String>,
    local_status_updates: Vec<LocalViewRunStatusUpdate>,
) {
    for upd in local_status_updates {
        if let Ok(true) = state.store.update_recipe_run_status_local(
            &upd.view_id,
            &upd.expected_revision,
            &upd.generated_at,
            &upd.status_token,
        ) {
            state.emit("view_checked", &upd.view_id, ws_id.clone(), None);
        }
    }
}

pub fn build_data_put_view_hint(
    dataset_base_uri: &str,
    kind: &str,
    role: Option<&str>,
    version_count: usize,
    row_count: usize,
    col_count: usize,
    linked_views: &[Value],
) -> Option<String> {
    if kind != "structured_dataset" {
        return None;
    }
    if linked_views.is_empty() {
        if role == Some("intermediate") {
            return None;
        }
        let shorthand = data_shorthand_from_uri(dataset_base_uri);
        let default_mount = if kernel_core::models::is_ws_data_uri(dataset_base_uri) {
            ViewMount::Ws
        } else {
            ViewMount::Nav
        };
        let suggested = suggested_view_target_for_data(dataset_base_uri, default_mount);
        let m = default_mount.as_str();
        Some(format!(
            "linked_views is empty (0 linked views for '{}' v{}, {} rows, {} cols). Keep raw/lookup/audit tables in `chaosfold data` (browsable via Workbench DataTableExplorer; pass `--role intermediate` for scratch tables). If this needs visual charts, trends, comparisons, or a standing cockpit, generate a draft via `chaosfold view scaffold {} --mount {}`, refine its title/SQL/charts, then publish with `chaosfold view put {} --mount {} --file <spec.json>`.",
            dataset_base_uri, version_count, row_count, col_count, shorthand, m, suggested, m
        ))
    } else {
        let mut shorthands = Vec::with_capacity(linked_views.len());
        for lv in linked_views {
            let u = lv["uri"].as_str().unwrap_or_default();
            shorthands.push(view_shorthand_from_uri(u));
        }
        Some(format!(
            "Referenced by view(s) [{}]; pre-commit assertions verified (run `chaosfold view check <view>` anytime to re-verify).",
            shorthands.join(", ")
        ))
    }
}

/// Fail-closed check for active head-dependent Dynamic Views referencing `dataset_uri`, paired
/// with an `ActiveViewsSet` CAS token (`S4_02`). Matches `gate.rs` semantics: excludes views
/// pinned strictly to immutable version/publication selectors (`@v1`/`@pub_*`), and treats
/// unparseable specs mentioning `dataset_uri` conservatively as dependent.
pub fn check_active_head_views_for_dataset(
    store: &Store,
    dataset_uri: &str,
) -> Result<(bool, RevisionCheck), DatasetError> {
    let active_views = store
        .list_views(&ScopeFilter::All, false)
        .map_err(|e| DatasetError::Internal(format!("failed to enumerate active views: {e}")))?;
    let pairs: Vec<(&str, &str)> = active_views
        .iter()
        .map(|v| (v.id.as_str(), v.revision.as_str()))
        .collect();
    let rev_check = RevisionCheck {
        target: RevisionTarget::ActiveViewsSet,
        expected_revision: compute_active_views_set_token(&pairs),
    };
    let has_head_dep = active_views.iter().any(|v| {
        if is_inactive_status(&v.verification_status) {
            return false;
        }
        let view_ws_slug = view_workstream_slug(v);
        let default_mount = if v.uri.starts_with("view://ws/") {
            ViewMount::Ws
        } else {
            ViewMount::Nav
        };
        match validate_view_spec_str(&v.body, default_mount) {
            Ok((spec, _)) => spec.inputs.values().any(|raw| {
                parse_data_uri(raw, view_ws_slug)
                    .ok()
                    .is_some_and(|p| p.version.is_none() && p.base_uri == dataset_uri)
            }),
            Err(_) => {
                v.input_assets.iter().any(|u| {
                    parse_data_uri(u, view_ws_slug)
                        .ok()
                        .is_some_and(|p| p.version.is_none() && p.base_uri == dataset_uri)
                }) || v.body.contains(dataset_uri)
            }
        }
    });
    Ok((has_head_dep, rev_check))
}

/// Filter tracked session dataset URIs down to active `structured_dataset` assets explicitly
/// tagged `--role deliverable` or `--role state` that currently have 0 active linked Dynamic Views.
pub fn filter_unlinked_dataset_uris(store: &Store, uris: Vec<String>) -> Vec<String> {
    if uris.is_empty() {
        return Vec::new();
    }
    let active_views = store
        .list_views(&ScopeFilter::All, false)
        .unwrap_or_default();
    let linked: BTreeSet<String> = active_views
        .into_iter()
        .flat_map(|v| v.input_assets.into_iter())
        .collect();
    let mut out = Vec::new();
    for u in uris {
        if linked.contains(&u) {
            continue;
        }
        let Some(asset) = store.get_asset(&u).ok().flatten() else {
            continue;
        };
        if asset.kind != "structured_dataset" || is_inactive_status(&asset.verification_status) {
            continue;
        }
        let role = asset
            .provenance
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if role != "deliverable" && role != "state" {
            continue;
        }
        out.push(u);
    }
    out
}

pub fn format_unlinked_dataset_view_nudge(session_id: &str, uris: &[String]) -> String {
    let shorthands: Vec<String> = uris.iter().map(|u| data_shorthand_from_uri(u)).collect();
    let first_mount = if kernel_core::models::is_ws_data_uri(&uris[0]) {
        ViewMount::Ws
    } else {
        ViewMount::Nav
    };
    let suggested = suggested_view_target_for_data(&uris[0], first_mount);
    let m = first_mount.as_str();
    format!(
        "[{}] This session saved deliverable/state dataset(s) with 0 linked Dynamic Views: {} (session: `{}`). Keep pure lookup/audit tables in `chaosfold data` (browsable in Workbench DataTableExplorer); if visual charts or a standing cockpit are needed, draft via `chaosfold view scaffold {} --mount {}`, refine its title/SQL/charts (never publish a 0-chart raw table shell), then publish with `chaosfold view put {} --mount {} --file <spec.json>`. If raw `chaosfold data` suffices, tag future writes `--role intermediate` (or omit `--role`) or run `chaosfold session ack --session-id {}`.",
        APP_NAME,
        shorthands.join(", "),
        session_id,
        shorthands.join(" "),
        m,
        suggested,
        m,
        session_id
    )
}
