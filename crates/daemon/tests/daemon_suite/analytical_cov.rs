use kernel_core::config::{Config, DataPlaneConfig, MountConfig};
use kernel_core::models::{now_utc_rfc3339, AssetDescriptor, AssetRecord};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::analytical::{
    format_extension, hydrate_cloud_asset_for_sql, infer_asset_format, list_analytical_catalog,
    materialize_and_verify, run_recipe_assertions, run_unified_sql, sql_mentions_identifier,
    unique_table_name, MaterializeRequest, RunAssertionsRequest, UnifiedSqlRequest,
};
use kernel_daemon::state::AppState;
use kernel_data::AnalyticalFormat;
use kernel_store::tables_db::ColumnDef;
use kernel_store::Store;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;

#[test]
fn helpers_cover_formats_unique_names_and_sql_word_boundaries() {
    let mut used = HashSet::new();
    assert_eq!(unique_table_name("Samples", &mut used), "samples");
    assert_eq!(unique_table_name("Samples", &mut used), "samples_2");
    assert_eq!(unique_table_name("Samples", &mut used), "samples_3");

    assert!(sql_mentions_identifier(
        "select * from samples where x=1",
        "samples"
    ));
    assert!(!sql_mentions_identifier(
        "select * from samples_extra",
        "samples"
    ));
    assert!(!sql_mentions_identifier("select * from my_samples", "samples"));
    assert!(sql_mentions_identifier(
        "select * from samples_extra join samples on 1=1",
        "samples"
    ));

    assert_eq!(format_extension(&AnalyticalFormat::Parquet), "parquet");
    assert_eq!(format_extension(&AnalyticalFormat::Csv), "csv");
    assert_eq!(format_extension(&AnalyticalFormat::Tsv), "tsv");
    assert_eq!(format_extension(&AnalyticalFormat::Jsonl), "jsonl");
    assert_eq!(format_extension(&AnalyticalFormat::SqliteTable), "db");

    let mut ast = AssetRecord {
        id: "a1".into(),
        scope_id: "personal".into(),
        uri: "dataset://x".into(),
        title: "x".into(),
        description: String::new(),
        kind: "external_prefix".into(),
        storage_mode: "external".into(),
        source_url: "s3://bkt/prefix/".into(),
        mount_name: "s3".into(),
        remote_prefix: "prefix/".into(),
        local_blob_sha256: String::new(),
        mime_type: String::new(),
        byte_size: 0,
        object_count: 1,
        etag: String::new(),
        schema: json!({ "extension_counts": { "parquet": 2 } }),
        descriptor: AssetDescriptor::default(),
        current_version: "v1".into(),
        tags: vec![],
        derived_from: vec![],
        provenance: json!({}),
        verification_status: "draft".into(),
        revision: "1".into(),
        created_at: String::new(),
        updated_at: String::new(),
    };
    assert_eq!(infer_asset_format(&ast), Some(AnalyticalFormat::Parquet));
    ast.schema = json!({ "extension_counts": { "csv": 1 } });
    assert_eq!(infer_asset_format(&ast), Some(AnalyticalFormat::Csv));
    ast.schema = json!({ "extension_counts": { "tsv": 1 } });
    assert_eq!(infer_asset_format(&ast), Some(AnalyticalFormat::Tsv));
    ast.schema = json!({ "extension_counts": { "ndjson": 1 } });
    assert_eq!(infer_asset_format(&ast), Some(AnalyticalFormat::Jsonl));
    ast.schema = json!({ "extension_counts": { "txt": 1 } });
    assert_eq!(infer_asset_format(&ast), None);
    ast.schema = json!({});
    assert_eq!(infer_asset_format(&ast), None);
    ast.remote_prefix = "dir/data.parquet".into();
    assert_eq!(infer_asset_format(&ast), Some(AnalyticalFormat::Parquet));
}

