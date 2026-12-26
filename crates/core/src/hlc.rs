use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

/// Maximum representable HLC physical timestamp (16 zero-padded decimal digits, ~317k years AD).
pub const MAX_HLC_PHYSICAL_MS: i64 = 9_999_999_999_999_999;

/// Maximum representable HLC logical counter (8 zero-padded decimal digits).
pub const MAX_HLC_LOGICAL: u32 = 99_999_999;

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

    /// Validate that this HLC lies within the canonical fixed-width lexicographical sort domain.
    pub fn validate(&self) -> Result<(), String> {
        if self.physical_ms < 0 || self.physical_ms > MAX_HLC_PHYSICAL_MS {
            return Err(format!(
                "HLC physical_ms {} out of valid range 0..={}",
                self.physical_ms, MAX_HLC_PHYSICAL_MS
            ));
        }
        if self.logical > MAX_HLC_LOGICAL {
            return Err(format!(
                "HLC logical {} exceeds valid maximum {}",
                self.logical, MAX_HLC_LOGICAL
            ));
        }
        if self.replica_id.is_empty() || self.replica_id.chars().any(char::is_control) {
            return Err("HLC replica_id must be non-empty and free of control characters".into());
        }
        Ok(())
    }

    /// Lexicographically sortable canonical string for SQLite indexing & comparisons.
    pub fn sort_key(&self) -> String {
        let clamped_ms = self.physical_ms.clamp(0, MAX_HLC_PHYSICAL_MS);
        let clamped_log = self.logical.min(MAX_HLC_LOGICAL);
        format!("{:016}-{:08}-{}", clamped_ms, clamped_log, self.replica_id)
    }
}

/// Validate a canonical fixed-width `Hlc::sort_key()` string (`{:016}-{:08}-{replica_id}`).
pub fn validate_hlc_sort_key(key: &str) -> Result<(), String> {
    let bytes = key.as_bytes();
    if bytes.len() < 27 || bytes[16] != b'-' || bytes[25] != b'-' {
        return Err(format!("invalid HLC sort_key format: '{}'", key));
    }
    if !bytes[..16].iter().all(u8::is_ascii_digit)
        || !bytes[17..25].iter().all(u8::is_ascii_digit)
    {
        return Err(format!("non-digit timestamp/logical field in HLC sort_key: '{}'", key));
    }
    let replica = &key[26..];
    if replica.is_empty() || replica.chars().any(char::is_control) {
        return Err("HLC sort_key replica_id must be non-empty and free of control characters".into());
    }
    Ok(())
}

