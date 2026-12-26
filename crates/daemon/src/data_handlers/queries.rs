use super::commit::{finalize_committed_data_puts, PostCommitDataPutEffects};
use super::materialize::{
    materialize_data_artifact_version, read_materialized_artifact_bytes,
    resolve_artifact_publication_identity,
};
use super::runtime::DaemonDatasetRuntime;
use super::uri::{parse_data_uri, ParsedDataUri};
use super::workstream::format_artifact_summary;
use super::{DataManageBody, HandlerResult};
use crate::dataset_errors::dataset_error_to_response;
use crate::handlers::{actor_from_headers, err_resp};
use crate::state::AppState;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::dataset::{
    build_put_batch_unlinked_hint, enrich_conflict_branches, put_dataset, put_dataset_batch,
    resolve_default_diff_pair, resolve_target_dataset, PutBatchRequest, PutDatasetItem,
};
use kernel_core::models::AssetRecord;
use kernel_core::scope::ScopeFilter;
use kernel_data::{diff_parquet_bytes, preview_parquet_bytes};
use kernel_store::dataset::{DatasetView, WritePrecondition};
use serde_json::{json, Value};

pub(super) fn handle_ls(
    state: &AppState,
    req: &DataManageBody,
    bound_slug: Option<&str>,
    scope_filter: &ScopeFilter,
) -> Response {
    let raw_target = req.target.as_deref().map(str::trim).unwrap_or("");
    let prefix = if raw_target.is_empty() || raw_target == "@ws" || raw_target == "@ws/" {
        match bound_slug {
            Some(ws) => format!("data://ws/{}/", ws),
            None => "data://".to_string(),
        }
    } else if kernel_core::models::is_structured_data_uri(raw_target) {
        if raw_target.ends_with('/') {
            raw_target.to_string()
        } else {
            format!("{}/", raw_target)
        }
    } else if let Some(rest) = raw_target.strip_prefix("@shared/") {
        format!("data://shared/{}/", rest.trim_matches('/'))
    } else {
        match parse_data_uri(raw_target, bound_slug) {
            Ok(p) => p.base_uri,
            Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
        }
    };
    let exact = prefix.trim_end_matches('/');
    let effective_filter = if kernel_core::models::is_ws_data_uri(&prefix) {
        &ScopeFilter::All
    } else {
        scope_filter
    };
    let items: Vec<Value> = state
        .store
        .list_assets_by_uri_prefix(exact, &prefix, effective_filter)
        .unwrap_or_default()
        .into_iter()
        .map(|a| format_artifact_summary(&a))
        .collect();
    Json(json!({
        "status": "ok",
        "prefix": prefix,
        "total": items.len(),
        "items": items,
    }))
    .into_response()
}

pub(crate) fn resolve_single_put_precondition(
    headers: &HeaderMap,
    body_rev: Option<&str>,
) -> HandlerResult<WritePrecondition> {
    let raw_if_match = match headers.get(axum::http::header::IF_MATCH) {
        None => None,
        Some(raw) => Some(raw.to_str().map_err(|_| {
            Box::new(err_resp(
                StatusCode::BAD_REQUEST,
                "invalid non-ASCII If-Match header",
            ))
        })?),
    };
    WritePrecondition::from_if_match_and_body(raw_if_match, body_rev)
        .map_err(|e| Box::new(err_resp(StatusCode::BAD_REQUEST, e.to_string())))
}

pub(super) async fn handle_put(
    state: &AppState,
    headers: &HeaderMap,
    req: DataManageBody,
    bound_slug: Option<&str>,
) -> Response {
    let precond = match resolve_single_put_precondition(headers, req.expected_revision.as_deref()) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let item = PutDatasetItem {
        target: req.target,
        path: req.path,
        content: req.content,
        content_base64: req.content_base64,
        sql: req.sql,
        format: req.format,
        pk: req.pk,
        title: req.title,
        description: req.description,
        note: req.note,
        derived_from: req.derived_from,
        workstream: req.workstream,
        encrypt: req.encrypt,
        scope: req.scope.clone(),
        role: req.role,
        expected_revision: precond.to_optional_revision(),
        expected_version: req.expected_version,
        resolve_conflicts: req.resolve_conflicts,
    };
    let _put_guard = state.data_put_lock.lock().await;
    let runtime = DaemonDatasetRuntime::new(state);
    let out = match put_dataset(
        &state.store,
        &runtime,
        actor_from_headers(headers, "api"),
        &item,
        bound_slug,
        req.scope.as_deref(),
    )
    .await
    {
        Ok(o) => o,
        Err(err) => return dataset_error_to_response(err),
    };
    finalize_committed_data_puts(
        state,
        headers,
        PostCommitDataPutEffects {
            candidate_paths: out.candidate_paths,
            unlinked_datasets: out.unlinked_datasets,
            emit_targets: out.emit_targets,
            first_ws_id: out.first_ws_id,
            local_view_status_updates: out.local_view_status_updates,
        },
    );
    Json(out.item).into_response()
}

