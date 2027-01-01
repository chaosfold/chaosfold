use super::request_ctx::{
    control_plane_err_resp, err_resp, json_or_500, reconcile_query_scope, DaemonRequestContext,
};
use crate::analytical::{
    list_analytical_catalog_scoped, materialize_and_verify_app, run_recipe_assertions_app,
    run_unified_sql_scoped_typed, MaterializeRequest, RunAssertionsRequest, SqlSourceError,
    UnifiedSqlRequest,
};
use crate::dataset_errors::dataset_error_to_prefixed_response;
use crate::state::{AppState, SpaceState};
use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::ScopePreset;
use kernel_app::recipe::{save_sql_recipe, SaveSqlRecipeInput};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

pub async fn query_catalog(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let req_scope = match reconcile_query_scope(&q) {
        Ok(s) => s,
        Err(resp) => return *resp,
    };
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::CollectionRead, req_scope.as_deref())
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    json_or_500(
        list_analytical_catalog_scoped(&state.store, cap.read_filter())
            .map(|catalog| json!({ "catalog": catalog })),
    )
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
    pub scope: Option<String>,
    #[serde(default)]
    pub resolve_conflicts: Vec<String>,
}

async fn query_action_sql(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    req: QueryOrRecipeBody,
) -> Response {
    let Some(sql) = req.sql.as_deref().filter(|s| !s.trim().is_empty()) else {
        return err_resp(StatusCode::BAD_REQUEST, "sql is required");
    };
    let cap = match req_ctx
        .resolve_scope_cap(state, ScopePreset::CollectionRead, req.scope.as_deref())
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let limit = req.limit.unwrap_or(200);
    let unified = UnifiedSqlRequest {
        sql: sql.to_string(),
        limit: Some(limit),
        engine: req.engine,
        assets: req.assets,
        max_cloud_files: req.max_cloud_files,
    };
    match run_unified_sql_scoped_typed(state, &unified, cap.read_filter()).await {
        Ok(res) => Json(res).into_response(),
        Err(SqlSourceError::BadRequest(e)) => {
            err_resp(StatusCode::BAD_REQUEST, format!("sql error: {}", e))
        }
        Err(SqlSourceError::Internal(e)) => err_resp(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("sql internal error: {}", e),
        ),
    }
}

async fn query_action_materialize(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    req: QueryOrRecipeBody,
) -> Response {
    let Some(raw_sql) = req.sql.as_deref().filter(|s| !s.trim().is_empty()) else {
        return err_resp(StatusCode::BAD_REQUEST, "sql is required for materialize");
    };
    let precond = match req_ctx.resolve_precondition(req.expected_revision.as_deref()) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let cap = match req_ctx
        .resolve_scope_cap(state, ScopePreset::CollectionRead, req.scope.as_deref())
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let eff_cap = match cap.monotonic_mutation_read_cap(&state.store, true) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    let target_scope = match cap.write_target(&state.store, req.scope.as_deref()) {
        Ok(s) => s.into_string(),
        Err(err) => return control_plane_err_resp(err),
    };
    if !eff_cap.matches(&target_scope) {
        return err_resp(
            StatusCode::FORBIDDEN,
            format!("cannot materialize dataset into scope '{target_scope}' outside caller scope"),
        );
    }
    let derived = if !req.derived_from.is_empty() {
        req.derived_from
    } else {
        req.input_assets
    };
    let mat_req = MaterializeRequest {
        sql: raw_sql.to_string(),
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
        req_ctx.actor("api"),
        &target_scope,
        &eff_cap,
        &mat_req,
    )
    .await
    {
        Ok(report) => {
            req_ctx.mark_persisted(state);
            Json(report).into_response()
        }
        Err(e) => dataset_error_to_prefixed_response(e, "materialize error"),
    }
}

