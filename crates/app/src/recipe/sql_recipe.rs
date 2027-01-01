//! Non-view SQL recipe persistence and composable crystallized-materialization fragments.

use super::ops::{build_recipe_upsert_op, ensure_non_view_recipe_target, RecipeUpsertFields};
use crate::common::{commit_with_implicit_cas, guard_fields_mut, ControlPlaneError};
use kernel_core::models::{new_ulid, now_utc_rfc3339, RecipeRecord};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::view::VIEW_TIER_V1;
use kernel_store::{RevisionCheck, RevisionTarget, Store};
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct SaveSqlRecipeInput {
    pub uri: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub tier: Option<String>,
    pub body: String,
    pub input_assets: Vec<String>,
    pub output_asset: String,
    pub assertions: Value,
}

#[derive(Debug, Clone)]
pub struct SaveSqlRecipeOutcome {
    pub ok: bool,
    pub id: String,
    pub uri: String,
    pub version: i64,
    pub revision: String,
    pub changed: bool,
}

fn validate_sql_recipe_input(
    store: &Store,
    input: &mut SaveSqlRecipeInput,
) -> Result<(String, String, String, String), ControlPlaneError> {
    let raw_uri = input.uri.trim().to_string();
    if raw_uri.is_empty() {
        return Err(ControlPlaneError::BadRequest(
            "uri is required for save_recipe".into(),
        ));
    }
    let tier = input
        .tier
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("sql_view")
        .to_string();
    if tier == VIEW_TIER_V1 {
        return Err(ControlPlaneError::BadRequest(
            "cannot save view_v1 recipe via save_recipe; use view put API instead".into(),
        ));
    }
    ensure_non_view_recipe_target(store, &raw_uri)?;
    let mut title = input.title.clone().unwrap_or_else(|| raw_uri.clone());
    let mut description = input.description.clone().unwrap_or_default();
    guard_fields_mut(store, &mut [&mut input.body, &mut title, &mut description])?;
    Ok((raw_uri, tier, title, description))
}

struct ValidatedSqlRecipeMeta {
    raw_uri: String,
    tier: String,
    title: String,
    description: String,
    has_explicit_desc: bool,
    has_explicit_assertions: bool,
    assertions: Value,
}

fn build_merged_recipe_upsert_op(
    existing: Option<&RecipeRecord>,
    meta: &ValidatedSqlRecipeMeta,
    input: &SaveSqlRecipeInput,
) -> (String, String, i32, OpPayload) {
    let canonical_uri = existing
        .map(|r| r.uri.clone())
        .unwrap_or_else(|| meta.raw_uri.clone());
    let candidate_id = existing
        .map(|r| r.id.clone())
        .unwrap_or_else(|| format!("rcp_{}", new_ulid()));
    let next_version = existing.map(|r| r.version + 1).unwrap_or(1);
    let final_desc = if meta.has_explicit_desc {
        meta.description.clone()
    } else {
        existing.map(|r| r.description.clone()).unwrap_or_default()
    };
    let final_inputs = if input.input_assets.is_empty() {
        existing.map(|r| r.input_assets.clone()).unwrap_or_default()
    } else {
        input.input_assets.clone()
    };
    let final_output = if input.output_asset.is_empty() {
        existing.map(|r| r.output_asset.clone()).unwrap_or_default()
    } else {
        input.output_asset.clone()
    };
    let final_assertions = if meta.has_explicit_assertions {
        meta.assertions.clone()
    } else {
        existing.map(|r| r.assertions.clone()).unwrap_or_else(|| json!([]))
    };
    let final_prov = existing
        .map(|r| r.provenance.clone())
        .unwrap_or_else(|| json!({}));
    let op = build_recipe_upsert_op(RecipeUpsertFields {
        id: candidate_id.clone(),
        uri: canonical_uri.clone(),
        title: meta.title.clone(),
        description: final_desc,
        tier: meta.tier.clone(),
        version: next_version,
        body: input.body.clone(),
        input_assets: final_inputs,
        output_asset: final_output,
        assertions: final_assertions,
        provenance: final_prov,
        verification_status: "draft".into(),
        timestamp: now_utc_rfc3339(),
    });
    (candidate_id, canonical_uri, next_version, op)
}