fn reject_outer_batch_preconditions(
    headers: &HeaderMap,
    req: &DataManageBody,
) -> Option<Response> {
    let has_outer = headers.contains_key(axum::http::header::IF_MATCH)
        || req.expected_revision.is_some()
        || req.expected_version.is_some()
        || !req.resolve_conflicts.is_empty();
    has_outer.then(|| {
        err_resp(
            StatusCode::BAD_REQUEST,
            "`put_batch` does not accept top-level If-Match/expected_revision/expected_version/resolve_conflicts; specify preconditions per item in `items[]`",
        )
    })
}

pub(super) async fn handle_put_batch(
    state: &AppState,
    headers: &HeaderMap,
    req: &DataManageBody,
    bound_slug: Option<&str>,
) -> Response {
    if let Some(resp) = reject_outer_batch_preconditions(headers, req) {
        return resp;
    }
    let app_items: Vec<PutDatasetItem> = req.items.iter().map(|i| i.to_app_item()).collect();
    let _put_guard = state.data_put_lock.lock().await;
    let runtime = DaemonDatasetRuntime::new(state);
    let out = match put_dataset_batch(
        &state.store,
        &runtime,
        actor_from_headers(headers, "api"),
        PutBatchRequest {
            items: &app_items,
            explicit_outer_ws: req.workstream.as_deref(),
            default_bound_slug: bound_slug,
            default_scope: req.scope.as_deref(),
        },
    )
    .await
    {
        Ok(o) => o,
        Err(err) => return dataset_error_to_response(err),
    };
    let unlinked = out.unlinked_datasets.clone();
    finalize_committed_data_puts(
        state,
        headers,
        PostCommitDataPutEffects {
            candidate_paths: out.candidate_paths,
            unlinked_datasets: out.unlinked_datasets,
            emit_targets: out.emit_targets,
            first_ws_id: out.first_ws_id,
            local_view_status_updates: out.local_view_status_updates,
        },
    );
    let mut resp_obj = json!({
        "status": "ok",
        "total": out.items.len(),
        "items": out.items,
        "linked_views": out.linked_views,
    });
    if !unlinked.is_empty() {
        resp_obj
            .as_object_mut()
            .expect("batch response object")
            .insert("next_hint".into(), json!(build_put_batch_unlinked_hint(&unlinked)));
    }
    Json(resp_obj).into_response()
}

pub(super) fn handle_stat(
    state: &AppState,
    req: &DataManageBody,
    bound_slug: Option<&str>,
) -> Response {
    let (_, asset) =
        match resolve_target_dataset(&state.store, req.target.as_deref(), bound_slug, "stat") {
            Ok(pair) => pair,
            Err(err) => return dataset_error_to_response(err),
        };
    let conflicts = enrich_conflict_branches(&state.store, &asset);
    let mut summary = format_artifact_summary(&asset);
    let obj = summary.as_object_mut().expect("summary object");
    obj.insert("conflict_branches".into(), Value::Array(conflicts));
    obj.insert("schema".into(), asset.schema);
    obj.insert("storage_backend".into(), json!(asset.mount_name));
    obj.insert("remote_synced".into(), json!(!asset.remote_prefix.is_empty()));
    Json(summary).into_response()
}

