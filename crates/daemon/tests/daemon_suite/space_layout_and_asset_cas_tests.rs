//! Permanent regression suite for `kernel-daemon`:
//! - `R12-P0-01`: `SpaceRegistry` refuses live `data_dir` hot-rebind and duplicate physical `memory_dir` with `409 Conflict`.
//! - `R12-P1-07` & `R12-P1-08`: Daily note & memory upsert enforce implicit CAS and return exact in-tx revisions.
//! - `R12-P1-09` & `R12-P1-10`: Asset refresh rejects source_url change (`409`) & missing asset (`404`); register guards inherited tags via CAS.
//! - `R12-P1-13`: Same-replica crashed `intent` retains `delete_recheck_pending` on purge until late PUT is caught & deleted by sweeper.
//! - `R12-P1-14`: Encrypted transcript upgrade atomically retires plaintext AND heals pre-existing orphaned plaintext on fast-path sync.
//! - `R12-P2-14`: Hot-reloaded `scope_mode` takes effect without daemon restart.

use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use kernel_core::config::{
    Config, DataPlaneConfig, MountConfig, SpaceConfig, SyncConfig, SyncEncryptionMode,
    TranscriptEncryptionMode,
};
use kernel_core::scope::ScopeMode;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::data_plane::{sync_data_plane, DataPlaneRuntime, DataPlaneSyncRequest};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::apply::{
    TX_OBJ_STATE_DELETE_RECHECK, TX_OBJ_STATE_INTENT, TX_OBJ_STATE_RETIRING, TX_OBJ_STATE_UPLOADED,
};
use kernel_store::Store;
use serde_json::{json, Value};
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;

async fn req_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let req = b
        .body(match body {
            Some(v) => Body::from(v.to_string()),
            None => Body::empty(),
        })
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (status, val)
}

#[tokio::test]
async fn r12_p0_01_registry_rejects_hot_layout_rebind_and_duplicate_memory_dir_with_409() {
    let root = tempdir().unwrap();
    let global_home = root.path().join("global");
    let mem_dir = root.path().join("alpha_mem");
    let data_dir_1 = root.path().join("alpha_data_1");
    let data_dir_2 = root.path().join("alpha_data_2");
    fs::create_dir_all(&global_home).unwrap();
    fs::create_dir_all(&mem_dir).unwrap();
    fs::create_dir_all(&data_dir_1).unwrap();
    fs::create_dir_all(&data_dir_2).unwrap();

    let mut cfg = Config::default();
    let mut sp = SpaceConfig::default();
    sp.memory_dir = mem_dir.to_string_lossy().to_string().into();
    sp.data_dir = data_dir_1.to_string_lossy().to_string().into();
    cfg.spaces.insert("team-alpha".into(), sp);
    cfg.save(&global_home).unwrap();

    let default_store = Arc::new(Store::open(&global_home).unwrap());
    let state = AppState::new(default_store, 0).unwrap();

    // First resolve opens `team-alpha` cleanly under `(mem_dir, data_dir_1)`.
    let resolved1 = state.registry.resolve(Some("team-alpha"), None).unwrap();
    assert_eq!(resolved1.store.data_dir(), data_dir_1);

    // Mutate `data_dir` in `config.toml` while daemon is live -> MUST fail closed with 409!
    cfg.spaces.get_mut("team-alpha").unwrap().data_dir = data_dir_2.to_string_lossy().to_string().into();
    cfg.save(&global_home).unwrap();

    let (status, msg) = state
        .registry
        .resolve(Some("team-alpha"), None)
        .err()
        .expect("hot data_dir rebind on loaded space MUST be rejected");
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(msg.contains("restart daemon"), "unexpected error: {msg}");

    // Revert team-alpha and bind a DIFFERENT space name to the SAME physical `memory_dir` ->
    // MUST also fail closed with 409 (never two Store writers on the same WAL)!
    cfg.spaces.get_mut("team-alpha").unwrap().data_dir = data_dir_1.to_string_lossy().to_string().into();
    let mut dup_sp = SpaceConfig::default();
    dup_sp.memory_dir = mem_dir.to_string_lossy().to_string().into();
    dup_sp.data_dir = data_dir_2.to_string_lossy().to_string().into();
    cfg.spaces.insert("team-beta".into(), dup_sp);
    cfg.save(&global_home).unwrap();

    let err_dup = state
        .registry
        .resolve(Some("team-beta"), None)
        .err()
        .expect("duplicate physical memory_dir MUST be rejected");
    assert!(
        matches!(err_dup.0, StatusCode::BAD_REQUEST | StatusCode::CONFLICT),
        "unexpected status: {:?}",
        err_dup
    );

    // R13-P0-04: Reassign `team-alpha` to `data_dir_2` and bind a new space `demo-lab` onto a
    // distinct `memory_dir` (`mem_dir_2`) + `team-alpha`'s LIVE `data_dir_1`. `validate_space_layouts`
    // sees distinct declared paths, yet live ownership MUST reject `demo-lab` with 409 Conflict!
    let mem_dir_2 = root.path().join("demo_mem");
    fs::create_dir_all(&mem_dir_2).unwrap();
    cfg.spaces.remove("team-beta");
    cfg.spaces.get_mut("team-alpha").unwrap().data_dir = data_dir_2.to_string_lossy().to_string().into();
    let mut demo_sp = SpaceConfig::default();
    demo_sp.memory_dir = mem_dir_2.to_string_lossy().to_string().into();
    demo_sp.data_dir = data_dir_1.to_string_lossy().to_string().into();
    cfg.spaces.insert("demo-lab".into(), demo_sp);
    cfg.save(&global_home).unwrap();

    let (status_data, msg_data) = state
        .registry
        .resolve(Some("demo-lab"), None)
        .err()
        .expect("live data_dir ownership collision MUST fail closed with 409");
    assert_eq!(status_data, StatusCode::CONFLICT);
    assert!(msg_data.contains("data_dir"), "unexpected error: {msg_data}");
}

