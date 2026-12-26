use super::request_ctx::{
    actor_from_headers, control_plane_err_resp, err_resp, guard_fields_mut, guard_opt_mut,
    guard_vec_mut, json_or_500, resolve_active_scope, HandlerResult,
};
use crate::analytical::{
    list_analytical_catalog, materialize_and_verify_app, run_recipe_assertions_app,
    run_unified_sql, MaterializeRequest, RunAssertionsRequest, UnifiedSqlRequest,
};
use crate::dataset_errors::dataset_error_to_prefixed_response;
use crate::data_handlers::resolve_single_put_precondition;
use crate::state::{AppState, SpaceState};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::recipe::{save_sql_recipe, SaveSqlRecipeInput};
use serde::Deserialize;
use serde_json::{json, Value};

pub async fn query_catalog(SpaceState(state): SpaceState) -> Response {
    json_or_500(list_analytical_catalog(&state.store).map(|catalog| json!({ "catalog": catalog })))
}

#[derive(Deserialize)]
pub struct QueryOrRecipeBody {
    pub action: String, // query_sql | list_catalog | materialize | run_assertions | save_recipe | list_recipes
    pub sql: Option<String>,
    pub limit: Option<usize>,
    pub engine: Option<String>,
    #[serde(default)]
    pub assets: Vec<String>,
    pub max_cloud_files: Option<usize>,
    pub max_rows: Option<usize>,
    pub slug: Option<String>,
    pub virtual_path: Option<String>,
    pub recipe_uri: Option<String>,
    pub target_table: Option<String>,
    pub asset_id: Option<String>,
    #[serde(default)]
    pub derived_from: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub table_name: Option<String>,
    #[serde(default)]
    pub columns: Value,
    #[serde(default)]
    pub rows: Value,
    pub uri: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub tier: Option<String>,
    pub body: Option<String>,
    #[serde(default)]
    pub input_assets: Vec<String>,
    #[serde(default)]
    pub output_asset: String,
    #[serde(default)]
    pub assertions: Value,
    pub expected_revision: Option<String>,
    #[serde(default)]
    pub resolve_conflicts: Vec<String>,
}

async fn query_action_sql(state: &AppState, req: QueryOrRecipeBody) -> Response {
    let Some(sql) = req.sql.as_deref().filter(|s| !s.trim().is_empty()) else {
        return err_resp(StatusCode::BAD_REQUEST, "sql is required");
    };
    let limit = req.limit.unwrap_or(200);
    let unified = UnifiedSqlRequest {
        sql: sql.to_string(),
        limit: Some(limit),
        engine: req.engine,
        assets: req.assets,
        max_cloud_files: req.max_cloud_files,
    };
    match run_unified_sql(state, &unified).await {
        Ok(res) => Json(res).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, format!("sql error: {}", e)),
    }
}

fn guard_materialize_req(
    state: &AppState,
    sql: &mut String,
    req: &mut QueryOrRecipeBody,
) -> HandlerResult<()> {
    guard_fields_mut(state, &mut [sql])?;
    guard_opt_mut(state, &mut req.slug)?;
    guard_opt_mut(state, &mut req.title)?;
    guard_opt_mut(state, &mut req.description)?;
    guard_opt_mut(state, &mut req.virtual_path)?;
    guard_vec_mut(state, &mut req.tags)?;
    Ok(())
}

