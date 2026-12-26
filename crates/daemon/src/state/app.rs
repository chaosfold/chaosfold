use super::citations::{DailyCitationBuffer, SessionCueTracker};
use super::registry::{SpaceRegistry, SpaceSlot};
use super::sync_runtime::SyncRuntime;
use crate::data_plane::DataPlaneRuntime;
use crate::hydrated_cache::HydratedCacheManager;
use anyhow::Result;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::models::{now_utc_rfc3339, ServerEvent};
use kernel_store::Store;
use kernel_sync::{CompactReport, SyncReport};
use rand::RngCore;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::broadcast;

#[derive(Clone)]
pub struct AppState {
    pub space: String,
    pub store: Arc<Store>,
    pub events_tx: broadcast::Sender<ServerEvent>,
    pub auth_token: String,
    pub http_port: u16,
    pub ui_dir: Option<PathBuf>,
    pub sync: Arc<SyncRuntime>,
    pub hydrated_cache: Arc<HydratedCacheManager>,
    pub data_plane: Arc<DataPlaneRuntime>,
    pub data_put_lock: Arc<tokio::sync::Mutex<()>>,
    pub ws_write_lock: Arc<tokio::sync::Mutex<()>>,
    pub skill_fs_lock: Arc<std::sync::Mutex<()>>,
    pub citations: Arc<DailyCitationBuffer>,
    pub cue_tracker: Arc<SessionCueTracker>,
    pub registry: Arc<SpaceRegistry>,
}

/// Typed guard wrapper for `AppState::ws_write_lock` so `WorkstreamWritePermit::from_guard`
/// can ONLY be minted while holding the space-level `ws_write_lock` (`P3-01`).
pub struct WsWriteLockGuard<'a> {
    _guard: tokio::sync::MutexGuard<'a, ()>,
}

impl kernel_app::workstream::WorkstreamWriteLockGuard for WsWriteLockGuard<'_> {}

impl AppState {
    pub async fn lock_ws_write(&self) -> WsWriteLockGuard<'_> {
        WsWriteLockGuard {
            _guard: self.ws_write_lock.lock().await,
        }
    }

    pub fn new(store: Arc<Store>, http_port: u16) -> Result<Self> {
        Self::new_with_ui(store, http_port, None)
    }

    pub fn new_with_ui(
        store: Arc<Store>,
        http_port: u16,
        ui_dir: Option<PathBuf>,
    ) -> Result<Self> {
        Self::new_with_options(store, http_port, ui_dir, false)
    }

    pub fn new_demo(
        store: Arc<Store>,
        http_port: u16,
        ui_dir: Option<PathBuf>,
    ) -> Result<Self> {
        Self::new_with_options(store, http_port, ui_dir, true)
    }

    fn new_with_options(
        store: Arc<Store>,
        http_port: u16,
        ui_dir: Option<PathBuf>,
        demo_mode: bool,
    ) -> Result<Self> {
        let auth_token = load_or_create_auth_token(store.run_dir())?;
        let default_slot = SpaceSlot::from_store(store);
        let registry =
            SpaceRegistry::new(default_slot.clone(), auth_token, http_port, ui_dir, demo_mode);
        Ok(registry.build_app_state(default_slot))
    }

    pub fn emit(
        &self,
        event_type: &str,
        entity_id: &str,
        workstream_id: Option<String>,
        revision: Option<String>,
    ) {
        let _ = self.events_tx.send(ServerEvent {
            event_type: event_type.to_string(),
            entity_id: entity_id.to_string(),
            workstream_id,
            revision,
            timestamp: now_utc_rfc3339(),
        });
    }

    pub async fn trigger_sync(&self, force: bool) -> Result<SyncReport> {
        let report = self
            .sync
            .run_sync_with_shutdown(
                self.store.clone(),
                force,
                Some(self.registry.subscribe_shutdown()),
            )
            .await?;
        if report.pulled_segments > 0
            || report.pushed_segments > 0
            || report.snapshot_bootstrapped
            || report.compacted
        {
            self.emit(
                "sync_completed",
                &self.store.replica().replica_id,
                None,
                report.remote_head.clone(),
            );
        }
        Ok(report)
    }

    pub async fn trigger_compact(
        &self,
        local_only: bool,
        prune_now: bool,
    ) -> Result<CompactReport> {
        let _ = self.citations.flush(&self.store);
        let report = self
            .sync
            .run_compact_with_shutdown(
                self.store.clone(),
                local_only,
                prune_now,
                Some(self.registry.subscribe_shutdown()),
            )
            .await?;
        self.emit(
            "sync_compacted",
            &report.snapshot_id,
            None,
            report.remote_head.clone(),
        );
        Ok(report)
    }
}

/// Axum extractor that resolves the isolated `AppState` for the request's target space
/// (`X-Kernel-Space` header -> `?space=` query param -> `X-Kernel-Cwd` auto-route -> `"default"`).
pub struct SpaceState(pub AppState);

fn extract_query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                let trimmed = v.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

impl FromRequestParts<AppState> for SpaceState {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> std::result::Result<Self, Self::Rejection> {
        let header_sp = parts
            .headers
            .get(kernel_core::protocol::HEADER_SPACE)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let query_sp = parts
            .uri
            .query()
            .and_then(|q| extract_query_param(q, "space"));
        let explicit_sp = header_sp.or(query_sp);
        let cwd = parts
            .headers
            .get(kernel_core::protocol::HEADER_CWD)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        match state
            .registry
            .resolve(explicit_sp.as_deref(), cwd.as_deref())
        {
            Ok(resolved) => Ok(SpaceState(resolved)),
            Err((code, msg)) => Err((code, Json(json!({ "error": msg }))).into_response()),
        }
    }
}

fn load_or_create_auth_token(run_dir: &Path) -> Result<String> {
    let path = run_dir.join("auth.token");
    if path.exists() {
        let raw = fs::read_to_string(&path)?;
        let trimmed = raw.trim().to_string();
        if trimmed.len() >= 32 {
            return Ok(trimmed);
        }
    }
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let token = hex::encode(bytes);
    kernel_core::atomic_fs::atomic_write_bytes_secure(&path, format!("{}\n", token).as_bytes())?;
    Ok(token)
}
