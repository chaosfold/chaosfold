use kernel_core::config::{Config, DataPlaneConfig, MountConfig};
use kernel_core::models::{now_utc_rfc3339, AssetDescriptor, AssetRecord};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::analytical::{
    format_extension, hydrate_cloud_asset_for_sql, infer_asset_format, list_analytical_catalog,
    materialize_and_verify, run_recipe_assertions, run_unified_sql, unique_table_name,
    MaterializeRequest, RunAssertionsRequest, UnifiedSqlRequest,
};
use kernel_daemon::state::AppState;
use kernel_data::{extract_external_sql_tables, AnalyticalFormat};
use kernel_store::Store;
use serde_json::{json, Value};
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

    let tables = extract_external_sql_tables(
        "WITH tmp AS (SELECT * FROM samples), shadow AS (SELECT * FROM shadow) \
         SELECT 'not_a_table' /* another_fake */ FROM tmp JOIN shadow ON 1=1",
    )
    .unwrap();
    assert!(tables.contains("samples"));
    assert!(tables.contains("shadow"));
    assert!(!tables.contains("tmp"));
    assert!(!tables.contains("not_a_table"));
    assert!(!tables.contains("another_fake"));

    assert_eq!(format_extension(&AnalyticalFormat::Parquet), "parquet");
    assert_eq!(format_extension(&AnalyticalFormat::Csv), "csv");
    assert_eq!(format_extension(&AnalyticalFormat::Tsv), "tsv");
    assert_eq!(format_extension(&AnalyticalFormat::Jsonl), "jsonl");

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

    // 1. Seed a managed Parquet `weights` dataset + local CSV asset + a recipe
    let weights_pq = kernel_data::ingest_tabular_bytes_to_parquet(
        b"service,weight\nSVC-A,0.6\n",
        Some("csv"),
        10_000,
        10_000,
    )
    .await
    .unwrap();
    let weights_hash = store.write_managed_blob(&weights_pq.parquet_bytes).unwrap();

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
                    id: "ast_weights_pq".into(),
                    uri: "dataset://test/weights".into(),
                    title: "weights".into(),
                    description: "Managed Parquet weights".into(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: weights_hash.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: weights_pq.parquet_bytes.len() as i64,
                    object_count: 1,
                    etag: "w1".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [{
                            "publication_id": "pub_weights_1",
                            "version": "v1",
                            "kind": "parquet_dataset",
                            "mime_type": "application/vnd.apache.parquet",
                            "blake3": weights_hash,
                            "local_blob_sha256": weights_hash,
                            "byte_size": weights_pq.parquet_bytes.len() as i64
                        }]
                    }),
                    verification_status: "verified".into(),
                    timestamp: "2026-01-01T00:00:00Z".into(),
                },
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

    // P2-01: explicit missing asset_id must fail closed with NotFound rather than silently succeeding
    let missing_err = run_recipe_assertions(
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
    .err()
    .expect("missing explicit asset_id must return NotFound");
    assert!(
        missing_err.to_string().contains("ast_missing_999"),
        "expected missing asset_id in error, got: {missing_err}"
    );

    // Ad-hoc check (no explicit asset_id) with empty assertions stays `draft`
    let rep_empty = run_recipe_assertions(
        &state,
        ActorRef::default(),
        "personal",
        &RunAssertionsRequest {
            target_table: Some("live_metrics".into()),
            asset_id: None,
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
                { "type": "sql_scalar_assert", "sql": "SELECT COUNT(*) FROM live_metrics", "op": "==", "value": 2.0 }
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
            assertions: json!([
                { "type": "min_rows", "value": 1 },
                { "type": "sql_scalar_assert", "sql": "SELECT COUNT(*) FROM service_contribution", "op": "==", "value": 2.0 }
            ]),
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
async fn w2_2_managed_dataset_blake3_self_heal_and_staged_temp_cleanup() {
    use axum::http::StatusCode;
    use kernel_app::dataset::StagedTempFile;
    use kernel_daemon::asset_store::{
        resolve_asset_content_response, resolve_local_asset_path_for_access,
    };

    let dir = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "dp_fs".into(),
        sync_tables: true,
        ..Default::default()
    };
    cfg.mounts.insert(
        "dp_fs".into(),
        MountConfig {
            backend: "fs".into(),
            root: dp_dir.path().to_string_lossy().to_string().into(),
            access_mode: "read_write".into(),
            ..Default::default()
        },
    );
    cfg.save(dir.path()).unwrap();

    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();

    // Seed a valid v2 managed Parquet dataset with both local blob AND remote Data Plane copy.
    let pq = kernel_data::ingest_tabular_bytes_to_parquet(
        b"service,p99_ms\nSVC-A,42.5\n",
        Some("csv"),
        10_000,
        10_000,
    )
    .await
    .unwrap();
    let b3 = blake3::hash(&pq.parquet_bytes).to_hex().to_string();
    let local_sha = store.write_managed_blob(&pq.parquet_bytes).unwrap();
    let remote_rel = format!("artifacts/ops/heal_metrics/v1-{}.parquet", &b3[..16]);
    let remote_abs = dp_dir.path().join(&remote_rel);
    fs::create_dir_all(remote_abs.parent().unwrap()).unwrap();
    fs::write(&remote_abs, &pq.parquet_bytes).unwrap();

    let uri = "data://shared/ops/heal_metrics";
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_heal_metrics".into(),
                uri: uri.into(),
                title: "heal_metrics".into(),
                description: "S5_02 self-heal dataset".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: format!("fs://{}", remote_rel),
                mount_name: "dp_fs".into(),
                remote_prefix: remote_rel.clone(),
                local_blob_sha256: local_sha.clone(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: pq.parquet_bytes.len() as i64,
                object_count: 1,
                etag: format!("blake3:{}", &b3[..16]),
                schema: pq.schema_json.clone(),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({
                    "sql_table": "heal_metrics",
                    "versions": [{
                        "publication_id": "pub_heal_1",
                        "version": "v1",
                        "kind": "structured_dataset",
                        "local_blob_sha256": local_sha,
                        "blake3": b3,
                        "object_key": remote_rel,
                        "source_url": format!("fs://{}", remote_rel),
                        "mount_name": "dp_fs",
                        "mime_type": "application/vnd.apache.parquet",
                        "byte_size": pq.parquet_bytes.len() as i64
                    }]
                }),
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();

    // Corrupt local managed blob on disk (keeping its filename unchanged).
    let local_blob_path = store.managed_blob_path(&local_sha);
    fs::write(&local_blob_path, b"CORRUPTED_LOCAL_BYTES").unwrap();

    // 1. SQL, /content, and /access ALL detect corruption and self-heal from remote Data Plane.
    let sql_res = run_unified_sql(
        &state,
        &UnifiedSqlRequest {
            sql: "SELECT service, p99_ms FROM heal_metrics".into(),
            assets: vec![],
            limit: Some(10),
            engine: None,
            max_cloud_files: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(sql_res.row_count, 1);
    assert_eq!(sql_res.rows[0]["service"], json!("SVC-A"));

    // Corrupt local blob and clear staged cache again, then test /content and /access.
    fs::write(&local_blob_path, b"CORRUPTED_AGAIN").unwrap();
    let _ = fs::remove_dir_all(store.hydrated_cache_dir());
    let ast = store.get_asset(uri).unwrap().unwrap();
    let content_resp = resolve_asset_content_response(&state, &ast, None, true).await;
    assert_eq!(content_resp.status(), StatusCode::OK);
    assert_eq!(content_resp.headers()["vary"], "X-Kernel-Space");

    fs::write(&local_blob_path, b"CORRUPTED_THIRD_TIME").unwrap();
    let _ = fs::remove_dir_all(store.hydrated_cache_dir());
    let access_path = resolve_local_asset_path_for_access(&state, &ast, "", true)
        .await
        .unwrap()
        .expect("self-healed access path");
    assert_eq!(fs::read(&access_path.local_path).unwrap(), pq.parquet_bytes);

    // 2. When remote copy is gone AND local blob is corrupted, reads MUST fail closed and leave
    // the local blob file untouched on disk (never silently serving corrupt bytes or deleting it).
    fs::remove_file(&remote_abs).unwrap();
    fs::write(&local_blob_path, b"STILL_CORRUPT_LAST_COPY").unwrap();
    let _ = fs::remove_dir_all(store.hydrated_cache_dir());
    assert!(run_unified_sql(
        &state,
        &UnifiedSqlRequest {
            sql: "SELECT * FROM heal_metrics".into(),
            assets: vec![],
            limit: Some(10),
            engine: None,
            max_cloud_files: None,
        },
    )
    .await
    .is_err());
    let bad_resp = resolve_asset_content_response(&state, &ast, None, true).await;
    assert_eq!(bad_resp.status(), StatusCode::NOT_FOUND);
    assert!(resolve_local_asset_path_for_access(&state, &ast, "", true)
        .await
        .is_err());
    assert_eq!(
        fs::read(&local_blob_path).unwrap(),
        b"STILL_CORRUPT_LAST_COPY",
        "read path must never destroy the user's last local copy"
    );

    // 3. S5_08: StagedTempFile RAII removes its staged file automatically on drop.
    let tmp_staged = dir.path().join("staged_raii_check.parquet");
    fs::write(&tmp_staged, b"tmp").unwrap();
    {
        let guard = StagedTempFile::new(tmp_staged.clone());
        assert!(guard.path().is_file());
    }
    assert!(!tmp_staged.exists(), "StagedTempFile must remove file on Drop");
}

#[tokio::test]
async fn query_sql_separates_storage_infra_500_from_caller_400_and_data_manage_clears_derived_from() {
    use axum::body::{to_bytes, Body};
    use axum::http::{header, Method, Request, StatusCode};
    use kernel_daemon::router::build_router;
    use tower::ServiceExt;

    async fn call_json(
        app: &axum::Router,
        method: Method,
        uri: &str,
        body: Option<Value>,
        extra_headers: &[(&str, &str)],
    ) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(uri);
        for (k, v) in extra_headers {
            req = req.header(*k, *v);
        }
        let req = match body {
            Some(v) => req
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(v.to_string()))
                .unwrap(),
            None => req.body(Body::empty()).unwrap(),
        };
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
        let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, val)
    }

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. data_manage Option<Vec<String>> derived_from: omit preserves, [] explicitly clears!
    let (st, created) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/demo/lineage_test",
            "content": "service,p99_ms\napi,42\n",
            "format": "csv",
            "derived_from": ["data://shared/demo/upstream_source@v1"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "initial put failed: {created}");
    let ast_v1 = store
        .get_asset_by_uri("data://shared/demo/lineage_test")
        .unwrap()
        .unwrap();
    assert_eq!(
        ast_v1.derived_from,
        vec!["data://shared/demo/upstream_source@v1".to_string()]
    );

    // Update omitting `derived_from` preserves existing lineage.
    let (st, kept) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/demo/lineage_test",
            "content": "service,p99_ms\napi,45\n",
            "format": "csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "omit put failed: {kept}");
    let ast_v2 = store
        .get_asset_by_uri("data://shared/demo/lineage_test")
        .unwrap()
        .unwrap();
    assert_eq!(
        ast_v2.derived_from,
        vec!["data://shared/demo/upstream_source@v1".to_string()]
    );

    // Update passing `"derived_from": []` explicitly clears the last lineage edge.
    let (st, cleared) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/demo/lineage_test",
            "content": "service,p99_ms\napi,48\n",
            "format": "csv",
            "derived_from": []
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "clear put failed: {cleared}");
    let ast_v3 = store
        .get_asset_by_uri("data://shared/demo/lineage_test")
        .unwrap()
        .unwrap();
    assert!(ast_v3.derived_from.is_empty(), "derived_from must be cleared: {:?}", ast_v3.derived_from);

    // 2. Caller SQL syntax / engine mistakes return 400 Bad Request.
    let (st_bad_sql, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "query_sql", "sql": "SELECT FROM ???" })),
        &[],
    )
    .await;
    assert_eq!(st_bad_sql, StatusCode::BAD_REQUEST);

    let (st_bad_eng, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "query_sql", "sql": "SELECT 1", "engine": "duckdb" })),
        &[],
    )
    .await;
    assert_eq!(st_bad_eng, StatusCode::BAD_REQUEST);

    // 3. Storage/SQLite infrastructure failure during SQL source resolution returns 500 (not 400).
    let broken_conn = rusqlite::Connection::open(dir.path().join("cache/index.db")).unwrap();
    broken_conn.execute("DROP TABLE assets", []).unwrap();
    drop(broken_conn);

    let (st_infra, body_infra) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "query_sql", "sql": "SELECT 1 AS ok" })),
        &[],
    )
    .await;
    assert_eq!(
        st_infra,
        StatusCode::INTERNAL_SERVER_ERROR,
        "storage infra failure must return 500, got {st_infra}: {body_infra}"
    );
}
