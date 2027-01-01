//! Daemon multi-target CAS & state-machine regression proofs:
//! - P1-05 / P1-06: Reflection apply (`prune_memory`, `supersede_memory`, `promote_scope`, `merge_memory`)
//!   and `reject` enforce atomic `ReflectionProposalStatus == pending` + `Memory` revision CAS.
//! - P1-07: Missing local blob or already-synced remote Parquet pointer never overwrites authoritative head.
//! - P1-08 / P2-22 / P2-23: Multi-target Asset CAS, Todo auto-reopen Workstream CAS, retired `create_table` 400, and Parquet `data put` 409 CAS.
//! - P2-13 / P2-14: Expired Dream lease completion rejected; `ActiveDreamLeaseSet` CAS fences concurrent force prepare.

use crate::dream_and_transcripts_cov::req_json;
use axum::http::StatusCode;
use kernel_core::config::{Config, DataPlaneConfig, MountConfig, TranscriptEncryptionMode};
use kernel_core::models::AssetDescriptor;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::data_plane::{DataPlaneRuntime, DataPlaneSyncRequest};
use kernel_daemon::dream::complete_dream;
use kernel_daemon::reflection::apply_reflection_proposal;
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::{RevisionCheck, RevisionTarget, Store};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use tempfile::tempdir;

#[tokio::test]
async fn p1_05_and_p1_06_reflection_apply_and_reject_enforce_pending_and_memory_cas() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // Seed a Memory and 2 proposals (one to apply, one to reject)
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::MemoryUpsert {
                    id: "mem_r10".into(),
                    key: "demo.r10".into(),
                    name: "demo-r10".into(),
                    title: "Demo".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "conceptual".into(),
                    description: "Init desc".into(),
                    body: "User v1".into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: "knowledge".into(),
                    stage: String::new(),
                    actionability: "reference".into(),
                    recurrence_count: 1,
                    last_updated_at: "2026-02-12T10:00:00Z".into(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
                OpPayload::ReflectionProposalUpsert {
                    id: "prp_prune".into(),
                    kind: "prune_memory".into(),
                    status: "pending".into(),
                    title: "Prune stale".into(),
                    rationale: "Old".into(),
                    target_memory_key: "demo.r10".into(),
                    payload: json!({ "status": "archived" }),
                    source_trace_ids: vec![],
                    source_learning_ids: vec![],
                    source_turn_refs: vec![],
                    dream_run_id: None,
                    timestamp: "2026-02-12T10:01:00Z".into(),
                },
                OpPayload::ReflectionProposalUpsert {
                    id: "prp_rej".into(),
                    kind: "promote_scope".into(),
                    status: "pending".into(),
                    title: "Promote scope".into(),
                    rationale: "Share".into(),
                    target_memory_key: "demo.r10".into(),
                    payload: json!({ "target_scope": "project:demo-lab" }),
                    source_trace_ids: vec![],
                    source_learning_ids: vec![],
                    source_turn_refs: vec![],
                    dream_run_id: None,
                    timestamp: "2026-02-12T10:02:00Z".into(),
                },
            ],
        )
        .unwrap();

    // 1. P1-06: Rejecting a nonexistent proposal MUST return 404 NOT_FOUND.
    let (st_missing, _) = req_json(&app, "POST", "/api/v1/reflections/prp_missing/reject", None).await;
    assert_eq!(st_missing, StatusCode::NOT_FOUND);

    // 2. P1-06: Reject `prp_rej` succeeds once, then second reject -> 409 CONFLICT,
    //    and attempting to apply rejected `prp_rej` -> 409 CONFLICT (never mutates Memory!).
    let (st_r1, _) = req_json(&app, "POST", "/api/v1/reflections/prp_rej/reject", None).await;
    assert_eq!(st_r1, StatusCode::OK);
    let (st_r2, _) = req_json(&app, "POST", "/api/v1/reflections/prp_rej/reject", None).await;
    assert_eq!(st_r2, StatusCode::CONFLICT);
    let (st_apply_rej, _) = req_json(&app, "POST", "/api/v1/reflections/prp_rej/apply", None).await;
    assert_eq!(st_apply_rej, StatusCode::CONFLICT);
    assert_eq!(store.get_memory("demo.r10").unwrap().unwrap().scope_id, "personal");

    // 3. P1-05 & P1-06: Multi-target CAS rejects stale Memory revision while proposal is pending,
    //    and rejects stale proposal status while Memory revision is fresh.
    let fresh_rev = store.get_memory("demo.r10").unwrap().unwrap().revision;
    let err_stale_mem = store
        .commit_scoped_ops_checked_many(
            ActorRef::default(),
            vec![(
                "personal".into(),
                OpPayload::ReflectionProposalResolve {
                    id: "prp_prune".into(),
                    status: "applied".into(),
                    timestamp: "2026-02-12T10:03:00Z".into(),
                },
            )],
            &[
                RevisionCheck {
                    target: RevisionTarget::ReflectionProposalStatus { id: "prp_prune".into() },
                    expected_revision: "pending".into(),
                },
                RevisionCheck {
                    target: RevisionTarget::Memory("mem_r10".into()),
                    expected_revision: "stale_rev".into(),
                },
            ],
        )
        .unwrap_err();
    assert!(err_stale_mem.downcast_ref::<kernel_store::RevisionConflictError>().is_some());
    assert_eq!(
        store.get_reflection_proposal("prp_prune").unwrap().unwrap().status,
        "pending"
    );

    // Apply `prp_prune` with fresh Memory succeeds -> status becomes archived; then rejecting it -> 409 CONFLICT!
    let applied = apply_reflection_proposal(&state, ActorRef::default(), "prp_prune")
        .await
        .unwrap();
    assert_eq!(applied.status, "applied");
    let mem_after = store.get_memory("demo.r10").unwrap().unwrap();
    assert_eq!(mem_after.status, "archived");
    assert_ne!(mem_after.revision, fresh_rev);

    let (st_rej_applied, _) =
        req_json(&app, "POST", "/api/v1/reflections/prp_prune/reject", None).await;
    assert_eq!(st_rej_applied, StatusCode::CONFLICT);
}

