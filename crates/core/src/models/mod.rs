use chrono::{DateTime, NaiveDate, TimeDelta, Utc};

mod activity;
mod asset;
mod memory;
mod workstream;

pub use activity::*;
pub use asset::*;
pub use memory::*;
pub use workstream::*;

pub fn compute_revision(parts: &[&str]) -> String {
    let mut hasher = blake3::Hasher::new();
    for p in parts {
        hasher.update(p.as_bytes());
        hasher.update(b"\x1f");
    }
    hasher.finalize().to_hex()[..16].to_string()
}

pub fn now_utc_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn new_ulid() -> String {
    ulid::Ulid::new().to_string()
}

/// Checked UTC day subtraction (`S4_01` / `S2_08` / `ARCH-E042`), returning `None` on overflow
/// instead of panicking inside `chrono::TimeDelta::days`.
pub fn checked_sub_days_utc(dt: DateTime<Utc>, days: i64) -> Option<DateTime<Utc>> {
    TimeDelta::try_days(days).and_then(|delta| dt.checked_sub_signed(delta))
}

/// Checked `NaiveDate` day subtraction (`ARCH-E042`).
pub fn checked_sub_days_date(date: NaiveDate, days: i64) -> Option<NaiveDate> {
    TimeDelta::try_days(days).and_then(|delta| date.checked_sub_signed(delta))
}

/// Checked `NaiveDate` day addition (`ARCH-E042`).
pub fn checked_add_days_date(date: NaiveDate, days: i64) -> Option<NaiveDate> {
    TimeDelta::try_days(days).and_then(|delta| date.checked_add_signed(delta))
}

/// Canonical selector parsed from a managed data URI (`data://...@vN`, `...@pub_...`, or live Head).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataUriSelector {
    Head,
    Version(u64),
    Publication(String),
}

impl DataUriSelector {
    pub fn as_raw_string(&self) -> Option<String> {
        match self {
            Self::Head => None,
            Self::Version(n) => Some(format!("v{n}")),
            Self::Publication(p) => Some(p.clone()),
        }
    }

    /// Conservative Red-Flip Ban non-regression check (`S3_05`):
    /// - `Head -> Head` is allowed (live Head stays live Head).
    /// - `Version(o) -> Version(n)` requires numeric `n >= o` (`v10 > v2`).
    /// - `Publication(a) -> Publication(b)` requires exact immutable identity `a == b`.
    /// - Pinning live `Head` backward to `@vN`/`@pub_...` or switching across incomparable
    ///   selector classes (including pinned -> mutable `Head`) is rejected conservatively.
    pub fn is_non_regressing_transition(&self, next: &Self) -> bool {
        match (self, next) {
            (Self::Head, Self::Head) => true,
            (Self::Version(old_v), Self::Version(new_v)) => new_v >= old_v,
            (Self::Publication(old_p), Self::Publication(new_p)) => old_p == new_p,
            _ => false,
        }
    }
}

/// Single semantic authority splitting an optional `@vN` or `@pub_...` selector from a data URI.
pub fn split_data_uri_selector(raw: &str) -> (&str, DataUriSelector) {
    let trimmed = raw.trim();
    if let Some((base, sel)) = trimmed.rsplit_once('@') {
        let base = base.trim();
        let sel = sel.trim();
        if !base.is_empty() && !sel.is_empty() {
            if let Some(digits) = sel.strip_prefix('v') {
                if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
                    if let Ok(num) = digits.parse::<u64>() {
                        return (base, DataUriSelector::Version(num));
                    }
                }
            }
            if let Some(rest) = sel.strip_prefix("pub_") {
                if !rest.is_empty()
                    && rest
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
                {
                    return (base, DataUriSelector::Publication(sel.to_string()));
                }
            }
        }
    }
    (trimmed, DataUriSelector::Head)
}
