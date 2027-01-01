//! Writer-preference shadow-DB swap gate and read-only SQLite connection guard (`S2_01`).
//!
//! Ensures every read connection to `cache/index.db` opens strictly read-only and closes its
//! SQLite handle BEFORE releasing its reader count, while shadow-DB swaps drain all active
//! readers to zero under a bounded timeout before activating a new snapshot or unlinking WAL/SHM.

use anyhow::{anyhow, Result};
use rusqlite::Connection;
use std::ops::Deref;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct SwapGateState {
    active_readers: usize,
    swapping: bool,
}

/// Coordinates concurrent read connections against atomic `cache/index.db` shadow-DB swaps.
///
/// Writer-preference prevents reader starvation during swap draining: once a swap enters
/// `acquire_swap`, new readers wait on `cvar` until the swap finishes (or times out), while
/// already-active readers finish and wake the swapper as soon as `active_readers` reaches zero.
pub(super) struct SwapDrainGate {
    state: Mutex<SwapGateState>,
    cvar: Condvar,
}

impl SwapDrainGate {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(SwapGateState::default()),
            cvar: Condvar::new(),
        }
    }

    pub(super) fn acquire_read(self: &Arc<Self>) -> SwapReadGuard {
        let mut st = self.state.lock().expect("swap drain gate mutex poisoned");
        while st.swapping {
            st = self
                .cvar
                .wait(st)
                .expect("swap drain gate mutex poisoned");
        }
        st.active_readers += 1;
        SwapReadGuard {
            gate: Arc::clone(self),
        }
    }

    fn wait_while_deadline<'a>(
        &self,
        mut st: std::sync::MutexGuard<'a, SwapGateState>,
        deadline: Option<Instant>,
        mut pred: impl FnMut(&SwapGateState) -> bool,
    ) -> (std::sync::MutexGuard<'a, SwapGateState>, bool) {
        while pred(&st) {
            match deadline {
                Some(dl) => {
                    let remaining = dl.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return (st, true);
                    }
                    let (next_st, wait_res) = self
                        .cvar
                        .wait_timeout(st, remaining)
                        .expect("swap drain gate mutex poisoned");
                    st = next_st;
                    if wait_res.timed_out() && pred(&st) {
                        return (st, true);
                    }
                }
                None => {
                    st = self
                        .cvar
                        .wait(st)
                        .expect("swap drain gate mutex poisoned");
                }
            }
        }
        (st, false)
    }

    /// Block new readers and wait up to `timeout` for all active readers to drop their SQLite
    /// connections. Resets `swapping = false` and wakes waiting readers on timeout so callers
    /// can abort before mutating `latest.json` or `cache/index.db`.
    pub(super) fn acquire_swap(self: &Arc<Self>, timeout: Duration) -> Result<SwapWriteGuard> {
        let deadline = Instant::now().checked_add(timeout);
        let st = self.state.lock().expect("swap drain gate mutex poisoned");
        let (mut st, swap_timed_out) =
            self.wait_while_deadline(st, deadline, |s| s.swapping);
        if swap_timed_out {
            return Err(anyhow!(
                "timed out after {:?} waiting for active shadow swap to complete",
                timeout
            ));
        }
        st.swapping = true;
        let (mut st, drain_timed_out) =
            self.wait_while_deadline(st, deadline, |s| s.active_readers > 0);
        if drain_timed_out {
            let active = st.active_readers;
            st.swapping = false;
            self.cvar.notify_all();
            return Err(anyhow!(
                "timed out after {:?} waiting for {} active index.db reader(s) to drain before shadow swap",
                timeout,
                active
            ));
        }
        Ok(SwapWriteGuard {
            gate: Arc::clone(self),
        })
    }
}

pub(super) struct SwapReadGuard {
    gate: Arc<SwapDrainGate>,
}

