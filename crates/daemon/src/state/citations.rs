use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::ActorRef;
use kernel_store::Store;
use serde_json::json;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Mutex;

pub const MAX_DAILY_SEEN_CITATIONS: usize = 4096;
pub const CITATION_FLUSH_THRESHOLD: usize = 32;

/// Rate-limiter for Desktop-only Stop-hook micro-taxonomy and background AutoDream cooldowns.
#[derive(Default)]
pub struct SessionCueTracker {
    taxonomy_nudge_ts_ms: Mutex<HashMap<String, i64>>,
}

impl SessionCueTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn should_emit_taxonomy_nudge(
        &self,
        router_key: &str,
        now_ms: i64,
        cooldown_ms: i64,
    ) -> bool {
        let mut g = self
            .taxonomy_nudge_ts_ms
            .lock()
            .expect("cue tracker lock poisoned");
        if let Some(&prev_ms) = g.get(router_key) {
            if now_ms.saturating_sub(prev_ms) < cooldown_ms {
                return false;
            }
        }
        g.insert(router_key.to_string(), now_ms);
        true
    }
}

#[derive(Default)]
struct DailyCitationInner {
    utc_day: String,
    seen_hashes: HashSet<u64>,
    pending_keys: BTreeSet<String>,
}

/// Bounded in-memory daily citation buffer (`< 64 KB` RAM per Space) that coalesces
/// CLI `chaosfold memory get` reads into a single daily `RecallTraceUpsert(get_batch)` op
/// piggybacked onto session persistence / Stop / day rollover / threshold.
pub struct DailyCitationBuffer {
    max_daily_seen: usize,
    flush_threshold: usize,
    inner: Mutex<DailyCitationInner>,
}

impl Default for DailyCitationBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl DailyCitationBuffer {
    pub fn new() -> Self {
        Self::with_limits(MAX_DAILY_SEEN_CITATIONS, CITATION_FLUSH_THRESHOLD)
    }

    pub fn with_limits(max_daily_seen: usize, flush_threshold: usize) -> Self {
        Self {
            max_daily_seen: max_daily_seen.max(1),
            flush_threshold: flush_threshold.max(1),
            inner: Mutex::new(DailyCitationInner::default()),
        }
    }

    pub fn pending_count(&self) -> usize {
        self.inner
            .lock()
            .expect("citation buffer lock poisoned")
            .pending_keys
            .len()
    }

    pub fn record_cli_get(&self, store: &Store, key: &str, now_utc: &str) {
        let trimmed = key.trim();
        let Some(day) = now_utc.trim().get(..10) else {
            return;
        };
        if trimmed.is_empty() {
            return;
        }
        let mut rollover_batch: Option<(String, Vec<String>, String)> = None;
        let mut threshold_batch: Option<(String, Vec<String>, String)> = None;
        {
            let mut inner = self.inner.lock().expect("citation buffer lock poisoned");
            if inner.utc_day != day {
                if !inner.utc_day.is_empty() && !inner.pending_keys.is_empty() {
                    let prev_day = std::mem::take(&mut inner.utc_day);
                    let keys: Vec<String> =
                        std::mem::take(&mut inner.pending_keys).into_iter().collect();
                    let prev_ts = format!("{}T23:59:59.999Z", prev_day);
                    rollover_batch = Some((prev_day, keys, prev_ts));
                }
                inner.utc_day = day.to_string();
                inner.seen_hashes.clear();
                inner.pending_keys.clear();
            }
            let mut hasher = DefaultHasher::new();
            trimmed.hash(&mut hasher);
            let h = hasher.finish();
            if !inner.seen_hashes.contains(&h) && inner.seen_hashes.len() < self.max_daily_seen {
                inner.seen_hashes.insert(h);
                inner.pending_keys.insert(trimmed.to_string());
                if inner.pending_keys.len() >= self.flush_threshold {
                    let keys: Vec<String> =
                        std::mem::take(&mut inner.pending_keys).into_iter().collect();
                    threshold_batch =
                        Some((inner.utc_day.clone(), keys, now_utc.trim().to_string()));
                }
            }
        }
        if let Some((b_day, keys, ts)) = rollover_batch {
            if let Err(err) = commit_citation_batch(store, &b_day, &keys, &ts) {
                tracing::warn!(day = %b_day, count = keys.len(), error = %err, "rollover citation batch flush failed");
            }
        }
        if let Some((b_day, keys, ts)) = threshold_batch {
            if let Err(err) = commit_citation_batch(store, &b_day, &keys, &ts) {
                tracing::warn!(day = %b_day, count = keys.len(), error = %err, "threshold citation batch flush failed");
                self.restore_failed_batch(&b_day, keys);
            }
        }
    }

    fn restore_failed_batch(&self, day: &str, keys: Vec<String>) {
        let mut inner = self.inner.lock().expect("citation buffer lock poisoned");
        if inner.utc_day != day {
            return;
        }
        for key in keys {
            let mut hasher = DefaultHasher::new();
            key.hash(&mut hasher);
            let h = hasher.finish();
            if inner.pending_keys.len() < self.max_daily_seen {
                inner.pending_keys.insert(key);
                inner.seen_hashes.insert(h);
            } else {
                inner.seen_hashes.remove(&h);
            }
        }
    }

    pub fn flush(&self, store: &Store) -> usize {
        let batch = {
            let mut inner = self.inner.lock().expect("citation buffer lock poisoned");
            if inner.pending_keys.is_empty() || inner.utc_day.is_empty() {
                None
            } else {
                let keys: Vec<String> =
                    std::mem::take(&mut inner.pending_keys).into_iter().collect();
                Some((inner.utc_day.clone(), keys))
            }
        };
        let Some((day, keys)) = batch else {
            return 0;
        };
        let count = keys.len();
        let ts = now_utc_rfc3339();
        if let Err(err) = commit_citation_batch(store, &day, &keys, &ts) {
            tracing::warn!(day = %day, count, error = %err, "citation buffer flush failed; restoring pending keys");
            self.restore_failed_batch(&day, keys);
            return 0;
        }
        count
    }
}

fn commit_citation_batch(
    store: &Store,
    day: &str,
    keys: &[String],
    ts: &str,
) -> anyhow::Result<()> {
    let raw_rep = store.replica().replica_id;
    let stripped = raw_rep.strip_prefix("rep_").unwrap_or(&raw_rep);
    let rep8: String = stripped
        .chars()
        .take(8)
        .collect::<String>()
        .to_ascii_lowercase();
    let trace_id = format!("trc_cite_{}_{}", day, rep8);
    store.append_monotonic_ops(
        ActorRef {
            kind: "system".into(),
            client: "citation-batch".into(),
            session_id: None,
        },
        None,
        vec![kernel_store::MonotonicOp::RecallTraceUpsert {
            trace_id,
            session_id: None,
            question: String::new(),
            step: Some(json!({
                "kind": "get_batch",
                "day": day,
                "keys": keys,
            })),
            outcome: None,
            notes: None,
            missing_target: None,
            timestamp: ts.to_string(),
        }],
    )?;
    Ok(())
}