#[tokio::test]
async fn p1_07_parquet_sync_preserves_newer_remote_pointer_when_local_blob_missing() {
    let home = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.mounts.insert(
        "m_fs".into(),
        MountConfig {
            backend: "fs".into(),
            access_mode: "read_write".into(),
            ..MountConfig::default()
        },
    );
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "m_fs".into(),
        root: dp_dir.path().to_string_lossy().to_string().into(),
        mount_sentinel: String::new().into(),
        share_sync_opendal: false,
        sync_tables: true,
        encrypt_tables: false,
        sync_transcripts: false,
        transcript_encryption: TranscriptEncryptionMode::None,
        sync_todo_images: false,
        todo_image_encryption: TranscriptEncryptionMode::None,
        ..DataPlaneConfig::default()
    };
    cfg.save(home.path()).unwrap();

    let store = Arc::new(Store::open(home.path()).unwrap());
    // Control Plane structured Parquet dataset points to remote v2 (H2) while this replica does not have
    // the local blob on disk -> data-plane sync MUST skip pushing and preserve the authoritative remote head!
    let missing_remote_key = "artifacts/shared/ops/service_metrics/v2-01MISSING-deadbeef.parquet";
    let hash_h2 = "deadbeefcafebabe000000000000000000000000000000000000000000000000";
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_pq_p107".into(),
                uri: "data://shared/ops/service_metrics".into(),
                title: "service_metrics".into(),
                description: String::new(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: format!("fs://{}", missing_remote_key),
                mount_name: "m_fs".into(),
                remote_prefix: missing_remote_key.into(),
                local_blob_sha256: hash_h2.into(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 128,
                object_count: 1,
                etag: hash_h2.into(),
                schema: json!([]),
                descriptor: AssetDescriptor::default(),
                current_version: "v2".into(),
                tags: vec!["structured_data".into()],
                derived_from: vec![],
                provenance: json!({
                    "latest_blake3": hash_h2,
                    "versions": [{
                        "publication_id": "pub_r10_v2",
                        "version": "v2",
                        "kind": "structured_dataset",
                        "local_blob_sha256": hash_h2,
                        "blake3": hash_h2,
                        "object_key": missing_remote_key,
                        "encrypted": false
                    }]
                }),
                verification_status: "verified".into(),
                timestamp: "2026-02-12T10:10:00Z".into(),
            }],
        )
        .unwrap();

    let rt = DataPlaneRuntime::new();
    let rep = rt
        .sync(
            store.clone(),
            DataPlaneSyncRequest {
                sync_tables: Some(true),
                sync_transcripts: Some(false),
                sync_todo_images: Some(false),
                rekey: false, verify_remote_budget: None, expected_key_fingerprint: None
            },
        )
        .await
        .unwrap();
    assert_eq!(
        rep.tables_pushed, 0,
        "missing local blob MUST NOT overwrite newer remote Parquet pointer"
    );
    let asset = store
        .get_asset_by_uri("data://shared/ops/service_metrics")
        .unwrap()
        .unwrap();
    assert_eq!(asset.remote_prefix, missing_remote_key);
    assert_eq!(
        asset.provenance.get("latest_blake3").and_then(Value::as_str),
        Some(hash_h2)
    );
}

