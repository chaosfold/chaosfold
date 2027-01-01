use axum::http::{Method, StatusCode};
use kernel_store::Store;
use serde_json::{json, Value};
use std::fs;
use std::sync::Arc;
use crate::support::call_json;

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_cross_replica_hydration(
    app_b: &axum::Router,
    store_b: &Arc<Store>,
    home_b: &tempfile::TempDir,
    remote_dp: &tempfile::TempDir,
    key_bytes: &[u8; 32],
    now_str: &str,
    inventory_id: &str,
    jdoc_id: &str,
    cryst_ds_id: &str,
    make_dp_cfg: &impl Fn(kernel_core::config::TranscriptEncryptionMode, bool, bool) -> kernel_core::config::Config,
) {
    use kernel_core::config::TranscriptEncryptionMode;
    
    use kernel_core::models::{AssetDescriptor, AssetRecord};
    use kernel_core::ops::{ActorRef, OpPayload};
    
    use kernel_sync::crypto::{generate_key_bytes, resolve_key_path, write_key_file};
    // 6. Verify unified health on Replica B BEFORE hydration (no false-positive `ready`!)
    let (st, b_assets) = call_json(&app_b, Method::GET, "/api/v1/assets?limit=100", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b_assets["health_by_id"][&inventory_id]["status"], "cloud_ready");
    assert_eq!(b_assets["health_by_id"]["ast_unsynced_labeled"]["status"], "other_device");
    assert!(b_assets["health_by_id"]["ast_unsynced_labeled"]["detail"]
        .as_str()
        .unwrap()
        .contains("Node-A"));
    assert_eq!(b_assets["health_by_id"]["ast_unsynced_nolabel"]["status"], "other_device");
    assert_eq!(b_assets["health_by_id"]["ast_same_rep_missing"]["status"], "missing");

    // 7. Verify `access` before hydration NEVER returns dead non-existent paths!
    let (st, acc_pre) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": inventory_id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(acc_pre["local_path"].is_null());
    assert!(acc_pre["next_hint"].as_str().unwrap().contains("--materialize"));

    let (st, acc_lfs_missing) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": "ast_local_fs_a", "subpath": "sub.csv" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(acc_lfs_missing["local_path"].is_null());

    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": "ast_local_fs_a", "subpath": "sub.csv", "materialize": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": "ast_same_rep_missing", "materialize": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 8. Cold-cache `chaosfold view` pre-commit gate on Replica B MUST hydrate sibling `demo_inventory_latest` and block corrupt `demo_telemetry`!
    let (st, bad_telemetry) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/inventory/demo_telemetry",
            "format": "csv",
            "content": format!("service,p99_ms,metric_ts\nSVC-A,-5.0,{0}\nSVC-B,46.0,{0}\n", now_str)
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bad_telemetry["code"], "LINKED_VIEW_ASSERTION_REGRESSION");

    // Valid telemetry update on Replica B passes and live-refreshes `inventory_monitor`!
    let (st, good_telemetry) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/inventory/demo_telemetry",
            "format": "csv",
            "content": format!("service,p99_ms,metric_ts\nSVC-A,130.0,{0}\nSVC-B,47.5,{0}\n", now_str)
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(good_telemetry["linked_views"][0]["status"], "passed");

    // 9. Exact screenshot reproduction: `GET /api/v1/assets/{inventory_id}/content?preview=1` on Replica B (with empty `store/blobs/`)!
    // Clear staged views cache first to prove `asset_content` itself hydrates from Data Plane cleanly
    let _ = fs::remove_dir_all(store_b.hydrated_cache_dir());
    let mut inventory_no_mime = store_b.get_asset(&inventory_id).unwrap().unwrap();
    inventory_no_mime.mime_type = String::new();
    store_b
        .commit_ops(
            ActorRef::default(),
            Some(&inventory_no_mime.scope_id),
            vec![OpPayload::AssetUpsert {
                id: inventory_no_mime.id,
                uri: inventory_no_mime.uri,
                title: inventory_no_mime.title,
                description: inventory_no_mime.description,
                kind: inventory_no_mime.kind,
                storage_mode: inventory_no_mime.storage_mode,
                source_url: inventory_no_mime.source_url,
                mount_name: inventory_no_mime.mount_name,
                remote_prefix: inventory_no_mime.remote_prefix,
                local_blob_sha256: inventory_no_mime.local_blob_sha256,
                mime_type: String::new(),
                byte_size: inventory_no_mime.byte_size,
                object_count: inventory_no_mime.object_count,
                etag: inventory_no_mime.etag,
                schema: inventory_no_mime.schema,
                descriptor: inventory_no_mime.descriptor,
                current_version: inventory_no_mime.current_version,
                tags: inventory_no_mime.tags,
                derived_from: inventory_no_mime.derived_from,
                provenance: inventory_no_mime.provenance,
                verification_status: inventory_no_mime.verification_status,
                timestamp: now_str.to_string(),
            }],
        )
        .unwrap();

    let (st, prev_inventory) = call_json(
        &app_b,
        Method::GET,
        &format!("/api/v1/assets/{}/content?preview=1", inventory_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(prev_inventory["preview_kind"], "table");
    assert_eq!(prev_inventory["row_count"], 2);
    assert_eq!(prev_inventory["rows"][0]["service"], "SVC-A");

    // Once staged in `cache/hydrated/views/`, health reports `ready` and `access (materialize:false)` returns the verified staged file!
    let (st, b_assets_after) = call_json(&app_b, Method::GET, "/api/v1/assets?limit=100", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b_assets_after["health_by_id"][&inventory_id]["status"], "ready");

    let (st, acc_staged) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": inventory_id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(std::path::Path::new(acc_staged["local_path"].as_str().unwrap()).is_file());

    let (st, acc_mat_data) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": inventory_id, "materialize": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(acc_mat_data["materialized"], true);
    assert_eq!(acc_mat_data["cache_hit"], true);

    // Invalid `data://` version on `content` (404) & `access --materialize` (400), plus `jdoc` preview
    let (st, _) = call_json(
        &app_b,
        Method::GET,
        &format!("/api/v1/assets/{}/content?subpath=v999", inventory_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": inventory_id, "subpath": "v999", "materialize": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, prev_jdoc) = call_json(
        &app_b,
        Method::GET,
        &format!("/api/v1/assets/{}/content?preview=1", jdoc_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(prev_jdoc["threshold_band"], 0.05);
    let (st, acc_staged_jdoc) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": jdoc_id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(acc_staged_jdoc["local_path"]
        .as_str()
        .unwrap()
        .ends_with(".json"));

    // 10. `dataset://crystallized/demo_summary`, `fs://` CSV/bin, missing managed, and `table://crystallized/...` preview + materialize!
    let (st, prev_cryst_ds) = call_json(
        &app_b,
        Method::GET,
        &format!("/api/v1/assets/{}/content?preview=1", cryst_ds_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(prev_cryst_ds["preview_kind"], "table");
    assert_eq!(prev_cryst_ds["row_count"], 2);

    let (st, acc_cryst_ds) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": cryst_ds_id, "materialize": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(std::path::Path::new(acc_cryst_ds["local_path"].as_str().unwrap()).is_file());

    let (st, _) = call_json(
        &app_b,
        Method::GET,
        "/api/v1/assets/ast_fs_missing/content?preview=1",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": "ast_fs_missing", "materialize": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app_b,
        Method::GET,
        "/api/v1/assets/ast_same_rep_missing/content?preview=1",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app_b,
        Method::GET,
        "/api/v1/assets/ast_fs_csv/content",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, bin_v) = call_json(
        &app_b,
        Method::GET,
        "/api/v1/assets/ast_fs_bin/content?preview=1",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bin_v["preview_kind"], "binary");

    make_dp_cfg(TranscriptEncryptionMode::Unset, false, false)
        .save(home_b.path())
        .unwrap();

    // Transcript session while Data Plane is disabled -> graceful empty `turns: []`
    let (st, tx_dp_off) = call_json(
        &app_b,
        Method::GET,
        "/api/v1/transcripts/ses_tx_ok",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tx_dp_off["turns"].as_array().unwrap().len(), 0);

    // Re-enable Data Plane with `Unset` transcript encryption
    make_dp_cfg(TranscriptEncryptionMode::Unset, false, true)
        .save(home_b.path())
        .unwrap();

    // Transcript while `Unset` -> empty; switch to `XChaCha20Poly1305` without key -> empty; with wrong key -> empty; with right key -> hydrates turns!
    let (st, tx_unset) = call_json(&app_b, Method::GET, "/api/v1/transcripts/ses_tx_ok", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tx_unset["turns"].as_array().unwrap().len(), 0);

    make_dp_cfg(TranscriptEncryptionMode::XChaCha20Poly1305, true, true)
        .save(home_b.path())
        .unwrap();
    let (st, tx_nokey) = call_json(&app_b, Method::GET, "/api/v1/transcripts/ses_tx_ok", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tx_nokey["turns"].as_array().unwrap().len(), 0);

    let wrong_key = generate_key_bytes();
    write_key_file(&resolve_key_path(home_b.path(), &"sync.key".into()).unwrap(), &wrong_key, true).unwrap();
    let (st, tx_badkey) = call_json(&app_b, Method::GET, "/api/v1/transcripts/ses_tx_ok", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tx_badkey["turns"].as_array().unwrap().len(), 0);

    // Provision real `sync.key`: `ses_tx_ok` hydrates on demand!
    write_key_file(&resolve_key_path(home_b.path(), &"sync.key".into()).unwrap(), &key_bytes, true).unwrap();

    // Missing remote transcript chunk (`ses_tx_gone`) degrades gracefully, while `ses_tx_ok` hydrates all 2 turns on demand!
    let (st, tx_gone_res) =
        call_json(&app_b, Method::GET, "/api/v1/transcripts/ses_tx_gone", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tx_gone_res["turns"].as_array().unwrap().len(), 0);

    let (st, tx_ok_res) =
        call_json(&app_b, Method::GET, "/api/v1/transcripts/ses_tx_ok", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tx_ok_res["turns"].as_array().unwrap().len(), 2);

    // Second read hits already-indexed local SQLite turns cleanly (`pending.is_empty()`)
    let (st, tx_ok_cached) =
        call_json(&app_b, Method::GET, "/api/v1/transcripts/ses_tx_ok", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tx_ok_cached["turns"].as_array().unwrap().len(), 2);

    // Switch to `TranscriptEncryptionMode::None` and verify plaintext `ses_tx_plain` hydrates on demand too,
    // while a corrupt remote plaintext chunk (`ses_tx_gone`) is rejected cleanly without crashing!
    make_dp_cfg(TranscriptEncryptionMode::None, false, true)
        .save(home_b.path())
        .unwrap();
    for ch in store_b.list_transcript_chunks_for_sync().unwrap() {
        if ch.session_id == "ses_tx_gone" {
            let short_h: String = ch.blake3_hash.chars().take(16).collect();
            let dir = remote_dp.path().join("transcripts/ses_tx_gone");
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join(format!("{}-{}.jsonl.zst", ch.chunk_id, short_h)),
                b"corrupt-zst",
            )
            .unwrap();
        }
    }
    let (st, tx_corrupt_res) =
        call_json(&app_b, Method::GET, "/api/v1/transcripts/ses_tx_gone", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tx_corrupt_res["turns"].as_array().unwrap().len(), 0);

    let (st, tx_plain_res) =
        call_json(&app_b, Method::GET, "/api/v1/transcripts/ses_tx_plain", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tx_plain_res["turns"].as_array().unwrap().len(), 1);

    // Also verify external `fs://` health (`NotCloud` fallthrough) and unknown-format HTTP `access --materialize` (`infer_asset_format == None`)
    store_b
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_fs_ext_ref".into(),
                    uri: "asset://ext/fs-ref".into(),
                    title: "ext_fs_ref".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "external".into(),
                    source_url: "fs://ext/sample.csv".into(),
                    mount_name: "ext_fs".into(),
                    remote_prefix: "sample.csv".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/csv".into(),
                    byte_size: 4,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: kernel_core::models::now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_unknown_http".into(),
                    uri: "asset://ext/unknown-bin".into(),
                    title: "unknown_bin".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "external".into(),
                    source_url: "https://example.com/unknown.bin".into(),
                    mount_name: "http".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/octet-stream".into(),
                    byte_size: 4,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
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
    let (st, b_ext_list) = call_json(&app_b, Method::GET, "/api/v1/assets?limit=100", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b_ext_list["health_by_id"]["ast_fs_ext_ref"]["status"], "ready");
    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": "ast_unknown_http", "materialize": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let _ = AssetRecord {
        id: String::new(),
        scope_id: String::new(),
        uri: String::new(),
        title: String::new(),
        description: String::new(),
        kind: String::new(),
        storage_mode: String::new(),
        source_url: String::new(),
        mount_name: String::new(),
        remote_prefix: String::new(),
        local_blob_sha256: String::new(),
        mime_type: String::new(),
        byte_size: 0,
        object_count: 0,
        etag: String::new(),
        schema: Value::Null,
        descriptor: AssetDescriptor::default(),
        current_version: String::new(),
        tags: vec![],
        derived_from: vec![],
        provenance: Value::Null,
        verification_status: String::new(),
        revision: String::new(),
        created_at: String::new(),
        updated_at: String::new(),
    };
}
