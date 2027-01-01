use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::branding::DEFAULT_SPACE_ID;
use kernel_core::config::{Config, CredentialsFile};
use kernel_core::models::{now_utc_rfc3339, ServerEvent};
use kernel_core::space::resolve_space_paths;
use kernel_core::upgrade::{find_upgrade_required_error, UpgradeRequiredInfo};
use kernel_sync::{active_upgrade_pause_for_config, SyncUpgradePauseState};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::broadcast;

pub const GLOBAL_STATUS_EVENT_TYPE: &str = "system_status_changed";

/// Registry-wide status-only invalidation bus with a monotonic revision counter.
/// Broadcasts lightweight `system_status_changed` events to every open SSE stream across all
/// spaces so an upgrade pause detected on an inactive space immediately refreshes banners without
/// churning active entity lists or open drafts.
#[derive(Clone)]
pub struct GlobalStatusBus {
    tx: broadcast::Sender<ServerEvent>,
    revision: Arc<AtomicU64>,
}

impl GlobalStatusBus {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(128);
        Self {
            tx,
            revision: Arc::new(AtomicU64::new(1)),
        }
    }

    pub fn notify(&self, space_id: &str) -> u64 {
        let rev = self.revision.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.tx.send(ServerEvent {
            event_type: GLOBAL_STATUS_EVENT_TYPE.to_string(),
            entity_id: space_id.to_string(),
            workstream_id: None,
            revision: Some(rev.to_string()),
            timestamp: now_utc_rfc3339(),
        });
        rev
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ServerEvent> {
        self.tx.subscribe()
    }

    pub fn current_revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }
}

impl Default for GlobalStatusBus {
    fn default() -> Self {
        Self::new()
    }
}

/// Structured HTTP error returned by `SpaceRegistry::resolve_for_http`, preserving typed
/// `409 upgrade_required` JSON payloads when opening a newer-schema local store fails closed.
#[derive(Debug, Clone)]
pub struct SpaceResolveError {
    pub status: StatusCode,
    pub message: String,
    pub body: Option<Value>,
}

impl SpaceResolveError {
    pub fn plain(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            body: None,
        }
    }

    pub fn from_store_open_err(space_id: &str, err: anyhow::Error) -> Self {
        if let Some(upg) = find_upgrade_required_error(err.as_ref()) {
            let enriched = upg
                .info
                .clone()
                .with_context(Some(space_id.to_string()), Some(now_utc_rfc3339()));
            let message = enriched.human_message();
            let body = enriched.http_409_body();
            return Self {
                status: StatusCode::CONFLICT,
                message,
                body: Some(body),
            };
        }
        Self::plain(StatusCode::INTERNAL_SERVER_ERROR, err.to_string())
    }

    pub fn into_response(self) -> Response {
        match self.body {
            Some(body) => (self.status, Json(body)).into_response(),
            None => (self.status, Json(json!({ "error": self.message }))).into_response(),
        }
    }
}

pub(super) fn load_credentials_for_space(
    global_home: &Path,
    cfg: &Config,
    space_id: &str,
) -> CredentialsFile {
    let custom = resolve_space_paths(global_home, cfg, space_id)
        .ok()
        .and_then(|p| p.credentials_file);
    CredentialsFile::load_for_space(global_home, space_id, custom.as_deref())
}

pub(super) fn resolve_space_pause_cold(
    global_home: &Path,
    cfg: &Config,
    space_id: &str,
) -> Option<SyncUpgradePauseState> {
    let eff = cfg.effective_for_space(space_id);
    if !eff.sync.enabled || eff.sync.backend == "none" {
        return None;
    }
    let paths = resolve_space_paths(global_home, cfg, space_id).ok()?;
    let creds = load_credentials_for_space(global_home, cfg, space_id);
    active_upgrade_pause_for_config(&paths.memory_dir, &eff, &creds)
}

