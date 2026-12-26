//! Pure dataset summary formatting, target lookup, default diff selection, SQL table naming,
//! and batch view hint formatting (`Wave 2D`).

use super::error::DatasetError;
use super::uri::{json_str_vec, parse_data_uri, ParsedDataUri};
use kernel_core::models::{is_ws_data_uri, strip_structured_data_scheme, AssetRecord};
use kernel_data::sanitize_sql_table_name;
use kernel_store::dataset::{DatasetView, Selector};
use kernel_store::Store;
use serde_json::{json, Value};
use std::collections::HashSet;

pub fn unique_table_name(base: &str, used: &mut HashSet<String>) -> String {
    let clean = sanitize_sql_table_name(base);
    if used.insert(clean.clone()) {
        return clean;
    }
    let mut idx = 2usize;
    loop {
        let cand = format!("{}_{}", clean, idx);
        if used.insert(cand.clone()) {
            return cand;
        }
        idx += 1;
    }
}

pub fn data_shorthand_from_uri(uri: &str) -> String {
    let rest = strip_structured_data_scheme(uri).unwrap_or(uri);
    if let Some(ws_rest) = rest.strip_prefix("ws/") {
        let name = ws_rest.rsplit('/').next().unwrap_or(ws_rest);
        format!("@ws/{}", name)
    } else {
        format!("@{}", rest)
    }
}

pub fn format_artifact_summary(a: &AssetRecord) -> Value {
    let name = a.uri.rsplit('/').next().unwrap_or(&a.uri).to_string();
    let ws_slug = a
        .provenance
        .get("workstream_slug")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let shorthand = if !ws_slug.is_empty() && a.uri.starts_with(&format!("data://ws/{}/", ws_slug))
    {
        format!("@ws/{}", name)
    } else {
        a.uri.clone()
    };
    let sql_table = a
        .provenance
        .get("sql_table")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let row_count = a
        .provenance
        .get("row_count")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let columns = json_str_vec(&a.provenance, "columns");
    let pk_columns = json_str_vec(&a.provenance, "pk_columns");
    let view = DatasetView::from_asset(a);
    let versions = view.encoded_publications();
    let head_pub_id = view.head().map(|h| h.publication_id().as_str().to_string());
    let conflict_branches = view.encoded_conflict_branches();
    let has_conflicts = !conflict_branches.is_empty();
    json!({
        "asset_id": a.id,
        "uri": a.uri,
        "shorthand": shorthand,
        "name": name,
        "title": a.title,
        "description": a.description,
        "kind": a.kind,
        "version": a.current_version,
        "revision": a.revision,
        "head_publication_id": head_pub_id,
        "has_conflicts": has_conflicts,
        "conflict_branches": conflict_branches,
        "sql_table": sql_table,
        "row_count": row_count,
        "byte_size": a.byte_size,
        "columns": columns,
        "pk_columns": pk_columns,
        "role": a.provenance.get("role").cloned().unwrap_or(Value::Null),
        "versions": versions,
        "derived_from": a.derived_from,
        "scope_id": a.scope_id,
        "updated_at": a.updated_at,
    })
}

pub fn resolve_target_dataset(
    store: &Store,
    raw_target: Option<&str>,
    bound_slug: Option<&str>,
    action: &str,
) -> Result<(ParsedDataUri, AssetRecord), DatasetError> {
    let Some(t) = raw_target.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(DatasetError::BadRequest(format!(
            "target is required for {}",
            action
        )));
    };
    let parsed = parse_data_uri(t, bound_slug).map_err(DatasetError::bad_request)?;
    let Some(asset) = store.get_asset(&parsed.base_uri).ok().flatten() else {
        return Err(DatasetError::NotFound(format!(
            "structured artifact not found: {}",
            parsed.base_uri
        )));
    };
    Ok((parsed, asset))
}

pub fn resolve_default_diff_pair(
    left_asset: &AssetRecord,
    explicit_left: Option<String>,
) -> Result<(String, String), DatasetError> {
    let view = DatasetView::from_asset(left_asset);
    let head_pub = view.head();
    let head_sel = head_pub
        .map(|h| h.publication_id().as_str().to_string())
        .unwrap_or_else(|| left_asset.current_version.clone());
    if let Some(lv) = explicit_left {
        return Ok((lv, head_sel));
    }
    let conflicts = view.conflict_branches();
    if let Some(first_conflict) = conflicts.first() {
        return Ok((first_conflict.publication_id().as_str().to_string(), head_sel));
    }
    let pubs = view.all_publications();
    if pubs.len() < 2 {
        return Err(DatasetError::BadRequest(format!(
            "artifact '{}' has only {} version(s); pass two targets or evolve v2 first",
            left_asset.uri,
            pubs.len()
        )));
    }
    if let Some(parent_pid) = head_pub.and_then(|h| h.facts().parent()) {
        if view.resolve(&Selector::Publication(parent_pid.clone())).is_ok() {
            return Ok((parent_pid.as_str().to_string(), head_sel));
        }
    }
    let prev_sel = pubs
        .iter()
        .rev()
        .find(|p| p.publication_id().as_str() != head_sel)
        .unwrap_or(&pubs[pubs.len() - 2])
        .publication_id()
        .as_str()
        .to_string();
    Ok((prev_sel, head_sel))
}

pub fn build_put_batch_unlinked_hint(unlinked: &[String]) -> String {
    let shorthands: Vec<String> = unlinked
        .iter()
        .map(|u| data_shorthand_from_uri(u))
        .collect();
    let mount = if is_ws_data_uri(&unlinked[0]) {
        "ws"
    } else {
        "nav"
    };
    let name = unlinked[0].rsplit('/').next().unwrap_or("report");
    let suggested = if mount == "ws" {
        format!("@ws/{}_view", name)
    } else {
        let rest = strip_structured_data_scheme(&unlinked[0])
            .and_then(|s| s.strip_prefix("shared/"))
            .unwrap_or(name);
        format!("@shared/{}_view", rest)
    };
    format!(
        "Batch saved {} dataset(s) with 0 linked views ({}). Keep pure lookup/audit tables in `chaosfold data` (browsable via Workbench DataTableExplorer); if visual charts or a standing cockpit are needed, draft via `chaosfold view scaffold {} --mount {}`, refine its title/SQL/charts, then publish with `chaosfold view put {} --mount {} --file <spec.json>`.",
        unlinked.len(),
        shorthands.join(", "),
        shorthands.join(" "),
        mount,
        suggested,
        mount
    )
}
