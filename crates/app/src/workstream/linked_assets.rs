//! Pure workstream linked-asset resolution, caution formatting, and pending correction summaries.

use crate::common::{CallerReadCap, ControlPlaneError};
use kernel_core::models::Workstream;
use kernel_core::scope::ScopeFilter;
use kernel_store::Store;
use serde_json::{json, Value};
use std::collections::HashSet;

pub fn pending_correction_summaries(store: &Store, ws: &Workstream) -> Vec<Value> {
    pending_correction_summaries_scoped(store, ws, &ScopeFilter::All)
}

pub fn pending_correction_summaries_scoped(
    store: &Store,
    ws: &Workstream,
    scope_filter: &ScopeFilter,
) -> Vec<Value> {
    store
        .list_workstream_pending_corrections(&ws.id, &ws.slug, 2)
        .unwrap_or_default()
        .into_iter()
        .filter(|l| scope_filter.matches(&store.resolve_canonical_scope(&l.scope_id)))
        .map(|l| {
            json!({
                "id": l.id,
                "learning_type": l.learning_type,
                "summary": l.summary.chars().take(160).collect::<String>(),
                "timestamp": l.timestamp,
            })
        })
        .collect()
}

pub fn collect_workstream_caution_lines(store: &Store, ws: &Workstream) -> Vec<String> {
    let mut items: Vec<String> = ws.cautions.iter().map(|c| format!("  • {}", c)).collect();
    items.extend(
        ws.parent_workstream_id
            .as_deref()
            .and_then(|pid| store.get_workstream_by_id_or_slug(pid).ok().flatten())
            .into_iter()
            .flat_map(|parent| {
                let pslug = parent.slug;
                parent
                    .cautions
                    .into_iter()
                    .map(move |c| format!("  • [inherited:{}] {}", pslug, c))
            }),
    );
    items.extend(
        store
            .list_workstream_pending_corrections(&ws.id, &ws.slug, 2)
            .unwrap_or_default()
            .into_iter()
            .map(|l| {
                format!(
                    "  • [unreviewed] {}",
                    l.summary.trim().chars().take(140).collect::<String>()
                )
            }),
    );
    items
}

fn resolve_linkable_asset_uri(
    store: &Store,
    raw: &str,
    auth_cap: Option<&CallerReadCap>,
) -> Result<String, ControlPlaneError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ControlPlaneError::BadRequest(
            "asset id or uri cannot be empty".into(),
        ));
    }
    let Some(asset) = store
        .get_asset(trimmed)
        .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
    else {
        return Err(ControlPlaneError::BadRequest(format!(
            "asset not found: {}",
            trimmed
        )));
    };
    if let Some(cap) = auth_cap {
        cap.ensure_entity_in_scope(store, "asset", &asset.uri, &asset.scope_id)?;
    }
    if asset.kind == "skill" {
        return Err(ControlPlaneError::BadRequest(format!(
            "cannot link skill '{}' as a data asset",
            asset.uri
        )));
    }
    Ok(asset.uri)
}

pub fn resolve_workstream_linked_assets(
    store: &Store,
    existing: &[String],
    replace_list: Option<Vec<String>>,
    add_list: &[String],
    remove_list: &[String],
) -> Result<Vec<String>, ControlPlaneError> {
    resolve_workstream_linked_assets_scoped(store, existing, replace_list, add_list, remove_list, None)
}

pub fn resolve_workstream_linked_assets_scoped(
    store: &Store,
    existing: &[String],
    replace_list: Option<Vec<String>>,
    add_list: &[String],
    remove_list: &[String],
    auth_cap: Option<&CallerReadCap>,
) -> Result<Vec<String>, ControlPlaneError> {
    let mut uris: Vec<String> = match replace_list {
        Some(raw) => {
            let mut resolved = Vec::new();
            for item in raw {
                let uri = resolve_linkable_asset_uri(store, &item, auth_cap)?;
                if !resolved.contains(&uri) {
                    resolved.push(uri);
                }
            }
            resolved
        }
        None => existing.to_vec(),
    };
    if !remove_list.is_empty() {
        let mut remove_set = HashSet::new();
        for item in remove_list {
            let trimmed = item.trim();
            if !trimmed.is_empty() {
                remove_set.insert(trimmed.to_string());
                if let Some(asset) = store
                    .get_asset(trimmed)
                    .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
                {
                    if let Some(cap) = auth_cap {
                        cap.ensure_entity_in_scope(store, "asset", &asset.uri, &asset.scope_id)?;
                    }
                    remove_set.insert(asset.uri);
                }
            }
        }
        uris.retain(|u| !remove_set.contains(u));
    }
    for item in add_list {
        let uri = resolve_linkable_asset_uri(store, item, auth_cap)?;
        if !uris.contains(&uri) {
            uris.push(uri);
        }
    }
    Ok(uris)
}
