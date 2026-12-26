use anyhow::Result;
use kernel_store::Store;
use kernel_sync::{load_cursor_state, CompactReport, SyncEngine, SyncReport, SyncStatus};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::{watch, Mutex as AsyncMutex};

pub const LOCAL_COMPACT_FAILURE_BACKOFF_SECS: u64 = 300;

type SyncStatusUpdate = Box<dyn FnOnce(&mut SyncStatus) + Send>;
type SyncBlockingWork = Box<dyn FnOnce() -> Result<SyncStatusUpdate> + Send>;

pub struct SyncRuntime {
    pub(super) gate: Arc<AsyncMutex<()>>,
    status: Arc<RwLock<SyncStatus>>,
}

impl SyncRuntime {
    pub fn new(store: &Store) -> Self {
        let cfg = store.live_config().sync;
        Self {
            gate: Arc::new(AsyncMutex::new(())),
            status: Arc::new(RwLock::new(SyncStatus::from_config(store.home(), &cfg))),
        }
    }

    pub fn snapshot(&self, store: &Store) -> SyncStatus {
        let cfg = store.live_config().sync;
        let (remote_url, branch) = cfg.display_target();
        let mut st = self.status.read().expect("sync status lock poisoned").clone();
        st.enabled = cfg.enabled;
        st.backend = cfg.backend;
        st.remote_url = remote_url;
        st.branch = branch;
        st.interval_secs = cfg.interval_secs;
        st.encryption = cfg.encryption.as_str().to_string();
        if st.last_sync_at.is_none() || st.last_snapshot_id.is_none() {
            let cursor = load_cursor_state(store.home());
            if st.last_sync_at.is_none() {
                st.last_sync_at = cursor.last_sync_at;
                st.last_remote_head = cursor.last_remote_head;
            }
            if st.last_compacted_at.is_none() {
                st.last_compacted_at = cursor.last_compacted_at;
            }
            if st.last_snapshot_id.is_none() {
                st.last_snapshot_id = cursor.last_snapshot_id.or_else(|| {
                    store
                        .latest_local_snapshot()
                        .ok()
                        .flatten()
                        .map(|m| m.snapshot_id)
                });
            }
        }
        st
    }

    pub(super) async fn run_blocking_slot(
        &self,
        label: &'static str,
        work: SyncBlockingWork,
    ) -> Result<()> {
        let guard = Arc::clone(&self.gate).lock_owned().await;
        let status = Arc::clone(&self.status);
        let handle = tokio::spawn(async move {
            let _guard = guard;
            {
                let mut st = status.write().expect("sync status lock poisoned");
                st.in_progress = true;
            }
            let join_res = tokio::task::spawn_blocking(work).await;
            let outcome = match join_res {
                Ok(res) => res,
                Err(err) => Err(anyhow::anyhow!("{} worker task failed: {}", label, err)),
            };
            let mut st = status.write().expect("sync status lock poisoned");
            st.in_progress = false;
            match outcome {
                Ok(apply_status) => {
                    apply_status(&mut st);
                    st.last_error = None;
                    Ok(())
                }
                Err(err) => {
                    st.last_error = Some(err.to_string());
                    Err(err)
                }
            }
        });
        handle
            .await
            .expect("sync runtime coordinator task panicked")
    }

    /// Deterministically wait for any active background sync/compaction worker to finish and
    /// release its gate before daemon WAL sealing and instance-lock release (`P1-02`).
    pub async fn drain_active(&self) {
        let _ = self.gate.lock().await;
    }

    pub async fn run_sync(&self, store: Arc<Store>, force: bool) -> Result<SyncReport> {
        self.run_sync_with_shutdown(store, force, None).await
    }

    pub async fn run_sync_with_shutdown(
        &self,
        store: Arc<Store>,
        force: bool,
        shutdown: Option<watch::Receiver<bool>>,
    ) -> Result<SyncReport> {
        let cfg = store.live_config().sync;
        let out = Arc::new(Mutex::new(None::<SyncReport>));
        let out_cl = Arc::clone(&out);
        self.run_blocking_slot(
            "sync",
            Box::new(move || {
                let mut engine = SyncEngine::new(store, cfg);
                if let Some(rx) = shutdown {
                    engine = engine.with_shutdown(rx);
                }
                let report = engine.sync_once(force)?;
                *out_cl.lock().expect("sync report slot poisoned") = Some(report.clone());
                Ok(Box::new(move |st: &mut SyncStatus| {
                    st.last_sync_at = Some(report.synced_at.clone());
                    st.last_remote_head = report.remote_head.clone();
                    if report.snapshot_id.is_some() {
                        st.last_snapshot_id = report.snapshot_id.clone();
                    }
                    if report.compacted {
                        st.last_compacted_at = Some(report.synced_at.clone());
                    }
                    st.last_pushed_segments = report.pushed_segments;
                    st.last_pulled_segments = report.pulled_segments;
                    st.last_ops_applied = report.ops_applied;
                    st.last_noop = report.noop;
                    st.total_pushes += report.pushed_segments as u64;
                    st.total_pulls += report.pulled_segments as u64;
                }))
            }),
        )
        .await?;
        let report = out
            .lock()
            .expect("sync report slot poisoned")
            .take()
            .expect("sync report stored");
        Ok(report)
    }

    pub async fn run_compact(
        &self,
        store: Arc<Store>,
        local_only: bool,
        prune_now: bool,
    ) -> Result<CompactReport> {
        self.run_compact_with_shutdown(store, local_only, prune_now, None)
            .await
    }

    pub async fn run_compact_with_shutdown(
        &self,
        store: Arc<Store>,
        local_only: bool,
        prune_now: bool,
        shutdown: Option<watch::Receiver<bool>>,
    ) -> Result<CompactReport> {
        let cfg = store.live_config().sync;
        let out = Arc::new(Mutex::new(None::<CompactReport>));
        let out_cl = Arc::clone(&out);
        self.run_blocking_slot(
            "compaction",
            Box::new(move || {
                let mut engine = SyncEngine::new(store, cfg);
                if let Some(rx) = shutdown {
                    engine = engine.with_shutdown(rx);
                }
                let report = engine.compact_once(local_only, prune_now)?;
                *out_cl.lock().expect("compact report slot poisoned") = Some(report.clone());
                Ok(Box::new(move |st: &mut SyncStatus| {
                    st.last_compacted_at = Some(report.compacted_at.clone());
                    st.last_snapshot_id = Some(report.snapshot_id.clone());
                    if let Some(head) = report.remote_head.clone() {
                        st.last_remote_head = Some(head);
                    }
                }))
            }),
        )
        .await?;
        let report = out
            .lock()
            .expect("compact report slot poisoned")
            .take()
            .expect("compact report stored");
        Ok(report)
    }
}
