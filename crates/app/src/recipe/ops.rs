//! Sole application-layer `OpPayload::RecipeUpsert` factory and shared View/Recipe target rules.

use crate::common::ControlPlaneError;
use kernel_core::models::{RecipeRecord, Workstream};
use kernel_core::ops::OpPayload;
use kernel_core::view::{normalize_view_category, parse_view_uri, VIEW_TIER_V1};
use kernel_store::Store;
use serde_json::Value;

pub(crate) struct RecipeUpsertFields {
    pub id: String,
    pub uri: String,
    pub title: String,
    pub description: String,
    pub tier: String,
    pub version: i32,
    pub body: String,
    pub input_assets: Vec<String>,
    pub output_asset: String,
    pub assertions: Value,
    pub provenance: Value,
    pub verification_status: String,
    pub timestamp: String,
}

/// Sole semantic authority constructing `OpPayload::RecipeUpsert` across `kernel-app` and `kernel-daemon`.
pub(crate) fn build_recipe_upsert_op(f: RecipeUpsertFields) -> OpPayload {
    OpPayload::RecipeUpsert {
        id: f.id,
        uri: f.uri,
        title: f.title,
        description: f.description,
        tier: f.tier,
        version: f.version,
        body: f.body,
        input_assets: f.input_assets,
        output_asset: f.output_asset,
        assertions: f.assertions,
        provenance: f.provenance,
        verification_status: f.verification_status,
        timestamp: f.timestamp,
    }
}

pub fn is_view_recipe(r: &RecipeRecord) -> bool {
    r.tier == VIEW_TIER_V1 || r.uri.starts_with("view://")
}

/// Reject any non-view recipe mutation targeting a `view://` URI or an existing `view_v1`
/// recipe (whether addressed by URI or canonical `rcp_...` ID).
pub fn ensure_non_view_recipe_target(
    store: &Store,
    raw_id_or_uri: &str,
) -> Result<Option<RecipeRecord>, ControlPlaneError> {
    let trimmed = raw_id_or_uri.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.starts_with("view://") {
        return Err(ControlPlaneError::BadRequest(format!(
            "cannot mutate dynamic view '{}' via non-view recipe path; use view APIs instead",
            trimmed
        )));
    }
    let existing = store
        .get_recipe_by_id_or_uri(trimmed)
        .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
    if let Some(ref rcp) = existing {
        if is_view_recipe(rcp) {
            return Err(ControlPlaneError::BadRequest(format!(
                "cannot mutate dynamic view '{}' ('{}') via non-view recipe path; use view APIs instead",
                rcp.uri, trimmed
            )));
        }
    }
    Ok(existing)
}

fn prettify_category_segment(raw: &str) -> String {
    let mut parts = Vec::new();
    for seg in raw.split(['_', '-', '.']) {
        if seg.is_empty() {
            continue;
        }
        let mut chars = seg.chars();
        let first = chars.next().expect("non-empty segment");
        let mut word = first.to_uppercase().to_string();
        word.push_str(chars.as_str());
        parts.push(word);
    }
    if parts.is_empty() {
        raw.to_string()
    } else {
        parts.join(" ")
    }
}

/// Return `(explicit_category, effective_category)` for a saved View.
/// Explicit `provenance.category` always wins; otherwise derives a deterministic fallback
/// from the View URI namespace (`view://shared/<domain>/<name>` or `view://ws/<slug>/<name>`).
pub fn effective_view_category(r: &RecipeRecord) -> (Option<String>, String) {
    if let Some(explicit) = r
        .provenance
        .get("category")
        .and_then(Value::as_str)
        .and_then(|s| normalize_view_category(s).ok())
    {
        return (Some(explicit.clone()), explicit);
    }
    if let Some(rest) = r.uri.strip_prefix("view://shared/") {
        if let Some((domain_part, _)) = rest.rsplit_once('/') {
            let pretty: Vec<String> = domain_part
                .split('/')
                .filter(|s| !s.is_empty())
                .map(prettify_category_segment)
                .collect();
            return (None, pretty.join("/"));
        }
    } else if let Some(rest) = r.uri.strip_prefix("view://ws/") {
        let slug = rest.split('/').next().unwrap_or(rest);
        return (None, format!("Workstreams/{}", slug));
    }
    (None, "Uncategorized".to_string())
}

pub fn resolve_existing_view(
    store: &Store,
    raw_target: Option<&str>,
    bound_slug: Option<&str>,
) -> Result<RecipeRecord, ControlPlaneError> {
    let Some(raw) = raw_target.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(ControlPlaneError::BadRequest(
            "view target (`@ws/<name>`, `view://...`, or `rcp_...`) is required".into(),
        ));
    };
    if let Some(rec) = store
        .get_recipe_by_id_or_uri(raw)
        .ok()
        .flatten()
        .filter(|r| r.tier == VIEW_TIER_V1)
    {
        return Ok(rec);
    }
    let parsed = parse_view_uri(raw, bound_slug).map_err(ControlPlaneError::BadRequest)?;
    store
        .get_recipe_by_id_or_uri(&parsed.uri)
        .ok()
        .flatten()
        .filter(|r| r.tier == VIEW_TIER_V1)
        .ok_or_else(|| ControlPlaneError::NotFound(format!("view not found: {}", parsed.uri)))
}

pub fn resolve_shared_view_workstream(
    store: &Store,
    explicit_ws: Option<&str>,
    existing: Option<&RecipeRecord>,
    ctx_ws: Option<&Workstream>,
) -> Result<Option<Workstream>, ControlPlaneError> {
    if let Some(raw) = explicit_ws.map(str::trim).filter(|s| !s.is_empty()) {
        if raw.eq_ignore_ascii_case("none") || raw == "-" {
            return Ok(None);
        }
        return match store
            .get_workstream_by_id_or_slug(raw)
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
        {
            Some(w) => Ok(Some(w)),
            None => Err(ControlPlaneError::NotFound(format!(
                "workstream not found: {}",
                raw
            ))),
        };
    }
    if let Some(id) = existing
        .and_then(|e| e.provenance.get("workstream_id"))
        .and_then(Value::as_str)
    {
        if let Some(w) = store
            .get_workstream_by_id_or_slug(id)
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
        {
            return Ok(Some(w));
        }
    }
    Ok(ctx_ws.cloned())
}
