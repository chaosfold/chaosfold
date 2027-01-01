//! Permanent regression suite for `kernel-daemon`:
//! - `R13-P0-02`: Ordinary transcript sync preserves different-key encrypted copies;
//!   retiring sweeper refuses to delete the last live copy when no live survivor exists.
//! - `R13-P1-01`: `--rekey` rotates managed Parquet artifacts to a new non-reusable `-{ulid}` remote
//!   key and fails closed (`incomplete = true`) on a replica lacking the local blob.
//! - `R13-P1-14` & `R13-P1-19`: Workstream/Todo HTTP endpoints return exact in-tx revisions and
//!   `WorkstreamLinkedTodos` CAS rejects stale linked-todo membership on cascade/migration.

use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use kernel_core::config::{
    Config, DataPlaneConfig, MountConfig, SyncConfig, SyncEncryptionMode, TranscriptEncryptionMode,
};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::data_plane::{sync_data_plane, DataPlaneRuntime, DataPlaneSyncRequest};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::apply::TX_OBJ_STATE_RETIRING;
use kernel_store::{RevisionCheck, RevisionConflictError, RevisionTarget, Store};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;

async fn req_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if body.is_some() {
        b = b.header("content-type", "application/json");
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

fn write_sync_key_file(home: &Path, raw_key: [u8; 32]) -> std::path::PathBuf {
    use base64::Engine;
    let key_path = home.join("sync.key");
    fs::write(
        &key_path,
        base64::engine::general_purpose::STANDARD.encode(raw_key),
    )
    .unwrap();
    key_path
}

fn configure_encrypted_fs_data_plane(home: &Path, dp_root: &Path, raw_key: [u8; 32]) -> Config {
    let key_path = write_sync_key_file(home, raw_key);
    let mut cfg = Config::default();
    cfg.mounts.insert(
        "local_dp".into(),
        MountConfig {
            backend: "fs".into(),
            root: String::new().into(),
            access_mode: "read_write".into(),
            ..Default::default()
        },
    );
    cfg.sync = SyncConfig {
        encryption: SyncEncryptionMode::XChaCha20Poly1305,
        key_file: key_path.to_string_lossy().to_string().into(),
        ..Default::default()
    };
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "local_dp".into(),
        root: dp_root.to_string_lossy().to_string().into(),
        sync_transcripts: true,
        transcript_encryption: TranscriptEncryptionMode::XChaCha20Poly1305,
        sync_tables: true,
        encrypt_tables: true,
        sync_todo_images: false,
        ..Default::default()
    };
    cfg.save(home).unwrap();
    cfg
}

