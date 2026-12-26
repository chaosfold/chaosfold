use chrono::Utc;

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