pub(super) async fn handle_head(
    state: &AppState,
    req: &DataManageBody,
    bound_slug: Option<&str>,
) -> Response {
    let (parsed, asset) =
        match resolve_target_dataset(&state.store, req.target.as_deref(), bound_slug, "head") {
            Ok(pair) => pair,
            Err(err) => return dataset_error_to_response(err),
        };
    let want_ver = req.version.as_deref().or(parsed.version.as_deref());
    let limit = req.limit.unwrap_or(20).clamp(1, 200);
    let bytes = match read_materialized_artifact_bytes(state, &asset, want_ver).await {
        Ok(b) => b,
        Err(err) => return dataset_error_to_response(err),
    };
    let eff_ver = want_ver.unwrap_or(&asset.current_version);
    let view = DatasetView::from_asset(&asset);
    let is_json = match view.resolve_tag(want_ver).ok() {
        Some(pub_ref) => pub_ref.as_json().is_some(),
        None => resolve_artifact_publication_identity(&asset, want_ver).2 == "structured_json",
    };
    if is_json {
        let val: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        return Json(json!({
            "status": "ok",
            "uri": asset.uri,
            "kind": "structured_json",
            "version": eff_ver,
            "value": val,
        }))
        .into_response();
    }
    match preview_parquet_bytes(&bytes, limit) {
        Ok(mut prev) => {
            let obj = prev.as_object_mut().expect("preview object");
            obj.insert("status".into(), json!("ok"));
            obj.insert("uri".into(), json!(asset.uri));
            obj.insert("version".into(), json!(eff_ver));
            obj.insert(
                "sql_table".into(),
                asset
                    .provenance
                    .get("sql_table")
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            Json(prev).into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

pub(super) async fn handle_get(
    state: &AppState,
    req: &DataManageBody,
    bound_slug: Option<&str>,
) -> Response {
    let (parsed, asset) =
        match resolve_target_dataset(&state.store, req.target.as_deref(), bound_slug, "get") {
            Ok(pair) => pair,
            Err(err) => return dataset_error_to_response(err),
        };
    let want_ver = req.version.as_deref().or(parsed.version.as_deref());
    let local_path = match materialize_data_artifact_version(state, &asset, want_ver).await {
        Ok(p) => p,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let eff_ver = want_ver.unwrap_or(&asset.current_version);
    let view = DatasetView::from_asset(&asset);
    let eff_kind = match view.resolve_tag(want_ver) {
        Ok(pub_ref) => pub_ref.kind().as_str().to_string(),
        Err(_) => resolve_artifact_publication_identity(&asset, want_ver).2,
    };
    let sql_table = if eff_kind == "structured_json" {
        Value::Null
    } else {
        asset
            .provenance
            .get("sql_table")
            .cloned()
            .unwrap_or(Value::Null)
    };
    Json(json!({
        "status": "ok",
        "uri": asset.uri,
        "kind": eff_kind,
        "version": eff_ver,
        "sql_table": sql_table,
        "local_path": local_path,
    }))
    .into_response()
}

fn resolve_diff_targets(
    state: &AppState,
    req: &DataManageBody,
    bound_slug: Option<&str>,
    parsed_left: ParsedDataUri,
    left_asset: &AssetRecord,
) -> HandlerResult<(AssetRecord, String, String)> {
    if let Some(raw_right) = req.right_target.as_deref().filter(|s| !s.trim().is_empty()) {
        let (pr, ra) =
            resolve_target_dataset(&state.store, Some(raw_right), bound_slug, "diff")
                .map_err(|e| Box::new(dataset_error_to_response(e)))?;
        let lv = parsed_left.version.unwrap_or_else(|| {
            kernel_store::extract_head_publication_id_for_asset(left_asset)
                .unwrap_or_else(|| left_asset.current_version.clone())
        });
        let rv = pr.version.unwrap_or_else(|| {
            kernel_store::extract_head_publication_id_for_asset(&ra)
                .unwrap_or_else(|| ra.current_version.clone())
        });
        return Ok((ra, lv, rv));
    }
    let (lv, rv) = resolve_default_diff_pair(left_asset, parsed_left.version)
        .map_err(|e| Box::new(dataset_error_to_response(e)))?;
    Ok((left_asset.clone(), lv, rv))
}

pub(super) async fn handle_diff(
    state: &AppState,
    req: &DataManageBody,
    bound_slug: Option<&str>,
) -> Response {
    let (parsed_left, left_asset) =
        match resolve_target_dataset(&state.store, req.target.as_deref(), bound_slug, "diff") {
            Ok(pair) => pair,
            Err(err) => return dataset_error_to_response(err),
        };
    let (right_asset, left_ver, right_ver) =
        match resolve_diff_targets(state, req, bound_slug, parsed_left, &left_asset) {
            Ok(t) => t,
            Err(resp) => return *resp,
        };

    let l_bytes = match read_materialized_artifact_bytes(state, &left_asset, Some(&left_ver)).await
    {
        Ok(b) => b,
        Err(err) => return dataset_error_to_response(err),
    };
    let r_bytes =
        match read_materialized_artifact_bytes(state, &right_asset, Some(&right_ver)).await {
            Ok(b) => b,
            Err(err) => return dataset_error_to_response(err),
        };
    match diff_parquet_bytes(&l_bytes, &r_bytes, &req.on) {
        Ok(mut d) => {
            let obj = d.as_object_mut().expect("diff object");
            obj.insert("status".into(), json!("ok"));
            obj.insert(
                "left_uri".into(),
                json!(format!("{}@{}", left_asset.uri, left_ver)),
            );
            obj.insert(
                "right_uri".into(),
                json!(format!("{}@{}", right_asset.uri, right_ver)),
            );
            Json(d).into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    }
}