#[tokio::test]
async fn r13_p0_02_ordinary_sync_keeps_other_key_and_sweeper_requires_live_survivor() {
    let home = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let key_a = [0x11u8; 32];
    let key_b = [0x22u8; 32];
    configure_encrypted_fs_data_plane(home.path(), dp_dir.path(), key_a);

    let store = Arc::new(Store::open(home.path()).unwrap());
    let log_file = home.path().join("r13_p002.jsonl");
    fs::write(
        &log_file,
        "{\"role\":\"user\",\"timestamp\":\"2026-02-13T10:00:00Z\",\"content\":\"multi device rekey check\"}\n",
    )
    .unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &log_file,
            host_hint: "generic",
            session_id_override: Some("ses_r13_p002"),
            workstream_id: None,
            cwd: "/repo",
            repo_root: "/repo",
            actor: ActorRef::default(),
        })
        .unwrap();

    // 1. Upload encrypted under Key A
    let rep1 = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(rep1.transcripts_pushed, 1);
    let objs_a = store.list_transcript_remote_objects("ses_r13_p002").unwrap();
    assert_eq!(objs_a.len(), 1);
    let key_a_remote = objs_a[0].remote_key.clone();
    assert!(dp_dir.path().join(&key_a_remote).is_file());

    // 2. Switch local sync_key to Key B and run ORDINARY sync (`rekey = false`):
    // Key B uploads a new copy, AND Key A's encrypted copy MUST NOT be retired/deleted!
    write_sync_key_file(home.path(), key_b);
    let rep2 = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(rep2.transcripts_pushed, 1);
    assert!(
        dp_dir.path().join(&key_a_remote).is_file(),
        "ordinary sync must NEVER retire/delete another device's encrypted key copy"
    );
    let objs_both = store.list_transcript_remote_objects("ses_r13_p002").unwrap();
    assert_eq!(objs_both.len(), 2);
    let obj_b = objs_both
        .iter()
        .find(|o| o.remote_key != key_a_remote)
        .unwrap()
        .clone();
    assert!(dp_dir.path().join(&obj_b.remote_key).is_file());

    // 3. Mark Key A copy `retiring`, delete Key B's remote blob out-of-band so NO live survivor
    // exists, and run sweeper -> MUST refuse to delete Key A's blob and report `incomplete = true`!
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptRemoteObjectRecorded {
                session_id: "ses_r13_p002".into(),
                chunk_id: objs_a[0].chunk_id.clone(),
                destination_id: objs_a[0].destination_id.clone(),
                remote_key: key_a_remote.clone(),
                blake3_hash: objs_a[0].blake3_hash.clone(),
                encrypted: true,
                state: Some(TX_OBJ_STATE_RETIRING.into()),
                key_fingerprint: Some(objs_a[0].key_fingerprint.clone()),
                timestamp: "2026-02-13T10:05:00Z".into(),
            }],
        )
        .unwrap();
    let saved_b_bytes = fs::read(dp_dir.path().join(&obj_b.remote_key)).unwrap();
    fs::remove_file(dp_dir.path().join(&obj_b.remote_key)).unwrap();

    let rt = DataPlaneRuntime::new();
    let sweep_blocked = rt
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
    assert!(
        sweep_blocked.incomplete,
        "sweeper without a live remote survivor MUST mark report.incomplete = true"
    );
    assert!(
        dp_dir.path().join(&key_a_remote).is_file(),
        "sweeper MUST preserve retiring blob when no live remote survivor exists"
    );

    // 4. Restore Key B's live remote blob -> sweeper now verifies live survivor and deletes Key A!
    fs::write(dp_dir.path().join(&obj_b.remote_key), saved_b_bytes).unwrap();
    let sweep_ok = rt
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
    assert!(!sweep_ok.incomplete);
    assert!(
        !dp_dir.path().join(&key_a_remote).exists(),
        "once a live survivor exists, sweeper should delete the retiring copy"
    );
}