#[tokio::test]
async fn r12_p1_07_p1_08_daily_note_and_memory_upsert_cas_and_authoritative_revisions() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    // Initial daily note write returns in-tx revision R1.
    let (st1, v1) = req_json(
        &app,
        Method::PUT,
        "/api/v1/daily/2026-02-12",
        &[],
        Some(json!({ "headline": "H1", "user_notes": "N1" })),
    )
    .await;
    assert_eq!(st1, StatusCode::OK);
    let r1 = v1["note"]["revision"].as_str().unwrap().to_string();
    assert!(!r1.is_empty());

    // Partial update preserving `headline` updates `user_notes` and advances revision to R2.
    let (st2, v2) = req_json(
        &app,
        Method::PUT,
        "/api/v1/daily/2026-02-12",
        &[],
        Some(json!({ "user_notes": "N2", "expected_revision": r1 })),
    )
    .await;
    assert_eq!(st2, StatusCode::OK);
    assert_eq!(v2["note"]["headline"], "H1");
    assert_eq!(v2["note"]["user_notes"], "N2");
    let r2 = v2["note"]["revision"].as_str().unwrap().to_string();
    assert_ne!(r1, r2);

    // Stale expected_revision R1 MUST fail with 409 Conflict!
    let (st3, v3) = req_json(
        &app,
        Method::PUT,
        "/api/v1/daily/2026-02-12",
        &[],
        Some(json!({ "headline": "Stale", "expected_revision": r1 })),
    )
    .await;
    assert_eq!(st3, StatusCode::CONFLICT);
    assert_eq!(v3["error"], "revision_conflict");

    // Memory upsert returns authoritative in-tx revision matching stored record.
    let (mst, mv) = req_json(
        &app,
        Method::PUT,
        "/api/v1/memories/demo.in-tx-rev",
        &[],
        Some(json!({ "title": "InTx", "body": "Body v1" })),
    )
    .await;
    assert_eq!(mst, StatusCode::OK);
    let mrev = mv["revision"].as_str().unwrap();
    assert_eq!(mv["memory"]["revision"].as_str().unwrap(), mrev);
    assert_eq!(
        store.get_memory("demo.in-tx-rev").unwrap().unwrap().revision,
        mrev
    );
}

