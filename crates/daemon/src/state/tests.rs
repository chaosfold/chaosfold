use super::*;
use anyhow::Result;
use axum::http::StatusCode;
use kernel_core::config::Config;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::space::resolve_space_paths;
use kernel_store::Store;
use kernel_sync::SyncStatus;
use std::fs;
use std::sync::Arc;
use tempfile::TempDir;

fn sample_mem(id: &str, key: &str, title: &str) -> OpPayload {
    OpPayload::MemoryUpsert {
        id: id.into(),
        key: key.into(),
        name: key.into(),
        title: title.into(),
        layer: "semantic".into(),
        status: "active".into(),
        is_init: false,
        freshness_profile: "conceptual".into(),
        description: "desc".into(),
        body: "body".into(),
        base_op_id: String::new(),
        causality: None,
        pattern_key: String::new(),
        component: String::new(),
        kind: "rule".into(),
        stage: String::new(),
        actionability: String::new(),
        recurrence_count: 1,
        last_updated_at: "2026-01-16T00:00:00Z".into(),
        last_confirmed_at: None,
        verification_status: "verified".into(),
        provenance: serde_json::Value::Null,
    }
}

#[test]
fn daily_citation_buffer_dedup_caps_rollover_and_idle_seal() {
    let tmp = TempDir::new().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    store
        .commit_ops(
            ActorRef {
                kind: "agent".into(),
                client: "test".into(),
                session_id: None,
            },
            Some("personal"),
            vec![
                sample_mem("01MEM_A", "alpha.one", "Alpha One"),
                sample_mem("01MEM_B", "alpha.two", "Alpha Two"),
                sample_mem("01MEM_C", "alpha.three", "Alpha Three"),
            ],
        )
        .unwrap();
    store.seal_wal().unwrap();
    assert_eq!(store.wal_op_count(), 0);

    // 1. Empty flush / invalid inputs are safe no-ops
    assert_eq!(DailyCitationBuffer::default().pending_count(), 0);
    let buf = DailyCitationBuffer::with_limits(2, 3);
    assert_eq!(buf.flush(&store), 0);
    buf.record_cli_get(&store, "   ", "2026-01-17T10:00:00Z");
    buf.record_cli_get(&store, "alpha.one", "bad-ts");
    assert_eq!(buf.pending_count(), 0);

    // 2. Duplicate same-day reads deduplicate; max_daily_seen=2 caps the 3rd distinct key
    buf.record_cli_get(&store, "alpha.one", "2026-01-17T10:00:00Z");
    buf.record_cli_get(&store, "alpha.one", "2026-01-17T11:00:00Z");
    assert_eq!(buf.pending_count(), 1);
    buf.record_cli_get(&store, "alpha.two", "2026-01-17T12:00:00Z");
    buf.record_cli_get(&store, "alpha.three", "2026-01-17T13:00:00Z");
    assert_eq!(buf.pending_count(), 2);
    assert_eq!(store.wal_op_count(), 0);

    // 3. UTC day rollover flushes previous day's pending keys and resets seen_hashes
    buf.record_cli_get(&store, "alpha.three", "2026-01-18T01:00:00Z");
    assert_eq!(buf.pending_count(), 1);
    assert_eq!(store.wal_op_count(), 1);
    assert_eq!(store.graph().nodes_by_key["alpha.one"].citation_days, 1);
    assert_eq!(buf.flush(&store), 1);
    assert_eq!(store.graph().nodes_by_key["alpha.three"].citation_days, 1);

    // 4. Threshold auto-flush (threshold = 2)
    let thresh_buf = DailyCitationBuffer::with_limits(10, 2);
    thresh_buf.record_cli_get(&store, "alpha.one", "2026-01-19T09:00:00Z");
    assert_eq!(thresh_buf.pending_count(), 1);
    thresh_buf.record_cli_get(&store, "alpha.two", "2026-01-19T09:05:00Z");
    assert_eq!(thresh_buf.pending_count(), 0);
    assert_eq!(store.graph().nodes_by_key["alpha.one"].citation_days, 2);

    // 5. Idle seal_all_wals keeps wal_op_count == 0 when WAL is clean, while flush_and_seal_all_wals flushes
    store.seal_wal().unwrap();
    assert_eq!(store.wal_op_count(), 0);
    let app = AppState::new(store.clone(), 0).unwrap();
    app.citations
        .record_cli_get(&store, "alpha.two", "2026-01-20T08:00:00Z");
    assert_eq!(app.citations.pending_count(), 1);
    app.registry.seal_all_wals();
    assert_eq!(app.citations.pending_count(), 1);
    assert_eq!(store.wal_op_count(), 0);
    app.registry.flush_and_seal_all_wals();
    assert_eq!(app.citations.pending_count(), 0);
    assert_eq!(store.graph().nodes_by_key["alpha.two"].citation_days, 3);

    // 6. P2-08: Citation flush failure MUST restore pending keys and return 0 (never drop silently!)
    let wal_path = store.store_dir().join("ops").join("current.wal");
    let _ = std::fs::remove_file(&wal_path);
    std::fs::create_dir_all(&wal_path).unwrap();
    let fail_buf = DailyCitationBuffer::with_limits(10, 4);
    fail_buf.record_cli_get(&store, "alpha.one", "2026-01-21T10:00:00Z");
    assert_eq!(fail_buf.pending_count(), 1);
    assert_eq!(fail_buf.flush(&store), 0, "failed flush must report 0 persisted");
    assert_eq!(fail_buf.pending_count(), 1, "failed flush must restore pending keys");
    std::fs::remove_dir(&wal_path).unwrap();
    assert_eq!(fail_buf.flush(&store), 1, "subsequent flush must persist restored key");
    assert_eq!(fail_buf.pending_count(), 0);
    assert_eq!(store.graph().nodes_by_key["alpha.one"].citation_days, 3);

    // 7. SessionCueTracker taxonomy cooldown
    let tracker = SessionCueTracker::new();
    assert!(tracker.should_emit_taxonomy_nudge("r.root", 10_000, 5_000));
    assert!(!tracker.should_emit_taxonomy_nudge("r.root", 12_000, 5_000));
    assert!(tracker.should_emit_taxonomy_nudge("r.root", 16_000, 5_000));
}