impl Drop for SwapReadGuard {
    fn drop(&mut self) {
        let mut st = self
            .gate
            .state
            .lock()
            .expect("swap drain gate mutex poisoned");
        st.active_readers = st.active_readers.saturating_sub(1);
        if st.active_readers == 0 && st.swapping {
            self.gate.cvar.notify_all();
        }
    }
}

pub(super) struct SwapWriteGuard {
    gate: Arc<SwapDrainGate>,
}

impl Drop for SwapWriteGuard {
    fn drop(&mut self) {
        let mut st = self
            .gate
            .state
            .lock()
            .expect("swap drain gate mutex poisoned");
        st.swapping = false;
        self.gate.cvar.notify_all();
    }
}

/// Owned read-only SQLite connection pinned to `SwapDrainGate`.
///
/// Field declaration order is load-bearing: Rust drops struct fields in declaration order, so
/// `conn` ALWAYS closes its SQLite handle BEFORE `_swap_guard` decrements `active_readers`
/// and wakes a waiting shadow-DB swapper.
pub(crate) struct ReadConnGuard {
    conn: Connection,
    _swap_guard: SwapReadGuard,
}

impl ReadConnGuard {
    pub(super) fn from_parts(conn: Connection, swap_guard: SwapReadGuard) -> Self {
        Self {
            conn,
            _swap_guard: swap_guard,
        }
    }

    pub(super) fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

impl Deref for ReadConnGuard {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        &self.conn
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;

    #[test]
    fn writer_preference_blocks_new_readers_until_swap_completes() {
        let gate = Arc::new(SwapDrainGate::new());
        let first_reader = gate.acquire_read();
        let swap_entered = Arc::new(AtomicBool::new(false));
        let swap_acquired = Arc::new(AtomicBool::new(false));
        let reader2_acquired = Arc::new(AtomicBool::new(false));

        let g_swap = Arc::clone(&gate);
        let se = Arc::clone(&swap_entered);
        let sa = Arc::clone(&swap_acquired);
        let swap_thread = thread::spawn(move || {
            se.store(true, Ordering::Release);
            let _wg = g_swap.acquire_swap(Duration::from_secs(2)).unwrap();
            sa.store(true, Ordering::Release);
            thread::sleep(Duration::from_millis(30));
        });

        while !swap_entered.load(Ordering::Acquire) {
            thread::yield_now();
        }
        // Wait until the swapper has flipped `swapping = true`
        loop {
            if gate.state.lock().unwrap().swapping {
                break;
            }
            thread::yield_now();
        }

        let g_r2 = Arc::clone(&gate);
        let r2_flag = Arc::clone(&reader2_acquired);
        let r2_thread = thread::spawn(move || {
            let _rg = g_r2.acquire_read();
            r2_flag.store(true, Ordering::Release);
        });

        thread::sleep(Duration::from_millis(25));
        assert!(
            !swap_acquired.load(Ordering::Acquire),
            "swap must wait for active reader"
        );
        assert!(
            !reader2_acquired.load(Ordering::Acquire),
            "queued swap must block new readers (writer preference)"
        );

        drop(first_reader);
        swap_thread.join().unwrap();
        r2_thread.join().unwrap();
        assert!(swap_acquired.load(Ordering::Acquire));
        assert!(reader2_acquired.load(Ordering::Acquire));
    }

