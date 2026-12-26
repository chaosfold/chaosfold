use axum::body::Body;
use http::{header, Method, Request, StatusCode};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tower::ServiceExt;
use crate::handlers_cov::call_json;

pub(crate) async fn run_handlers_assets_query_routes(app: &axum::Router, dir: &tempfile::TempDir, store: &Arc<Store>) {
    // 11. Assets REST + asset_manage + asset_content (managed, local_fs, http, missing, refresh)
    let local_file = dir.path().join("sample.csv");
    fs::write(&local_file, "col1,col2\n1,2\n").unwrap();

    // register validation errors: missing source_url, nonexistent file
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "register" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({ "source_url": "file:///nonexistent-chaosfold-path-xyz/a.csv" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // register with omitted action, uri, title, kind -> exercises default_asset_register & derive_asset_uri
    let (st, reg1) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({ "source_url": format!("file://{}", local_file.display()) })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let derived_uri = reg1["uri"].as_str().unwrap().to_string();
    let local_ast_id = reg1["asset_id"].as_str().unwrap().to_string();

    // re-register same uri -> exercises existing.as_ref().map(|a| a.id.clone())
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": format!("file://{}", local_file.display()),
            "uri": derived_uri
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // D3: Mutating URI on an existing asset ID MUST be rejected on both register & describe
    let (st_mut_reg, err_mut_reg) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "asset_id": local_ast_id,
            "source_url": format!("file://{}", local_file.display()),
            "uri": "asset://mutated/uri-on-register"
        })),
        &[],
    )
    .await;
    assert_eq!(st_mut_reg, StatusCode::BAD_REQUEST, "register URI mutation must 400: {err_mut_reg}");
    assert!(err_mut_reg["error"].as_str().unwrap_or("").contains("immutable asset URI"));

    // register HTTP asset -> access returns local_path: null, content returns 501 NOT_IMPLEMENTED
    let (st, reg_http) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({ "source_url": "https://example.com/data.json", "uri": "asset://http/data" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let http_ast_id = reg_http["asset_id"].as_str().unwrap().to_string();

    let (st, acc_http) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": http_ast_id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(acc_http["local_path"].is_null());

    let (st, _) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/assets/{}/content", http_ast_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_IMPLEMENTED);

    // Seed managed blob assets (one with mime_type, one with empty mime_type -> guess_mime) + S3 asset for refresh
    let blob_hash = store.write_managed_blob(b"managed-bytes").unwrap();
    let actor = ActorRef {
        kind: "agent".into(),
        client: "test".into(),
        session_id: None,
    };
    let now = now_utc_rfc3339();
    store
        .commit_ops(
            actor,
            None,
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_managed_mime".into(),
                    uri: "asset://managed/doc".into(),
                    title: "Managed Doc".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: blob_hash.clone(),
                    mime_type: "text/plain".into(),
                    byte_size: 13,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: Default::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_managed_nomime".into(),
                    uri: "asset://managed/nomime".into(),
                    title: "No Mime".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: blob_hash,
                    mime_type: String::new(),
                    byte_size: 13,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: Default::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_s3_ref".into(),
                    uri: "asset://s3/need-creds".into(),
                    title: "S3".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "external".into(),
                    source_url: "s3://private-bkt-no-creds/a.parquet".into(),
                    mount_name: "s3:private-bkt-no-creds".into(),
                    remote_prefix: "a.parquet".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 0,
                    object_count: 0,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: Default::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "draft".into(),
                    timestamp: now,
                },
            ],
        )
        .unwrap();

    // describe: not found (404), secret guard (422), valid Data Card enrichment with link_memory_ids, and partial update omitting optional fields
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "describe", "asset_id": "ast_does_not_exist" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "describe",
            "asset_id": "ast_managed_mime",
            "when_to_use": "https://discord.com/api/webhooks/12345/secret_token_xyz"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, desc_ok) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "describe",
            "asset_id": "ast_managed_mime",
            "title": "Managed Telemetry Dataset",
            "description": "Curated 5-minute latency samples",
            "granularity": "collection",
            "when_to_use": "Use for 5-minute benchmark series",
            "not_for": "Do not use for raw archive replay",
            "aliases": ["metrics-5m", "telemetry-5m"],
            "entities": ["SVC.2002", "TelemetryClient"],
            "access_recipe": "duckdb -c \"SELECT * FROM read_parquet('*.parquet')\"",
            "coverage": "2025-01 ~ 2026-01",
            "tags": ["telemetry", "prod"],
            "derived_from": ["asset://raw/telemetry"],
            "link_memory_ids": ["graph.root"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(desc_ok["asset"]["descriptor"]["catalog_status"], "described");
    assert_eq!(desc_ok["asset"]["descriptor"]["granularity"], "collection");
    assert_eq!(desc_ok["linked_memories"].as_array().unwrap().len(), 1);

    // D3: describe MUST reject mutating an existing asset ID's URI
    let (st_mut_desc, err_mut_desc) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "describe",
            "asset_id": "ast_managed_mime",
            "uri": "asset://managed/mutated-doc"
        })),
        &[],
    )
    .await;
    assert_eq!(st_mut_desc, StatusCode::BAD_REQUEST, "describe URI mutation must 400: {err_mut_desc}");
    assert!(err_mut_desc["error"].as_str().unwrap_or("").contains("immutable asset URI"));

    // Partial describe omitting optional fields exercises existing-value fallbacks
    let (st, desc_min) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "describe", "uri": "asset://managed/doc" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(desc_min["asset"]["title"], "Managed Telemetry Dataset");

    // discover & list_assets (verify linked_memories_by_uri and needs_description_count)
    let (st, disc) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "discover", "query": "Managed" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(disc["linked_memories_by_uri"]["asset://managed/doc"].is_array());
    assert!(disc["needs_description_count"].as_u64().unwrap() >= 1);

    let (st, listed) = call_json(
        &app,
        Method::GET,
        "/api/v1/assets?q=Managed&kind=raw_blob&limit=10",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(listed["linked_memories_by_uri"]["asset://managed/doc"].is_array());

    // access managed & missing
    let (st, acc_m) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": "ast_managed_mime" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(acc_m["local_path"].is_string());

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": "ast_missing" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // asset_content: missing 404, managed with mime (immutable), managed without mime (guess_mime), local_fs (no-cache)
    let (st, _) = call_json(&app, Method::GET, "/api/v1/assets/ast_missing/content", None, &[]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/assets/ast_managed_mime/content")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get(header::CACHE_CONTROL).unwrap(),
        "public, max-age=31536000, immutable"
    );

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/assets/ast_managed_nomime/content")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/octet-stream"
    );

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/assets/{}/content", local_ast_id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers().get(header::CACHE_CONTROL).unwrap(), "no-cache");

    // refresh: missing 404, empty source_url (refreshed:false), s3 credentials_required, valid local_fs (refreshed:true), deleted local_fs (400), unknown action (400)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "asset_id": "ast_missing" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "asset_id": "ast_managed_mime" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["refreshed"], false);

    // Wave 2E (P1-04): Managed dataset with non-empty Data Plane S3 source_url MUST NOT
    // be probed or overwritten via `asset_refresh`!
    let managed_s3_id = "ast_managed_s3_ds";
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::AssetUpsert {
                id: managed_s3_id.into(),
                uri: "data://ws/demo-lab/managed_s3_ds".into(),
                title: "Managed S3 Dataset".into(),
                description: "Managed dataset synced to S3".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: "s3://demo-bucket/artifacts/managed_s3_ds/v1.parquet".into(),
                mount_name: "work_store".into(),
                remote_prefix: "artifacts/managed_s3_ds/v1.parquet".into(),
                local_blob_sha256: String::new(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 128,
                object_count: 1,
                etag: "deadbeef".into(),
                schema: json!({}),
                descriptor: kernel_core::models::AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({
                    "head_publication_id": "pub_s3_managed",
                    "versions": [{
                        "publication_id": "pub_s3_managed",
                        "version": "v1",
                        "kind": "structured_dataset",
                        "mime_type": "application/vnd.apache.parquet",
                        "blake3": "0".repeat(64),
                        "byte_size": 128,
                        "object_key": "artifacts/managed_s3_ds/v1.parquet",
                        "source_url": "s3://demo-bucket/artifacts/managed_s3_ds/v1.parquet"
                    }]
                }),
                verification_status: "verified".into(),
                timestamp: "2026-01-01T00:00:00Z".into(),
            }],
        )
        .unwrap();
    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "asset_id": managed_s3_id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "managed dataset refresh response: {v}");
    assert_eq!(v["refreshed"], false);
    assert_eq!(v["status"], "ok", "must not probe S3 credentials on managed dataset: {v}");

    {
        let _cloud_env_guard = crate::CLOUD_ENV_LOCK.lock().await;
        let (st, v) = call_json(
            &app,
            Method::POST,
            "/api/v1/assets/manage",
            Some(json!({ "action": "refresh", "asset_id": "ast_s3_ref" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["status"], "credentials_required");
    }

    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "asset_id": local_ast_id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["refreshed"], true);

    // Delete local file -> refresh returns 400 and asset_content returns 404
    fs::remove_file(&local_file).unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "asset_id": local_ast_id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/assets/{}/content", local_ast_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "unknown_asset_act" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 12. Query / Retired Tables / Recipes (all errors + Wave 1A tables.db retirement + managed Parquet SQL)
    for bad_q in [
        json!({ "action": "query_sql" }),
        json!({ "action": "query_sql", "sql": "DROP TABLE metrics" }),
        json!({ "action": "query_sql", "sql": "SELECT 1", "engine": "sqlite" }),
        json!({ "action": "create_table" }),
        json!({ "action": "create_table", "table_name": "metrics", "columns": [{ "name": "service", "col_type": "TEXT" }] }),
        json!({ "action": "upsert_rows" }),
        json!({ "action": "upsert_rows", "table_name": "metrics", "rows": [{ "service": "SVC-A" }] }),
        json!({ "action": "drop_table", "table_name": "metrics" }),
        json!({ "action": "save_recipe" }),
        json!({ "action": "unknown_q_act" }),
    ] {
        let (st, _) = call_json(&app, Method::POST, "/api/v1/query", Some(bad_q), &[]).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Retired GET /api/v1/tables route returns 404 Not Found
    let (st_retired_tables, _) = call_json(&app, Method::GET, "/api/v1/tables", None, &[]).await;
    assert_eq!(st_retired_tables, StatusCode::NOT_FOUND);

    // Seed managed Parquet dataset via `/api/v1/data/manage` and query it via DataFusion
    let (st_put_m, put_m) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/metrics",
            "format": "csv",
            "content": "service,val\nSVC-A,195.5\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_put_m, StatusCode::OK, "seed metrics parquet failed: {put_m}");
    assert_eq!(put_m["sql_table"], "shared_ops_metrics");

    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "query_sql", "sql": "SELECT service, val FROM shared_ops_metrics" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["row_count"], 1);

    // save_recipe secret 422, valid with null assertions, valid with non-null assertions, list_recipes
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "save_recipe",
            "uri": "recipe://bad/sec",
            "body": "https://discord.com/api/webhooks/123/secret_token_xyz"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, v_first) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "save_recipe",
            "uri": "recipe://metrics/top",
            "body": "SELECT * FROM metrics",
            "assertions": null
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let first_id = v_first["id"].as_str().unwrap().to_string();

    // Repeat save of same natural URI must preserve canonical ID and return the persisted ID (Axiom 1 + 4)
    let (st, v_second) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "save_recipe",
            "uri": "recipe://metrics/top",
            "title": "Top Metrics v2",
            "body": "SELECT p99_ms FROM metrics LIMIT 10",
            "assertions": null
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v_second["id"].as_str().unwrap(), first_id);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "save_recipe",
            "uri": "recipe://metrics/asserted",
            "title": "Asserted",
            "tier": "assertion",
            "body": "SELECT COUNT(*) FROM metrics",
            "assertions": [{ "min_rows": 1 }]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "list_recipes" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let recipes = v["recipes"].as_array().unwrap();
    assert_eq!(recipes.len(), 2);
    let top = recipes
        .iter()
        .find(|r| r["uri"].as_str() == Some("recipe://metrics/top"))
        .unwrap();
    assert_eq!(top["id"].as_str().unwrap(), first_id);
    assert_eq!(top["title"].as_str().unwrap(), "Top Metrics v2");

    // 13. Evals REST
    let (st, _) = call_json(
        &app,
        Method::GET,
        "/api/v1/evals?q=test&status=active&limit=10&offset=0",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
}