fn advance_logical(physical_ms: i64, logical: u32) -> Result<(i64, u32), String> {
    if !(0..=MAX_HLC_PHYSICAL_MS).contains(&physical_ms) {
        return Err(format!("HLC physical_ms {} out of valid range", physical_ms));
    }
    if logical < MAX_HLC_LOGICAL {
        return Ok((physical_ms, logical + 1));
    }
    let next_ms = physical_ms
        .checked_add(1)
        .filter(|&p| p <= MAX_HLC_PHYSICAL_MS)
        .ok_or_else(|| "HLC physical_ms overflow on logical counter carry".to_string())?;
    Ok((next_ms, 0))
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

    /// Generate the next strictly monotonic HLC within the valid fixed-width sort domain.
    pub fn try_tick(&self) -> Result<Hlc, String> {
        let now_ms = Utc::now().timestamp_millis().clamp(0, MAX_HLC_PHYSICAL_MS);
        let mut guard = self.state.lock().expect("hlc mutex poisoned");
        let (last_ms, last_log) = (guard.0, guard.1);
        let (next_ms, next_log) = if now_ms > last_ms {
            (now_ms, 0)
        } else {
            advance_logical(last_ms, last_log)?
        };
        guard.0 = next_ms;
        guard.1 = next_log;
        Ok(Hlc::new(next_ms, next_log, guard.2.clone()))
    }

    pub fn tick(&self) -> Hlc {
        self.try_tick().expect("HLC clock domain overflow")
    }

    /// Validate and fold an inbound remote HLC into the local clock without ever overflowing.
    pub fn try_observe(&self, remote: &Hlc) -> Result<(), String> {
        remote.validate()?;
        let now_ms = Utc::now().timestamp_millis().clamp(0, MAX_HLC_PHYSICAL_MS);
        let mut guard = self.state.lock().expect("hlc mutex poisoned");
        let (last_ms, last_log) = (guard.0, guard.1);
        let max_ms = now_ms.max(last_ms).max(remote.physical_ms);
        let (next_ms, next_log) = if max_ms == last_ms && max_ms == remote.physical_ms {
            advance_logical(max_ms, last_log.max(remote.logical))?
        } else if max_ms == last_ms {
            advance_logical(max_ms, last_log)?
        } else if max_ms == remote.physical_ms {
            advance_logical(max_ms, remote.logical)?
        } else {
            (max_ms, 0)
        };
        guard.0 = next_ms;
        guard.1 = next_log;
        Ok(())
    }

    pub fn observe(&self, remote: &Hlc) {
        let _ = self.try_observe(remote);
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
        assert!(a.validate().is_ok());
        assert!(validate_hlc_sort_key(&a.sort_key()).is_ok());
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

    #[test]
    fn hlc_domain_validation_carry_and_overflow_guards() {
        assert!(Hlc::new(-1, 0, "rep_a").validate().is_err());
        assert!(Hlc::new(MAX_HLC_PHYSICAL_MS + 1, 0, "rep_a").validate().is_err());
        assert!(Hlc::new(100, MAX_HLC_LOGICAL + 1, "rep_a").validate().is_err());
        assert!(Hlc::new(100, 0, "").validate().is_err());
        assert!(Hlc::new(100, 0, "rep\n_bad").validate().is_err());
        assert!(Hlc::new(MAX_HLC_PHYSICAL_MS, MAX_HLC_LOGICAL, "rep_ok")
            .validate()
            .is_ok());

        assert!(validate_hlc_sort_key("0001768435200000-00000000-rep_a").is_ok());
        assert!(validate_hlc_sort_key("short").is_err());
        assert!(validate_hlc_sort_key("000176843520000x-00000000-rep_a").is_err());
        assert!(validate_hlc_sort_key("0001768435200000-00000000-").is_err());
        assert!(validate_hlc_sort_key("0001768435200000-00000000-rep\0a").is_err());
        assert!(advance_logical(-1, 0).is_err());

        // Logical carry at MAX_HLC_LOGICAL preserves strict lexicographical sort_key order
        let clock = HlcClock::new("rep_carry");
        let base_ms = Utc::now().timestamp_millis() + 120_000;
        {
            let mut g = clock.state.lock().unwrap();
            g.0 = base_ms;
            g.1 = MAX_HLC_LOGICAL;
        }
        let before = Hlc::new(base_ms, MAX_HLC_LOGICAL, "rep_carry");
        let carried = clock.try_tick().unwrap();
        assert_eq!(carried.physical_ms, base_ms + 1);
        assert_eq!(carried.logical, 0);
        assert!(before < carried);
        assert!(before.sort_key() < carried.sort_key());

        // Invalid remote HLC MUST NOT poison local clock state
        assert!(clock
            .try_observe(&Hlc::new(MAX_HLC_PHYSICAL_MS + 1, 0, "rep_bad"))
            .is_err());
        assert_eq!(clock.state.lock().unwrap().0, base_ms + 1);

        // Overflow at (MAX_HLC_PHYSICAL_MS, MAX_HLC_LOGICAL) fails closed without mutating clock
        {
            let mut g = clock.state.lock().unwrap();
            g.0 = MAX_HLC_PHYSICAL_MS;
            g.1 = MAX_HLC_LOGICAL;
        }
        assert!(clock.try_tick().is_err());
        assert!(clock
            .try_observe(&Hlc::new(MAX_HLC_PHYSICAL_MS, MAX_HLC_LOGICAL, "rep_other"))
            .is_err());
    }
}