#[tokio::test]
async fn r13_p1_01_rekey_rotates_managed_parquet_to_new_unique_key_and_fails_closed_when_local_missing() {
    let home_a = tempdir().unwrap();
    let home_b = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let key_a = [0x33u8; 32];
    let key_b = [0x44u8; 32];
    configure_encrypted_fs_data_plane(home_a.path(), dp_dir.path(), key_a);
    configure_encrypted_fs_data_plane(home_b.path(), dp_dir.path(), key_b);

    let store_a = Arc::new(Store::open(home_a.path()).unwrap());
    let store_b = Arc::new(Store::open(home_b.path()).unwrap());
    let state_a = AppState::new(store_a.clone(), 0).unwrap();
    let app_a = build_router(state_a, false);

    // Device A writes a managed Parquet dataset encrypted under Key A
    let (st_put, _) = req_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/service_metrics",
            "format": "csv",
            "content": "service,p99_ms\nSVC-1,12.0\nSVC-2,24.0\n"
        })),
    )
    .await;
    assert_eq!(st_put, StatusCode::OK);
    let ast_before = store_a
        .get_asset_by_uri("data://shared/ops/service_metrics")
        .unwrap()
        .unwrap();
    let key_a_remote = ast_before.remote_prefix.clone();
    assert!(!key_a_remote.is_empty());
    assert!(key_a_remote.ends_with(".enc"));
    assert!(dp_dir.path().join(&key_a_remote).is_file());

    // Switch Device A to Key B and run `--rekey` -> MUST upload to a brand-new `-{ulid}` key!
    write_sync_key_file(home_a.path(), key_b);
    let rekey_ok = sync_data_plane(
        &store_a,
        DataPlaneSyncRequest {
            sync_transcripts: Some(false),
            sync_tables: Some(true),
            sync_todo_images: Some(false),
            rekey: true, verify_remote_budget: None, expected_key_fingerprint: None
        },
    )
    .await
    .unwrap();
    assert!(!rekey_ok.incomplete);
    assert_eq!(rekey_ok.tables_pushed, 1);
    let ast_after = store_a
        .get_asset_by_uri("data://shared/ops/service_metrics")
        .unwrap()
        .unwrap();
    let key_b_remote = ast_after.remote_prefix.clone();
    assert_ne!(
        key_b_remote, key_a_remote,
        "rekey MUST publish to a fresh non-reusable remote key"
    );
    assert!(dp_dir.path().join(&key_b_remote).is_file());
    let enc_wire = fs::read(dp_dir.path().join(&key_b_remote)).unwrap();
    let decrypted = kernel_sync::crypto::decrypt_segment(&key_b, &key_b_remote, &enc_wire).unwrap();
    assert_eq!(
        blake3::hash(&decrypted).to_hex().as_str(),
        ast_after.local_blob_sha256
    );

    // Replicate Control Plane ops to Device B (ZERO local blobs) -> `--rekey` MUST fail closed!
    let seg = store_a.seal_wal().unwrap().unwrap();
    store_b.ingest_remote_segments(&[seg]).unwrap();
    let rekey_missing = sync_data_plane(
        &store_b,
        DataPlaneSyncRequest {
            sync_transcripts: Some(false),
            sync_tables: Some(true),
            sync_todo_images: Some(false),
            rekey: true, verify_remote_budget: None, expected_key_fingerprint: None
        },
    )
    .await
    .unwrap();
    assert!(
        rekey_missing.incomplete,
        "rekey on replica missing local blob MUST fail closed with incomplete=true"
    );
    assert_eq!(rekey_missing.skipped_missing_blobs, 1);
    assert_eq!(rekey_missing.tables_pushed, 0);
    assert_eq!(
        store_b
            .get_asset_by_uri("data://shared/ops/service_metrics")
            .unwrap()
            .unwrap()
            .remote_prefix,
        key_b_remote
    );
}