    #[test]
    fn acquire_swap_times_out_cleanly_and_unblocks_waiting_readers() {
        let gate = Arc::new(SwapDrainGate::new());
        let _stuck_reader = gate.acquire_read();
        let err = gate
            .acquire_swap(Duration::from_millis(25))
            .err()
            .expect("swap must fail when reader does not drain");
        assert!(err.to_string().contains("timed out"));
        assert!(!gate.state.lock().unwrap().swapping);

        // Zero timeout while reader is active hits immediate timeout rollback without waiting.
        let err_zero = gate
            .acquire_swap(Duration::ZERO)
            .err()
            .expect("zero timeout swap must fail immediately");
        assert!(err_zero.to_string().contains("timed out"));
        drop(_stuck_reader);

        // Concurrent second swapper with zero timeout fails immediately without disturbing active swap.
        let active_swap = gate.acquire_swap(Duration::from_secs(1)).unwrap();
        let err_contender = gate
            .acquire_swap(Duration::ZERO)
            .err()
            .expect("zero-timeout contender must fail immediately while swap active");
        assert!(err_contender.to_string().contains("timed out"));
        assert!(gate.state.lock().unwrap().swapping);

        let g2 = Arc::clone(&gate);
        let second_swap = thread::spawn(move || g2.acquire_swap(Duration::from_secs(1)).unwrap());
        thread::sleep(Duration::from_millis(15));
        assert!(!second_swap.is_finished());
        drop(active_swap);
        let w2 = second_swap.join().unwrap();
        drop(w2);

        // New readers must still be admitted immediately after timeout rollback.
        let _second_reader = gate.acquire_read();
    }

    #[test]
    fn s2_01_concurrent_shadow_swap_drains_outer_reader_and_serves_post_swap_state() {
        use crate::snapshot::SnapshotManager;
        use crate::Store;
        use kernel_core::ops::{ActorRef, OpPayload};
        use kernel_core::scope::ScopeFilter;
        use std::fs;

        let src_dir = tempfile::tempdir().unwrap();
        let src_store = Store::open(src_dir.path()).unwrap();
        src_store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::WorkstreamUpsert {
                    id: "ws_swapped".into(),
                    slug: "swapped-ws".into(),
                    title: "Post Swap".into(),
                    status: "active".into(),
                    goal: "verify barrier drain".into(),
                    current_state: "swapped".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: serde_json::json!({}),
                    repo_refs: vec![],
                    canvas_layout: serde_json::json!({}),
                    timestamp: "2026-01-15T12:00:00Z".into(),
                }],
            )
            .unwrap();
        let (remote_manifest, _) = src_store.compact_local(30, false).unwrap();
        let chunks: Vec<(String, Vec<u8>)> = remote_manifest
            .chunks
            .iter()
            .map(|c| {
                let bytes =
                    fs::read(SnapshotManager::chunk_path(src_store.store_dir(), &c.blake3_hash))
                        .unwrap();
                (c.blake3_hash.clone(), bytes)
            })
            .collect();

        let dst_dir = tempfile::tempdir().unwrap();
        let dst_store = Arc::new(Store::open(dst_dir.path()).unwrap());
        let outer_reader = dst_store.open_read_conn().unwrap();
        assert!(outer_reader
            .query_row("SELECT COUNT(*) FROM workstreams", [], |r| r.get::<_, i64>(0))
            .is_ok());

        let s_swap = Arc::clone(&dst_store);
        let m_swap = remote_manifest.clone();
        let swap_thread = thread::spawn(move || {
            s_swap
                .restore_from_remote_snapshot(&m_swap, &chunks, true)
                .unwrap();
        });

        let wait_start = Instant::now();
        while !dst_store.shared().swap_gate.state.lock().unwrap().swapping {
            assert!(
                wait_start.elapsed() < Duration::from_secs(5),
                "swapper did not enter swap gate in time"
            );
            thread::yield_now();
        }

        let s_r2 = Arc::clone(&dst_store);
        let r2_thread = thread::spawn(move || {
            let ws = s_r2.get_workstream_by_id_or_slug("swapped-ws").unwrap();
            let rollup = s_r2
                .daily_rollup("2026-01-15", "2026-01-15", 0, &ScopeFilter::All, true)
                .unwrap();
            (ws, rollup)
        });

        thread::sleep(Duration::from_millis(25));
        assert!(
            !r2_thread.is_finished(),
            "new reader must wait behind queued shadow swap"
        );

        drop(outer_reader);
        swap_thread.join().unwrap();
        let (ws_after, _) = r2_thread.join().unwrap();
        assert_eq!(ws_after.unwrap().id, "ws_swapped");
    }
}