async fn query_action_run_assertions(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    req: QueryOrRecipeBody,
) -> Response {
    let precond = match req_ctx.resolve_precondition(req.expected_revision.as_deref()) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let cap = match req_ctx
        .resolve_scope_cap(state, ScopePreset::CollectionRead, req.scope.as_deref())
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let eff_cap = match cap.monotonic_mutation_read_cap(&state.store, true) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    let target_scope = match cap.write_target(&state.store, req.scope.as_deref()) {
        Ok(s) => s.into_string(),
        Err(err) => return control_plane_err_resp(err),
    };
    if !eff_cap.matches(&target_scope) {
        return err_resp(
            StatusCode::FORBIDDEN,
            format!("cannot run assertions in scope '{target_scope}' outside caller scope"),
        );
    }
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
        req_ctx.actor("api"),
        &target_scope,
        &eff_cap,
        &assert_req,
    )
    .await
    {
        Ok(report) => Json(report).into_response(),
        Err(e) => dataset_error_to_prefixed_response(e, "assertion error"),
    }
}

async fn resolve_save_recipe_scope(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    req_scope: Option<&str>,
    uri: &str,
) -> std::result::Result<String, Box<Response>> {
    let cap = req_ctx
        .resolve_scope_cap(state, ScopePreset::CollectionRead, req_scope)
        .await?;
    let eff_cap = cap
        .monotonic_mutation_read_cap(&state.store, true)
        .map_err(|err| Box::new(control_plane_err_resp(err)))?;
    let target_scope = cap
        .write_target(&state.store, req_scope)
        .map_err(|err| Box::new(control_plane_err_resp(err)))?
        .into_string();
    if !eff_cap.matches(&target_scope) {
        return Err(Box::new(err_resp(
            StatusCode::FORBIDDEN,
            format!("cannot save recipe in scope '{target_scope}' outside caller scope"),
        )));
    }
    let trimmed_uri = uri.trim();
    if !trimmed_uri.is_empty() {
        match state.store.get_recipe_by_id_or_uri(trimmed_uri) {
            Ok(Some(existing)) => {
                let canon_ex = state.store.resolve_canonical_scope(&existing.scope_id);
                if !eff_cap.matches(&canon_ex) {
                    return Err(Box::new(err_resp(
                        StatusCode::FORBIDDEN,
                        format!(
                            "cannot overwrite recipe '{}' owned by scope '{}' outside caller scope",
                            existing.uri, canon_ex
                        ),
                    )));
                }
            }
            Ok(None) => {}
            Err(e) => return Err(Box::new(err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))),
        }
    }
    Ok(target_scope)
}

async fn query_action_save_recipe(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    req: QueryOrRecipeBody,
) -> Response {
    let precond = match req_ctx.resolve_precondition(req.expected_revision.as_deref()) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let uri = req.uri.unwrap_or_default();
    let target_scope = match resolve_save_recipe_scope(state, req_ctx, req.scope.as_deref(), &uri).await {
        Ok(s) => s,
        Err(resp) => return *resp,
    };
    let actor = req_ctx.actor("api");
    let explicit_rev = precond.to_optional_revision();
    let input = SaveSqlRecipeInput {
        uri,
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
        req_ctx.mark_persisted(state);
        state.emit("recipe_saved", &saved.id, None, Some(saved.revision.clone()));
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
    req_ctx: DaemonRequestContext,
    Json(req): Json<QueryOrRecipeBody>,
) -> Response {
    match req.action.as_str() {
        "list_catalog" => {
            let cap = match req_ctx
                .resolve_scope_cap(&state, ScopePreset::CollectionRead, req.scope.as_deref())
                .await
            {
                Ok(c) => c,
                Err(resp) => return *resp,
            };
            json_or_500(
                list_analytical_catalog_scoped(&state.store, cap.read_filter())
                    .map(|catalog| json!({ "catalog": catalog })),
            )
        }
        "query_sql" => query_action_sql(&state, &req_ctx, req).await,
        "materialize" => query_action_materialize(&state, &req_ctx, req).await,
        "run_assertions" => query_action_run_assertions(&state, &req_ctx, req).await,
        "save_recipe" => query_action_save_recipe(&state, &req_ctx, req).await,
        "list_recipes" => {
            let cap = match req_ctx
                .resolve_scope_cap(&state, ScopePreset::CollectionRead, req.scope.as_deref())
                .await
            {
                Ok(c) => c,
                Err(resp) => return *resp,
            };
            match state.store.list_recipes_scoped(cap.read_filter(), 100) {
                Ok(list) => Json(json!({ "recipes": list })).into_response(),
                Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
            }
        }
        other => err_resp(
            StatusCode::BAD_REQUEST,
            format!("unknown query_or_recipe action: {}", other),
        ),
    }
}