#[tokio::test]
async fn sync_runtime_recovers_from_worker_panic_and_early_caller_drop() {
    let tmp = TempDir::new().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let rt = Arc::new(SyncRuntime::new(&store));

    // 1. Panicking blocking task MUST reset in_progress = false and populate last_error
    let err = rt
        .run_blocking_slot(
            "compaction",
            Box::new(|| -> Result<Box<dyn FnOnce(&mut SyncStatus) + Send>> {
                panic!("simulated compact worker panic");
            }),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("compaction worker task failed"));
    let st_after_panic = rt.snapshot(&store);
    assert!(!st_after_panic.in_progress);
    assert!(st_after_panic
        .last_error
        .as_deref()
        .unwrap_or_default()
        .contains("compaction worker task failed"));

    // 2. Dropping caller future mid-flight MUST NOT release gate early or leave in_progress stuck
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let (entered_async_tx, entered_async_rx) = tokio::sync::oneshot::channel::<()>();
    tokio::task::spawn_blocking(move || {
        let _ = entered_rx.recv();
        let _ = entered_async_tx.send(());
    });
    {
        use std::future::Future;
        let mut drop_fut = Box::pin(rt.run_blocking_slot(
            "compaction",
            Box::new(move || {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
                Ok(Box::new(|st: &mut SyncStatus| {
                    st.last_snapshot_id = Some("snap-drop-safe".into());
                }))
            }),
        ));
        let waker = futures_util::task::noop_waker();
        let mut cx = std::task::Context::from_waker(&waker);
        assert!(drop_fut.as_mut().poll(&mut cx).is_pending());
        let _ = entered_async_rx.await;
    }
    assert!(rt.snapshot(&store).in_progress);
    // Blocking worker is still holding the gate; now release it and verify clean state update
    let _ = release_tx.send(());
    let _ = rt.gate.lock().await;
    let st_done = rt.snapshot(&store);
    assert!(!st_done.in_progress);
    assert_eq!(st_done.last_snapshot_id.as_deref(), Some("snap-drop-safe"));
    assert!(st_done.last_error.is_none());
}

