use http::{Method, StatusCode};
use kernel_core::config::{Config, DataPlaneConfig, MountConfig, TranscriptEncryptionMode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use kernel_sync::crypto::{generate_key_bytes, resolve_key_path, write_key_file};
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use crate::skill_and_data_cov::call_json;

#[tokio::test]
async fn data_put_unchanged_encoding_cold_hydrate_encrypted_materialize_and_json_key_guard() {
    let remote_dp_1 = tempdir().unwrap();
    let remote_dp_2 = tempdir().unwrap();
    let home = tempdir().unwrap();
    let mk_cfg = |dp_root: &std::path::Path, enc_tables: bool| {
        let mut cfg = Config::default();
        cfg.mounts.insert(
            "personal_storage".into(),
            MountConfig {
                backend: "fs".into(),
                access_mode: "read_write".into(),
                ..MountConfig::default()
            },
        );
        cfg.data_plane = DataPlaneConfig {
            mode: "opendal".into(),
            mount_name: "personal_storage".into(),
            root: dp_root.to_string_lossy().to_string().into(),
            mount_sentinel: String::new().into(),
            share_sync_opendal: false,
            sync_transcripts: false,
            transcript_encryption: TranscriptEncryptionMode::None,
            sync_tables: true,
            encrypt_tables: enc_tables,
            max_cache_gb: Some(2),
                    ..Default::default()
        };
        cfg
    };
    mk_cfg(remote_dp_1.path(), false).save(home.path()).unwrap();
    let key_bytes = generate_key_bytes();
    write_key_file(&resolve_key_path(home.path(), &"sync.key".into()).unwrap(), &key_bytes, true).unwrap();

    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // Create workstream for `@ws/*` data targets
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "enc-ws", "title": "Enc WS", "scope_id": "personal" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 1a. `data put --encrypt` followed by identical `data put` WITHOUT `--encrypt`:
    // must preserve encryption, keep ONLY `.parquet.enc` on disk (zero plaintext sibling!), and keep metadata consistent.
    let (st, r1a) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/enc-ws/enc_idemp",
            "encrypt": true,
            "format": "jsonl",
            "content": "{\"a\":1}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "put 1a failed: {}", r1a);
    let (st, r1b) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/enc-ws/enc_idemp",
            "encrypt": false,
            "format": "jsonl",
            "content": "{\"a\":1}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "put 1b failed: {}", r1b);
    let enc_ast = store.get_asset("data://ws/enc-ws/enc_idemp").unwrap().unwrap();
    assert_eq!(enc_ast.provenance["encrypted"], json!(true));
    assert!(enc_ast.remote_prefix.ends_with(".parquet.enc"));
    assert_eq!(enc_ast.provenance["versions"][0]["encrypted"], json!(true));
    assert_eq!(
        enc_ast.provenance["versions"][0]["object_key"].as_str(),
        Some(enc_ast.remote_prefix.as_str())
    );
    let enc_dir = remote_dp_1.path().join("artifacts/ws/enc-ws/enc_idemp");
    let files: Vec<String> = fs::read_dir(&enc_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(files.len(), 1, "must never write a plaintext sibling copy: {:?}", files);
    assert!(files[0].ends_with(".parquet.enc"));

    // 1b. Plain `data put` followed by identical `data put --encrypt`:
    // must upgrade BOTH top-level asset AND `versions[0]` to `.parquet.enc` / `encrypted: true`!
    let (st, r2a) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/enc-ws/up_idemp",
            "encrypt": false,
            "format": "jsonl",
            "content": "{\"a\":2}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "put 2a failed: {}", r2a);
    let (st, r2b) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/enc-ws/up_idemp",
            "encrypt": true,
            "format": "jsonl",
            "content": "{\"a\":2}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "put 2b failed: {}", r2b);
    let up_ast = store.get_asset("data://ws/enc-ws/up_idemp").unwrap().unwrap();
    assert_eq!(up_ast.provenance["encrypted"], json!(true));
    assert!(up_ast.remote_prefix.ends_with(".parquet.enc"));
    assert_eq!(up_ast.provenance["versions"][0]["encrypted"], json!(true));
    assert_eq!(
        up_ast.provenance["versions"][0]["object_key"].as_str(),
        Some(up_ast.remote_prefix.as_str())
    );
    // Also evolve to v2 and repeat identical v2 with `--encrypt` so multi-version unchanged-write
    // updates ONLY v2 while leaving v1's entry intact!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/enc-ws/up_idemp",
            "encrypt": false,
            "format": "jsonl",
            "content": "{\"a\":3}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/enc-ws/up_idemp",
            "encrypt": true,
            "format": "jsonl",
            "content": "{\"a\":3}\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let up_ast_v2 = store.get_asset("data://ws/enc-ws/up_idemp").unwrap().unwrap();
    assert_eq!(up_ast_v2.current_version, "v2");
    assert_eq!(up_ast_v2.provenance["versions"][0]["version"], json!("v1"));
    assert_eq!(up_ast_v2.provenance["versions"][1]["version"], json!("v2"));
    assert_eq!(up_ast_v2.provenance["versions"][1]["encrypted"], json!(true));
    assert_eq!(
        up_ast_v2.provenance["versions"][1]["object_key"].as_str(),
        Some(up_ast_v2.remote_prefix.as_str())
    );

    // 2. Cold `data get` hydrates verified plaintext back into local managed blob so `--rekey` succeeds!
    let enc_blob_path = store.managed_blob_path(&enc_ast.local_blob_sha256);
    fs::remove_file(&enc_blob_path).unwrap();
    assert!(!enc_blob_path.is_file());
    let (st, get_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "data://ws/enc-ws/enc_idemp" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "cold data get failed: {}", get_body);
    let got_path = get_body["local_path"].as_str().unwrap();
    assert!(fs::read(got_path).unwrap().starts_with(b"PAR1"));
    assert!(
        enc_blob_path.is_file(),
        "cold data get must repopulate local managed blob for subsequent --rekey"
    );

    // Switch to remote_dp_2 and run `--rekey` (succeeds completely because managed blob was hydrated!)
    mk_cfg(remote_dp_2.path(), false).save(home.path()).unwrap();
    let rekey_rep = kernel_daemon::data_plane::sync_data_plane(
        &store,
        kernel_daemon::data_plane::DataPlaneSyncRequest {
            sync_transcripts: Some(false),
            sync_tables: Some(true),
            sync_todo_images: Some(false),
            rekey: true, verify_remote_budget: None, expected_key_fingerprint: None
        },
    )
    .await
    .unwrap();
    assert!(!rekey_rep.incomplete);
    assert_eq!(rekey_rep.skipped_missing_blobs, 0);
    assert_eq!(rekey_rep.tables_pushed, 3);

    // 3. `query materialize` with `encrypt_tables = true`: writes `.parquet.enc` + retains local managed blob,
    //    and cold-read across preview, SQL, and `asset access --materialize` decrypts cleanly!
    mk_cfg(remote_dp_2.path(), true).save(home.path()).unwrap();
    let (st, mat_enc) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "slug": "enc_cryst",
            "sql": "SELECT 7 AS answer"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "materialize failed: {}", mat_enc);
    let cryst_ast = store
        .get_asset("dataset://crystallized/enc_cryst")
        .unwrap()
        .unwrap();
    assert_eq!(cryst_ast.kind, "parquet_dataset");
    assert_eq!(cryst_ast.provenance["encrypted"], json!(true));
    assert!(cryst_ast.remote_prefix.ends_with(".parquet.enc"));
    let cryst_blob = store.managed_blob_path(&cryst_ast.local_blob_sha256);
    assert!(cryst_blob.is_file());
    let remote_enc_bytes = fs::read(remote_dp_2.path().join(&cryst_ast.remote_prefix)).unwrap();
    assert!(!remote_enc_bytes.starts_with(b"PAR1"));

    // Simulate cold replica (remove local managed blob + hydrated cache) and verify preview, SQL, and access
    let wipe_local_copy = || {
        let _ = fs::remove_file(&cryst_blob);
        let _ = fs::remove_dir_all(store.hydrated_cache_dir());
    };
    wipe_local_copy();
    let (st, prev_body) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/assets/{}/content?preview=1", cryst_ast.id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "encrypted parquet preview failed: {}", prev_body);
    assert_eq!(prev_body["rows"][0]["answer"], 7);
    assert!(cryst_blob.is_file(), "cold preview must hydrate managed blob");

    wipe_local_copy();
    let (st, sql_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT answer FROM enc_cryst"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "encrypted parquet cold SQL failed: {}", sql_body);
    assert_eq!(sql_body["rows"][0]["answer"], 7);
    assert!(cryst_blob.is_file());

    wipe_local_copy();
    let (st, assert_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "run_assertions",
            "sql": "SELECT 1 AS ok",
            "assertions": [{
                "name": "cold_enc_cryst_scalar",
                "type": "sql_scalar_assert",
                "sql": "SELECT answer FROM enc_cryst",
                "op": "==",
                "value": 7
            }]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "cold sql_scalar_assert failed: {}", assert_body);
    assert_eq!(assert_body["ok"], json!(true));

    wipe_local_copy();
    let (st, acc_cold_nomat) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "dataset://crystallized/enc_cryst",
            "materialize": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(acc_cold_nomat["local_path"].is_null());

    let (st, acc_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "dataset://crystallized/enc_cryst",
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "encrypted parquet access materialize failed: {}", acc_body);
    let mat_path = acc_body["local_path"].as_str().unwrap();
    assert!(fs::read(mat_path).unwrap().starts_with(b"PAR1"));

    // 4. JSON object field name guard rejects `<private>` or secret keys with 422, and Daily Note tags strip `<private>`
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/enc-ws/bad_key_doc",
            "format": "json-doc",
            "content": "{\"<private>secret_key</private>\":\"val\"}"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/enc-ws/bad_secret_key_doc",
            "format": "json-doc",
            "content": format!("{{\"{}1234567890abcdef1234567890abcdef1234\":\"val\"}}", "ghp_")
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, daily_resp) = call_json(
        &app,
        Method::PUT,
        "/api/v1/daily/2026-02-08",
        Some(json!({
            "headline": "Daily guard test",
            "tags": ["public <private>hidden_daily_tag</private> tag"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "daily note failed: {}", daily_resp);
    let saved_tag = daily_resp["note"]["tags"][0].as_str().unwrap();
    assert!(saved_tag.contains("public") && !saved_tag.contains("hidden_daily_tag"));

    // 5. `query materialize` without explicit slug strips `<private>` from title, virtual_path, tags
    //    BEFORE deriving slug/URI/remote folder path and Daily event, and blocks secrets in block mode!
    let (st, mat_priv) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "title": "Clean <private>hidden_mat_title</private> Report",
            "virtual_path": "Metrics/<private>hidden_vp</private>/Daily",
            "tags": ["safe <private>hidden_mat_tag</private>"],
            "sql": "SELECT 9 AS v"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "materialize private failed: {}", mat_priv);
    let mat_uri = mat_priv["asset_uri"].as_str().unwrap();
    assert!(!mat_uri.contains("hidden_mat_title"));
    let mat_ast = store.get_asset(mat_uri).unwrap().unwrap();
    assert!(!mat_ast.title.contains("hidden_mat_title"));
    assert!(!mat_ast.remote_prefix.contains("hidden_mat_title"));
    assert!(!mat_ast.descriptor.virtual_path.contains("hidden_vp"));
    assert!(!mat_ast.tags.join(",").contains("hidden_mat_tag"));
    let tl_events = store
        .list_timeline(None, 20, &kernel_core::scope::ScopeFilter::All)
        .unwrap();
    assert!(
        !serde_json::to_string(&tl_events)
            .unwrap()
            .contains("hidden_mat_title"),
        "daily timeline event must not leak private materialize title"
    );
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "title": format!("Leak {}1234567890abcdef1234567890abcdef1234", "ghp_"),
            "sql": "SELECT 1 AS x"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 6. Warm cached read repairs missing managed blob AND self-heals a corrupted staged cache copy!
    let (st, get_v1) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "data://ws/enc-ws/up_idemp", "version": "v1" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let v1_staged_path = std::path::PathBuf::from(get_v1["local_path"].as_str().unwrap());
    let up_v1_blob_hash = up_ast_v2.provenance["versions"][0]["local_blob_sha256"]
        .as_str()
        .unwrap()
        .to_string();
    let up_v1_blob_path = store.managed_blob_path(&up_v1_blob_hash);
    fs::remove_file(&up_v1_blob_path).unwrap();
    assert!(!up_v1_blob_path.is_file() && v1_staged_path.is_file());
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "data://ws/enc-ws/up_idemp", "version": "v1" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        up_v1_blob_path.is_file(),
        "warm cached read must repopulate missing managed blob"
    );
    // Corrupt staged file -> next read removes bad staged file and re-stages intact PAR1
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&v1_staged_path, fs::Permissions::from_mode(0o644)).unwrap();
    }
    fs::write(&v1_staged_path, b"corrupted_staged").unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "data://ws/enc-ws/up_idemp", "version": "v1" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(fs::read(&v1_staged_path).unwrap().starts_with(b"PAR1"));

    // 6b. Truncated/corrupted local managed blob: `data get` detects BLAKE3 mismatch, removes the damaged
    //     local blob, and recovers intact PAR1 from remote Data Plane (or fails closed when no remote exists)!
    let intact_v1_bytes = fs::read(&up_v1_blob_path).unwrap();
    let _ = fs::remove_file(&v1_staged_path);
    fs::write(&up_v1_blob_path, &intact_v1_bytes[..16]).unwrap();
    let (st, get_healed) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "data://ws/enc-ws/up_idemp", "version": "v1" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "managed blob remote self-heal failed: {}", get_healed);
    assert_eq!(fs::read(&v1_staged_path).unwrap(), intact_v1_bytes);
    assert_eq!(fs::read(&up_v1_blob_path).unwrap(), intact_v1_bytes);

    // 6c. Downloaded `hydrated_cache` hit integrity: withhold managed blob and truncate the isolated
    //     staged/cache file to half length -> next `data get` MUST evict damaged cache hit, re-fetch
    //     from remote Data Plane, and return intact full bytes + regenerate managed blob!
    fs::remove_file(&up_v1_blob_path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&v1_staged_path, fs::Permissions::from_mode(0o644)).unwrap();
    }
    fs::write(&v1_staged_path, &intact_v1_bytes[..intact_v1_bytes.len() / 2]).unwrap();
    let (st, get_cache_healed) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "data://ws/enc-ws/up_idemp", "version": "v1" })),
        &[],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "corrupted hydrated_cache hit self-heal failed: {}",
        get_cache_healed
    );
    assert_eq!(fs::read(&v1_staged_path).unwrap(), intact_v1_bytes);
    assert_eq!(fs::read(&up_v1_blob_path).unwrap(), intact_v1_bytes);

    // 6d. Local-only artifact (Data Plane disabled -> no remote copy) with modified managed blob
    //     (e.g. valid parseable JSON with trailing newline) -> `data get` MUST fail closed (HTTP 400)
    //     AND preserve the user's last local copy untouched on disk!
    let saved_dp_cfg = store.live_config();
    let mut local_only_cfg = saved_dp_cfg.clone();
    local_only_cfg.data_plane.mode = "local".into();
    local_only_cfg.save(home.path()).unwrap();
    let (st, put_local_only) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://ws/enc-ws/local_only_corrupt",
            "format": "json-doc",
            "content": "{\"safe\":true}"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "local_only_corrupt put failed: {}", put_local_only);
    let local_only_ast = store
        .get_asset("data://ws/enc-ws/local_only_corrupt")
        .unwrap()
        .unwrap();
    let local_only_blob = store.managed_blob_path(&local_only_ast.local_blob_sha256);
    fs::write(&local_only_blob, b"{\"safe\":true}\n").unwrap();
    let (st, corrupt_get_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "data://ws/enc-ws/local_only_corrupt" })),
        &[],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::BAD_REQUEST,
        "corrupted local-only blob must fail closed: {}",
        corrupt_get_err
    );
    assert!(
        local_only_blob.is_file(),
        "failed read MUST NOT delete the only remaining local managed blob"
    );
    assert_eq!(fs::read(&local_only_blob).unwrap(), b"{\"safe\":true}\n");
    saved_dp_cfg.save(home.path()).unwrap();

    // 7. Version-specific `asset access --subpath` without `--materialize`:
    //    missing v1 local files returns `local_path: null` (NEVER v2's path!), unknown `v99` returns 400!
    fs::remove_file(&up_v1_blob_path).unwrap();
    fs::remove_file(&v1_staged_path).unwrap();
    let (st, acc_v1_miss) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "data://ws/enc-ws/up_idemp",
            "subpath": "v1",
            "materialize": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "access missing v1 failed: {}", acc_v1_miss);
    assert!(
        acc_v1_miss["local_path"].is_null(),
        "missing v1 must not fall back to v2 local path: {}",
        acc_v1_miss
    );

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "data://ws/enc-ws/up_idemp",
            "subpath": "v99",
            "materialize": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}
