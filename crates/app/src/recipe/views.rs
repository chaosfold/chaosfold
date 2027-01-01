//! Pure control-plane Dynamic View write-commit services (`put`, `classify`, `lifecycle`).
//!
//! Keeps async S3 input resolution and DataFusion SQL rendering in `kernel-daemon` (`0 ViewRuntimePort`),
//! while owning every `OpPayload::RecipeUpsert` construction and strict pre-validation CAS commit.

use super::ops::{
    build_recipe_upsert_op, effective_view_category, resolve_existing_view,
    resolve_shared_view_workstream, RecipeUpsertFields,
};
use crate::common::{commit_with_implicit_cas, guard_opt_mut, ControlPlaneError};
use kernel_core::models::{new_ulid, now_utc_rfc3339, RecipeRecord, Workstream};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_core::view::{normalize_view_category, ViewSpec, VIEW_TIER_V1};
use kernel_store::{RevisionCheck, RevisionTarget, Store};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub struct ViewPutCommitInput {
    pub existing: Option<RecipeRecord>,
    pub resetting_inactive: bool,
    pub expected_revision: Option<String>,
    pub uri: String,
    pub title: String,
    pub description: String,
    pub spec: ViewSpec,
    pub next_ver: i32,
    pub canonical_body: String,
    pub input_uris: Vec<String>,
    pub input_rev_checks: Vec<RevisionCheck>,
    pub linked_ws_id: Option<String>,
    pub linked_ws_slug: Option<String>,
    pub target_scope: String,
}

#[derive(Debug)]
pub struct ViewPutCommitOutcome {
    pub canonical_id: String,
    pub changed: bool,
    pub saved: RecipeRecord,
}

fn build_view_put_op(input: &ViewPutCommitInput) -> (String, OpPayload) {
    let existing = input.existing.as_ref();
    let id = existing
        .map(|e| e.id.clone())
        .unwrap_or_else(|| format!("rcp_{}", new_ulid()));
    let mut prev_versions: Vec<Value> = existing
        .filter(|_| !input.resetting_inactive)
        .and_then(|e| e.provenance.get("versions").and_then(|v| v.as_array()))
        .cloned()
        .unwrap_or_default();
    let now = now_utc_rfc3339();
    prev_versions.push(json!({
        "version": input.next_ver,
        "updated_at": now,
        "body": input.canonical_body,
    }));
    if prev_versions.len() > 5 {
        let drop_n = prev_versions.len() - 5;
        prev_versions.drain(0..drop_n);
    }
    let mut assertions_flat = Vec::new();
    for (qname, qspec) in &input.spec.queries {
        for a in &qspec.assertions {
            assertions_flat.push(json!({ "query": qname, "assertion": a }));
        }
    }
    let prov = json!({
        "mount": input.spec.mount.as_str(),
        "category": input.spec.category,
        "workstream_id": input.linked_ws_id,
        "workstream_slug": input.linked_ws_slug,
        "input_aliases": input.spec.inputs,
        "versions": prev_versions,
    });
    let op = build_recipe_upsert_op(RecipeUpsertFields {
        id: id.clone(),
        uri: input.uri.clone(),
        title: input.title.clone(),
        description: input.description.clone(),
        tier: VIEW_TIER_V1.into(),
        version: input.next_ver,
        body: input.canonical_body.clone(),
        input_assets: input.input_uris.clone(),
        output_asset: String::new(),
        assertions: Value::Array(assertions_flat),
        provenance: prov,
        verification_status: "verified".into(),
        timestamp: now,
    });
    (id, op)
}

