use kernel_core::config::{Config, CredentialsFile};
use kernel_core::models::{write_ws_linked_assets_provenance, AssetRecord, Workstream};
use kernel_core::scope::ScopeFilter;
use kernel_store::Store;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub use kernel_app::dataset::format_artifact_summary;

fn is_asset_uri_visible_in_scope(store: &Store, uri: &str, scope_filter: &ScopeFilter) -> bool {
    if matches!(scope_filter, ScopeFilter::All) {
        return true;
    }
    match store.get_asset(uri) {
        Ok(Some(a)) => scope_filter.matches(&a.scope_id),
        Ok(None) => true,
        Err(_) => false,
    }
}

/// Filter foreign-scope asset URIs out of a response-only `Workstream` copy without modifying
/// underlying persisted relationships.
pub fn filter_workstream_linked_asset_uris(
    store: &Store,
    ws: &mut Workstream,
    scope_filter: &ScopeFilter,
) {
    if matches!(scope_filter, ScopeFilter::All) {
        return;
    }
    ws.linked_asset_uris
        .retain(|uri| is_asset_uri_visible_in_scope(store, uri, scope_filter));
    if ws
        .provenance
        .as_object()
        .is_some_and(|obj| obj.contains_key("linked_asset_uris"))
    {
        write_ws_linked_assets_provenance(&mut ws.provenance, &ws.linked_asset_uris);
    }
}

pub fn list_workstream_structured_artifacts(
    store: &Store,
    ws: &Workstream,
    scope_filter: &ScopeFilter,
) -> Vec<Value> {
    let prefix = format!("data://ws/{}/", ws.slug);
    store
        .list_assets(None, None, 500, scope_filter)
        .unwrap_or_default()
        .into_iter()
        .filter(|a| {
            a.uri.starts_with(&prefix)
                || a.provenance
                    .get("workstream_id")
                    .and_then(|v| v.as_str())
                    == Some(ws.id.as_str())
        })
        .map(|a| format_artifact_summary(&a))
        .collect()
}

fn push_asset_relation(
    rels: &mut BTreeMap<String, Vec<&'static str>>,
    uri: &str,
    rel: &'static str,
) {
    let entry = rels.entry(uri.to_string()).or_default();
    if !entry.contains(&rel) {
        entry.push(rel);
    }
}

fn collect_workstream_asset_relations(
    store: &Store,
    ws: &Workstream,
    scope_filter: &ScopeFilter,
    by_uri: &BTreeMap<String, AssetRecord>,
    uri_by_source_url: &BTreeMap<String, String>,
) -> BTreeMap<String, Vec<&'static str>> {
    let mut rels: BTreeMap<String, Vec<&'static str>> = BTreeMap::new();
    let ws_prefix = format!("data://ws/{}/", ws.slug);
    let view_prefix = format!("view://ws/{}/", ws.slug);

    for uri in &ws.linked_asset_uris {
        if by_uri.contains_key(uri) {
            push_asset_relation(&mut rels, uri, "linked");
        }
    }

    for asset in by_uri.values() {
        if asset.uri.starts_with(&ws_prefix)
            || asset.provenance.get("workstream_id").and_then(Value::as_str)
                == Some(ws.id.as_str())
        {
            push_asset_relation(&mut rels, &asset.uri, "workstream_data");
        }
    }

    for v in store.list_views(scope_filter, false).unwrap_or_default() {
        let belongs = v.uri.starts_with(&view_prefix)
            || v.provenance.get("workstream_id").and_then(Value::as_str) == Some(ws.id.as_str());
        if belongs {
            for input_uri in &v.input_assets {
                if by_uri.contains_key(input_uri) {
                    push_asset_relation(&mut rels, input_uri, "view_input");
                }
            }
        }
    }

    let direct_uris: Vec<String> = rels.keys().cloned().collect();
    for uri in &direct_uris {
        let asset = &by_uri[uri];
        for src in &asset.derived_from {
            if by_uri.contains_key(src) {
                push_asset_relation(&mut rels, src, "upstream");
            } else if let Some(mapped_uri) = uri_by_source_url.get(src) {
                push_asset_relation(&mut rels, mapped_uri, "upstream");
            }
        }
    }
    rels
}

fn build_linked_asset_entry(
    store: &Store,
    live_cfg: &Config,
    live_creds: &CredentialsFile,
    asset: &AssetRecord,
    relations: Vec<&'static str>,
    scope_filter: &ScopeFilter,
) -> (u8, String, String, Value) {
    let explicit = relations.contains(&"linked");
    let rank = if explicit {
        0
    } else if relations.contains(&"workstream_data") {
        1
    } else if relations.contains(&"view_input") {
        2
    } else {
        3
    };
    let health =
        crate::asset_store::inspect_unified_asset_health(store, live_cfg, live_creds, asset);
    let sql_table = asset
        .provenance
        .get("sql_table")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let mut visible_asset = asset.clone();
    if !matches!(scope_filter, ScopeFilter::All) {
        visible_asset
            .derived_from
            .retain(|src| is_asset_uri_visible_in_scope(store, src, scope_filter));
    }
    let entry = json!({
        "asset": visible_asset,
        "health": health,
        "relations": relations,
        "explicit": explicit,
        "sql_table": sql_table,
    });
    (rank, asset.updated_at.clone(), asset.title.clone(), entry)
}

/// Aggregate all non-skill Data Assets associated with a Workstream from 4 sources:
/// 1. `linked` — explicit links persisted in `workstream.provenance.linked_asset_uris`
/// 2. `workstream_data` — `@ws/<slug>/*` artifacts or `provenance.workstream_id == ws.id`
/// 3. `view_input` — datasets referenced by `input_assets` of this workstream's active Views
/// 4. `upstream` — catalog assets referenced via `derived_from` on any directly associated asset
pub fn list_workstream_linked_assets(
    store: &Store,
    ws: &Workstream,
    scope_filter: &ScopeFilter,
) -> Vec<Value> {
    let (live_cfg, live_creds) = store.live_config_and_credentials();
    let active_assets: Vec<AssetRecord> = store
        .list_assets_filtered_excluding_kind(None, None, Some("skill"), 500, scope_filter, false)
        .unwrap_or_default();

    let mut by_uri: BTreeMap<String, AssetRecord> = BTreeMap::new();
    let mut uri_by_source_url: BTreeMap<String, String> = BTreeMap::new();
    for asset in active_assets {
        if !asset.source_url.is_empty() {
            uri_by_source_url.insert(asset.source_url.clone(), asset.uri.clone());
        }
        by_uri.insert(asset.uri.clone(), asset);
    }

    let rels =
        collect_workstream_asset_relations(store, ws, scope_filter, &by_uri, &uri_by_source_url);
    let mut items: Vec<(u8, String, String, Value)> = rels
        .into_iter()
        .map(|(uri, relations)| {
            build_linked_asset_entry(
                store,
                &live_cfg,
                &live_creds,
                &by_uri[&uri],
                relations,
                scope_filter,
            )
        })
        .collect();
    items.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    items.into_iter().map(|(_, _, _, v)| v).collect()
}
