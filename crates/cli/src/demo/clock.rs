use anyhow::Result;
use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, Utc};
use std::path::Path;

pub(crate) const DEMO_DEVICE_LABEL: &str = "demo-workstation";
pub(crate) const DEMO_REPLICA_ID: &str = "rep_demo_workstation";
pub(crate) const DEMO_PROJECT_SCOPE: &str = "project:github.com/acme/checkout";

pub(crate) struct DemoClock {
    now_utc: DateTime<Utc>,
    ts_days: [String; 4],
    cal_days: [String; 4],
}

impl DemoClock {
    pub(crate) fn from_utc_and_date(now_utc: DateTime<Utc>, base_date: NaiveDate) -> Self {
        let ts_days = std::array::from_fn(|offset| {
            kernel_core::models::checked_sub_days_utc(now_utc, offset as i64)
                .unwrap_or(now_utc)
                .to_rfc3339()
        });
        let cal_days = std::array::from_fn(|offset| {
            kernel_core::models::checked_sub_days_date(base_date, offset as i64)
                .unwrap_or(base_date)
                .format("%Y-%m-%d")
                .to_string()
        });
        Self {
            now_utc,
            ts_days,
            cal_days,
        }
    }

    pub(crate) fn ts(&self, day_offset: u8) -> &str {
        &self.ts_days[(day_offset as usize).min(3)]
    }

    pub(crate) fn ts_hours_ago(&self, hours_ago: f64) -> String {
        let secs = (hours_ago.max(0.0) * 3600.0).round() as i64;
        (self.now_utc - ChronoDuration::seconds(secs))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    }

    pub(crate) fn day(&self, day_offset: u8) -> &str {
        &self.cal_days[(day_offset as usize).min(3)]
    }
}

pub(crate) fn init_demo_home(home: &Path, clock: &DemoClock) -> Result<()> {
    let demo_cfg = kernel_core::config::Config {
        device_label: DEMO_DEVICE_LABEL.into(),
        ..Default::default()
    };
    demo_cfg.save(home)?;
    kernel_store::replica::atomic_write_json(
        &home.join("replica.json"),
        &kernel_store::replica::ReplicaIdentity {
            schema_v: 1,
            replica_id: DEMO_REPLICA_ID.into(),
            device_label: DEMO_DEVICE_LABEL.into(),
            hw_fingerprint_sha256: kernel_store::replica::DEMO_HW_FINGERPRINT.into(),
            created_at: clock.ts(0).to_string(),
        },
    )?;
    Ok(())
}