pub fn commit_view_put(
    store: &Store,
    actor: ActorRef,
    input: ViewPutCommitInput,
) -> Result<ViewPutCommitOutcome, ControlPlaneError> {
    let snapshot_revision = input
        .existing
        .as_ref()
        .map(|e| e.revision.clone())
        .unwrap_or_default();
    if let Some(exp) = input.expected_revision.as_deref() {
        if exp != snapshot_revision {
            return Err(ControlPlaneError::RevisionConflict {
                expected: exp.to_string(),
                actual: snapshot_revision,
                current: json!(store.get_recipe_by_id_or_uri(&input.uri).ok().flatten()),
            });
        }
    }
    let (candidate_id, op) = build_view_put_op(&input);
    let mut checks = vec![RevisionCheck {
        target: RevisionTarget::Recipe(input.uri.clone()),
        expected_revision: snapshot_revision,
    }];
    for chk in input.input_rev_checks {
        if !checks.iter().any(|existing| existing.target == chk.target) {
            checks.push(chk);
        }
    }
    let outcome = store
        .commit_ops_checked_many_with_outcome(actor, Some(&input.target_scope), vec![op], &checks)
        .map_err(|e| {
            ControlPlaneError::from_revision_or_internal(
                e,
                json!(store.get_recipe_by_id_or_uri(&input.uri).ok().flatten()),
            )
        })?;
    let (canonical_id, changed) = outcome
        .recipes
        .last()
        .map(|r| (r.canonical_id.clone(), r.changed))
        .unwrap_or((candidate_id, false));
    let saved = outcome
        .recipe_records
        .get(&canonical_id)
        .or_else(|| outcome.recipe_records.get(&input.uri))
        .cloned()
        .ok_or_else(|| {
            ControlPlaneError::Internal(format!("saved view missing after commit: {canonical_id}"))
        })?;
    Ok(ViewPutCommitOutcome {
        canonical_id,
        changed,
        saved,
    })
}

pub enum ViewClassifyMode {
    RenameCategory {
        from: String,
        to: String,
    },
    BatchItems(Vec<(String, String)>),
    Plan {
        rename_category: Option<(String, String)>,
        items: Vec<(String, String)>,
    },
    Single {
        target: Option<String>,
        category: Option<String>,
        workstream: Option<String>,
    },
}

#[derive(Debug)]
pub struct ViewClassifyItemOutcome {
    pub id: String,
    pub uri: String,
    pub category: Option<String>,
    pub workstream_id: Option<String>,
    pub workstream_slug: Option<String>,
}

#[derive(Debug)]
pub struct ViewClassifyOutcome {
    pub items: Vec<ViewClassifyItemOutcome>,
}

type PlannedClassify = (RecipeRecord, Option<String>, Option<Option<Workstream>>);

fn plan_rename_category(
    store: &Store,
    from_raw: &str,
    to_raw: &str,
    caller_scope: &ScopeFilter,
) -> Result<Vec<PlannedClassify>, ControlPlaneError> {
    let from = normalize_view_category(from_raw).map_err(ControlPlaneError::BadRequest)?;
    let to = normalize_view_category(to_raw).map_err(ControlPlaneError::BadRequest)?;
    let prefix = format!("{}/", from);
    let mut planned = Vec::new();
    for v in store
        .list_views(caller_scope, false)
        .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
    {
        let (_, eff) = effective_view_category(&v);
        let next_opt = if eff == from {
            Some(to.clone())
        } else {
            eff.strip_prefix(&prefix)
                .map(|rest| format!("{}/{}", to, rest))
        };
        if let Some(next_raw) = next_opt {
            let norm =
                normalize_view_category(&next_raw).map_err(ControlPlaneError::BadRequest)?;
            planned.push((v, Some(norm), None));
        }
    }
    Ok(planned)
}

fn ensure_view_within_scope(
    store: &Store,
    view: &RecipeRecord,
    caller_scope: &ScopeFilter,
) -> Result<(), ControlPlaneError> {
    let canon = store
        .try_resolve_canonical_scope(&view.scope_id)
        .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
    if !caller_scope.matches(&canon) {
        return Err(ControlPlaneError::Forbidden(format!(
            "view '{}' owned by scope '{}' is outside caller scope",
            view.uri, canon
        )));
    }
    Ok(())
}

