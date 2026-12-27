use super::app::AppState;
use super::citations::{DailyCitationBuffer, SessionCueTracker};
use super::policy::{
    path_mtime, unix_now_secs, AllowedHostsCacheInner, AllowedHostsPolicy, MAX_ACTIVE_PAIR_CODES,
};
use super::routes::SessionRouteIndex;
use super::sync_runtime::{SyncRuntime, LOCAL_COMPACT_FAILURE_BACKOFF_SECS};
use crate::data_plane::DataPlaneRuntime;
use crate::hydrated_cache::HydratedCacheManager;
use axum::http::StatusCode;
use kernel_core::branding::DEFAULT_SPACE_ID;
use kernel_core::config::Config;
use kernel_core::models::ServerEvent;
use kernel_core::space::{
    list_space_configs, resolve_space_for_cwd, resolve_space_paths, validate_space_layouts,
};
use kernel_store::{Store, StoreLayout};
use kernel_sync::SyncEngine;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::{broadcast, watch};

#[derive(Debug, Clone, Serialize, Deserialize)]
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
}

#[derive(Clone)]
pub(super) struct SpaceSlot {
    pub(super) space: String,
    pub(super) store: Arc<Store>,
    pub(super) events_tx: broadcast::Sender<ServerEvent>,
    pub(super) sync: Arc<SyncRuntime>,
    pub(super) hydrated_cache: Arc<HydratedCacheManager>,
    pub(super) data_plane: Arc<DataPlaneRuntime>,
    pub(super) data_put_lock: Arc<tokio::sync::Mutex<()>>,
    pub(super) ws_write_lock: Arc<tokio::sync::Mutex<()>>,
    pub(super) skill_fs_lock: Arc<Mutex<()>>,
    pub(super) citations: Arc<DailyCitationBuffer>,
    pub(super) cue_tracker: Arc<SessionCueTracker>,
}