#[tokio::test]
async fn r13_p1_14_and_p1_19_in_tx_receipts_and_workstream_linked_todos_cas() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    // Create workstream & todo via HTTP and assert responses carry exact in-tx revisions.
    let (st_ws, ws_resp) = req_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ws-r13-cas",
            "title": "R13 CAS Stream",
            "goal": "Verify receipts and cascade membership"
        })),
    )
    .await;
    assert_eq!(st_ws, StatusCode::OK);
    let ws_id = ws_resp["workstream"]["id"].as_str().unwrap().to_string();
    let persisted_ws = store.get_workstream_by_id_or_slug(&ws_id).unwrap().unwrap();
    assert_eq!(ws_resp["workstream"]["revision"], json!(persisted_ws.revision));

    let (st_t1, t1_resp) = req_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "First linked todo",
            "workstream_id": ws_id
        })),
    )
    .await;
    assert_eq!(st_t1, StatusCode::OK);
    let t1_id = t1_resp["todo"]["id"].as_str().unwrap().to_string();
    let persisted_t1 = store.get_todo(&t1_id).unwrap().unwrap();
    assert_eq!(t1_resp["todo"]["revision"], json!(persisted_t1.revision));

    // Verify RevisionTarget::WorkstreamLinkedTodos rejects stale linked-todo membership
    // when a concurrent second todo is linked before commit!
    let stale_membership_rev = kernel_store::compute_linked_todos_state_token(&[(
        t1_id.as_str(),
        persisted_t1.status.as_str(),
        persisted_t1.revision.as_str(),
    )]);
    let (st_t2, t2_resp) = req_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Concurrent second linked todo",
            "workstream_id": ws_id
        })),
    )
    .await;
    assert_eq!(st_t2, StatusCode::OK);
    let t2_id = t2_resp["todo"]["id"].as_str().unwrap().to_string();
    let persisted_t2 = store.get_todo(&t2_id).unwrap().unwrap();

    let err = store
        .commit_ops_checked_many(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TimelineAppend {
                id: "tl_r13_test".into(),
                workstream_id: Some(ws_id.clone()),
                todo_id: None,
                kind: "note".into(),
                summary: "should be rejected by stale linked todo membership".into(),
                details: String::new(),
                files: Vec::new(),
                commit_sha: String::new(),
                metadata: json!({}),
                timestamp: "2026-02-13T10:10:00Z".into(),
            }],
            &[RevisionCheck {
                target: RevisionTarget::WorkstreamLinkedTodos(ws_id.clone()),
                expected_revision: stale_membership_rev,
            }],
        )
        .unwrap_err();
    assert!(
        err.downcast_ref::<RevisionConflictError>().is_some(),
        "expected RevisionConflictError on stale WorkstreamLinkedTodos, got: {err}"
    );

    // Also verify status-only mutation on an already-linked todo invalidates WorkstreamLinkedTodos!
    let pre_flip_rev = kernel_store::compute_linked_todos_state_token(&[
        (
            t1_id.as_str(),
            persisted_t1.status.as_str(),
            persisted_t1.revision.as_str(),
        ),
        (
            t2_id.as_str(),
            persisted_t2.status.as_str(),
            persisted_t2.revision.as_str(),
        ),
    ]);
    let (st_flip, _) = req_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "update",
            "id": t1_id,
            "status": "done"
        })),
    )
    .await;
    assert_eq!(st_flip, StatusCode::OK);
    let err_flip = store
        .commit_ops_checked_many(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TimelineAppend {
                id: "tl_r13_flip".into(),
                workstream_id: Some(ws_id.clone()),
                todo_id: None,
                kind: "note".into(),
                summary: "should be rejected by linked todo status flip".into(),
                details: String::new(),
                files: Vec::new(),
                commit_sha: String::new(),
                metadata: json!({}),
                timestamp: "2026-02-13T10:10:30Z".into(),
            }],
            &[RevisionCheck {
                target: RevisionTarget::WorkstreamLinkedTodos(ws_id.clone()),
                expected_revision: pre_flip_rev,
            }],
        )
        .unwrap_err();
    assert!(
        err_flip.downcast_ref::<RevisionConflictError>().is_some(),
        "expected RevisionConflictError after linked todo status flip, got: {err_flip}"
    );

    // Exact current sorted (id, status, revision) token passes cleanly!
    let flipped_t1 = store.get_todo(&t1_id).unwrap().unwrap();
    let exact_rev = kernel_store::compute_linked_todos_state_token(&[
        (
            flipped_t1.id.as_str(),
            flipped_t1.status.as_str(),
            flipped_t1.revision.as_str(),
        ),
        (
            persisted_t2.id.as_str(),
            persisted_t2.status.as_str(),
            persisted_t2.revision.as_str(),
        ),
    ]);
    store
        .commit_ops_checked_many(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TimelineAppend {
                id: "tl_r13_ok".into(),
                workstream_id: Some(ws_id),
                todo_id: None,
                kind: "note".into(),
                summary: "accepted with fresh linked todo membership".into(),
                details: String::new(),
                files: Vec::new(),
                commit_sha: String::new(),
                metadata: json!({}),
                timestamp: "2026-02-13T10:11:00Z".into(),
            }],
            &[RevisionCheck {
                target: RevisionTarget::WorkstreamLinkedTodos(persisted_ws.id),
                expected_revision: exact_rev,
            }],
        )
        .unwrap();
}