fn plan_single_classify(
    store: &Store,
    target: Option<&str>,
    category: Option<&str>,
    workstream: Option<&str>,
    bound_slug: Option<&str>,
    caller_scope: &ScopeFilter,
) -> Result<Vec<PlannedClassify>, ControlPlaneError> {
    let raw_target = target.map(str::trim).filter(|s| !s.is_empty());
    let raw_cat = category.map(str::trim).filter(|s| !s.is_empty());
    let raw_ws = workstream.map(str::trim).filter(|s| !s.is_empty());
    if raw_target.is_none() || (raw_cat.is_none() && raw_ws.is_none()) {
        return Err(ControlPlaneError::BadRequest(
            "`classify` requires `target` + (`category` and/or `workstream`), `items`, or `rename_category`"
                .into(),
        ));
    }
    let view = resolve_existing_view(store, raw_target, bound_slug)?;
    ensure_view_within_scope(store, &view, caller_scope)?;
    let cat_opt = match raw_cat {
        Some(c) => Some(normalize_view_category(c).map_err(ControlPlaneError::BadRequest)?),
        None => None,
    };
    let ws_opt = if let Some(ws_str) = raw_ws {
        if view.uri.starts_with("view://shared/") {
            let ws_opt_resolved = resolve_shared_view_workstream(store, Some(ws_str), None, None)?;
            if let Some(ref ws) = ws_opt_resolved {
                let canon_ws = store
                    .try_resolve_canonical_scope(&ws.scope_id)
                    .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
                if !caller_scope.matches(&canon_ws) {
                    return Err(ControlPlaneError::Forbidden(format!(
                        "workstream '{}' owned by scope '{}' is outside caller scope",
                        ws.slug, canon_ws
                    )));
                }
            }
            Some(ws_opt_resolved)
        } else if cat_opt.is_none() {
            return Err(ControlPlaneError::BadRequest(
                "`@ws/*` views are already owned by their URI workstream; pass `--category` to reclassify, or target a `@shared/*` view to attach/detach `--workstream`"
                    .into(),
            ));
        } else {
            None
        }
    } else {
        None
    };
    Ok(vec![(view, cat_opt, ws_opt)])
}

fn plan_batch_items(
    store: &Store,
    items: &[(String, String)],
    bound_slug: Option<&str>,
    caller_scope: &ScopeFilter,
) -> Result<Vec<PlannedClassify>, ControlPlaneError> {
    let mut planned = Vec::with_capacity(items.len());
    for (target, category) in items {
        let norm_cat = normalize_view_category(category).map_err(ControlPlaneError::BadRequest)?;
        let view = resolve_existing_view(store, Some(target), bound_slug)?;
        ensure_view_within_scope(store, &view, caller_scope)?;
        planned.push((view, Some(norm_cat), None));
    }
    Ok(planned)
}

fn dedupe_planned_classify(entries: Vec<PlannedClassify>) -> Vec<PlannedClassify> {
    let mut order: Vec<String> = Vec::with_capacity(entries.len());
    let mut by_id: BTreeMap<String, PlannedClassify> = BTreeMap::new();
    for entry in entries {
        let id = entry.0.id.clone();
        if !by_id.contains_key(&id) {
            order.push(id.clone());
        }
        by_id.insert(id, entry);
    }
    order
        .into_iter()
        .filter_map(|id| by_id.remove(&id))
        .collect()
}

fn plan_classify_items(
    store: &Store,
    mode: &ViewClassifyMode,
    bound_slug: Option<&str>,
    caller_scope: &ScopeFilter,
) -> Result<Vec<PlannedClassify>, ControlPlaneError> {
    match mode {
        ViewClassifyMode::RenameCategory { from, to } => {
            plan_rename_category(store, from, to, caller_scope)
        }
        ViewClassifyMode::BatchItems(items) => Ok(dedupe_planned_classify(plan_batch_items(
            store,
            items,
            bound_slug,
            caller_scope,
        )?)),
        ViewClassifyMode::Plan {
            rename_category,
            items,
        } => {
            let mut combined = Vec::new();
            if let Some((from, to)) = rename_category {
                combined.extend(plan_rename_category(store, from, to, caller_scope)?);
            }
            if !items.is_empty() {
                combined.extend(plan_batch_items(store, items, bound_slug, caller_scope)?);
            }
            Ok(dedupe_planned_classify(combined))
        }
        ViewClassifyMode::Single {
            target,
            category,
            workstream,
        } => plan_single_classify(
            store,
            target.as_deref(),
            category.as_deref(),
            workstream.as_deref(),
            bound_slug,
            caller_scope,
        ),
    }
}