impl SpaceSlot {
    pub(super) fn from_store(store: Arc<Store>) -> Self {
        let (events_tx, _) = broadcast::channel(512);
        let sync = Arc::new(SyncRuntime::new(&store));
        let hydrated_cache = Arc::new(HydratedCacheManager::new());
        let data_put_lock = Arc::new(tokio::sync::Mutex::new(()));
        let ws_write_lock = Arc::new(tokio::sync::Mutex::new(()));
        let skill_fs_lock = Arc::new(Mutex::new(()));
        let data_plane =
            Arc::new(DataPlaneRuntime::new_with_commit_lock(Arc::clone(&data_put_lock)));
        let citations = Arc::new(DailyCitationBuffer::new());
        let cue_tracker = Arc::new(SessionCueTracker::new());
        Self {
            space: store.space_id().to_string(),
            store,
            events_tx,
            sync,
            hydrated_cache,
            data_plane,
            data_put_lock,
            ws_write_lock,
            skill_fs_lock,
            citations,
            cue_tracker,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PairCodeEntry {
    expires_at: Option<std::time::Instant>,
    reusable: bool,
}

#[derive(Default)]
struct BgTaskTracker {
    shutting_down: bool,
    handles: Vec<tokio::task::JoinHandle<()>>,
    active_blocking: usize,
}

struct BlockingTaskGuard {
    tracker: Arc<Mutex<BgTaskTracker>>,
    active_tx: watch::Sender<usize>,
}

impl Drop for BlockingTaskGuard {
    fn drop(&mut self) {
        let mut guard = self
            .tracker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.active_blocking = guard.active_blocking.saturating_sub(1);
        self.active_tx.send_replace(guard.active_blocking);
    }
}

pub struct SpaceRegistry {
    global_home: PathBuf,
    auth_token: String,
    http_port: u16,
    ui_dir: Option<PathBuf>,
    demo_mode: bool,
    default_slot: SpaceSlot,
    pub(super) slots: RwLock<HashMap<String, SpaceSlot>>,
    session_routes: SessionRouteIndex,
    allowed_hosts_cache: Mutex<AllowedHostsCacheInner>,
    last_good_config: RwLock<Config>,
    pair_codes: Mutex<HashMap<String, PairCodeEntry>>,
    local_compact_retry_after: Mutex<HashMap<String, std::time::Instant>>,
    scheduled_sync_last_run: Mutex<HashMap<String, std::time::Instant>>,
    bg_tasks: Arc<Mutex<BgTaskTracker>>,
    bg_blocking_tx: watch::Sender<usize>,
    bg_blocking_rx: watch::Receiver<usize>,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
}

fn canonical_dir_key(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    let mut suffix = Vec::new();
    let mut cur = path;
    while let Some(name) = cur.file_name() {
        suffix.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            break;
        };
        cur = parent;
        if let Ok(mut canon) = std::fs::canonicalize(cur) {
            for part in suffix.into_iter().rev() {
                canon.push(part);
            }
            return canon;
        }
    }
    path.to_path_buf()
}

fn matching_slot(
    slots: &HashMap<String, SpaceSlot>,
    target_id: &str,
    paths: &kernel_core::space::SpacePaths,
) -> Option<SpaceSlot> {
    slots
        .get(target_id)
        .filter(|s| s.store.home() == paths.memory_dir && s.store.data_dir() == paths.data_dir)
        .cloned()
}

impl SpaceRegistry {
    pub(super) fn new(
        default_slot: SpaceSlot,
        auth_token: String,
        http_port: u16,
        ui_dir: Option<PathBuf>,
        demo_mode: bool,
    ) -> Arc<Self> {
        let global_home = default_slot.store.global_home().to_path_buf();
        let initial_config_mtime = path_mtime(&global_home.join("config.toml"));
        let initial_remote_mtime =
            path_mtime(&kernel_core::remote::remote_state_path(&global_home));
        let initial_policy = Arc::new(AllowedHostsPolicy::load(&global_home));
        let allowed_hosts_cache = Mutex::new(AllowedHostsCacheInner {
            last_checked_sec: unix_now_secs(),
            last_config_mtime: initial_config_mtime,
            last_remote_mtime: initial_remote_mtime,
            policy: initial_policy,
        });
        let initial_config = Config::load_strict(&global_home)
            .unwrap_or_else(|_| default_slot.store.config().clone());
        let session_routes = SessionRouteIndex::load(default_slot.store.run_dir());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (bg_blocking_tx, bg_blocking_rx) = watch::channel(0usize);
        let mut slots = HashMap::new();
        slots.insert(default_slot.space.clone(), default_slot.clone());
        Arc::new(Self {
            global_home,
            auth_token,
            http_port,
            ui_dir,
            demo_mode,
            default_slot,
            slots: RwLock::new(slots),
            session_routes,
            allowed_hosts_cache,
            last_good_config: RwLock::new(initial_config),
            pair_codes: Mutex::new(HashMap::new()),
            local_compact_retry_after: Mutex::new(HashMap::new()),
            scheduled_sync_last_run: Mutex::new(HashMap::new()),
            bg_tasks: Arc::new(Mutex::new(BgTaskTracker::default())),
            bg_blocking_tx,
            bg_blocking_rx,
            shutdown_tx,
            shutdown_rx,
        })
    }

    pub fn is_demo_mode(&self) -> bool {
        self.demo_mode
    }

    pub fn allowed_hosts_policy(&self) -> Arc<AllowedHostsPolicy> {
        let now_sec = unix_now_secs();
        let mut guard = self
            .allowed_hosts_cache
            .lock()
            .expect("allowed_hosts_cache lock poisoned");
        if guard.last_checked_sec == now_sec {
            return Arc::clone(&guard.policy);
        }
        guard.last_checked_sec = now_sec;
        let cur_cfg_mtime = path_mtime(&self.global_home.join("config.toml"));
        let cur_rem_mtime = path_mtime(&kernel_core::remote::remote_state_path(&self.global_home));
        if cur_cfg_mtime != guard.last_config_mtime || cur_rem_mtime != guard.last_remote_mtime {
            guard.last_config_mtime = cur_cfg_mtime;
            guard.last_remote_mtime = cur_rem_mtime;
            guard.policy = Arc::new(AllowedHostsPolicy::load(&self.global_home));
        }
        Arc::clone(&guard.policy)
    }

    pub fn invalidate_allowed_hosts_cache(&self) {
        let mut guard = self
            .allowed_hosts_cache
            .lock()
            .expect("allowed_hosts_cache lock poisoned");
        guard.last_checked_sec = 0;
    }

    fn insert_pair_code_entry(&self, entry: PairCodeEntry) -> String {
        use base64::Engine;
        let mut raw = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut raw);
        let code = format!(
            "pair_{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw)
        );
        let now = std::time::Instant::now();
        let mut map = self.pair_codes.lock().expect("pair_codes lock poisoned");
        map.retain(|_, e| e.expires_at.is_none_or(|exp| exp > now));
        while map.len() >= MAX_ACTIVE_PAIR_CODES {
            let oldest_key = map
                .iter()
                .min_by_key(|(_, e)| (e.reusable, e.expires_at))
                .map(|(k, _)| k.clone())
                .expect("non-empty pair_codes map");
            map.remove(&oldest_key);
        }
        map.insert(code.clone(), entry);
        code
    }

    pub fn mint_pair_code_with_ttl(&self, ttl: std::time::Duration) -> String {
        self.insert_pair_code_entry(PairCodeEntry {
            expires_at: Some(std::time::Instant::now() + ttl),
            reusable: false,
        })
    }

    /// Mint a process-lifetime reusable pair code strictly for disposable `chaosfold demo`
    /// daemons (`demo_mode == true`). On non-demo daemons this fails safe to a strict 60s
    /// single-use code so production stores can never issue reusable pairing links.
    pub fn mint_demo_reusable_pair_code(&self) -> (String, bool) {
        if !self.demo_mode {
            return (
                self.mint_pair_code_with_ttl(std::time::Duration::from_secs(60)),
                false,
            );
        }
        (
            self.insert_pair_code_entry(PairCodeEntry {
                expires_at: None,
                reusable: true,
            }),
            true,
        )
    }

    pub fn consume_pair_code(&self, code: &str) -> bool {
        let trimmed = code.trim();
        if trimmed.is_empty() {
            return false;
        }
        let now = std::time::Instant::now();
        let mut map = self.pair_codes.lock().expect("pair_codes lock poisoned");
        map.retain(|_, e| e.expires_at.is_none_or(|exp| exp > now));
        match map.get(trimmed).copied() {
            Some(entry) if entry.reusable => true,
            Some(_) => {
                map.remove(trimmed);
                true
            }
            None => false,
        }
    }

    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown_rx.clone()
    }

