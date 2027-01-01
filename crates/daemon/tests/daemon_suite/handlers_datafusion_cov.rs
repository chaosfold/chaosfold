use axum::body::Body;
use http::{header, Method, Request, StatusCode};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::{json, Value};
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;
use crate::handlers_cov::call_json;

#[tokio::test]
async fn datafusion_catalog_cloud_hydration_materialize_and_assertions_endpoints() {
    use kernel_core::config::{Config, CredentialsFile, DataPlaneConfig, MountConfig, MountCredentials};
    use kernel_core::models::AssetDescriptor;
    use tokio::net::TcpListener;

    // 1. Spawn a lightweight mock S3 HTTP server serving single CSV + multi-file CSV prefix (heterogeneous headers!)
    let mock_router = axum::Router::new().fallback(axum::routing::any(
        |method: Method, uri: http::Uri| async move {
            let path = uri
                .path()
                .trim_start_matches('/')
                .trim_start_matches("mock-s3")
                .trim_start_matches('/');
            let query = uri.query().unwrap_or("");
            if path.is_empty() && query.contains("list-type=2") {
                let body = if query.contains("empty_prefix") {
                    r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>mock-s3</Name><IsTruncated>false</IsTruncated></ListBucketResult>"#.to_string()
                } else if query.contains("prefix=telemetry_v1") {
                    concat!(
                        r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>mock-s3</Name><IsTruncated>false</IsTruncated>"#,
                        "<Contents><Key>telemetry_v1/2026-01-15.parquet</Key><LastModified>2026-01-15T00:00:00Z</LastModified><Size>2048</Size><ETag>\"pq1\"</ETag></Contents>",
                        "</ListBucketResult>"
                    ).to_string()
                } else {
                    concat!(
                        r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>mock-s3</Name><IsTruncated>false</IsTruncated>"#,
                        "<Contents><Key>csv_dir/README.txt</Key><LastModified>2026-01-01T00:00:00Z</LastModified><Size>5</Size><ETag>\"e0\"</ETag></Contents>",
                        "<Contents><Key>csv_dir/a.csv</Key><LastModified>2026-01-01T00:00:00Z</LastModified><Size>19</Size><ETag>\"e1\"</ETag></Contents>",
                        "<Contents><Key>csv_dir/b.csv</Key><LastModified>2026-01-01T00:00:00Z</LastModified><Size>18</Size><ETag>\"e2\"</ETag></Contents>",
                        "<Contents><Key>csv_dir/diff.csv</Key><LastModified>2026-01-01T00:00:00Z</LastModified><Size>14</Size><ETag>\"e3\"</ETag></Contents>",
                        "<CommonPrefixes><Prefix>csv_dir/sub/</Prefix></CommonPrefixes>",
                        "</ListBucketResult>"
                    ).to_string()
                };
                return axum::response::Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "application/xml")
                    .body(Body::from(body))
                    .unwrap();
            }
            let (etag, data) = match path {
                "single.csv" | "csv_dir/a.csv" => ("\"e1\"", "service,p99_ms\nSVC-A,142.5\n"),
                "csv_dir/b.csv" => ("\"e2\"", "service,p99_ms\nSVC-B,195.0\n"),
                "csv_dir/diff.csv" => ("\"e3\"", "other,col\n1,2\n"),
                _ => {
                    return axum::response::Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .body(Body::from("not found"))
                        .unwrap();
                }
            };
            let body = if method == Method::HEAD {
                Body::empty()
            } else {
                Body::from(data)
            };
            axum::response::Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/csv")
                .header(header::CONTENT_LENGTH, data.len().to_string())
                .header(header::ETAG, etag)
                .body(body)
                .unwrap()
        },
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    let mock_srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_router).await;
    });

    let dir = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.mounts.insert(
        "mock_s3".into(),
        MountConfig {
            backend: "s3".into(),
            bucket: "mock-s3".into(),
            region: "us-east-1".into(),
            endpoint: format!("http://{}", mock_addr),
            ..MountConfig::default()
        },
    );
    cfg.mounts.insert(
        "telemetry_r2".into(),
        MountConfig {
            backend: "r2".into(),
            bucket: "telemetry-r2-bkt".into(),
            region: "auto".into(),
            endpoint: format!("http://{}", mock_addr),
            ..MountConfig::default()
        },
    );
    cfg.mounts.insert(
        "personal_dp".into(),
        MountConfig {
            backend: "fs".into(),
            access_mode: "read_write".into(),
            ..MountConfig::default()
        },
    );
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "personal_dp".into(),
        root: dp_dir.path().to_string_lossy().to_string().into(),
        mount_sentinel: String::new().into(),
        share_sync_opendal: false,
        sync_transcripts: false,
        transcript_encryption: kernel_core::config::TranscriptEncryptionMode::Unset,
        sync_tables: true,
        encrypt_tables: false,
        max_cache_gb: Some(2),
            ..Default::default()
    };
    cfg.save(dir.path()).unwrap();

    let mut creds = CredentialsFile::default();
    creds.mounts.insert(
        "mock_s3".into(),
        MountCredentials {
            access_key_id: "test-access-key-id".into(),
            secret_access_key: "test-secret-access-key".into(),
            region: "us-east-1".into(),
            endpoint: format!("http://{}", mock_addr),
        },
    );
    creds.mounts.insert(
        "telemetry_r2".into(),
        MountCredentials {
            access_key_id: "R2ID".into(),
            secret_access_key: "R2KEY".into(),
            region: "auto".into(),
            endpoint: format!("http://{}", mock_addr),
        },
    );
    creds.save_secure(dir.path()).unwrap();

    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    // Unverified asset (`s3://mock-s3/telemetry_v1/` backed by `[mounts.mock_s3]`) refreshes cleanly:
    // upgrades `kind` (`external_prefix` -> `parquet_dataset`), `mount_name` (`mock_s3`), `verification_status` (`verified`),
    // and strips stale `provenance.credentials_hint`; meanwhile `s3://telemetry-r2-bkt/telemetry_v1/` backed by `[mounts.telemetry_r2]`
    // registers in `/api/v1/query/catalog` as `cloud_s3`.
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                kernel_core::ops::OpPayload::AssetUpsert {
                    id: "ast_cross_refresh".into(),
                    uri: "dataset://mock-s3/telemetry-5m".into(),
                    title: "Telemetry 5m Refresh".into(),
                    description: String::new(),
                    kind: "external_prefix".into(),
                    storage_mode: "external".into(),
                    source_url: "s3://mock-s3/telemetry_v1/".into(),
                    mount_name: "s3:mock-s3".into(),
                    remote_prefix: "telemetry_v1/".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/octet-stream".into(),
                    byte_size: 0,
                    object_count: 0,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: AssetDescriptor {
                        granularity: "collection".into(),
                        catalog_status: "described".into(),
                        ..Default::default()
                    },
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({ "credentials_hint": "S3 credentials missing" }),
                    verification_status: "unverified".into(),
                    timestamp: kernel_core::models::now_utc_rfc3339(),
                },
                kernel_core::ops::OpPayload::AssetUpsert {
                    id: "ast_s3_on_r2".into(),
                    uri: "dataset://telemetry-r2-bkt/telemetry-5m".into(),
                    title: "Telemetry S3-on-R2".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "external".into(),
                    source_url: "s3://telemetry-r2-bkt/telemetry_v1/".into(),
                    mount_name: "telemetry_r2".into(),
                    remote_prefix: "telemetry_v1/".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "inode/directory".into(),
                    byte_size: 2048,
                    object_count: 1,
                    etag: "pq1".into(),
                    schema: json!({ "extension_counts": { "parquet": 1 } }),
                    descriptor: AssetDescriptor {
                        granularity: "collection".into(),
                        catalog_status: "described".into(),
                        ..Default::default()
                    },
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: kernel_core::models::now_utc_rfc3339(),
                },
                // Also verify custom `kind` (`skill`) + already-`verified` status are preserved across refresh
                kernel_core::ops::OpPayload::AssetUpsert {
                    id: "ast_verified_skill_cloud".into(),
                    uri: "skill://cloud/custom".into(),
                    title: "Cloud Skill".into(),
                    description: String::new(),
                    kind: "skill".into(),
                    storage_mode: "external".into(),
                    source_url: "s3://mock-s3/single.csv".into(),
                    mount_name: "mock_s3".into(),
                    remote_prefix: "single.csv".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/csv".into(),
                    byte_size: 1,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: kernel_core::models::AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: kernel_core::models::now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();
    let (st_ref, ref_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "asset_id": "ast_cross_refresh" })),
        &[],
    )
    .await;
    assert_eq!(st_ref, StatusCode::OK);
    assert_eq!(ref_body["asset"]["kind"], "parquet_dataset");
    assert_eq!(ref_body["asset"]["mount_name"], "mock_s3");
    assert_eq!(ref_body["asset"]["verification_status"], "verified");
    assert_eq!(ref_body["asset"]["object_count"], 1);
    assert!(ref_body["asset"]["provenance"]["credentials_hint"].is_null());
    assert_eq!(ref_body["health"]["status"], "cloud_ready");

    let (st_ref2, ref_skill) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "asset_id": "ast_verified_skill_cloud" })),
        &[],
    )
    .await;
    assert_eq!(st_ref2, StatusCode::OK);
    assert_eq!(ref_skill["asset"]["kind"], "skill");
    assert_eq!(ref_skill["asset"]["verification_status"], "verified");

    let (st_cat0, cat0) = call_json(&app, Method::GET, "/api/v1/query/catalog", None, &[]).await;
    assert_eq!(st_cat0, StatusCode::OK);
    assert!(cat0["catalog"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["asset_id"] == "ast_s3_on_r2" && t["source_kind"] == "cloud_s3"));

    let scores_pq = kernel_data::ingest_tabular_bytes_to_parquet(
        b"service,score\nSVC-A,0.91\n",
        Some("csv"),
        10_000,
        10_000,
    )
    .await
    .unwrap();
    let scores_hash = store.write_managed_blob(&scores_pq.parquet_bytes).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_scores_pq".into(),
                uri: "dataset://test/scores".into(),
                title: "scores".into(),
                description: "Managed Parquet scores".into(),
                kind: "parquet_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                remote_prefix: String::new(),
                local_blob_sha256: scores_hash.clone(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: scores_pq.parquet_bytes.len() as i64,
                object_count: 1,
                etag: "sc1".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({
                    "versions": [{
                        "publication_id": "pub_scores_1",
                        "version": "v1",
                        "kind": "parquet_dataset",
                        "mime_type": "application/vnd.apache.parquet",
                        "blake3": scores_hash,
                        "local_blob_sha256": scores_hash,
                        "byte_size": scores_pq.parquet_bytes.len() as i64
                    }]
                }),
                verification_status: "verified".into(),
                timestamp: "2026-01-01T00:00:00Z".into(),
            }],
        )
        .unwrap();

    // Register cloud single CSV, cloud CSV prefix, empty cloud prefix, missing-creds S3, and HTTP asset
    let mk_asset = |id: &str, uri: &str, title: &str, url: &str, prefix: &str, schema: Value| {
        OpPayload::AssetUpsert {
            id: id.into(),
            uri: uri.into(),
            title: title.into(),
            description: title.into(),
            kind: "raw_blob".into(),
            storage_mode: "external".into(),
            source_url: url.into(),
            mount_name: "mock_s3".into(),
            remote_prefix: prefix.into(),
            local_blob_sha256: String::new(),
            mime_type: "text/csv".into(),
            byte_size: 20,
            object_count: 1,
            etag: "e1".into(),
            schema,
            descriptor: AssetDescriptor::default(),
            current_version: "v1".into(),
            tags: vec![],
            derived_from: vec![],
            provenance: json!({}),
            verification_status: "draft".into(),
            timestamp: now_utc_rfc3339(),
        }
    };
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                mk_asset(
                    "ast_s3_single",
                    "s3://mock-s3/single.csv",
                    "Cloud Single",
                    "s3://mock-s3/single.csv",
                    "single.csv",
                    json!({}),
                ),
                mk_asset(
                    "ast_s3_prefix",
                    "s3://mock-s3/csv_dir/",
                    "Cloud Prefix",
                    "s3://mock-s3/csv_dir/",
                    "csv_dir/",
                    json!({ "extension_counts": { "csv": 3 } }),
                ),
                mk_asset(
                    "ast_s3_noslash",
                    "s3://mock-s3/csv_dir",
                    "Cloud NoSlash",
                    "s3://mock-s3/csv_dir",
                    "csv_dir",
                    json!({ "extension_counts": { "csv": 1 } }),
                ),
                mk_asset(
                    "ast_s3_empty",
                    "s3://mock-s3/empty_prefix/",
                    "Cloud Empty",
                    "s3://mock-s3/empty_prefix/",
                    "empty_prefix/",
                    json!({ "extension_counts": { "csv": 1 } }),
                ),
                mk_asset(
                    "ast_s3_nocreds",
                    "s3://unauth-bkt/a.csv",
                    "Unauth S3",
                    "s3://unauth-bkt/a.csv",
                    "a.csv",
                    json!({}),
                ),
                mk_asset(
                    "ast_http_skip",
                    "https://example.com/a.csv",
                    "Http Skip",
                    "https://example.com/a.csv",
                    "a.csv",
                    json!({}),
                ),
                mk_asset(
                    "ast_missing_local",
                    "file:///nonexistent_999.csv",
                    "Missing Local",
                    "file:///nonexistent_999.csv",
                    "/nonexistent_999.csv",
                    json!({}),
                ),
                OpPayload::AssetUpsert {
                    id: "ast_missing_blob".into(),
                    uri: "dataset://crystallized/missing_blob".into(),
                    title: "Missing Blob".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: "00001111222233334444555566667777".into(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 10,
                    object_count: 1,
                    etag: "e".into(),
                    schema: json!({}),
                    descriptor: kernel_core::models::AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [{
                            "publication_id": "pub_draft_1",
                            "version": "v1",
                            "kind": "parquet_dataset",
                            "blake3": "00001111222233334444555566667777",
                            "local_blob_sha256": "00001111222233334444555566667777"
                        }]
                    }),
                    verification_status: "draft".into(),
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();

    // GET /api/v1/query/catalog + POST list_catalog
    let (st, cat) = call_json(&app, Method::GET, "/api/v1/query/catalog", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(cat["catalog"].as_array().unwrap().len() >= 4);

    let (st, cat2) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "list_catalog" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cat2["catalog"].as_array().unwrap().len(), cat["catalog"].as_array().unwrap().len());

    // Positive engine whitelist: only omitted / "datafusion" is accepted; sqlite & unknown engines fail closed with 400
    let (st, sq_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "query_sql", "sql": "SELECT service, score FROM scores", "engine": "sqlite" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "engine=sqlite must fail closed: {sq_err}");
    assert!(sq_err["error"].as_str().unwrap_or("").contains("unsupported SQL engine"));

    let (st, unk_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "query_sql", "sql": "SELECT service, score FROM scores", "engine": "duckdb" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "unknown engine must fail closed: {unk_err}");
    assert!(unk_err["error"].as_str().unwrap_or("").contains("unsupported SQL engine"));

    let (st, df_ok) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "query_sql", "sql": "SELECT service, score FROM scores", "engine": "datafusion" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "explicit engine=datafusion must succeed: {df_ok}");

    // DataFusion cross-source JOIN: managed Parquet + L3-hydrated S3 single CSV + S3 CSV prefix (auto-filtering mismatched header diff.csv!)
    let (st, df_join) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT sc.service, sc.score, p.p99_ms FROM scores sc JOIN cloud_prefix p ON sc.service = p.service JOIN cloud_single s ON sc.service = s.service"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "df_join error: {df_join}");
    assert_eq!(df_join["row_count"], 1);
    assert_eq!(df_join["rows"][0]["p99_ms"], json!(142.5));

    // Explicit asset#subpath binding on cloud prefix (with and without trailing slash) + max_cloud_files cap
    let (st, sub_q) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT other, col FROM cloud_prefix",
            "assets": ["ast_s3_prefix#diff.csv"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sub_q["rows"][0]["other"], json!(1));

    let (st, sub_ns) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT service, p99_ms FROM cloud_noslash",
            "assets": ["ast_s3_noslash#a.csv"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "sub_ns error: {sub_ns}");
    assert_eq!(sub_ns["rows"][0]["service"], json!("SVC-A"));

    let (st, cap_q) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT COUNT(*) AS n FROM cloud_prefix",
            "max_cloud_files": 1
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "cap_q error: {cap_q}");
    assert_eq!(cap_q["rows"][0]["n"], json!(1));

    // Cloud error paths: empty prefix & missing S3 credentials
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "query_sql", "sql": "SELECT * FROM cloud_empty" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "query_sql", "sql": "SELECT * FROM unauth_s3" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Materialize endpoint: missing sql (400), bad sql (400), valid to fs data plane (200)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "materialize" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "materialize", "sql": "DROP TABLE scores" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, mat) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "sql": "SELECT sc.service, sc.score, s.p99_ms FROM scores sc JOIN cloud_single s ON sc.service = s.service",
            "slug": "mat_scores",
            "title": "Materialized Scores",
            "derived_from": ["s3://mock-s3/single.csv"],
            "assertions": [{ "type": "min_rows", "value": 1 }]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mat["verification_status"], "verified");
    assert!(mat["storage_location"].as_str().unwrap().starts_with("fs://"));

    // Query the newly crystallized fs:// Data Plane Parquet dataset back through DataFusion
    let (st, q_mat_dp) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT service, p99_ms FROM materialized_scores"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "q_mat_dp error: {q_mat_dp}");
    assert_eq!(q_mat_dp["row_count"], 1);
    assert_eq!(q_mat_dp["rows"][0]["p99_ms"], json!(142.5));

    // Preview endpoint (?preview=1): Parquet table JSON, corrupt Parquet/binary JSON fallback, and UTF-8 CSV passthrough
    let pq_local = dir.path().join("sample_preview.parquet");
    let scores_src = dir.path().join("scores_src.parquet");
    fs::write(&scores_src, &scores_pq.parquet_bytes).unwrap();
    let pq_mat = kernel_data::materialize_sql_to_parquet(
        &[kernel_data::AnalyticalTableSource {
            table_name: "scores".into(),
            asset_id: Some("ast_scores_pq".into()),
            asset_uri: Some("dataset://test/scores".into()),
            title: "scores".into(),
            format: kernel_data::AnalyticalFormat::Parquet,
            location: scores_src.to_string_lossy().into(),
            source_kind: "local_fs".into(),
            publication_id: None,
            content_hash: None,
            narrowed_subpath: false,
        }],
        "SELECT service, score FROM scores",
        10,
        10_000,
    )
    .await
    .unwrap();
    fs::write(&pq_local, &pq_mat.parquet_bytes).unwrap();
    let bin_local = dir.path().join("corrupt.bin");
    fs::write(&bin_local, b"PAR1\x00corrupt-binary").unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_pq_prev".into(),
                    uri: "file:///sample_preview.parquet".into(),
                    title: "Preview Parquet".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "external".into(),
                    source_url: format!("file://{}", pq_local.display()),
                    mount_name: "local_fs".into(),
                    remote_prefix: pq_local.to_string_lossy().into(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: pq_mat.parquet_bytes.len() as i64,
                    object_count: 1,
                    etag: "ep".into(),
                    schema: json!({}),
                    descriptor: kernel_core::models::AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_bin_prev".into(),
                    uri: "file:///corrupt.bin".into(),
                    title: "Corrupt Bin".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "external".into(),
                    source_url: format!("file://{}", bin_local.display()),
                    mount_name: "local_fs".into(),
                    remote_prefix: bin_local.to_string_lossy().into(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/octet-stream".into(),
                    byte_size: 19,
                    object_count: 1,
                    etag: "eb".into(),
                    schema: json!({}),
                    descriptor: kernel_core::models::AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [{
                            "publication_id": "pub_draft_1",
                            "version": "v1",
                            "kind": "parquet_dataset",
                            "blake3": "00001111222233334444555566667777",
                            "local_blob_sha256": "00001111222233334444555566667777"
                        }]
                    }),
                    verification_status: "draft".into(),
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();

    let (st, pq_prev) = call_json(
        &app,
        Method::GET,
        "/api/v1/assets/ast_pq_prev/content?preview=1",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pq_prev["preview_kind"], "table");
    assert_eq!(pq_prev["row_count"], 1);
    assert_eq!(pq_prev["rows"][0]["service"], "SVC-A");

    let (st, bin_prev) = call_json(
        &app,
        Method::GET,
        "/api/v1/assets/ast_bin_prev/content?preview=1",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bin_prev["preview_kind"], "binary");

    let txt_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/assets/ast_s3_single/content?preview=true")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(txt_resp.status(), StatusCode::OK);

    // Run assertions endpoint: error (400) & valid pass (200) & fail on asset_id (200 ok=false)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "run_assertions" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, mismatch_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "run_assertions",
            "target_table": "scores",
            "asset_id": mat["asset_id"],
            "assertions": [{ "type": "min_rows", "value": 99 }]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "mismatched target_table/asset_id must fail closed: {mismatch_err}");

    let (st, ar) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "run_assertions",
            "target_table": "materialized_scores",
            "asset_id": mat["asset_id"],
            "assertions": [{ "type": "min_rows", "value": 99 }]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "run_assertions error: {ar}");
    assert_eq!(ar["ok"], false);
    assert_eq!(ar["verification_status"], "failed");

    mock_srv.abort();
}