fn canonicalize_legacy_view_inputs_before_relink(
    view: &RecipeRecord,
    prov_map: &serde_json::Map<String, Value>,
    body_obj: &mut serde_json::Map<String, Value>,
) -> Result<Vec<String>, ControlPlaneError> {
    let orig_ws_slug = prov_map
        .get("workstream_slug")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            view.uri
                .strip_prefix("view://ws/")
                .and_then(|rest| rest.split('/').next())
                .filter(|s| !s.is_empty())
        });
    let Some(inputs_obj) = body_obj.get_mut("inputs").and_then(Value::as_object_mut) else {
        return Ok(view.input_assets.clone());
    };
    let mut next_input_assets = Vec::new();
    for (alias, val) in inputs_obj.iter_mut() {
        let Some(raw) = val.as_str() else {
            continue;
        };
        let parsed = crate::common::parse_data_uri(raw, orig_ws_slug).map_err(|e| {
            ControlPlaneError::BadRequest(format!(
                "cannot re-link view '{}': legacy input '{}' ('{}') cannot be unambiguously canonicalized against original workstream {:?}: {}",
                view.uri, alias, raw, orig_ws_slug, e
            ))
        })?;
        let canonical = match parsed.version {
            Some(v) => format!("{}@{}", parsed.base_uri, v),
            None => parsed.base_uri.clone(),
        };
        *val = Value::String(canonical);
        if !next_input_assets.iter().any(|u| u == &parsed.base_uri) {
            next_input_assets.push(parsed.base_uri);
        }
    }
    Ok(next_input_assets)
}

fn build_classify_entry(
    store: &Store,
    item: PlannedClassify,
) -> Result<((String, OpPayload), RevisionCheck, ViewClassifyItemOutcome), ControlPlaneError> {
    let (view, mut new_cat, new_ws) = item;
    guard_opt_mut(store, &mut new_cat)?;
    let rev_check = RevisionCheck {
        target: RevisionTarget::Recipe(view.id.clone()),
        expected_revision: view.revision.clone(),
    };
    let mut prov_map = view.provenance.as_object().cloned().unwrap_or_default();
    let mut body_obj =
        serde_json::from_str::<serde_json::Map<String, Value>>(&view.body).unwrap_or_default();
    if let Some(ref c) = new_cat {
        prov_map.insert("category".into(), json!(c));
        body_obj.insert("category".into(), json!(c));
    }
    let next_input_assets = if new_ws.is_some() {
        // Canonicalize any legacy `@ws/*` / `@shared/*` shorthand in `body.inputs`
        // against the view's ORIGINAL workstream before modifying `workstream_slug`, preventing
        // silent input retargeting on legacy saved views.
        canonicalize_legacy_view_inputs_before_relink(&view, &prov_map, &mut body_obj)?
    } else {
        view.input_assets
    };
    if let Some(ref ws_change) = new_ws {
        match ws_change {
            Some(w) => {
                prov_map.insert("workstream_id".into(), json!(w.id));
                prov_map.insert("workstream_slug".into(), json!(w.slug));
            }
            None => {
                prov_map.insert("workstream_id".into(), Value::Null);
                prov_map.insert("workstream_slug".into(), Value::Null);
            }
        }
    }
    let next_body =
        serde_json::to_string_pretty(&Value::Object(body_obj)).expect("serialize view body");
    let ws_id = prov_map
        .get("workstream_id")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let ws_slug = prov_map
        .get("workstream_slug")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let eff_cat = prov_map
        .get("category")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let op = build_recipe_upsert_op(RecipeUpsertFields {
        id: view.id.clone(),
        uri: view.uri.clone(),
        title: view.title,
        description: view.description,
        tier: VIEW_TIER_V1.into(),
        version: view.version + 1,
        body: next_body,
        input_assets: next_input_assets,
        output_asset: view.output_asset,
        assertions: view.assertions,
        provenance: Value::Object(prov_map),
        verification_status: view.verification_status,
        timestamp: view.updated_at,
    });
    let outcome_item = ViewClassifyItemOutcome {
        id: view.id,
        uri: view.uri,
        category: eff_cat,
        workstream_id: ws_id,
        workstream_slug: ws_slug,
    };
    Ok(((view.scope_id, op), rev_check, outcome_item))
}