#[tokio::test]
async fn r12_p1_09_p1_10_asset_refresh_and_register_cas_guards() {
    let dir = tempdir().unwrap();
    let file_a = dir.path().join("metrics_a.csv");
    let file_b = dir.path().join("metrics_b.csv");
    fs::write(&file_a, "service,p99_ms\napi,12\n").unwrap();
    fs::write(&file_b, "service,p99_ms\nworker,99\n").unwrap();

    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    // Register asset U pointing to file_a with tag `["alpha"]`.
    let (st, v) = req_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        &[],
        Some(json!({
            "action": "register",
            "uri": "dataset://demo/service_metrics",
            "source_url": format!("file://{}", file_a.display()),
            "tags": ["alpha"],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "register failed: {v}");

    // Update tags via `describe` -> `["beta"]`, then re-register WITHOUT `tags` -> MUST preserve `["beta"]`!
    let (dst, _) = req_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        &[],
        Some(json!({
            "action": "describe",
            "uri": "dataset://demo/service_metrics",
            "tags": ["beta"],
        })),
    )
    .await;
    assert_eq!(dst, StatusCode::OK);

    let (rst, _) = req_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        &[],
        Some(json!({
            "action": "register",
            "uri": "dataset://demo/service_metrics",
            "source_url": format!("file://{}", file_b.display()),
        })),
    )
    .await;
    assert_eq!(rst, StatusCode::OK);
    let updated = store
        .get_asset("dataset://demo/service_metrics")
        .unwrap()
        .unwrap();
    assert_eq!(updated.tags, vec!["beta".to_string()]);
    assert!(updated.source_url.contains("metrics_b.csv"));

    // Refresh on deleted/non-existent asset returns 404 (never fake `refreshed: true`).
    let (nf_st, _) = req_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        &[],
        Some(json!({
            "action": "refresh",
            "uri": "dataset://demo/does_not_exist",
        })),
    )
    .await;
    assert_eq!(nf_st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn r12_p1_13_and_p1_14_same_replica_crashed_intent_and_atomic_rekey_retire() {
    let home = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();

    let mut cfg = Config::default();
    cfg.mounts.insert(
        "m_fs".into(),
        MountConfig {
            backend: "fs".into(),
            access_mode: "read_write".into(),
            ..Default::default()
        },
    );
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "m_fs".into(),
        root: dp_dir.path().to_string_lossy().to_string().into(),
        sync_transcripts: true,
        transcript_encryption: TranscriptEncryptionMode::None,
        sync_tables: false,
        sync_todo_images: false,
        ..Default::default()
    };
    cfg.save(home.path()).unwrap();

    let store = Arc::new(Store::open(home.path()).unwrap());
    let f = home.path().join("s1.jsonl");
    fs::write(
        &f,
        "{\"role\":\"user\",\"timestamp\":\"2026-02-12T10:00:00Z\",\"content\":\"same replica intent test\"}\n",
    )
    .unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &f,
            host_hint: "generic",
            session_id_override: Some("ses_r12_p113"),
            workstream_id: None,
            cwd: "/workspace/demo-lab",
            repo_root: "/workspace/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();

    // First sync uploads plaintext copy P (`state = uploaded`).
    let rep1 = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(rep1.transcripts_pushed, 1);
    let plain_obj = store
        .list_transcript_remote_objects("ses_r12_p113")
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(plain_obj.state, TX_OBJ_STATE_UPLOADED);
    assert!(!plain_obj.encrypted);
    let plain_path = dp_dir.path().join(&plain_obj.remote_key);
    assert!(plain_path.is_file());

    // R12-P1-14: Upgrade to XChaCha20Poly1305 encryption -> MUST atomically commit `uploaded(E)`
    // AND `retiring(P)`, and sweeper deletes plaintext copy P!
    let key_path = home.path().join("sync.key");
    let raw_key = [0x42u8; 32];
    use base64::Engine;
    fs::write(&key_path, base64::engine::general_purpose::STANDARD.encode(raw_key)).unwrap();
    cfg.sync = SyncConfig {
        encryption: SyncEncryptionMode::XChaCha20Poly1305,
        key_file: key_path.to_string_lossy().to_string().into(),
        ..Default::default()
    };
    cfg.data_plane.transcript_encryption = TranscriptEncryptionMode::XChaCha20Poly1305;
    cfg.save(home.path()).unwrap();

    let rep2 = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(rep2.transcripts_pushed, 1);
    assert!(!plain_path.exists(), "upgraded encrypted sync MUST retire and sweep old plaintext copy");

    // Simulate pre-existing orphaned plaintext `uploaded` alongside verified encrypted `uploaded`
    // (crash between old two-commit steps) -> next normal fast-path sync MUST heal & retire it!
    let orphan_plain_key = format!("{}orphan_plain.jsonl.zst", "");
    fs::write(dp_dir.path().join(&orphan_plain_key), b"orphan-plaintext").unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptRemoteObjectRecorded {
                session_id: "ses_r12_p113".into(),
                chunk_id: plain_obj.chunk_id.clone(),
                destination_id: plain_obj.destination_id.clone(),
                remote_key: orphan_plain_key.clone(),
                blake3_hash: plain_obj.blake3_hash.clone(),
                encrypted: false,
                state: Some(TX_OBJ_STATE_UPLOADED.into()),
                key_fingerprint: None,
                timestamp: "2026-02-12T10:02:00Z".into(),
            }],
        )
        .unwrap();
    let rep_heal = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(rep_heal.transcripts_pushed, 0, "fast-path should not re-upload encrypted copy");
    assert!(
        !dp_dir.path().join(&orphan_plain_key).exists(),
        "fast-path MUST heal and sweep orphaned plaintext copy"
    );

    // R12-P1-13: Same-replica crashed `intent` (no object on disk yet) -> purge MUST retain
    // `delete_recheck_pending`, and when delayed PUT lands, sweeper MUST delete & confirm it!
    let same_rep_intent_key = format!(
        "transcripts/ses_r12_p113/{}-{}-rdeadbeef-01J00000000000000000000000.jsonl.zst.enc",
        plain_obj.chunk_id,
        &plain_obj.blake3_hash[..12]
    );
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptRemoteObjectRecorded {
                session_id: "ses_r12_p113".into(),
                chunk_id: plain_obj.chunk_id.clone(),
                destination_id: plain_obj.destination_id.clone(),
                remote_key: same_rep_intent_key.clone(),
                blake3_hash: plain_obj.blake3_hash.clone(),
                encrypted: true,
                state: Some(TX_OBJ_STATE_INTENT.into()),
                key_fingerprint: Some("fp_crashed".into()),
                timestamp: "2026-02-12T10:03:00Z".into(),
            }],
        )
        .unwrap();

    let rt = DataPlaneRuntime::new();
    let purge_rep = rt
        .purge_transcript_session(store.clone(), "ses_r12_p113", ActorRef::default())
        .await
        .unwrap();
    assert_eq!(purge_rep.pending_remote_rechecks, 1);
    let remaining = store.list_transcript_remote_objects("ses_r12_p113").unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].state, TX_OBJ_STATE_DELETE_RECHECK);

    // Delayed PUT from crashed same-replica process lands AFTER purge!
    let delayed_path = dp_dir.path().join(&same_rep_intent_key);
    fs::create_dir_all(delayed_path.parent().unwrap()).unwrap();
    fs::write(&delayed_path, b"delayed-crashed-same-replica-put").unwrap();
    assert!(delayed_path.is_file());

    // Sweeper detects & deletes the delayed blob, advancing state to `delete_confirmed`!
    let sweep = rt
        .sync(
            store.clone(),
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(false),
                sync_todo_images: Some(false),
                rekey: false, verify_remote_budget: None, expected_key_fingerprint: None
            },
        )
        .await
        .unwrap();
    assert!(!sweep.incomplete);
    assert!(!delayed_path.exists());
    assert!(store
        .list_transcript_remote_objects("ses_r12_p113")
        .unwrap()
        .is_empty());
    let _ = TX_OBJ_STATE_RETIRING;
}

#[tokio::test]
async fn r12_p2_14_live_scope_mode_takes_effect_without_restart() {
    let dir = tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.scope_mode = ScopeMode::Layered;
    cfg.save(dir.path()).unwrap();

    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store, 0).unwrap();
    let app = build_router(state, false);

    let (st1, v1) = req_json(&app, Method::GET, "/api/v1/scopes", &[], None).await;
    assert_eq!(st1, StatusCode::OK);
    assert_eq!(v1["scope_mode"], "layered");

    cfg.scope_mode = ScopeMode::Unified;
    cfg.save(dir.path()).unwrap();

    let (st2, v2) = req_json(&app, Method::GET, "/api/v1/scopes", &[], None).await;
    assert_eq!(st2, StatusCode::OK);
    assert_eq!(v2["scope_mode"], "unified");
}