#[tokio::test]
async fn unified_sql_materialize_to_local_and_data_plane_and_assertions_gate() {
    let dir = tempdir().unwrap();
    let data_dir = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();

    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();

    // 1. Seed a tables.db table + local CSV asset + a recipe
    store
        .tables_db()
        .create_table(
            "weights",
            &[
                ColumnDef {
                    name: "service".into(),
                    col_type: "TEXT".into(),
                },
                ColumnDef {
                    name: "weight".into(),
                    col_type: "REAL".into(),
                },
            ],
        )
        .unwrap();
    let mut r = Map::new();
    r.insert("service".into(), json!("SVC-A"));
    r.insert("weight".into(), json!(0.6));
    store.tables_db().upsert_rows("weights", &[r]).unwrap();

    let csv_file = data_dir.path().join("metrics.csv");
    fs::write(&csv_file, "service,p99_ms\nSVC-A,142.5\nSVC-B,195.0\n").unwrap();
    let untitled_csv = data_dir.path().join("untitled.csv");
    fs::write(&untitled_csv, "k,v\na,1\n").unwrap();

    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_metrics".into(),
                    uri: "file:///metrics.csv".into(),
                    title: "Live Metrics".into(),
                    description: "CSV metrics".into(),
                    kind: "raw_blob".into(),
                    storage_mode: "external".into(),
                    source_url: format!("file://{}", csv_file.display()),
                    mount_name: "local_fs".into(),
                    remote_prefix: csv_file.to_string_lossy().into(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/csv".into(),
                    byte_size: 40,
                    object_count: 1,
                    etag: "e1".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "draft".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_untitled".into(),
                    uri: "file:///untitled_ds.csv".into(),
                    title: String::new(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "external".into(),
                    source_url: format!("file://{}", untitled_csv.display()),
                    mount_name: "local_fs".into(),
                    remote_prefix: untitled_csv.to_string_lossy().into(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/csv".into(),
                    byte_size: 10,
                    object_count: 1,
                    etag: "e2".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "draft".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_bad_url".into(),
                    uri: "dataset://bad_url".into(),
                    title: "Bad Url".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "external".into(),
                    source_url: "not-a-valid-url".into(),
                    mount_name: "unknown".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 0,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "draft".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::RecipeUpsert {
                    id: "rcp_port".into(),
                    uri: "recipe://ops/service_summary".into(),
                    title: "Service Summary Join".into(),
                    description: "Join weights and metrics".into(),
                    tier: "sql_view".into(),
                    version: 1,
                    body: "SELECT w.service, w.weight, q.p99_ms, w.weight * q.p99_ms AS contrib FROM weights w JOIN live_metrics q ON w.service = q.service".into(),
                    input_assets: vec!["file:///metrics.csv".into()],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "draft".into(),
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();

    // Catalog lists both tables.db and local_fs CSV
    let cat = list_analytical_catalog(&store).unwrap();
    assert!(cat.iter().any(|c| c.table_name == "weights"));
    assert!(cat.iter().any(|c| c.table_name == "live_metrics"));

    // Run unified DataFusion SQL joining SQLite tables.db + local CSV (with explicit plain asset ref)
    let qres = run_unified_sql(
        &state,
        &UnifiedSqlRequest {
            sql: "SELECT w.service, w.weight * q.p99_ms AS contrib FROM weights w JOIN live_metrics q ON w.service = q.service".into(),
            assets: vec!["ast_metrics".into()],
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(qres.row_count, 1);
    assert_eq!(qres.rows[0]["contrib"], json!(85.5));

    // Direct hydrate_cloud_asset_for_sql on HTTP URL covers NotCloud rejection & unconfigured fs://
    let http_ast = AssetRecord {
        id: "ast_http".into(),
        scope_id: "personal".into(),
        uri: "https://example.com/a.csv".into(),
        title: "http".into(),
        description: String::new(),
        kind: "raw_blob".into(),
        storage_mode: "external".into(),
        source_url: "https://example.com/a.csv".into(),
        mount_name: "http".into(),
        remote_prefix: "a.csv".into(),
        local_blob_sha256: String::new(),
        mime_type: "text/csv".into(),
        byte_size: 0,
        object_count: 1,
        etag: String::new(),
        schema: json!({}),
        descriptor: AssetDescriptor::default(),
        current_version: "v1".into(),
        tags: vec![],
        derived_from: vec![],
        provenance: json!({}),
        verification_status: "draft".into(),
        revision: "1".into(),
        created_at: String::new(),
        updated_at: String::new(),
    };
    assert!(
        hydrate_cloud_asset_for_sql(&state, &http_ast, &AnalyticalFormat::Csv, None, 4)
            .await
            .is_err()
    );
    let mut fs_no_dp = http_ast.clone();
    fs_no_dp.source_url = "fs:///tmp/missing.parquet".into();
    fs_no_dp.remote_prefix = "crystallized/missing.parquet".into();
    assert!(
        hydrate_cloud_asset_for_sql(&state, &fs_no_dp, &AnalyticalFormat::Parquet, None, 4)
            .await
            .is_err()
    );

    // 2. Materialize in local-only mode with passing assertion -> promoted to "verified" + managed blob!
    let mat_local = materialize_and_verify(
        &state,
        ActorRef::default(),
        "personal",
        &MaterializeRequest {
            sql: "SELECT w.service, w.weight * q.p99_ms AS contrib FROM weights w JOIN live_metrics q ON w.service = q.service".into(),
            slug: Some("service_contrib".into()),
            title: Some("Service Contribution".into()),
            recipe_uri: Some("recipe://ops/service_summary".into()),
            derived_from: vec!["file:///metrics.csv".into()],
            assertions: json!([
                { "type": "min_rows", "value": 1 },
                { "type": "sql_scalar_assert", "sql": "SELECT contrib FROM crystallized_output", "op": ">", "value": 50.0 }
            ]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(mat_local.ok);
    assert_eq!(mat_local.verification_status, "verified");
    assert_eq!(mat_local.row_count, 1);

    // Query the newly crystallized managed_blob Parquet asset right back via DataFusion!
    let q_mat = run_unified_sql(
        &state,
        &UnifiedSqlRequest {
            sql: "SELECT service, contrib FROM service_contribution".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(q_mat.row_count, 1);
    assert_eq!(q_mat.rows[0]["service"], json!("SVC-A"));

    // 3. Configure fs-backed Personal Data Plane and materialize v2 with failing assertion -> "failed" + alert!
    let mut cfg = Config::default();
    cfg.mounts.insert(
        "personal_storage".into(),
        MountConfig {
            backend: "fs".into(),
            bucket: "demo-storage".into(),
            access_mode: "read_write".into(),
            ..MountConfig::default()
        },
    );
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "personal_storage".into(),
        root: dp_dir.path().to_string_lossy().into(),
        mount_sentinel: String::new(),
        share_sync_opendal: false,
        sync_transcripts: false,
        transcript_encryption: kernel_core::config::TranscriptEncryptionMode::Unset,
        sync_tables: true,
        encrypt_tables: false,
        max_cache_gb: 2,
    };
    cfg.save(dir.path()).unwrap();

    let mat_dp = materialize_and_verify(
        &state,
        ActorRef::default(),
        "personal",
        &MaterializeRequest {
            sql: "SELECT service, p99_ms FROM live_metrics".into(),
            slug: Some("service_contrib".into()),
            title: Some("Service Contribution".into()),
            description: Some("Custom v2 description".into()),
            virtual_path: Some("Analytics/Services".into()),
            tags: vec!["ops".into()],
            assertions: json!([{ "type": "min_rows", "value": 99 }]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(!mat_dp.ok);
    assert_eq!(mat_dp.verification_status, "failed");
    assert!(mat_dp
        .storage_location
        .contains("crystallized/service_contrib/v2-"));

    // Re-materialize linked recipe with null assertions (preserves recipe assertions)
    let mat_keep_rcp = materialize_and_verify(
        &state,
        ActorRef::default(),
        "personal",
        &MaterializeRequest {
            sql: "SELECT service, p99_ms FROM live_metrics".into(),
            slug: Some("service_contrib".into()),
            title: Some("Service Contribution".into()),
            recipe_uri: Some("recipe://ops/service_summary".into()),
            assertions: Value::Null,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(mat_keep_rcp.verification_status, "draft");

    // Query the fs:// Personal Data Plane crystallized Parquet asset directly back via DataFusion!
    // First call fetches via fs Data Plane into L3 cache; second call hits staged view path!
    for _ in 0..2 {
        let q_dp = run_unified_sql(
            &state,
            &UnifiedSqlRequest {
                sql: "SELECT COUNT(*) AS n FROM service_contribution".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(q_dp.rows[0]["n"], json!(2));
    }

    // Materialize with no assertions + pre-existing "crystallized" tag + missing recipe_uri -> "draft"
    let mat_draft = materialize_and_verify(
        &state,
        ActorRef::default(),
        "personal",
        &MaterializeRequest {
            sql: "SELECT service, p99_ms FROM live_metrics".into(),
            slug: Some("draft_metrics".into()),
            tags: vec!["crystallized".into()],
            recipe_uri: Some("recipe://nonexistent".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(mat_draft.verification_status, "draft");

    // 4. run_recipe_assertions on target_table, on SQL, null assertions + missing asset, and error when neither supplied
    assert!(run_recipe_assertions(
        &state,
        ActorRef::default(),
        "personal",
        &RunAssertionsRequest::default(),
    )
    .await
    .is_err());

    let rep_empty = run_recipe_assertions(
        &state,
        ActorRef::default(),
        "personal",
        &RunAssertionsRequest {
            target_table: Some("live_metrics".into()),
            asset_id: Some("ast_missing_999".into()),
            assertions: Value::Null,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(rep_empty.ok);
    assert_eq!(rep_empty.verification_status, "draft");

    let rep_pass = run_recipe_assertions(
        &state,
        ActorRef::default(),
        "personal",
        &RunAssertionsRequest {
            target_table: Some("live_metrics".into()),
            asset_id: Some("ast_metrics".into()),
            assertions: json!([
                { "type": "min_rows", "value": 2 },
                { "type": "sql_scalar_assert", "sql": "SELECT COUNT(*) FROM service_contribution", "op": "==", "value": 2.0 }
            ]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(rep_pass.ok);
    assert_eq!(rep_pass.verification_status, "verified");

    let rep_pass_no_asset = run_recipe_assertions(
        &state,
        ActorRef::default(),
        "personal",
        &RunAssertionsRequest {
            target_table: Some("live_metrics".into()),
            assertions: json!([{ "type": "min_rows", "value": 1 }]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(rep_pass_no_asset.ok);
    assert_eq!(rep_pass_no_asset.verification_status, "verified");

    let rep_fail_sql = run_recipe_assertions(
        &state,
        ActorRef::default(),
        "personal",
        &RunAssertionsRequest {
            sql: Some("SELECT service FROM live_metrics".into()),
            recipe_uri: Some("recipe://ops/service_summary".into()),
            assertions: json!([{ "type": "min_rows", "value": 100 }]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(!rep_fail_sql.ok);
    assert_eq!(rep_fail_sql.verification_status, "failed");
}

#[tokio::test]
async fn cloud_prefix_truncation_heterogeneous_csv_crystallized_output_shadowing_and_oversized_cache_staging() {
    use axum::body::Body;
    use axum::http::{header, Method, StatusCode};
    use kernel_core::config::{CredentialsFile, MountCredentials};
    use tokio::net::TcpListener;

    let mock_router = axum::Router::new().fallback(axum::routing::any(
        |method: Method, uri: axum::http::Uri| async move {
            let path = uri
                .path()
                .trim_start_matches('/')
                .trim_start_matches("mock-bkt")
                .trim_start_matches('/');
            let query = uri.query().unwrap_or("");
            if path.is_empty() && query.contains("list-type=2") {
                let xml = if query.contains("prefix=many_csv") {
                    let mut items = String::new();
                    for i in 0..17 {
                        items.push_str(&format!(
                            "<Contents><Key>many_csv/part_{i:02}.csv</Key><LastModified>2026-01-01T00:00:00Z</LastModified><Size>10</Size><ETag>\"m{i}\"</ETag></Contents>"
                        ));
                    }
                    format!(
                        r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>mock-bkt</Name><IsTruncated>false</IsTruncated>{items}</ListBucketResult>"#
                    )
                } else if query.contains("prefix=hetero_csv") {
                    concat!(
                        r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>mock-bkt</Name><IsTruncated>false</IsTruncated>"#,
                        "<Contents><Key>hetero_csv/a.csv</Key><LastModified>2026-01-01T00:00:00Z</LastModified><Size>10</Size><ETag>\"h1\"</ETag></Contents>",
                        "<Contents><Key>hetero_csv/b.csv</Key><LastModified>2026-01-01T00:00:00Z</LastModified><Size>22</Size><ETag>\"h2\"</ETag></Contents>",
                        "</ListBucketResult>"
                    )
                    .to_string()
                } else {
                    r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>mock-bkt</Name><IsTruncated>false</IsTruncated></ListBucketResult>"#.to_string()
                };
                return axum::response::Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "application/xml")
                    .body(Body::from(xml))
                    .unwrap();
            }
            let (etag, data) = if path.starts_with("many_csv/part_") {
                ("\"m0\"", "k,v\nk0,1\n")
            } else if path == "hetero_csv/a.csv" {
                ("\"h1\"", "k,v\nk1,1\n")
            } else if path == "hetero_csv/b.csv" {
                ("\"h2\"", "different_col,other\nx,9\n")
            } else if path == "single_csv/one.csv" {
                ("\"s1\"", "k,v\nk0,42\n")
            } else {
                return axum::response::Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .body(Body::from("not found"))
                    .unwrap();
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
    let dp_root = tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "dp_fs".into(),
        root: dp_root.path().to_string_lossy().to_string(),
        ..Default::default()
    };
    cfg.mounts.insert(
        "dp_fs".into(),
        MountConfig {
            backend: "fs".into(),
            root: dp_root.path().to_string_lossy().to_string(),
            ..Default::default()
        },
    );
    cfg.mounts.insert(
        "mock_s3".into(),
        MountConfig {
            backend: "s3".into(),
            bucket: "mock-bkt".into(),
            region: "us-east-1".into(),
            endpoint: format!("http://{mock_addr}"),
            ..Default::default()
        },
    );
    cfg.save(dir.path()).unwrap();

    let mut creds = CredentialsFile::default();
    creds.mounts.insert(
        "mock_s3".into(),
        MountCredentials {
            access_key_id: "AK".into(),
            secret_access_key: "SK".into(),
            region: "us-east-1".into(),
            endpoint: format!("http://{mock_addr}"),
        },
    );
    creds.save_secure(dir.path()).unwrap();

    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();

    // Create a SQLite table named `crystallized_output` to test #25 shadowing
    store
        .tables_db()
        .create_table(
            "crystallized_output",
            &[
                ColumnDef { name: "k".into(), col_type: "TEXT".into() },
                ColumnDef { name: "v".into(), col_type: "INTEGER".into() },
            ],
        )
        .unwrap();
    let mut bad_row = Map::new();
    bad_row.insert("k".into(), json!("shadow"));
    bad_row.insert("v".into(), json!(999));
    store.tables_db().upsert_rows("crystallized_output", &[bad_row]).unwrap();

    let ts = now_utc_rfc3339();
    let mk_cloud_asset = |id: &str, uri: &str, title: &str, prefix: &str, count: i64| OpPayload::AssetUpsert {
        id: id.into(),
        uri: uri.into(),
        title: title.into(),
        description: String::new(),
        kind: "raw_blob".into(),
        storage_mode: "external".into(),
        source_url: format!("s3://mock-bkt/{prefix}"),
        mount_name: "mock_s3".into(),
        remote_prefix: prefix.into(),
        local_blob_sha256: String::new(),
        mime_type: "text/csv".into(),
        byte_size: 64,
        object_count: count,
        etag: format!("etag-{id}"),
        schema: json!({ "extension_counts": { "csv": count } }),
        descriptor: AssetDescriptor::default(),
        current_version: "v1".into(),
        tags: vec![],
        derived_from: vec![],
        provenance: json!({}),
        verification_status: "verified".into(),
        timestamp: ts.clone(),
    };
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                mk_cloud_asset("ast_many", "s3://mock-bkt/many_csv/", "many_csv", "many_csv/", 17),
                mk_cloud_asset("ast_hetero", "s3://mock-bkt/hetero_csv/", "hetero_csv", "hetero_csv/", 2),
                mk_cloud_asset("ast_single", "s3://mock-bkt/single_csv/one.csv", "single_csv", "single_csv/one.csv", 1),
            ],
        )
        .unwrap();

    // 1. Prefix with >16 objects fails closed when max_cloud_files is NOT explicitly set
    let err_many = run_unified_sql(
        &state,
        &UnifiedSqlRequest {
            sql: "SELECT COUNT(*) AS n FROM many_csv".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(
        err_many.to_string().contains("contains more than 16"),
        "expected fail-closed prefix cap error, got: {err_many}"
    );

    // 2. Explicit max_cloud_files=2 succeeds with truncated=true!
    let sampled = run_unified_sql(
        &state,
        &UnifiedSqlRequest {
            sql: "SELECT COUNT(*) AS n FROM many_csv".into(),
            max_cloud_files: Some(2),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(sampled.truncated, "explicitly sampled prefix must flag truncated=true");
    assert_eq!(sampled.rows[0]["n"], json!(2));

    // 3. Heterogeneous CSV prefix marks truncated=true and materialize_and_verify fails closed!
    let hetero_res = run_unified_sql(
        &state,
        &UnifiedSqlRequest {
            sql: "SELECT COUNT(*) AS n FROM hetero_csv".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(
        hetero_res.truncated,
        "filtered heterogeneous CSV prefix must flag truncated=true"
    );
    let mat_trunc_err = materialize_and_verify(
        &state,
        ActorRef::default(),
        "personal",
        &MaterializeRequest {
            sql: "SELECT k, v FROM hetero_csv".into(),
            slug: Some("hetero_mat".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(
        mat_trunc_err.to_string().contains("cannot materialize from truncated"),
        "expected materialize fail-closed on truncated prefix, got: {mat_trunc_err}"
    );

    // `data put --sql` and `run_recipe_assertions` (sql / target_table / sql_scalar_assert)
    //      MUST also fail closed when any referenced source is truncated!
    {
        use axum::body::Body;
        use axum::http::{header, Method, Request, StatusCode};
        use tower::ServiceExt;
        let app = kernel_daemon::router::build_router(state.clone(), false);
        let req_body = json!({
            "action": "put",
            "target": "@shared/ops/hetero_put",
            "sql": "SELECT k, v FROM hetero_csv"
        });
        let resp = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/data/manage")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(req_body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "data put --sql must reject truncated input"
        );
    }
    assert!(
        run_recipe_assertions(
            &state,
            ActorRef::default(),
            "personal",
            &RunAssertionsRequest {
                sql: Some("SELECT k, v FROM hetero_csv".into()),
                assertions: json!([{ "type": "min_rows", "value": 1 }]),
                ..Default::default()
            },
        )
        .await
        .is_err()
    );
    assert!(
        run_recipe_assertions(
            &state,
            ActorRef::default(),
            "personal",
            &RunAssertionsRequest {
                target_table: Some("hetero_csv".into()),
                assertions: json!([{ "type": "min_rows", "value": 1 }]),
                ..Default::default()
            },
        )
        .await
        .is_err()
    );
    assert!(
        run_recipe_assertions(
            &state,
            ActorRef::default(),
            "personal",
            &RunAssertionsRequest {
                target_table: Some("single_csv".into()),
                assertions: json!([{
                    "type": "sql_scalar_assert",
                    "sql": "SELECT COUNT(*) FROM hetero_csv",
                    "op": ">=",
                    "value": 1
                }]),
                ..Default::default()
            },
        )
        .await
        .is_err()
    );

    // When a SQLite table (`shadow_collision`) already claims the table name, materializing a
    //      crystallized Parquet with the same title MUST allocate `shadow_collision_2` in both Catalog
    //      and `access_recipe` so executing `access_recipe` reads the Parquet (v=42), NOT SQLite (v=999)!
    store
        .tables_db()
        .create_table(
            "shadow_collision",
            &[kernel_store::tables_db::ColumnDef {
                name: "v".into(),
                col_type: "INTEGER".into(),
            }],
        )
        .unwrap();
    let mut srow = Map::new();
    srow.insert("v".into(), json!(999));
    store.tables_db().upsert_rows("shadow_collision", &[srow]).unwrap();
    let mat_col = materialize_and_verify(
        &state,
        ActorRef::default(),
        "personal",
        &MaterializeRequest {
            sql: "SELECT k, v FROM single_csv".into(),
            slug: Some("shadow_collision".into()),
            title: Some("shadow_collision".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let mat_col_ast = store.get_asset(&mat_col.asset_id).unwrap().unwrap();
    assert_eq!(
        mat_col_ast.descriptor.access_recipe,
        "SELECT * FROM shadow_collision_2 LIMIT 50"
    );
    let mat_col_q = run_unified_sql(
        &state,
        &UnifiedSqlRequest {
            sql: mat_col_ast.descriptor.access_recipe.clone(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(mat_col_q.rows[0]["v"], json!(42));

    // 4. Materialize succeeds with single_csv and assertions evaluate against materialized
    //    Parquet `crystallized_output` (v=42), NOT the SQLite shadow table (v=999)!
    let mat_ok = materialize_and_verify(
        &state,
        ActorRef::default(),
        "personal",
        &MaterializeRequest {
            sql: "SELECT k, v FROM single_csv".into(),
            slug: Some("clean_single".into()),
            assertions: json!([{
                "name": "assert_real_materialized_val",
                "type": "sql_scalar_assert",
                "sql": "SELECT v FROM crystallized_output",
                "op": "==",
                "value": 42
            }]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(mat_ok.ok, "materialized assertions should read materialized Parquet, not SQLite shadow table");
    assert_eq!(mat_ok.verification_status, "verified");

    // 5. stage_cached_file_or_bytes falls back cleanly to in-memory bytes when cached_path was evicted
    let evicted_cached = dir.path().join("evicted_cache_file.bin");
    let fallback_view = dir.path().join("views_fallback").join("staged.csv");
    kernel_daemon::analytical::stage_cached_file_or_bytes(
        &evicted_cached,
        Some(b"k,v\nk1,7\n"),
        &fallback_view,
    )
    .unwrap();
    assert_eq!(fs::read(&fallback_view).unwrap(), b"k,v\nk1,7\n");

    mock_srv.abort();
}