pub fn classify_views(
    store: &Store,
    actor: ActorRef,
    mode: &ViewClassifyMode,
    bound_slug: Option<&str>,
    caller_scope: &ScopeFilter,
) -> Result<ViewClassifyOutcome, ControlPlaneError> {
    let resolved_scope = store
        .try_resolve_scope_filter(caller_scope.clone())
        .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
    let items = commit_with_implicit_cas(None, |_| {
        let planned = match plan_classify_items(store, mode, bound_slug, &resolved_scope) {
            Ok(p) => p,
            Err(e) => return Ok(Err(e)),
        };
        let mut scoped_ops = Vec::with_capacity(planned.len());
        let mut rev_checks = Vec::with_capacity(planned.len());
        let mut out_items = Vec::with_capacity(planned.len());
        for item in planned {
            match build_classify_entry(store, item) {
                Ok((scoped_op, chk, out_item)) => {
                    scoped_ops.push(scoped_op);
                    rev_checks.push(chk);
                    out_items.push(out_item);
                }
                Err(e) => return Ok(Err(e)),
            }
        }
        if !scoped_ops.is_empty() {
            store.commit_scoped_ops_checked_many(actor.clone(), scoped_ops, &rev_checks)?;
        }
        Ok(Ok(out_items))
    })
    .map_err(|e| ControlPlaneError::from_commit_error(e, serde_json::Value::Null))??;
    Ok(ViewClassifyOutcome { items })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewLifecycleAction {
    Disable,
    Enable,
    Deprecate,
    ArchiveBroken,
}

impl ViewLifecycleAction {
    pub fn from_action_str(raw: &str) -> Self {
        match raw {
            "disable" => Self::Disable,
            "enable" => Self::Enable,
            "deprecate" => Self::Deprecate,
            _ => Self::ArchiveBroken,
        }
    }

    pub fn target_status(self) -> &'static str {
        match self {
            Self::Disable => "disabled",
            Self::Enable => "verified",
            Self::Deprecate => "deprecated",
            Self::ArchiveBroken => "archived",
        }
    }
}

pub struct ViewLifecycleInput {
    pub action: ViewLifecycleAction,
    pub reason: Option<String>,
    pub replaced_by: Option<String>,
    /// Optional explicit CAS revision bound by the caller (e.g. Workbench's observed broken view
    /// revision on `archive_broken`, `SEAM_01`).
    pub expected_revision: Option<String>,
    /// Input dataset asset revision checks captured when verifying the view prior to
    /// `disable`, `deprecate`, or `enable` (`P1-05`, `P2-04`).
    pub input_rev_checks: Vec<RevisionCheck>,
}

#[derive(Debug)]
pub struct ViewLifecycleOutcome {
    pub id: String,
    pub uri: String,
    pub changed: bool,
    pub verification_status: String,
    pub archived_snapshot_uri: Option<String>,
    pub workstream_id: Option<String>,
}