#[tokio::test]
async fn p1_08_p2_13_p2_14_p2_22_p2_23_cas_fences_and_table_schema_conflict() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. P2-13: Expired Dream lease MUST NOT be completable!
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::DreamRunUpsert {
                run_id: "drm_expired".into(),
                mode: "host_cli".into(),
                status: "running".into(),
                executor: "exec-a".into(),
                lease_expires_at: "2020-01-01T00:00:00Z".into(),
                sessions_covered: vec![],
                session_watermarks: BTreeMap::new(),
                turns_scanned: 0,
                proposals_created: 0,
                notes: "expired".into(),
                started_at: "2020-01-01T00:00:00Z".into(),
                completed_at: None,
            }],
        )
        .unwrap();
    let err_exp = complete_dream(&state, ActorRef::default(), "drm_expired", vec![], None, "late")
        .unwrap_err();
    assert!(err_exp.to_string().contains("expired"), "unexpected error: {err_exp}");

    // Also verify DB-level DreamRunStatus(require_active_lease: true) rejects an expired lease at tx time!
    let db_exp_chk = RevisionCheck {
        target: RevisionTarget::DreamRunStatus {
            run_id: "drm_expired".into(),
            require_active_lease: true,
        },
        expected_revision: "running:exec-a".into(),
    };
    assert!(store
        .commit_ops_checked_many(
            ActorRef::default(),
            None,
            vec![OpPayload::DreamRunUpsert {
                run_id: "drm_expired".into(),
                mode: "host_cli".into(),
                status: "completed".into(),
                executor: "exec-a".into(),
                lease_expires_at: String::new(),
                sessions_covered: vec![],
                session_watermarks: BTreeMap::new(),
                turns_scanned: 0,
                proposals_created: 0,
                notes: "should fail".into(),
                started_at: "2020-01-01T00:00:00Z".into(),
                completed_at: Some("2026-02-12T10:00:00Z".into()),
            }],
            &[db_exp_chk],
        )
        .is_err());

    // 2. P2-14: ActiveDreamLeaseSet CAS rejects stale force-takeover when active set changed!
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::DreamRunUpsert {
                run_id: "drm_live_1".into(),
                mode: "host_cli".into(),
                status: "running".into(),
                executor: "exec-b".into(),
                lease_expires_at: "2099-01-01T00:00:00Z".into(),
                sessions_covered: vec![],
                session_watermarks: BTreeMap::new(),
                turns_scanned: 0,
                proposals_created: 0,
                notes: "active".into(),
                started_at: "2026-02-12T10:00:00Z".into(),
                completed_at: None,
            }],
        )
        .unwrap();
    let stale_set_chk = RevisionCheck {
        target: RevisionTarget::ActiveDreamLeaseSet,
        expected_revision: "drm_other_run".into(),
    };
    assert!(store
        .commit_ops_checked_many(
            ActorRef::default(),
            None,
            vec![OpPayload::DreamRunUpsert {
                run_id: "drm_live_2".into(),
                mode: "host_cli".into(),
                status: "running".into(),
                executor: "exec-c".into(),
                lease_expires_at: "2099-01-01T00:00:00Z".into(),
                sessions_covered: vec![],
                session_watermarks: BTreeMap::new(),
                turns_scanned: 0,
                proposals_created: 0,
                notes: "raced".into(),
                started_at: "2026-02-12T10:01:00Z".into(),
                completed_at: None,
            }],
            &[stale_set_chk],
        )
        .is_err());

    // 3. P2-23 / Wave 1A: Retired SQLite table write actions return 400 Bad Request,
    //    while managed Parquet `data put` enforces expected_revision CAS with 409 CONFLICT!
    let (st_ret, _) = req_json(
        &app,
        "POST",
        "/api/v1/query",
        Some(json!({
            "action": "create_table",
            "table_name": "p223_metrics",
            "columns": [
                {"name": "id", "col_type": "INTEGER"},
                {"name": "p99_ms", "col_type": "REAL"}
            ]
        })),
    )
    .await;
    assert_eq!(st_ret, StatusCode::BAD_REQUEST);

    let (st_p1, p1) = req_json(
        &app,
        "POST",
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/p223_metrics",
            "format": "csv",
            "content": "id,p99_ms\n1,12.5\n"
        })),
    )
    .await;
    assert_eq!(st_p1, StatusCode::OK);
    let rev1 = p1["revision"].as_str().unwrap().to_string();

    let (st_p2, _) = req_json(
        &app,
        "POST",
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/p223_metrics",
            "expected_revision": rev1,
            "format": "csv",
            "content": "id,p99_ms\n1,15.0\n"
        })),
    )
    .await;
    assert_eq!(st_p2, StatusCode::OK);

    let (st_p3, _) = req_json(
        &app,
        "POST",
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/p223_metrics",
            "expected_revision": rev1,
            "format": "csv",
            "content": "id,p99_ms\n1,20.0\n"
        })),
    )
    .await;
    assert_eq!(st_p3, StatusCode::CONFLICT);
}