#[tokio::test]
async fn h1_seam_01_missing_session_defers_unconditionally_until_purged_tombstone() {
    let home = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let key = [0x33u8; 32];
    configure_encrypted_fs_data_plane(home.path(), dp_dir.path(), key);
    let store = Arc::new(Store::open(home.path()).unwrap());

    // Seed one probe session to discover the exact active Data Plane destination_id
    let probe_log = home.path().join("dest_probe.jsonl");
    fs::write(
        &probe_log,
        "{\"role\":\"user\",\"timestamp\":\"2026-02-14T09:00:00Z\",\"content\":\"probe dest\"}\n",
    )
    .unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &probe_log,
            host_hint: "generic",
            session_id_override: Some("ses_dest_probe"),
            workstream_id: None,
            cwd: "/repo",
            repo_root: "/repo",
            actor: ActorRef::default(),
        })
        .unwrap();
    let _ = sync_data_plane(&store, DataPlaneSyncRequest::default()).await.unwrap();
    let dest_id = store
        .list_transcript_remote_objects("ses_dest_probe")
        .unwrap()[0]
        .destination_id
        .clone();

    // Simulate a partial bootstrap where `transcript_remote_objects` has BOTH an intact uploaded
    // surviving copy AND a `retiring` copy for `ses_missing_local`, while `transcript_sessions`
    // has NO row (`None`) for `ses_missing_local`.
    let remote_retiring_rel = "transcripts/ses_missing_local/chk_1_old.zst.enc";
    let remote_uploaded_rel = "transcripts/ses_missing_local/chk_1_new.zst.enc";
    fs::create_dir_all(dp_dir.path().join("transcripts/ses_missing_local")).unwrap();
    fs::write(dp_dir.path().join(remote_retiring_rel), b"old-retiring-blob").unwrap();
    fs::write(dp_dir.path().join(remote_uploaded_rel), b"new-uploaded-blob").unwrap();

    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                OpPayload::TranscriptRemoteObjectRecorded {
                    session_id: "ses_missing_local".into(),
                    chunk_id: "chk_1".into(),
                    destination_id: dest_id.clone(),
                    remote_key: remote_uploaded_rel.into(),
                    blake3_hash: "1111111111111111".into(),
                    encrypted: false,
                    state: Some("uploaded".into()),
                    key_fingerprint: Some(String::new()),
                    timestamp: "2026-02-14T10:00:00Z".into(),
                },
                OpPayload::TranscriptRemoteObjectRecorded {
                    session_id: "ses_missing_local".into(),
                    chunk_id: "chk_1".into(),
                    destination_id: dest_id,
                    remote_key: remote_retiring_rel.into(),
                    blake3_hash: "1111111111111111".into(),
                    encrypted: false,
                    state: Some(TX_OBJ_STATE_RETIRING.into()),
                    key_fingerprint: Some(String::new()),
                    timestamp: "2026-02-14T10:01:00Z".into(),
                },
            ],
        )
        .unwrap();
    assert!(store.get_transcript_session("ses_missing_local").unwrap().is_none());

    let rt = DataPlaneRuntime::new();
    let deferred = rt
        .sync(
            store.clone(),
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(false),
                sync_todo_images: Some(false),
                rekey: false,
                verify_remote_budget: None,
                expected_key_fingerprint: None,
            },
        )
        .await
        .unwrap();
    assert!(
        deferred.incomplete,
        "SEAM_01: missing transcript_sessions row must set incomplete=true"
    );
    assert!(
        dp_dir.path().join(remote_retiring_rel).is_file(),
        "SEAM_01: retiring remote blob MUST NOT be deleted while session row is absent"
    );
    assert!(
        deferred
            .notes
            .iter()
            .any(|n| n.contains("unresolved locally")),
        "expected unresolved locally deferral note, got: {:?}",
        deferred.notes
    );

    // Once explicit TranscriptSessionPurged tombstone arrives, sweeper deletes retiring copy cleanly!
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptSessionPurged {
                session_id: "ses_missing_local".into(),
                timestamp: "2026-02-14T10:05:00Z".into(),
            }],
        )
        .unwrap();
    assert!(store
        .get_transcript_session("ses_missing_local")
        .unwrap()
        .unwrap()
        .purged);
    let purged_rep = rt
        .sync(
            store.clone(),
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(false),
                sync_todo_images: Some(false),
                rekey: false,
                verify_remote_budget: None,
                expected_key_fingerprint: None,
            },
        )
        .await
        .unwrap();
    assert!(!purged_rep.incomplete);
    assert!(
        !dp_dir.path().join(remote_retiring_rel).is_file(),
        "proven purged tombstone must allow retiring blob cleanup"
    );
}