    pub fn notify_shutdown(&self) {
        self.bg_tasks
            .lock()
            .expect("bg_tasks lock poisoned")
            .shutting_down = true;
        let _ = self.shutdown_tx.send(true);
    }

    pub fn is_shutting_down(&self) -> bool {
        *self.shutdown_rx.borrow()
    }

    /// Track a background task holding daemon state so shutdown drains it strictly before
    /// sealing WALs and releasing `store.writer.lock` / `daemon.instance.lock`.
    pub fn spawn_background_task<F>(&self, fut: F) -> bool
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let mut tracker = self.bg_tasks.lock().expect("bg_tasks lock poisoned");
        if tracker.shutting_down || self.is_shutting_down() {
            return false;
        }
        tracker.handles.retain(|h| !h.is_finished());
        tracker.handles.push(tokio::spawn(fut));
        true
    }

    /// Run a blocking closure holding daemon/store handles so shutdown drains it even if
    /// the originating HTTP request handler is cancelled mid-flight.
    pub fn spawn_blocking_tracked<F, T>(&self, f: F) -> tokio::task::JoinHandle<T>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        {
            let mut tracker = self.bg_tasks.lock().expect("bg_tasks lock poisoned");
            tracker.active_blocking += 1;
            self.bg_blocking_tx.send_replace(tracker.active_blocking);
        }
        let guard = BlockingTaskGuard {
            tracker: Arc::clone(&self.bg_tasks),
            active_tx: self.bg_blocking_tx.clone(),
        };
        tokio::task::spawn_blocking(move || {
            // Keep `_guard` declared first so `f` (and any captured `AppState`/`Arc<Store>`)
            // drops strictly BEFORE `active_blocking` decrements.
            let _guard = guard;
            f()
        })
    }

    /// Wait for every tracked background task and in-flight blocking task (even from cancelled
    /// HTTP handlers) to drop its `AppState` / `Arc<Store>` clones before shutdown releases locks.
    /// Uses level-triggered `watch::Receiver::wait_for` so a completion between lock release and
    /// `.await` can never lose a wakeup.
    pub async fn drain_background_tasks(&self) {
        let mut blocking_rx = self.bg_blocking_rx.clone();
        loop {
            let handles = {
                let mut tracker = self.bg_tasks.lock().expect("bg_tasks lock poisoned");
                tracker.shutting_down = true;
                std::mem::take(&mut tracker.handles)
            };
            for h in handles {
                let _ = h.await;
            }
            let (remaining_handles, remaining_blocking) = {
                let tracker = self.bg_tasks.lock().expect("bg_tasks lock poisoned");
                (tracker.handles.len(), tracker.active_blocking)
            };
            if remaining_handles == 0 && remaining_blocking == 0 {
                break;
            }
            if remaining_blocking > 0 {
                let _ = blocking_rx.wait_for(|&active| active == 0).await;
            }
        }
    }

    /// Wait for every active sync/compaction worker across all loaded spaces to release its gate
    /// before daemon shutdown seals WALs and releases the instance lock (`P1-02`).
    pub async fn drain_all_syncs(&self) {
        let runtimes: Vec<Arc<SyncRuntime>> = {
            let guard = self.slots.read().expect("space slots read lock poisoned");
            guard.values().map(|s| Arc::clone(&s.sync)).collect()
        };
        for rt in runtimes {
            rt.drain_active().await;
        }
    }

    pub fn global_home(&self) -> &Path {
        &self.global_home
    }

    pub fn record_session_route(&self, session_id: &str, space: &str, cwd: &str) {
        self.session_routes.record(session_id, space, cwd);
    }

    fn load_live_global_config(&self) -> Config {
        match Config::load_strict(&self.global_home) {
            Ok(cfg) => {
                *self
                    .last_good_config
                    .write()
                    .expect("registry config lock poisoned") = cfg.clone();
                cfg
            }
            Err(err) => {
                tracing::error!(
                    error = %err,
                    "config.toml is invalid; retaining last known-good daemon routing config"
                );
                self.last_good_config
                    .read()
                    .expect("registry config lock poisoned")
                    .clone()
            }
        }
    }

    fn resolve_owner_for_cwd(&self, fallback_sp: &str, cwd: &str) -> String {
        if !cwd.is_empty() && Path::new(cwd).exists() {
            let cfg = self.load_live_global_config();
            if !cfg.spaces.is_empty() {
                return resolve_space_for_cwd(&self.global_home, &cfg, Path::new(cwd)).space;
            }
        }
        fallback_sp.to_string()
    }

    pub fn owner_space_for_session(&self, session_id: &str) -> Option<String> {
        if let Some(route) = self.session_routes.get(session_id) {
            return Some(self.resolve_owner_for_cwd(&route.space, &route.cwd));
        }
        let found = {
            let slots = self.slots.read().expect("space slots lock poisoned");
            slots.iter().find_map(|(sp_id, slot)| {
                slot.store
                    .get_session(session_id)
                    .ok()
                    .flatten()
                    .map(|s| (sp_id.clone(), s.cwd))
            })
        };
        found.map(|(sp_id, cwd)| self.resolve_owner_for_cwd(&sp_id, &cwd))
    }

    pub fn verified_route_space_for_session(&self, session_id: &str) -> Option<String> {
        let route = self.session_routes.get(session_id)?;
        if route.cwd.is_empty() {
            return None;
        }
        Some(self.resolve_owner_for_cwd(&route.space, &route.cwd))
    }

    pub fn session_cwd(&self, session_id: &str) -> Option<String> {
        if let Some(cwd) = self
            .session_routes
            .get(session_id)
            .map(|r| r.cwd)
            .filter(|c| !c.is_empty())
        {
            return Some(cwd);
        }
        let slots = self.slots.read().expect("space slots lock poisoned");
        slots.values().find_map(|slot| {
            slot.store
                .get_session(session_id)
                .ok()
                .flatten()
                .map(|s| s.cwd)
                .filter(|c| !c.is_empty())
        })
    }

    pub(super) fn build_app_state(self: &Arc<Self>, slot: SpaceSlot) -> AppState {
        AppState {
            space: slot.space,
            store: slot.store,
            events_tx: slot.events_tx,
            auth_token: self.auth_token.clone(),
            http_port: self.http_port,
            ui_dir: self.ui_dir.clone(),
            sync: slot.sync,
            hydrated_cache: slot.hydrated_cache,
            data_plane: slot.data_plane,
            data_put_lock: slot.data_put_lock,
            ws_write_lock: slot.ws_write_lock,
            skill_fs_lock: slot.skill_fs_lock,
            citations: slot.citations,
            cue_tracker: slot.cue_tracker,
            registry: Arc::clone(self),
        }
    }

    /// Resolve an isolated `AppState` by explicit space name or workspace `cwd`.
    /// An unknown explicit space strictly returns `404 Not Found` (never falls back to `default`).
    pub fn resolve(
        self: &Arc<Self>,
        explicit_sp: Option<&str>,
        cwd: Option<&str>,
    ) -> std::result::Result<AppState, (StatusCode, String)> {
        let mut loaded_cfg: Option<Config> = None;
        let target_id = if let Some(raw) = explicit_sp.map(str::trim).filter(|s| !s.is_empty()) {
            raw.to_string()
        } else if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
            let cfg = self.load_live_global_config();
            let resolved = if cfg.spaces.is_empty() {
                DEFAULT_SPACE_ID.to_string()
            } else {
                resolve_space_for_cwd(&self.global_home, &cfg, Path::new(dir)).space
            };
            loaded_cfg = Some(cfg);
            resolved
        } else {
            DEFAULT_SPACE_ID.to_string()
        };

        if target_id == self.default_slot.space {
            return Ok(self.build_app_state(self.default_slot.clone()));
        }

        let cfg = loaded_cfg.unwrap_or_else(|| self.load_live_global_config());
        let paths = resolve_space_paths(&self.global_home, &cfg, &target_id)
            .map_err(|e| (StatusCode::NOT_FOUND, e))?;
        validate_space_layouts(&self.global_home, &cfg)
            .map_err(|e| (StatusCode::BAD_REQUEST, e))?;

        {
            let slots = self.slots.read().expect("space slots lock poisoned");
            if let Some(existing) = matching_slot(&slots, &target_id, &paths) {
                return Ok(self.build_app_state(existing));
            }
        }

        let mut slots = self.slots.write().expect("space slots lock poisoned");
        let slot = self.resolve_or_open_slot_locked(&mut slots, target_id, &paths)?;
        Ok(self.build_app_state(slot))
    }

    pub(super) fn resolve_or_open_slot_locked(
        &self,
        slots: &mut HashMap<String, SpaceSlot>,
        target_id: String,
        paths: &kernel_core::space::SpacePaths,
    ) -> Result<SpaceSlot, (StatusCode, String)> {
        if let Some(existing) = slots.get(&target_id) {
            if existing.store.home() == paths.memory_dir
                && existing.store.data_dir() == paths.data_dir
            {
                return Ok(existing.clone());
            }
            // R12-P0-01: Never open a second `Store` writer over an active space's physical
            // memory_dir/data_dir while background tasks or handlers may hold the old `Arc<Store>`.
            return Err((
                StatusCode::CONFLICT,
                format!(
                    "space '{}' storage layout changed while daemon is running; restart daemon to safely drain WAL and apply new layout",
                    target_id
                ),
            ));
        }
        let target_mem_key = canonical_dir_key(&paths.memory_dir);
        let target_data_key = canonical_dir_key(&paths.data_dir);
        for owner in slots.values() {
            let owner_mem_key = canonical_dir_key(owner.store.home());
            let owner_data_key = canonical_dir_key(owner.store.data_dir());
            if target_mem_key == owner_mem_key || target_mem_key == owner_data_key {
                return Err((
                    StatusCode::CONFLICT,
                    format!(
                        "memory_dir '{}' is already owned by active space '{}'; restart daemon after resolving layout conflict",
                        paths.memory_dir.display(),
                        owner.space
                    ),
                ));
            }
            if target_data_key == owner_data_key || target_data_key == owner_mem_key {
                return Err((
                    StatusCode::CONFLICT,
                    format!(
                        "data_dir '{}' is already owned by active space '{}'; restart daemon after resolving layout conflict",
                        paths.data_dir.display(),
                        owner.space
                    ),
                ));
            }
        }
        let layout = StoreLayout::for_space(&self.global_home, paths);
        let mut store = Store::open_with_layout(layout)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if let Some(lock) = self.default_slot.store.shared_instance_lock() {
            store = store.with_shared_instance_lock(lock);
        }
        let slot = SpaceSlot::from_store(Arc::new(store));
        slots.insert(target_id, slot.clone());
        Ok(slot)
    }

    pub fn list_spaces(&self) -> Vec<SpaceSummary> {
        let cfg = self.load_live_global_config();
        let configured = list_space_configs(&self.global_home, &cfg);
        let loaded_set = self.slots.read().expect("space slots lock poisoned");
        let mut out = Vec::new();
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
            out.push(SpaceSummary {
                id: id.clone(),
                label: paths.label,
                memory_dir: paths.memory_dir.to_string_lossy().to_string(),
                data_dir: paths.data_dir.to_string_lossy().to_string(),
                git_remotes,
                paths: local_paths,
                sync_enabled: eff.sync.enabled && eff.sync.backend != "none",
                data_plane_mode: eff.data_plane.mode,
                loaded: loaded_set.contains_key(&id),
            });
        }
        out
    }

    pub fn seal_all_wals(&self) {
        self.seal_all_wals_with_flush(false);
    }

    pub fn flush_and_seal_all_wals(&self) {
        self.seal_all_wals_with_flush(true);
    }

    fn seal_all_wals_with_flush(&self, force_flush_citations: bool) {
        let pairs: Vec<(Arc<Store>, Arc<DailyCitationBuffer>)> = {
            let slots = self.slots.read().expect("space slots lock poisoned");
            slots
                .values()
                .map(|s| (Arc::clone(&s.store), Arc::clone(&s.citations)))
                .collect()
        };
        for (st, cit) in pairs {
            if force_flush_citations || st.wal_op_count() > 0 {
                let _ = cit.flush(&st);
            }
            if force_flush_citations || st.wal_op_count() >= 16 || st.live_config().sync.enabled {
                let _ = st.seal_wal();
            }
        }
    }

    pub fn is_local_compact_backed_off(&self, space_id: &str) -> bool {
        let now = std::time::Instant::now();
        let mut map = self
            .local_compact_retry_after
            .lock()
            .expect("local_compact_retry_after lock poisoned");
        map.retain(|_, until| *until > now);
        map.contains_key(space_id)
    }

    pub async fn run_scheduled_syncs(self: &Arc<Self>) {
        self.run_scheduled_syncs_with_backoff(std::time::Duration::from_secs(
            LOCAL_COMPACT_FAILURE_BACKOFF_SECS,
        ))
        .await;
    }

    async fn run_scheduled_local_compact(
        &self,
        sp_id: &str,
        app: &AppState,
        failure_backoff: std::time::Duration,
    ) {
        match app.trigger_compact(true, false).await {
            Ok(_) => {
                self.local_compact_retry_after
                    .lock()
                    .expect("local_compact_retry_after lock poisoned")
                    .remove(sp_id);
            }
            Err(err) => {
                tracing::warn!(
                    "automatic local compaction failed for {} (backoff {}s): {}",
                    sp_id,
                    failure_backoff.as_secs(),
                    err
                );
                self.local_compact_retry_after
                    .lock()
                    .expect("local_compact_retry_after lock poisoned")
                    .insert(
                        sp_id.to_string(),
                        std::time::Instant::now() + failure_backoff,
                    );
            }
        }
    }

    async fn run_scheduled_data_plane_sync(
        sp_id: &str,
        app: &AppState,
        req: crate::data_plane::DataPlaneSyncRequest,
    ) {
        match app.data_plane.sync(app.store.clone(), req).await {
            Ok(rep) => {
                let changed = rep.transcripts_pushed
                    + rep.transcripts_hydrated
                    + rep.tables_pushed
                    + rep.tables_pulled
                    + rep.todo_images_pushed
                    + rep.todo_images_hydrated;
                if changed > 0 {
                    app.emit(
                        "data_plane_synced",
                        &app.store.replica().replica_id,
                        None,
                        None,
                    );
                }
            }
            Err(err) => {
                tracing::warn!("scheduled data_plane sync failed for {}: {}", sp_id, err);
            }
        }
    }

    fn has_loaded_space_dp_cleanup(&self, sp_id: &str) -> bool {
        if sp_id == DEFAULT_SPACE_ID {
            self.default_slot
                .store
                .has_pending_remote_transcript_cleanup()
                .unwrap_or(false)
        } else {
            self.slots
                .read()
                .expect("slots lock poisoned")
                .get(sp_id)
                .is_some_and(|slot| {
                    slot.store
                        .has_pending_remote_transcript_cleanup()
                        .unwrap_or(false)
                })
        }
    }

    async fn run_scheduled_data_plane_and_followup(
        sp_id: &str,
        app: &AppState,
        eff: &Config,
        dp_req: Option<crate::data_plane::DataPlaneSyncRequest>,
        want_cp: bool,
    ) {
        let req = dp_req.or_else(|| {
            crate::data_plane::auto_data_plane_sync_request_for_store(&app.store, eff)
        });
        let Some(req) = req else {
            return;
        };
        Self::run_scheduled_data_plane_sync(sp_id, app, req).await;
        if want_cp && app.store.wal_op_count() > 0 {
            if let Err(err) = app.trigger_sync(false).await {
                tracing::warn!(
                    "scheduled post-data-plane control plane sync failed for {}: {}",
                    sp_id,
                    err
                );
            }
        }
    }

    async fn run_scheduled_sync_for_space(
        self: &Arc<Self>,
        sp_id: &str,
        cfg: &Config,
        failure_backoff: std::time::Duration,
    ) {
        let eff = cfg.effective_for_space(sp_id);
        let want_cp = eff.sync.enabled && eff.sync.backend != "none";
        let want_local_compact = !want_cp
            && !self.is_local_compact_backed_off(sp_id)
            && resolve_space_paths(&self.global_home, cfg, sp_id)
                .ok()
                .is_some_and(|paths| {
                    SyncEngine::should_auto_compact_local(&paths.memory_dir, &eff.sync)
                });
        let dp_req = crate::data_plane::auto_data_plane_sync_request(&eff);
        let want_dp_cleanup = dp_req.is_none()
            && eff.data_plane.mode.eq_ignore_ascii_case("opendal")
            && self.has_loaded_space_dp_cleanup(sp_id);
        if !want_cp && !want_local_compact && dp_req.is_none() && !want_dp_cleanup {
            return;
        }
        let app = match self.resolve(Some(sp_id), None) {
            Ok(app) => app,
            Err((status, msg)) => {
                tracing::warn!(
                    "scheduled sync failed to resolve space {} ({}): {}",
                    sp_id,
                    status,
                    msg
                );
                return;
            }
        };
        if want_cp {
            if let Err(err) = app.trigger_sync(false).await {
                tracing::warn!("scheduled remote sync failed for {}: {}", sp_id, err);
            }
        } else if want_local_compact {
            self.run_scheduled_local_compact(sp_id, &app, failure_backoff)
                .await;
        }
        Self::run_scheduled_data_plane_and_followup(sp_id, &app, &eff, dp_req, want_cp).await;
    }

    pub async fn run_scheduled_syncs_with_backoff(
        self: &Arc<Self>,
        failure_backoff: std::time::Duration,
    ) {
        let cfg = self.load_live_global_config();
        let mut ids = vec![DEFAULT_SPACE_ID.to_string()];
        ids.extend(cfg.spaces.keys().cloned());
        for sp_id in ids {
            if self.is_shutting_down() {
                break;
            }
            self.run_scheduled_sync_for_space(&sp_id, &cfg, failure_backoff)
                .await;
        }
    }

    /// Compute how long the daemon sync loop should sleep before the next space's configured
    /// `sync.interval_secs` deadline arrives (capped at 60s so live config edits take effect).
    pub fn next_scheduled_sync_sleep(&self) -> std::time::Duration {
        self.next_scheduled_sync_sleep_at(std::time::Instant::now())
    }

    pub fn next_scheduled_sync_sleep_at(&self, now: std::time::Instant) -> std::time::Duration {
        let cfg = self.load_live_global_config();
        let mut ids = vec![DEFAULT_SPACE_ID.to_string()];
        ids.extend(cfg.spaces.keys().cloned());
        let guard = self
            .scheduled_sync_last_run
            .lock()
            .expect("scheduled_sync_last_run lock poisoned");
        let mut min_wait = std::time::Duration::from_secs(60);
        for sp_id in ids {
            let interval = std::time::Duration::from_secs(
                cfg.effective_for_space(&sp_id).sync.interval_secs.max(1),
            );
            let wait = match guard.get(&sp_id) {
                Some(&last_run) => interval.saturating_sub(now.saturating_duration_since(last_run)),
                None => std::time::Duration::ZERO,
            };
            if wait < min_wait {
                min_wait = wait;
            }
        }
        min_wait
    }

    pub async fn run_due_scheduled_syncs(self: &Arc<Self>) {
        let _ = self
            .run_due_scheduled_syncs_at(
                std::time::Instant::now(),
                std::time::Duration::from_secs(LOCAL_COMPACT_FAILURE_BACKOFF_SECS),
            )
            .await;
    }

    /// Run scheduled sync strictly for spaces whose effective `sync.interval_secs` deadline has
    /// elapsed since their last run at `now`, returning the space IDs that were due and executed.
    pub async fn run_due_scheduled_syncs_at(
        self: &Arc<Self>,
        now: std::time::Instant,
        failure_backoff: std::time::Duration,
    ) -> Vec<String> {
        let cfg = self.load_live_global_config();
        let mut ids = vec![DEFAULT_SPACE_ID.to_string()];
        ids.extend(cfg.spaces.keys().cloned());
        let active_set: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
        let due_ids: Vec<String> = {
            let mut guard = self
                .scheduled_sync_last_run
                .lock()
                .expect("scheduled_sync_last_run lock poisoned");
            guard.retain(|k, _| active_set.contains(k.as_str()));
            let mut due_now = Vec::new();
            for sp_id in &ids {
                let interval = std::time::Duration::from_secs(
                    cfg.effective_for_space(sp_id).sync.interval_secs.max(1),
                );
                let is_due = match guard.get(sp_id) {
                    Some(&last_run) => now.saturating_duration_since(last_run) >= interval,
                    None => true,
                };
                if is_due {
                    guard.insert(sp_id.clone(), now);
                    due_now.push(sp_id.clone());
                }
            }
            due_now
        };
        let mut ran = Vec::new();
        for sp_id in due_ids {
            if self.is_shutting_down() {
                break;
            }
            self.run_scheduled_sync_for_space(&sp_id, &cfg, failure_backoff)
                .await;
            ran.push(sp_id);
        }
        ran
    }
}
