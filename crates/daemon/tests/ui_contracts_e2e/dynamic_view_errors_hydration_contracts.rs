use axum::http::{Method, StatusCode};
use kernel_store::Store;
use serde_json::json;
use std::sync::Arc;
use crate::support::call_json;

pub(crate) async fn run_dynamic_view_errors_hydration(
    uds_app: &axum::Router,
    store: &Arc<Store>,
) {
    // 8. Exhaustive error/edge contracts: `include_inactive`, `locate` zero-match, draft/saved `check` errors,
    //    `put` input/compile/assertion errors, unhydrated remote sibling (`pending_hydration`), disabled sibling (`LINKED_VIEW_BROKEN`),
    //    and forward-compatible skip on unknown `schema_v` recipe rows!
    let (st, ls_inact) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "ls", "include_inactive": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ls_inact["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|it| it["uri"].as_str().unwrap().contains("#archived-")));

    let (st, loc_nomatch) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "zzz_unmatched_view_token_999", "scopes": ["views"], "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(loc_nomatch["related_evidence"].as_array().unwrap().is_empty());

    // Error paths on `run_view_query`, `check`, `put`, and `disable`
    let (st, _) = call_json(&uds_app, Method::GET, "/api/v1/views/run", None, &[]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &uds_app,
        Method::GET,
        "/api/v1/views/run?target=view%3A%2F%2Fshared%2Fops%2Fnope",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "get", "target": "bad_uri_no_ws" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "check", "path": "/nonexistent/draft_view.json" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "check", "target": "bad_uri_no_ws" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "check", "target": "@ws/board", "workstream": "service-reliability" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT); // deprecated -> inactive!
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "check",
            "target": "@shared/ops/slo_monitor",
            "scope": "personal",
            "content": serde_json::to_string(&json!({
                "schema_v": 1,
                "inputs": { "v": "data://shared/ops/service_bounds" },
                "queries": { "main": { "sql": "SELECT missing_col FROM v" } },
                "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
            })).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // `put` with missing input dataset (L1078), SQL compile error (L1105), and warn+error assertion failure (L1127)
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/bad_in",
            "content": serde_json::to_string(&json!({
                "schema_v": 1,
                "inputs": { "v": "data://shared/ops/nonexistent_ds" },
                "queries": { "main": { "sql": "SELECT 1 FROM v" } },
                "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
            })).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/bad_sql",
            "content": serde_json::to_string(&json!({
                "schema_v": 1,
                "inputs": { "v": "data://shared/ops/service_bounds" },
                "queries": { "main": { "sql": "SELECT missing_col FROM v" } },
                "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
            })).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/bad_assert",
            "content": serde_json::to_string(&json!({
                "schema_v": 1,
                "inputs": { "v": "data://shared/ops/service_bounds" },
                "queries": {
                    "main": {
                        "sql": "SELECT service FROM v",
                        "assertions": [
                            { "id": "ok_warn", "severity": "warn", "rule": { "type": "min_rows", "value": 999 } },
                            { "id": "fail_err", "severity": "error", "rule": { "type": "min_rows", "value": 999 } }
                        ]
                    }
                },
                "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
            })).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "disable", "target": "view://shared/ops/nope" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Seed unhydrated remote sibling assets (`structured_dataset` + `structured_json`, with blake3 / local_blob / etag fallbacks)
    // and verify `pending_hydration` on `chaosfold data put` + forward-compatible skip on tampered/future `view_v1` rows!
    use kernel_core::models::{AssetDescriptor, now_utc_rfc3339};
    use kernel_core::ops::{ActorRef, OpPayload};
    let ts_now = now_utc_rfc3339();
    store
        .commit_ops(
            ActorRef { kind: "test".into(), client: "sync".into(), session_id: None },
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_rem_1".into(),
                    uri: "data://shared/ops/remote_telemetry".into(),
                    title: "Remote Telemetry".into(),
                    description: String::new(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: "s3://b/telemetry.parquet".into(),
                    mount_name: "s3".into(),
                    remote_prefix: "artifacts/telemetry.parquet".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 100,
                    object_count: 1,
                    etag: "etag_fallback_1234".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "head_publication_id": "pub_rem_v3",
                        "versions": [
                            {
                                "publication_id": "pub_rem_v1",
                                "version": "v1",
                                "kind": "structured_dataset",
                                "blake3": "b3_remote_telemetry_hash_1234567890",
                                "hlc_sort": "0001700000001000-00000000-ra"
                            },
                            {
                                "publication_id": "pub_rem_v2",
                                "parent_publication_id": "pub_rem_v1",
                                "version": "v2",
                                "kind": "structured_dataset",
                                "blake3": "",
                                "local_blob_sha256": "missing_local_sha",
                                "hlc_sort": "0001700000002000-00000000-ra"
                            },
                            {
                                "publication_id": "pub_rem_v3",
                                "parent_publication_id": "pub_rem_v2",
                                "version": "v3",
                                "kind": "structured_dataset",
                                "blake3": "",
                                "hlc_sort": "0001700000003000-00000000-ra"
                            }
                        ]
                    }),
                    verification_status: "verified".into(),
                    timestamp: ts_now.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_rem_json".into(),
                    uri: "data://shared/ops/remote_doc".into(),
                    title: "Remote Doc".into(),
                    description: String::new(),
                    kind: "structured_json".into(),
                    storage_mode: "managed".into(),
                    source_url: "s3://b/doc.json".into(),
                    mount_name: "s3".into(),
                    remote_prefix: "artifacts/doc.json".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/json".into(),
                    byte_size: 50,
                    object_count: 1,
                    etag: "etag_json_123456".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({"versions": []}),
                    verification_status: "verified".into(),
                    timestamp: ts_now.clone(),
                },
                // View binding unhydrated `remote_telemetry@v1`, `remote_telemetry@v2`, `remote_telemetry` (v3), `remote_doc`, missing dataset, and invalid URI
                OpPayload::RecipeUpsert {
                    id: "rcp_unhydrated_sib".into(),
                    uri: "view://shared/ops/telemetry_cross".into(),
                    title: "Telemetry Cross".into(),
                    description: String::new(),
                    tier: "view_v1".into(),
                    version: 1,
                    body: serde_json::to_string(&json!({
                        "schema_v": 1,
                        "inputs": {
                            "q": "data://shared/ops/ephemeral_telemetry",
                            "fx1": "data://shared/ops/remote_telemetry@v1",
                            "fx2": "data://shared/ops/remote_telemetry@v2",
                            "fx3": "data://shared/ops/remote_telemetry",
                            "doc": "data://shared/ops/remote_doc",
                            "miss": "data://shared/ops/not_synced_yet",
                            "bad": "not_a_valid_data_uri"
                        },
                        "queries": { "main": { "sql": "SELECT service FROM q" } },
                        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
                    }))
                    .unwrap(),
                    input_assets: vec!["data://shared/ops/ephemeral_telemetry".into()],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: ts_now.clone(),
                },
                // Forward-compatible future `schema_v: 99` row in `view_v1`
                OpPayload::RecipeUpsert {
                    id: "rcp_future_v99".into(),
                    uri: "view://shared/ops/future_v99".into(),
                    title: "Future Spec".into(),
                    description: String::new(),
                    tier: "view_v1".into(),
                    version: 1,
                    body: "{\"schema_v\": 99}".into(),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: ts_now,
                },
            ],
        )
        .unwrap();

    // Executing future_v99 returns 422 validation error cleanly
    let (st, _) = call_json(
        &uds_app,
        Method::GET,
        "/api/v1/views/run?target=view%3A%2F%2Fshared%2Fops%2Ffuture_v99",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // Updating `ephemeral_telemetry` skips `future_v99` and marks `telemetry_cross` as `pending_hydration`!
    let fresh_final = chrono::Utc::now().to_rfc3339();
    let (st, pending_res) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/ephemeral_telemetry",
            "format": "csv",
            "content": format!("service,metric_ts\nSVC-A,{}\n", fresh_final)
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(pending_res["linked_views"]
        .as_array()
        .unwrap()
        .iter()
        .any(|lv| lv["uri"] == "view://shared/ops/telemetry_cross" && lv["status"] == "pending_hydration"));

    // Also test sibling dataset disabled while local (`422 LINKED_VIEW_BROKEN` from `resolve_view_inputs`) + asset without blake3 in provenance (`etag` fallback)
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "disable",
            "target": "data://shared/ops/live_metrics",
            "uri": "data://shared/ops/live_metrics",
            "id": "data://shared/ops/live_metrics",
            "reason": "maintenance"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    // Running `val_monitor` while its `telemetry` input is disabled returns 422 (`INACTIVE_INPUT_DATASET`)
    let (st, run_disabled_in) = call_json(
        &uds_app,
        Method::GET,
        "/api/v1/views/run?target=view%3A%2F%2Fshared%2Fops%2Fslo_monitor",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(run_disabled_in["diagnostics"][0]["code"], "INACTIVE_INPUT_DATASET");

    // Out-of-order cross-device sync: view arrives before its dataset exists (`existing_asset.is_none()`), then `chaosfold data put` validates & activates it!
    store
        .commit_ops(
            ActorRef { kind: "test".into(), client: "sync".into(), session_id: None },
            Some("personal"),
            vec![OpPayload::RecipeUpsert {
                id: "rcp_synced_ahead".into(),
                uri: "view://shared/ops/late_ds_monitor".into(),
                title: "Late DS Monitor".into(),
                description: String::new(),
                tier: "view_v1".into(),
                version: 1,
                body: serde_json::to_string(&json!({
                    "schema_v": 1,
                    "inputs": { "d": "data://shared/ops/late_arriving_ds" },
                    "queries": {
                        "main": {
                            "sql": "SELECT service FROM d",
                            "assertions": [{ "id": "m1", "severity": "error", "rule": { "type": "min_rows", "value": 1 } }]
                        }
                    },
                    "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
                }))
                .unwrap(),
                input_assets: vec!["data://shared/ops/late_arriving_ds".into()],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();
    let (st, late_put) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/late_arriving_ds",
            "format": "csv",
            "content": "service\nSVC-F\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(late_put["linked_views"][0]["status"], "passed");

    let (st, sib_brk) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/service_bounds",
            "format": "csv",
            "content": "service,name,lower_bound,upper_bound\nSVC-A,Gateway,165.0,210.0\nSVC-B,AuthEdge,380.0,440.0\nSVC-C,SearchIndex,150.0,195.0\nSVC-D,CacheProxy,170.0,220.0\nSVC-E,WorkerPool,450.0,560.0\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(sib_brk["code"], "LINKED_VIEW_BROKEN");

    // Seed a local dataset whose `provenance.versions` lacks `blake3` -> `asset_blake3_for_version` falls back to `etag`!
    let existing_ephem = store.get_asset("data://shared/ops/ephemeral_telemetry").unwrap().unwrap();
    store
        .commit_ops(
            ActorRef { kind: "test".into(), client: "sync".into(), session_id: None },
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_legacy_etag".into(),
                uri: "data://shared/ops/legacy_etag_ds".into(),
                title: "Legacy Etag DS".into(),
                description: String::new(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                remote_prefix: String::new(),
                local_blob_sha256: existing_ephem.local_blob_sha256,
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: existing_ephem.byte_size,
                object_count: 1,
                etag: "legacy_etag_hash".into(),
                schema: existing_ephem.schema,
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({
                    "head_publication_id": "pub_etag_v1",
                    "versions": [{
                        "publication_id": "pub_etag_v1",
                        "version": "v1",
                        "kind": "structured_dataset",
                        "blake3": ""
                    }]
                }),
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "check",
            "content": serde_json::to_string(&json!({
                "schema_v": 1,
                "inputs": { "l": "data://shared/ops/legacy_etag_ds" },
                "queries": { "main": { "sql": "SELECT service FROM l" } },
                "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
            })).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
}