#[test]
fn space_registry_resolve_reuses_slot_inserted_while_waiting_for_write_lock() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.spaces.insert(
        "cold_dcl".into(),
        kernel_core::config::SpaceConfig {
            label: "Cold DCL".into(),
            ..Default::default()
        },
    );
    cfg.save(dir.path()).unwrap();

    let default_store = Arc::new(Store::open(dir.path()).unwrap());
    let app = AppState::new(default_store, 0).unwrap();
    let reg = Arc::clone(&app.registry);

    let paths = resolve_space_paths(dir.path(), &cfg, "cold_dcl").unwrap();
    let mut slots = reg.slots.write().unwrap();
    // 1. Cold open populates slot
    let opened = reg
        .resolve_or_open_slot_locked(&mut slots, "cold_dcl".into(), &paths)
        .unwrap();
    // 2. Second caller entering write lock after slot was inserted reuses exact same Store
    let reused = reg
        .resolve_or_open_slot_locked(&mut slots, "cold_dcl".into(), &paths)
        .unwrap();
    assert!(Arc::ptr_eq(&reused.store, &opened.store));
    // 3. Open error path (memory_dir is a regular file) returns 500 cleanly
    let blocker = dir.path().join("blocked-space-file");
    fs::write(&blocker, "not-a-dir").unwrap();
    let mut bad_paths = paths;
    bad_paths.memory_dir = blocker;
    bad_paths.data_dir = dir.path().join("bad-space-data");
    let err = reg
        .resolve_or_open_slot_locked(&mut slots, "bad_space".into(), &bad_paths)
        .err()
        .expect("opening store on regular file must fail");
    assert_eq!(err.status, StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn wave2e_drain_all_syncs_waits_for_active_worker_before_returning() {
    let dir = tempfile::tempdir().unwrap();
    let default_store = Arc::new(Store::open(dir.path()).unwrap());
    let app = AppState::new(default_store, 0).unwrap();
    assert!(!app.registry.is_shutting_down());

    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();

    // Start a blocking worker, wait until it enters the blocking pool, then drop caller future
    {
        use std::future::Future;
        let mut fut = Box::pin(app.sync.run_blocking_slot(
            "sync",
            Box::new(move || {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
                Ok(Box::new(|st: &mut SyncStatus| {
                    st.last_noop = true;
                }))
            }),
        ));
        let waker = futures_util::task::noop_waker();
        let mut cx = std::task::Context::from_waker(&waker);
        assert!(fut.as_mut().poll(&mut cx).is_pending());
        let _ = entered_rx.await;
    }

    // Signal shutdown and start draining: drain_all_syncs MUST remain pending until worker exits!
    app.registry.notify_shutdown();
    assert!(app.registry.is_shutting_down());
    let drained = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let drained_cl = Arc::clone(&drained);
    let reg_cl = Arc::clone(&app.registry);
    let drain_task = tokio::spawn(async move {
        reg_cl.drain_all_syncs().await;
        drained_cl.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(
        !drained.load(std::sync::atomic::Ordering::SeqCst),
        "drain_all_syncs must wait for active sync worker before releasing lock"
    );
    let _ = release_tx.send(());
    drain_task.await.unwrap();
    assert!(drained.load(std::sync::atomic::Ordering::SeqCst));
}