async fn query_action_materialize(
    state: &AppState,
    headers: &HeaderMap,
    mut req: QueryOrRecipeBody,
) -> Response {
    let Some(raw_sql) = req.sql.as_deref().filter(|s| !s.trim().is_empty()) else {
        return err_resp(StatusCode::BAD_REQUEST, "sql is required for materialize");
    };
    let mut sql = raw_sql.to_string();
    if let Err(r) = guard_materialize_req(state, &mut sql, &mut req) {
        return *r;
    }
    let precond = match resolve_single_put_precondition(headers, req.expected_revision.as_deref()) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let target_scope = resolve_active_scope(state, headers);
    let derived = if !req.derived_from.is_empty() {
        req.derived_from
    } else {
        req.input_assets
    };
    let mat_req = MaterializeRequest {
        sql,
        slug: req.slug,
        title: req.title,
        description: req.description,
        virtual_path: req.virtual_path,
        recipe_uri: req.recipe_uri.or(req.uri),
        derived_from: derived,
        tags: req.tags,
        assets: req.assets,
        assertions: req.assertions,
        max_rows: req.max_rows,
        max_cloud_files: req.max_cloud_files,
        expected_revision: precond.to_optional_revision(),
        resolve_conflicts: req.resolve_conflicts,
    };
    match materialize_and_verify_app(
        state,
        actor_from_headers(headers, "api"),
        &target_scope,
        &mat_req,
    )
    .await
    {
        Ok(report) => Json(report).into_response(),
        Err(e) => dataset_error_to_prefixed_response(e, "materialize error"),
    }
}

async fn query_action_run_assertions(
    state: &AppState,
    headers: &HeaderMap,
    req: QueryOrRecipeBody,
) -> Response {
    let precond = match resolve_single_put_precondition(headers, req.expected_revision.as_deref()) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let target_scope = resolve_active_scope(state, headers);
    let assert_req = RunAssertionsRequest {
        target_table: req.target_table.or(req.table_name),
        sql: req.sql,
        asset_id: req.asset_id,
        recipe_uri: req.recipe_uri.or(req.uri),
        assets: req.assets,
        assertions: req.assertions,
        max_cloud_files: req.max_cloud_files,
        expected_revision: precond.to_optional_revision(),
    };
    match run_recipe_assertions_app(
        state,
        actor_from_headers(headers, "api"),
        &target_scope,
        &assert_req,
    )
    .await
    {
        Ok(report) => Json(report).into_response(),
        Err(e) => dataset_error_to_prefixed_response(e, "assertion error"),
    }
}

fn query_action_save_recipe(
    state: &AppState,
    headers: &HeaderMap,
    req: QueryOrRecipeBody,
) -> Response {
    let precond = match resolve_single_put_precondition(headers, req.expected_revision.as_deref()) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let target_scope = resolve_active_scope(state, headers);
    let actor = actor_from_headers(headers, "api");
    let explicit_rev = precond.to_optional_revision();
    let input = SaveSqlRecipeInput {
        uri: req.uri.unwrap_or_default(),
        title: req.title,
        description: req.description,
        tier: req.tier,
        body: req.body.unwrap_or_default(),
        input_assets: req.input_assets,
        output_asset: req.output_asset,
        assertions: req.assertions,
    };
    let saved = match save_sql_recipe(
        &state.store,
        actor,
        &target_scope,
        explicit_rev.as_deref(),
        input,
    ) {
        Ok(v) => v,
        Err(err) => return control_plane_err_resp(err),
    };
    if saved.changed {
        state.emit("recipe_saved", &saved.id, None, None);
    }
    Json(json!({
        "ok": saved.ok,
        "id": saved.id,
        "uri": saved.uri,
        "version": saved.version,
        "revision": saved.revision,
        "changed": saved.changed,
    }))
    .into_response()
}

pub async fn query_or_recipe(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(req): Json<QueryOrRecipeBody>,
) -> Response {
    match req.action.as_str() {
        "list_catalog" => query_catalog(SpaceState(state)).await,
        "query_sql" => query_action_sql(&state, req).await,
        "materialize" => query_action_materialize(&state, &headers, req).await,
        "run_assertions" => query_action_run_assertions(&state, &headers, req).await,
        "save_recipe" => query_action_save_recipe(&state, &headers, req),
        "list_recipes" => {
            let list = state.store.list_recipes(100).unwrap_or_default();
            Json(json!({ "recipes": list })).into_response()
        }
        other => err_resp(
            StatusCode::BAD_REQUEST,
            format!("unknown query_or_recipe action: {}", other),
        ),
    }
}