fn build_lifecycle_ops(
    view: &RecipeRecord,
    action: ViewLifecycleAction,
    reason: Option<&str>,
    replaced_by: Option<&str>,
) -> (Vec<OpPayload>, Option<String>) {
    let target_status = action.target_status();
    let now = now_utc_rfc3339();
    let mut prov: BTreeMap<String, Value> = view
        .provenance
        .as_object()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    if let Some(r) = reason.map(str::trim).filter(|s| !s.is_empty()) {
        prov.insert("lifecycle_reason".into(), json!(r));
    }
    if let Some(rb) = replaced_by.map(str::trim).filter(|s| !s.is_empty()) {
        prov.insert("replaced_by".into(), json!(rb));
    }
    prov.insert("lifecycle_updated_at".into(), json!(now));
    let prov_val = serde_json::to_value(&prov).expect("prov json");

    let mut ops = Vec::new();
    let archive_uri_opt = if matches!(
        action,
        ViewLifecycleAction::Deprecate | ViewLifecycleAction::ArchiveBroken
    ) {
        let snap_ulid = new_ulid();
        let frag = if action == ViewLifecycleAction::Deprecate {
            "deprecated"
        } else {
            "archived"
        };
        let snap_uri = format!("{}#{}-{}", view.uri, frag, snap_ulid);
        ops.push(build_recipe_upsert_op(RecipeUpsertFields {
            id: format!("rcp_{}", snap_ulid),
            uri: snap_uri.clone(),
            title: view.title.clone(),
            description: view.description.clone(),
            tier: VIEW_TIER_V1.into(),
            version: view.version,
            body: view.body.clone(),
            input_assets: view.input_assets.clone(),
            output_asset: view.output_asset.clone(),
            assertions: view.assertions.clone(),
            provenance: prov_val.clone(),
            verification_status: target_status.into(),
            timestamp: now.clone(),
        }));
        Some(snap_uri)
    } else {
        None
    };

    ops.push(build_recipe_upsert_op(RecipeUpsertFields {
        id: view.id.clone(),
        uri: view.uri.clone(),
        title: view.title.clone(),
        description: view.description.clone(),
        tier: VIEW_TIER_V1.into(),
        version: view.version + 1,
        body: view.body.clone(),
        input_assets: view.input_assets.clone(),
        output_asset: view.output_asset.clone(),
        assertions: view.assertions.clone(),
        provenance: prov_val,
        verification_status: target_status.into(),
        timestamp: now,
    }));
    (ops, archive_uri_opt)
}

/// Commit a view lifecycle transition bound STRICTLY to `validated_view.revision`.
///
/// Unlike post-hoc CAS, this refuses to mutate the view if a concurrent update modified the
/// view after `execute_saved_view` validated it (returning `ControlPlaneError::RevisionConflict`).
pub fn commit_view_lifecycle(
    store: &Store,
    actor: ActorRef,
    validated_view: &RecipeRecord,
    mut input: ViewLifecycleInput,
) -> Result<ViewLifecycleOutcome, ControlPlaneError> {
    if let Some(exp) = input.expected_revision.as_deref() {
        if exp != validated_view.revision {
            return Err(ControlPlaneError::RevisionConflict {
                expected: exp.to_string(),
                actual: validated_view.revision.clone(),
                current: json!(validated_view),
            });
        }
    }
    guard_opt_mut(store, &mut input.reason)?;
    guard_opt_mut(store, &mut input.replaced_by)?;
    let (ops, archived_snapshot_uri) = build_lifecycle_ops(
        validated_view,
        input.action,
        input.reason.as_deref(),
        input.replaced_by.as_deref(),
    );
    let mut checks = vec![RevisionCheck {
        target: RevisionTarget::Recipe(validated_view.id.clone()),
        expected_revision: validated_view.revision.clone(),
    }];
    for chk in input.input_rev_checks {
        if !checks.iter().any(|existing| existing.target == chk.target) {
            checks.push(chk);
        }
    }
    let outcome = store
        .commit_ops_checked_many_with_outcome(actor, Some(&validated_view.scope_id), ops, &checks)
        .map_err(|e| {
            ControlPlaneError::from_revision_or_internal(
                e,
                json!(store.get_recipe_by_id_or_uri(&validated_view.id).ok().flatten()),
            )
        })?;
    let head_receipt = outcome
        .recipes
        .iter()
        .rev()
        .find(|r| r.canonical_id == validated_view.id)
        .or_else(|| outcome.recipes.last());
    let canonical_id = head_receipt
        .map(|r| r.canonical_id.clone())
        .unwrap_or_else(|| validated_view.id.clone());
    let changed = head_receipt.map(|r| r.changed).unwrap_or(false);
    let persisted = outcome
        .recipe_records
        .get(&canonical_id)
        .or_else(|| outcome.recipe_records.get(&validated_view.uri));
    let verification_status = persisted
        .map(|r| r.verification_status.clone())
        .unwrap_or_else(|| input.action.target_status().to_string());
    let workstream_id = persisted
        .unwrap_or(validated_view)
        .provenance
        .get("workstream_id")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    Ok(ViewLifecycleOutcome {
        id: canonical_id,
        uri: validated_view.uri.clone(),
        changed,
        verification_status,
        archived_snapshot_uri: if changed { archived_snapshot_uri } else { None },
        workstream_id,
    })
}
