use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

/// Hybrid Logical Clock with deterministic replica tie-breaker.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Hlc {
    pub physical_ms: i64,
    pub logical: u32,
    pub replica_id: String,
}

impl Hlc {
    pub fn new(physical_ms: i64, logical: u32, replica_id: impl Into<String>) -> Self {
        Self {
            physical_ms,
            logical,
            replica_id: replica_id.into(),
        }
    }

    /// Lexicographically sortable canonical string for SQLite indexing & comparisons.
    pub fn sort_key(&self) -> String {
        format!(
            "{:016}-{:08}-{}",
            self.physical_ms.max(0),
            self.logical,
            self.replica_id
        )
    }
}

/// Thread-safe monotonic HLC generator for a local replica.
pub struct HlcClock {
    state: Mutex<(i64, u32, String)>,
}

impl HlcClock {
    pub fn new(replica_id: impl Into<String>) -> Self {
        Self {
            state: Mutex::new((0, 0, replica_id.into())),
        }
    }

    pub fn replica_id(&self) -> String {
        self.state.lock().expect("hlc mutex poisoned").2.clone()
    }

    pub fn set_replica_id(&self, new_replica_id: impl Into<String>) {
        self.state.lock().expect("hlc mutex poisoned").2 = new_replica_id.into();
    }

    pub fn tick(&self) -> Hlc {
        let now_ms = Utc::now().timestamp_millis();
        let mut guard = self.state.lock().expect("hlc mutex poisoned");
        let (last_ms, last_log) = (guard.0, guard.1);
        let (next_ms, next_log) = if now_ms > last_ms {
            (now_ms, 0)
        } else {
            (last_ms, last_log.saturating_add(1))
        };
        guard.0 = next_ms;
        guard.1 = next_log;
        Hlc::new(next_ms, next_log, guard.2.clone())
    }

    pub fn observe(&self, remote: &Hlc) {
        let now_ms = Utc::now().timestamp_millis();
        let mut guard = self.state.lock().expect("hlc mutex poisoned");
        let (last_ms, last_log) = (guard.0, guard.1);
        let max_ms = now_ms.max(last_ms).max(remote.physical_ms);
        let next_log = if max_ms == last_ms && max_ms == remote.physical_ms {
            last_log.max(remote.logical).saturating_add(1)
        } else if max_ms == last_ms {
            last_log.saturating_add(1)
        } else if max_ms == remote.physical_ms {
            remote.logical.saturating_add(1)
        } else {
            0
        };
        guard.0 = max_ms;
        guard.1 = next_log;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hlc_is_strictly_monotonic_and_sortable() {
        let clock = HlcClock::new("rep_test_1");
        assert_eq!(clock.replica_id(), "rep_test_1");
        clock.set_replica_id("rep_test_2");
        assert_eq!(clock.replica_id(), "rep_test_2");
        let a = clock.tick();
        let b = clock.tick();
        let c = clock.tick();
        assert!(a < b);
        assert!(b < c);
        assert!(a.sort_key() < b.sort_key());
        assert!(b.sort_key() < c.sort_key());

        // observe branch 4: now_ms strictly greater than both last_ms (0) and remote (past)
        let fresh = HlcClock::new("rep_fresh");
        fresh.observe(&Hlc::new(100, 5, "rep_remote"));
        let after_past = fresh.tick();
        assert!(after_past.physical_ms > 100);

        // observe branch 3: remote.physical_ms strictly greater than now_ms and last_ms
        let future_ms = after_past.physical_ms + 60_000;
        fresh.observe(&Hlc::new(future_ms, 7, "rep_remote"));
        let after_future = fresh.tick();
        assert_eq!(after_future.physical_ms, future_ms);
        assert!(after_future.logical > 7);

        // observe branch 1: max_ms == last_ms && max_ms == remote.physical_ms
        fresh.observe(&Hlc::new(future_ms, 20, "rep_remote"));
        let after_tie = fresh.tick();
        assert_eq!(after_tie.physical_ms, future_ms);
        assert!(after_tie.logical > 20);

        // observe branch 2: max_ms == last_ms (last_ms ahead of both now_ms and remote)
        fresh.observe(&Hlc::new(future_ms - 10_000, 3, "rep_remote"));
        let after_local_lead = fresh.tick();
        assert_eq!(after_local_lead.physical_ms, future_ms);
        assert!(after_local_lead.logical > after_tie.logical);
    }
}
