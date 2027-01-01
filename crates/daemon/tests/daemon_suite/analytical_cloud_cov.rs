use kernel_core::config::{Config, DataPlaneConfig, MountConfig};
use kernel_core::models::{now_utc_rfc3339, AssetDescriptor};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::analytical::{
    materialize_and_verify, run_recipe_assertions, run_unified_sql, MaterializeRequest, RunAssertionsRequest, UnifiedSqlRequest,
};
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;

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
        root: dp_root.path().to_string_lossy().to_string().into(),
        ..Default::default()
    };
    cfg.mounts.insert(
        "dp_fs".into(),
        MountConfig {
            backend: "fs".into(),
            root: dp_root.path().to_string_lossy().to_string().into(),
            access_mode: "read_write".into(),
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

    // Seed a local CSV asset named `crystallized_output` to test #25 shadowing
    let shadow_out_csv = dir.path().join("crystallized_output.csv");
    fs::write(&shadow_out_csv, "k,v\nshadow,999\n").unwrap();
    let shadow_col_csv = dir.path().join("shadow_collision.csv");
    fs::write(&shadow_col_csv, "v\n999\n").unwrap();

    let ts = now_utc_rfc3339();
    let mk_local_csv = |id: &str, title: &str, path: &std::path::Path| OpPayload::AssetUpsert {
        id: id.into(),
        uri: format!("file://{}", path.display()),
        title: title.into(),
        description: String::new(),
        kind: "raw_blob".into(),
        storage_mode: "external".into(),
        source_url: format!("file://{}", path.display()),
        mount_name: "local_fs".into(),
        remote_prefix: path.to_string_lossy().to_string(),
        local_blob_sha256: String::new(),
        mime_type: "text/csv".into(),
        byte_size: 16,
        object_count: 1,
        etag: format!("etag-{id}"),
        schema: json!({}),
        descriptor: AssetDescriptor::default(),
        current_version: "v1".into(),
        tags: vec![],
        derived_from: vec![],
        provenance: json!({}),
        verification_status: "verified".into(),
        timestamp: "2026-01-01T00:00:00Z".into(),
    };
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
                mk_local_csv("ast_shadow_out", "crystallized_output", &shadow_out_csv),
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

    // When an existing catalog table (`shadow_collision`) already claims the table name, materializing a
    //      crystallized Parquet with the same title MUST allocate `shadow_collision_2` in both Catalog
    //      and `access_recipe` so executing `access_recipe` reads the Parquet (v=42), NOT the older asset (v=999)!
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![mk_local_csv(
                "ast_shadow_col",
                "shadow_collision",
                &shadow_col_csv,
            )],
        )
        .unwrap();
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

    // 6. P1-01 (Hole 2): Explicit `asset#subpath` narrowing over an unversioned cloud prefix
    //    MUST NOT persist asset-wide `verified` onto the prefix asset (`asset_id` supplied),
    //    while standalone assertions without `asset_id` remain allowed!
    let sub_cert_err = run_recipe_assertions(
        &state,
        ActorRef::default(),
        "personal",
        &RunAssertionsRequest {
            target_table: Some("hetero_csv".into()),
            asset_id: Some("ast_hetero".into()),
            assets: vec!["ast_hetero#a.csv".into()],
            assertions: json!([{ "type": "min_rows", "value": 1 }]),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(
        sub_cert_err.to_string().contains("narrowed asset#subpath"),
        "P1-01: narrowed asset#subpath must reject persisting certification onto prefix asset, got: {sub_cert_err}"
    );
    let sub_standalone = run_recipe_assertions(
        &state,
        ActorRef::default(),
        "personal",
        &RunAssertionsRequest {
            target_table: Some("hetero_csv".into()),
            asset_id: None,
            assets: vec!["ast_hetero#a.csv".into()],
            assertions: json!([{ "type": "min_rows", "value": 1 }]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(sub_standalone.ok);

    // 7. S5_01: Cloud asset `#../../` traversal and empty prefix subpath fail closed via ConfinedCloudKey.
    assert!(kernel_daemon::external_assets::ConfinedCloudKey::join(
        "team-alpha/exports/",
        Some("../../private/secrets.parquet")
    )
    .is_err());
    assert!(kernel_daemon::external_assets::ConfinedCloudKey::join(
        "team-alpha/exports/",
        Some("sub\\..\\..\\private")
    )
    .is_err());
    assert!(kernel_daemon::external_assets::ConfinedCloudKey::join(
        "team-alpha/exports/",
        Some("bad\0key")
    )
    .is_err());
    assert_eq!(
        kernel_daemon::external_assets::ConfinedCloudKey::join(
            "team-alpha/exports/",
            Some("part1.parquet")
        )
        .unwrap()
        .as_str(),
        "team-alpha/exports/part1.parquet"
    );
    let traversal_err = run_unified_sql(
        &state,
        &UnifiedSqlRequest {
            sql: "SELECT * FROM hetero_csv".into(),
            assets: vec!["ast_hetero#../../private/secrets.csv".into()],
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(
        traversal_err.to_string().contains(".."),
        "S5_01: expected '..' traversal error, got: {traversal_err}"
    );
    let empty_sub_err = run_unified_sql(
        &state,
        &UnifiedSqlRequest {
            sql: "SELECT * FROM hetero_csv".into(),
            assets: vec!["ast_hetero#".into()],
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(
        empty_sub_err.to_string().contains("non-empty relative subpath"),
        "S5_01: expected non-empty relative subpath error, got: {empty_sub_err}"
    );

    mock_srv.abort();
}

#[tokio::test]
async fn wave_b_f12_stale_hardlink_replacement_empty_etag_revalidation_and_atomic_prefix_staging() {
    use axum::body::Body;
    use axum::http::{header, Method, StatusCode};
    use kernel_core::config::{CredentialsFile, MountCredentials};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;

    // 1. Direct F12 unit regression: stale hard-linked view pointing at a truncated/old inode MUST
    //    be atomically replaced once the cached file heals to a new inode, with zero leftover temps.
    let f12_dir = tempdir().unwrap();
    let cache_gen1 = f12_dir.path().join("cache_gen1.bin");
    let cache_gen2 = f12_dir.path().join("cache_gen2.bin");
    let view_file = f12_dir.path().join("views").join("abc.csv");
    fs::write(&cache_gen1, b"k,v\nk1,100\n").unwrap();
    kernel_daemon::analytical::stage_cached_file_or_bytes(
        &cache_gen1,
        Some(b"k,v\nk1,100\n"),
        &view_file,
    )
    .unwrap();
    assert_eq!(fs::read(&view_file).unwrap(), b"k,v\nk1,100\n");

    // Truncate the shared inode (simulating corrupt cached disk file) while cache heals to gen2!
    fs::write(&cache_gen1, b"k,v\n").unwrap();
    assert_eq!(fs::read(&view_file).unwrap(), b"k,v\n");
    fs::write(&cache_gen2, b"k,v\nk1,100\n").unwrap();
    kernel_daemon::analytical::stage_cached_file_or_bytes(
        &cache_gen2,
        Some(b"k,v\nk1,100\n"),
        &view_file,
    )
    .unwrap();
    assert_eq!(
        fs::read(&view_file).unwrap(),
        b"k,v\nk1,100\n",
        "F12: stale truncated hard-linked view must be atomically replaced"
    );
    // Even same-length different inode on Unix MUST re-link to the healed inode!
    let cache_gen3 = f12_dir.path().join("cache_gen3.bin");
    fs::write(&cache_gen3, b"k,v\nk2,200\n").unwrap();
    kernel_daemon::analytical::stage_cached_file_or_bytes(
        &cache_gen3,
        Some(b"k,v\nk2,200\n"),
        &view_file,
    )
    .unwrap();
    #[cfg(unix)]
    assert_eq!(
        fs::read(&view_file).unwrap(),
        b"k,v\nk2,200\n",
        "F12: same-length different inode must re-link atomically on Unix"
    );
    let view_tmps: Vec<_> = fs::read_dir(view_file.parent().unwrap())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
        .collect();
    assert!(view_tmps.is_empty(), "no sibling temp files may remain: {view_tmps:?}");

    // 2. End-to-end cloud SQL: empty-ETag object MUST bypass L3 cache and never fall back to stale
    //    `asset.etag`, AND heterogeneous CSV prefix directory staging leaves zero `.stage-*` dirs!
    let live_rev = Arc::new(AtomicUsize::new(1));
    let live_rev_srv = live_rev.clone();
    let mock_router = axum::Router::new().fallback(axum::routing::any(
        move |method: Method, uri: axum::http::Uri| {
            let rev_ctr = live_rev_srv.clone();
            async move {
                let path = uri
                    .path()
                    .trim_start_matches('/')
                    .trim_start_matches("mock-bkt")
                    .trim_start_matches('/');
                let query = uri.query().unwrap_or("");
                if path.is_empty() && query.contains("list-type=2") {
                    let xml = concat!(
                        r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>mock-bkt</Name><IsTruncated>false</IsTruncated>"#,
                        "<Contents><Key>pfx/p1.csv</Key><LastModified>2026-01-01T00:00:00Z</LastModified><Size>10</Size><ETag>\"e1\"</ETag></Contents>",
                        "<Contents><Key>pfx/p2.csv</Key><LastModified>2026-01-01T00:00:00Z</LastModified><Size>16</Size><ETag>\"e2\"</ETag></Contents>",
                        "</ListBucketResult>"
                    );
                    return axum::response::Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "application/xml")
                        .body(Body::from(xml))
                        .unwrap();
                }
                if path == "no_etag/live.csv" {
                    let v = rev_ctr.load(Ordering::SeqCst);
                    let data = format!("k,v\nk1,{v}\n");
                    let body = if method == Method::HEAD {
                        Body::empty()
                    } else {
                        Body::from(data.clone())
                    };
                    // Deliberately omit ETag header!
                    return axum::response::Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "text/csv")
                        .header(header::CONTENT_LENGTH, data.len().to_string())
                        .body(body)
                        .unwrap();
                }
                let (etag, data) = if path == "pfx/p1.csv" {
                    ("\"e1\"", "k,v\nk1,10\n")
                } else if path == "pfx/p2.csv" {
                    ("\"e2\"", "other_a,other_b\nx,y\n")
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
            }
        },
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    let mock_srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_router).await;
    });

    let dir = tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.mounts.insert(
        "mock_s3".into(),
        MountConfig {
            backend: "s3".into(),
            bucket: "mock-bkt".into(),
            endpoint: format!("http://{}", mock_addr),
            region: "us-east-1".into(),
            access_mode: "read_only".into(),
            ..Default::default()
        },
    );
    cfg.save(dir.path()).unwrap();
    let mut creds = CredentialsFile::default();
    creds.mounts.insert(
        "mock_s3".into(),
        MountCredentials {
            access_key_id: "test-ak".into(),
            secret_access_key: "test-sk".into(),
            region: "us-east-1".into(),
            endpoint: format!("http://{}", mock_addr),
        },
    );
    creds.save_secure(dir.path()).unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();

    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_live_no_etag".into(),
                    uri: "s3://mock-bkt/no_etag/live.csv".into(),
                    kind: "raw_blob".into(),
                    storage_mode: "external".into(),
                    title: "live_no_etag".into(),
                    description: "Empty ETag cloud CSV".into(),
                    source_url: "s3://mock-bkt/no_etag/live.csv".into(),
                    mount_name: "mock_s3".into(),
                    remote_prefix: "no_etag/live.csv".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/csv".into(),
                    etag: "stale-registered-etag".into(),
                    byte_size: 10,
                    object_count: 1,
                    provenance: json!({}),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    tags: vec![],
                    derived_from: vec![],
                    current_version: "v1".into(),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_pfx_atomic".into(),
                    uri: "s3://mock-bkt/pfx/".into(),
                    kind: "raw_blob".into(),
                    storage_mode: "external".into(),
                    title: "pfx_atomic".into(),
                    description: "Atomic staged prefix CSV".into(),
                    source_url: "s3://mock-bkt/pfx/".into(),
                    mount_name: "mock_s3".into(),
                    remote_prefix: "pfx/".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/csv".into(),
                    etag: "".into(),
                    byte_size: 26,
                    object_count: 2,
                    provenance: json!({}),
                    schema: json!({ "extension_counts": { "csv": 2 } }),
                    descriptor: AssetDescriptor::default(),
                    tags: vec![],
                    derived_from: vec![],
                    current_version: "v1".into(),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();

    let q1 = run_unified_sql(
        &state,
        &UnifiedSqlRequest {
            sql: "SELECT v FROM live_no_etag".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(q1.rows[0]["v"], json!(1));
    assert_eq!(
        state
            .hydrated_cache
            .status(&store, cfg.effective_max_cache_bytes())
            .unwrap()
            .entry_count,
        0,
        "empty-ETag object must never be stored in L3 cache"
    );

    // Mutate remote object (still omitting ETag) -> next SQL MUST observe v=2!
    live_rev.store(2, Ordering::SeqCst);
    let q2 = run_unified_sql(
        &state,
        &UnifiedSqlRequest {
            sql: "SELECT v FROM live_no_etag".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        q2.rows[0]["v"],
        json!(2),
        "empty-ETag cloud object must revalidate live instead of reusing stale asset.etag"
    );

    // Prefix directory view stages atomically after header filtering with zero `.stage-*` leftovers
    let qp1 = run_unified_sql(
        &state,
        &UnifiedSqlRequest {
            sql: "SELECT k, v FROM pfx_atomic".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(qp1.rows.len(), 1);
    assert_eq!(qp1.rows[0]["v"], json!(10));
    assert!(qp1.truncated);

    let views_root = store.hydrated_cache_dir().join("views");
    let stage_leftovers: Vec<_> = fs::read_dir(&views_root)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with(".stage-"))
        .collect();
    assert!(
        stage_leftovers.is_empty(),
        "atomic prefix staging must leave zero .stage-* directories: {stage_leftovers:?}"
    );
    // Corrupt part_0000.csv inside the staged view dir -> re-query MUST repair it without ENOTEMPTY!
    let view_dir = fs::read_dir(&views_root)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .expect("staged prefix view dir");
    fs::write(view_dir.join("part_0000.csv"), b"k,v\n").unwrap();
    let qp2 = run_unified_sql(
        &state,
        &UnifiedSqlRequest {
            sql: "SELECT k, v FROM pfx_atomic".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(qp2.rows.len(), 1);
    assert_eq!(qp2.rows[0]["v"], json!(10));

    mock_srv.abort();
}