pub(super) fn prioritize_reprobe_pending_spaces(
    global_home: &Path,
    cfg: &Config,
    loaded: &HashMap<String, super::registry::SpaceSlot>,
    due_ids: &mut [String],
) {
    due_ids.sort_by_key(|sp_id| {
        let pending = if let Some(slot) = loaded.get(sp_id) {
            slot.sync.snapshot(&slot.store).reprobe_pending
        } else {
            resolve_space_pause_cold(global_home, cfg, sp_id)
                .is_some_and(|p| p.reprobe_pending)
        };
        !pending
    });
}

pub(super) fn space_upgrade_summary_fields(
    global_home: &Path,
    cfg: &Config,
    loaded: &HashMap<String, super::registry::SpaceSlot>,
    sp_id: &str,
) -> (Option<UpgradeRequiredInfo>, bool, bool) {
    if let Some(slot) = loaded.get(sp_id) {
        let st = slot.sync.snapshot(&slot.store);
        return (
            st.upgrade_required,
            st.sync_paused_for_upgrade,
            st.reprobe_pending,
        );
    }
    match resolve_space_pause_cold(global_home, cfg, sp_id) {
        Some(p) => (Some(p.info), true, p.reprobe_pending),
        None => (None, false, false),
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SpaceSummary {
    pub id: String,
    pub label: String,
    pub memory_dir: String,
    pub data_dir: String,
    pub git_remotes: Vec<String>,
    pub paths: Vec<String>,
    pub sync_enabled: bool,
    pub data_plane_mode: String,
    pub loaded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrade_required: Option<UpgradeRequiredInfo>,
    #[serde(default)]
    pub sync_paused_for_upgrade: bool,
    #[serde(default)]
    pub reprobe_pending: bool,
}

pub(super) fn build_space_summaries(
    global_home: &Path,
    cfg: &Config,
    loaded: &HashMap<String, super::registry::SpaceSlot>,
) -> Vec<SpaceSummary> {
    let configured = kernel_core::space::list_space_configs(global_home, cfg);
    let mut out = Vec::with_capacity(configured.len());
    for (id, paths) in configured {
        let eff = cfg.effective_for_space(&id);
        let (git_remotes, local_paths) = if id == DEFAULT_SPACE_ID {
            (Vec::new(), Vec::new())
        } else {
            cfg.spaces
                .get(&id)
                .map(|n| (n.git_remotes.clone(), n.paths.clone()))
                .unwrap_or_default()
        };
        let (upgrade_required, sync_paused_for_upgrade, reprobe_pending) =
            space_upgrade_summary_fields(global_home, cfg, loaded, &id);
        out.push(SpaceSummary {
            id: id.clone(),
            label: paths.label,
            memory_dir: paths.memory_dir.to_string_lossy().to_string(),
            data_dir: paths.data_dir.to_string_lossy().to_string(),
            git_remotes,
            paths: local_paths,
            sync_enabled: eff.sync.enabled && eff.sync.backend != "none",
            data_plane_mode: eff.data_plane.mode,
            loaded: loaded.contains_key(&id),
            upgrade_required,
            sync_paused_for_upgrade,
            reprobe_pending,
        });
    }
    out
}

pub(super) fn collect_all_upgrade_required_spaces(
    global_home: &Path,
    cfg: &Config,
    loaded: &HashMap<String, super::registry::SpaceSlot>,
) -> Vec<UpgradeRequiredInfo> {
    let mut ids = vec![DEFAULT_SPACE_ID.to_string()];
    ids.extend(
        cfg.spaces
            .keys()
            .filter(|id| id.as_str() != DEFAULT_SPACE_ID)
            .cloned(),
    );
    let mut out = Vec::new();
    for sp_id in ids {
        let info_opt = if let Some(slot) = loaded.get(&sp_id) {
            slot.sync.snapshot(&slot.store).upgrade_required
        } else {
            resolve_space_pause_cold(global_home, cfg, &sp_id).map(|p| p.info)
        };
        if let Some(mut info) = info_opt {
            if info.space_id.is_none() {
                info.space_id = Some(sp_id);
            }
            out.push(info);
        }
    }
    out
}