pub fn save_sql_recipe(
    store: &Store,
    actor: ActorRef,
    target_scope: &str,
    explicit_rev: Option<&str>,
    mut input: SaveSqlRecipeInput,
) -> Result<SaveSqlRecipeOutcome, ControlPlaneError> {
    let has_explicit_desc = input.description.is_some();
    let has_explicit_assertions = !input.assertions.is_null();
    let (raw_uri, tier, title, description) = validate_sql_recipe_input(store, &mut input)?;
    let assertions = if has_explicit_assertions {
        input.assertions.clone()
    } else {
        json!([])
    };
    let meta = ValidatedSqlRecipeMeta {
        raw_uri: raw_uri.clone(),
        tier,
        title,
        description,
        has_explicit_desc,
        has_explicit_assertions,
        assertions,
    };
    let (candidate_id, canonical_uri, next_version, outcome) =
        commit_with_implicit_cas(explicit_rev, |exp_rev| {
            let existing = match ensure_non_view_recipe_target(store, &meta.raw_uri) {
                Ok(ex) => ex,
                Err(e) => return Ok(Err(e)),
            };
            let expected_revision = exp_rev
                .map(ToString::to_string)
                .unwrap_or_else(|| existing.as_ref().map(|r| r.revision.clone()).unwrap_or_default());
            let (candidate_id, canonical_uri, next_version, op) =
                build_merged_recipe_upsert_op(existing.as_ref(), &meta, &input);
            let chk = RevisionCheck {
                target: RevisionTarget::Recipe(canonical_uri.clone()),
                expected_revision,
            };
            // S7_12: Preserve an existing SQL recipe's canonical `scope_id` so saving from a
            // different Workbench scope filter never silently migrates the recipe across scopes.
            let effective_scope = existing
                .as_ref()
                .map(|r| r.scope_id.as_str())
                .unwrap_or(target_scope);
            let outcome = store.commit_ops_checked_with_outcome(
                actor.clone(),
                Some(effective_scope),
                vec![op],
                &chk,
            )?;
            Ok(Ok((candidate_id, canonical_uri, next_version, outcome)))
        })
        .map_err(|e| {
            ControlPlaneError::from_revision_or_internal(
                e,
                json!({ "recipe": store.get_recipe_by_id_or_uri(&raw_uri).ok().flatten() }),
            )
        })??;
    let (canonical_id, version, changed) = match outcome.recipes.last() {
        Some(r) => (r.canonical_id.clone(), r.version, r.changed),
        None => (candidate_id, i64::from(next_version), false),
    };
    let revision = outcome
        .recipe_records
        .get(&canonical_id)
        .or_else(|| outcome.recipe_records.get(&canonical_uri))
        .map(|r| r.revision.clone())
        .unwrap_or_default();
    Ok(SaveSqlRecipeOutcome {
        ok: changed,
        id: canonical_id,
        uri: canonical_uri,
        version,
        revision,
        changed,
    })
}

/// Snapshot an optional linked non-view recipe BEFORE running analytical SQL/assertions
/// so `view://`/`view_v1` targets fail fast and commit-time CAS binds strictly to the
/// exact pre-evaluation `revision` (preventing post-hoc CAS overwrites).
pub fn snapshot_linked_recipe_pre_eval(
    store: &Store,
    recipe_uri: Option<&str>,
) -> Result<Option<RecipeRecord>, ControlPlaneError> {
    let Some(raw) = recipe_uri.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    ensure_non_view_recipe_target(store, raw)
}

/// Pure composable `(scope_id, OpPayload, RevisionCheck)` fragment builder for updating a
/// linked SQL recipe inside a crystallized `materialize_query` atomic commit.
pub fn build_linked_recipe_materialize_fragment(
    pre_eval: RecipeRecord,
    output_uri: &str,
    req_assertions: &Value,
    ver_status: &str,
    assertions_json: Value,
    now: &str,
) -> (String, OpPayload, RevisionCheck) {
    let mut prov = pre_eval.provenance.as_object().cloned().unwrap_or_default();
    prov.insert("last_run_at".into(), json!(now));
    prov.insert("last_run_status".into(), json!(ver_status));
    prov.insert("assertions".into(), assertions_json);
    let chk = RevisionCheck {
        target: RevisionTarget::Recipe(pre_eval.id.clone()),
        expected_revision: pre_eval.revision,
    };
    let op = build_recipe_upsert_op(RecipeUpsertFields {
        id: pre_eval.id,
        uri: pre_eval.uri,
        title: pre_eval.title,
        description: pre_eval.description,
        tier: pre_eval.tier,
        version: pre_eval.version,
        body: pre_eval.body,
        input_assets: pre_eval.input_assets,
        output_asset: output_uri.to_string(),
        assertions: if req_assertions.is_null() {
            pre_eval.assertions
        } else {
            req_assertions.clone()
        },
        provenance: Value::Object(prov),
        verification_status: ver_status.to_string(),
        timestamp: now.to_string(),
    });
    (pre_eval.scope_id, op, chk)
}
