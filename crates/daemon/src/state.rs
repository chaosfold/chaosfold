use crate::data_plane::DataPlaneRuntime;
use crate::hydrated_cache::HydratedCacheManager;
use anyhow::Result;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::branding::DEFAULT_SPACE_ID;
use kernel_core::config::Config;
use kernel_core::models::{now_utc_rfc3339, ServerEvent};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::space::{
    list_space_configs, resolve_space_for_cwd, resolve_space_paths, validate_space_layouts,
};
use kernel_store::{Store, StoreLayout};
use kernel_sync::{load_cursor_state, CompactReport, SyncEngine, SyncReport, SyncStatus};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::{broadcast, watch, Mutex as AsyncMutex};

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
                    threshold_batch = Some((inner.utc_day.clone(), keys, now_utc.trim().to_string()));
                }
            }
        }
        if let Some((b_day, keys, ts)) = rollover_batch {
            commit_citation_batch(store, b_day, keys, ts);
        }
        if let Some((b_day, keys, ts)) = threshold_batch {
            commit_citation_batch(store, b_day, keys, ts);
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
        commit_citation_batch(store, day, keys, now_utc_rfc3339());
        count
    }
}

fn commit_citation_batch(store: &Store, day: String, keys: Vec<String>, ts: String) {
    let raw_rep = store.replica().replica_id;
    let stripped = raw_rep.strip_prefix("rep_").unwrap_or(&raw_rep);
    let rep8: String = stripped.chars().take(8).collect::<String>().to_ascii_lowercase();
    let trace_id = format!("trc_cite_{}_{}", day, rep8);
    let _ = store.commit_ops(
        ActorRef {
            kind: "system".into(),
            client: "citation-batch".into(),
            session_id: None,
        },
        None,
        vec![OpPayload::RecallTraceUpsert {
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
            timestamp: ts,
        }],
    );
}

pub const LOCAL_COMPACT_FAILURE_BACKOFF_SECS: u64 = 300;

pub struct SyncRuntime {
    gate: Arc<AsyncMutex<()>>,
    status: Arc<RwLock<SyncStatus>>,
}

impl SyncRuntime {
    pub fn new(store: &Store) -> Self {
        let cfg = store.live_config().sync;
        Self {
            gate: Arc::new(AsyncMutex::new(())),
            status: Arc::new(RwLock::new(SyncStatus::from_config(store.home(), &cfg))),
        }
    }

    pub fn snapshot(&self, store: &Store) -> SyncStatus {
        let cfg = store.live_config().sync;
        let (remote_url, branch) = cfg.display_target();
        let mut st = self.status.read().expect("sync status lock poisoned").clone();
        st.enabled = cfg.enabled;
        st.backend = cfg.backend;
        st.remote_url = remote_url;
        st.branch = branch;
        st.interval_secs = cfg.interval_secs;
        st.encryption = cfg.encryption.as_str().to_string();
        if st.last_sync_at.is_none() || st.last_snapshot_id.is_none() {
            let cursor = load_cursor_state(store.home());
            if st.last_sync_at.is_none() {
                st.last_sync_at = cursor.last_sync_at;
                st.last_remote_head = cursor.last_remote_head;
            }
            if st.last_compacted_at.is_none() {
                st.last_compacted_at = cursor.last_compacted_at;
            }
            if st.last_snapshot_id.is_none() {
                st.last_snapshot_id = cursor.last_snapshot_id.or_else(|| {
                    store
                        .latest_local_snapshot()
                        .ok()
                        .flatten()
                        .map(|m| m.snapshot_id)
                });
            }
        }
        st
    }

    async fn run_blocking_slot(
        &self,
        label: &'static str,
        work: Box<dyn FnOnce() -> Result<Box<dyn FnOnce(&mut SyncStatus) + Send>> + Send>,
    ) -> Result<()> {
        let gate = Arc::clone(&self.gate);
        let status = Arc::clone(&self.status);
        let handle = tokio::spawn(async move {
            let _guard = gate.lock_owned().await;
            {
                let mut st = status.write().expect("sync status lock poisoned");
                st.in_progress = true;
            }
            let join_res = tokio::task::spawn_blocking(work).await;
            let outcome = match join_res {
                Ok(res) => res,
                Err(err) => Err(anyhow::anyhow!("{} worker task failed: {}", label, err)),
            };
            let mut st = status.write().expect("sync status lock poisoned");
            st.in_progress = false;
            match outcome {
                Ok(apply_status) => {
                    apply_status(&mut st);
                    st.last_error = None;
                    Ok(())
                }
                Err(err) => {
                    st.last_error = Some(err.to_string());
                    Err(err)
                }
            }
        });
        handle
            .await
            .expect("sync runtime coordinator task panicked")
    }

    pub async fn run_sync(&self, store: Arc<Store>, force: bool) -> Result<SyncReport> {
        let cfg = store.live_config().sync;
        let out = Arc::new(Mutex::new(None::<SyncReport>));
        let out_cl = Arc::clone(&out);
        self.run_blocking_slot(
            "sync",
            Box::new(move || {
                let report = SyncEngine::new(store, cfg).sync_once(force)?;
                *out_cl.lock().expect("sync report slot poisoned") = Some(report.clone());
                Ok(Box::new(move |st: &mut SyncStatus| {
                    st.last_sync_at = Some(report.synced_at.clone());
                    st.last_remote_head = report.remote_head.clone();
                    if report.snapshot_id.is_some() {
                        st.last_snapshot_id = report.snapshot_id.clone();
                    }
                    if report.compacted {
                        st.last_compacted_at = Some(report.synced_at.clone());
                    }
                    st.last_pushed_segments = report.pushed_segments;
                    st.last_pulled_segments = report.pulled_segments;
                    st.last_ops_applied = report.ops_applied;
                    st.last_noop = report.noop;
                    st.total_pushes += report.pushed_segments as u64;
                    st.total_pulls += report.pulled_segments as u64;
                }))
            }),
        )
        .await?;
        let report = out
            .lock()
            .expect("sync report slot poisoned")
            .take()
            .expect("sync report stored");
        Ok(report)
    }

    pub async fn run_compact(
        &self,
        store: Arc<Store>,
        local_only: bool,
        prune_now: bool,
    ) -> Result<CompactReport> {
        let cfg = store.live_config().sync;
        let out = Arc::new(Mutex::new(None::<CompactReport>));
        let out_cl = Arc::clone(&out);
        self.run_blocking_slot(
            "compaction",
            Box::new(move || {
                let report = SyncEngine::new(store, cfg).compact_once(local_only, prune_now)?;
                *out_cl.lock().expect("compact report slot poisoned") = Some(report.clone());
                Ok(Box::new(move |st: &mut SyncStatus| {
                    st.last_compacted_at = Some(report.compacted_at.clone());
                    st.last_snapshot_id = Some(report.snapshot_id.clone());
                    if let Some(head) = report.remote_head.clone() { st.last_remote_head = Some(head); }
                }))
            }),
        )
        .await?;
        let report = out
            .lock()
            .expect("compact report slot poisoned")
            .take()
            .expect("compact report stored");
        Ok(report)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionRoute {
    #[serde(alias = "namespace")]
    pub space: String,
    pub cwd: String,
}

/// Machine-local session-to-space routing index (`run/session_routes.json`, never synced).
/// Guarantees Layer 0 transcript archiving never leaks conversations across spaces.
pub struct SessionRouteIndex {
    path: PathBuf,
    routes: RwLock<BTreeMap<String, SessionRoute>>,
}

impl SessionRouteIndex {
    pub fn load(run_dir: &Path) -> Self {
        let path = run_dir.join("session_routes.json");
        let map = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<BTreeMap<String, SessionRoute>>(&raw).ok())
            .unwrap_or_default();
        Self {
            path,
            routes: RwLock::new(map),
        }
    }

    pub fn record(&self, session_id: &str, space: &str, cwd: &str) {
        let sid = session_id.trim();
        if sid.is_empty() {
            return;
        }
        let next = SessionRoute {
            space: space.to_string(),
            cwd: cwd.to_string(),
        };
        let snapshot = {
            let mut map = self.routes.write().expect("session routes lock poisoned");
            if let Some(existing) = map.get(sid) {
                if existing == &next {
                    return;
                }
                // Sticky project-session ownership: once a conversation was opened in a concrete
                // project workspace, never let a cross-directory shell hook reassign its transcript
                // to a different space.
                if existing.space != space && !existing.cwd.is_empty() {
                    return;
                }
            }
            map.insert(sid.to_string(), next);
            map.clone()
        };
        let text = serde_json::to_string_pretty(&snapshot).unwrap_or_default();
        let tmp = self.path.with_extension(format!("tmp-{}", ulid::Ulid::new()));
        if fs::write(&tmp, text).is_ok() {
            let _ = fs::rename(&tmp, &self.path);
        }
    }

    pub fn get(&self, session_id: &str) -> Option<SessionRoute> {
        self.routes
            .read()
            .expect("session routes lock poisoned")
            .get(session_id)
            .cloned()
    }

    pub fn owner_of(&self, session_id: &str) -> Option<String> {
        self.get(session_id).map(|r| r.space)
    }
}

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
struct SpaceSlot {
    space: String,
    store: Arc<Store>,
    events_tx: broadcast::Sender<ServerEvent>,
    sync: Arc<SyncRuntime>,
    hydrated_cache: Arc<HydratedCacheManager>,
    data_plane: Arc<DataPlaneRuntime>,
    data_put_lock: Arc<tokio::sync::Mutex<()>>,
    ws_write_lock: Arc<tokio::sync::Mutex<()>>,
    citations: Arc<DailyCitationBuffer>,
    cue_tracker: Arc<SessionCueTracker>,
}

impl SpaceSlot {
    fn from_store(store: Arc<Store>) -> Self {
        let (events_tx, _) = broadcast::channel(512);
        let sync = Arc::new(SyncRuntime::new(&store));
        let hydrated_cache = Arc::new(HydratedCacheManager::new());
        let data_put_lock = Arc::new(tokio::sync::Mutex::new(()));
        let ws_write_lock = Arc::new(tokio::sync::Mutex::new(()));
        let data_plane = Arc::new(DataPlaneRuntime::new_with_commit_lock(Arc::clone(&data_put_lock)));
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
            citations,
            cue_tracker,
        }
    }
}

pub const MAX_ACTIVE_PAIR_CODES: usize = 16;

#[derive(Debug, Clone, Default)]
pub struct AllowedHostsPolicy {
    pub http_and_https: HashSet<String>,
    pub https_only: HashSet<String>,
}

impl AllowedHostsPolicy {
    pub fn load(global_home: &Path) -> Self {
        let mut http_and_https = Config::load_or_default(global_home).normalized_allowed_hosts();
        let mut https_only = HashSet::new();
        if let Some(remote) = kernel_core::remote::load_remote_state(global_home) {
            let (h_only, tcp_h) = remote.normalized_host_sets();
            https_only.extend(h_only);
            http_and_https.extend(tcp_h);
        }
        Self {
            http_and_https,
            https_only,
        }
    }

    pub fn allows_host(&self, host: &str) -> bool {
        self.http_and_https.contains(host) || self.https_only.contains(host)
    }

    pub fn allows_origin(&self, is_https: bool, host: &str) -> bool {
        if is_https {
            self.allows_host(host)
        } else {
            self.http_and_https.contains(host)
        }
    }
}

struct AllowedHostsCacheInner {
    last_checked_sec: u64,
    last_config_mtime: Option<std::time::SystemTime>,
    last_remote_mtime: Option<std::time::SystemTime>,
    policy: Arc<AllowedHostsPolicy>,
}

pub struct SpaceRegistry {
    global_home: PathBuf,
    auth_token: String,
    http_port: u16,
    ui_dir: Option<PathBuf>,
    default_slot: SpaceSlot,
    slots: RwLock<HashMap<String, SpaceSlot>>,
    session_routes: SessionRouteIndex,
    allowed_hosts_cache: Mutex<AllowedHostsCacheInner>,
    pair_codes: Mutex<HashMap<String, std::time::Instant>>,
    local_compact_retry_after: Mutex<HashMap<String, std::time::Instant>>,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
}

fn path_mtime(path: &Path) -> Option<std::time::SystemTime> {
    match fs::metadata(path) {
        Ok(meta) => meta.modified().ok(),
        Err(_) => None,
    }
}

fn unix_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl SpaceRegistry {
    fn new(
        default_slot: SpaceSlot,
        auth_token: String,
        http_port: u16,
        ui_dir: Option<PathBuf>,
    ) -> Arc<Self> {
        let global_home = default_slot.store.global_home().to_path_buf();
        let initial_config_mtime = path_mtime(&global_home.join("config.toml"));
        let initial_remote_mtime = path_mtime(&kernel_core::remote::remote_state_path(&global_home));
        let initial_policy = Arc::new(AllowedHostsPolicy::load(&global_home));
        let allowed_hosts_cache = Mutex::new(AllowedHostsCacheInner {
            last_checked_sec: unix_now_secs(),
            last_config_mtime: initial_config_mtime,
            last_remote_mtime: initial_remote_mtime,
            policy: initial_policy,
        });
        let session_routes = SessionRouteIndex::load(default_slot.store.run_dir());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut slots = HashMap::new();
        slots.insert(default_slot.space.clone(), default_slot.clone());
        Arc::new(Self {
            global_home,
            auth_token,
            http_port,
            ui_dir,
            default_slot,
            slots: RwLock::new(slots),
            session_routes,
            allowed_hosts_cache,
            pair_codes: Mutex::new(HashMap::new()),
            local_compact_retry_after: Mutex::new(HashMap::new()),
            shutdown_tx,
            shutdown_rx,
        })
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

    pub fn mint_pair_code_with_ttl(&self, ttl: std::time::Duration) -> String {
        use base64::Engine;
        let mut raw = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut raw);
        let code = format!(
            "pair_{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw)
        );
        let now = std::time::Instant::now();
        let mut map = self.pair_codes.lock().expect("pair_codes lock poisoned");
        map.retain(|_, exp| *exp > now);
        while map.len() >= MAX_ACTIVE_PAIR_CODES {
            let oldest_key = map
                .iter()
                .min_by_key(|(_, exp)| **exp)
                .map(|(k, _)| k.clone())
                .expect("non-empty pair_codes map");
            map.remove(&oldest_key);
        }
        map.insert(code.clone(), now + ttl);
        code
    }

    pub fn consume_pair_code(&self, code: &str) -> bool {
        let trimmed = code.trim();
        if trimmed.is_empty() {
            return false;
        }
        let now = std::time::Instant::now();
        let mut map = self.pair_codes.lock().expect("pair_codes lock poisoned");
        map.retain(|_, exp| *exp > now);
        map.remove(trimmed).is_some()
    }

    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown_rx.clone()
    }

    pub fn notify_shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    pub fn global_home(&self) -> &Path {
        &self.global_home
    }

    pub fn record_session_route(&self, session_id: &str, space: &str, cwd: &str) {
        self.session_routes.record(session_id, space, cwd);
    }

    fn resolve_owner_for_cwd(&self, fallback_sp: &str, cwd: &str) -> String {
        if !cwd.is_empty() && Path::new(cwd).exists() {
            let cfg = Config::load_or_default(&self.global_home);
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
            slots
                .iter()
                .find_map(|(sp_id, slot)| {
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

    fn build_app_state(self: &Arc<Self>, slot: SpaceSlot) -> AppState {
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
        let target_id = if let Some(raw) = explicit_sp.map(str::trim).filter(|s| !s.is_empty()) {
            raw.to_string()
        } else if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
            let cfg = Config::load_or_default(&self.global_home);
            if cfg.spaces.is_empty() {
                DEFAULT_SPACE_ID.to_string()
            } else {
                resolve_space_for_cwd(&self.global_home, &cfg, Path::new(dir)).space
            }
        } else {
            DEFAULT_SPACE_ID.to_string()
        };

        if target_id == self.default_slot.space {
            return Ok(self.build_app_state(self.default_slot.clone()));
        }

        let cfg = Config::load_or_default(&self.global_home);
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

    fn resolve_or_open_slot_locked(
        &self,
        slots: &mut HashMap<String, SpaceSlot>,
        target_id: String,
        paths: &kernel_core::space::SpacePaths,
    ) -> Result<SpaceSlot, (StatusCode, String)> {
        if let Some(existing) = matching_slot(slots, &target_id, paths) {
            return Ok(existing);
        }
        let layout = StoreLayout::for_space(&self.global_home, paths);
        let store = Store::open_with_layout(layout)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let slot = SpaceSlot::from_store(Arc::new(store));
        slots.insert(target_id, slot.clone());
        Ok(slot)
    }

    pub fn list_spaces(&self) -> Vec<SpaceSummary> {
        let cfg = Config::load_or_default(&self.global_home);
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

    pub async fn run_scheduled_syncs_with_backoff(
        self: &Arc<Self>,
        failure_backoff: std::time::Duration,
    ) {
        let cfg = Config::load_or_default(&self.global_home);
        let mut ids = vec![DEFAULT_SPACE_ID.to_string()];
        ids.extend(cfg.spaces.keys().cloned());
        for sp_id in ids {
            let eff = cfg.effective_for_space(&sp_id);
            let want_cp = eff.sync.enabled && eff.sync.backend != "none";
            let want_local_compact = !want_cp
                && !self.is_local_compact_backed_off(&sp_id)
                && resolve_space_paths(&self.global_home, &cfg, &sp_id)
                    .ok()
                    .is_some_and(|paths| {
                        SyncEngine::should_auto_compact_local(&paths.memory_dir, &eff.sync)
                    });
            let dp_req = crate::data_plane::auto_data_plane_sync_request(&eff);
            if !want_cp && !want_local_compact && dp_req.is_none() {
                continue;
            }
            let app = match self.resolve(Some(&sp_id), None) {
                Ok(app) => app,
                Err((status, msg)) => {
                    tracing::warn!("scheduled sync failed to resolve space {} ({}): {}", sp_id, status, msg);
                    continue;
                }
            };
            if want_cp {
                if let Err(err) = app.trigger_sync(false).await {
                    tracing::warn!("scheduled remote sync failed for {}: {}", sp_id, err);
                }
            } else if want_local_compact {
                match app.trigger_compact(true, false).await {
                    Ok(_) => {
                        self.local_compact_retry_after
                            .lock()
                            .expect("local_compact_retry_after lock poisoned")
                            .remove(&sp_id);
                    }
                    Err(err) => {
                        tracing::warn!("automatic local compaction failed for {} (backoff {}s): {}", sp_id, failure_backoff.as_secs(), err);
                        self.local_compact_retry_after
                            .lock()
                            .expect("local_compact_retry_after lock poisoned")
                            .insert(sp_id.clone(), std::time::Instant::now() + failure_backoff);
                    }
                }
            }
            if let Some(req) = dp_req {
                if let Ok(rep) = app.data_plane.sync(app.store.clone(), req).await {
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
            }
        }
    }
}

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
    pub citations: Arc<DailyCitationBuffer>,
    pub cue_tracker: Arc<SessionCueTracker>,
    pub registry: Arc<SpaceRegistry>,
}

impl AppState {
    pub fn new(store: Arc<Store>, http_port: u16) -> Result<Self> {
        Self::new_with_ui(store, http_port, None)
    }

    pub fn new_with_ui(
        store: Arc<Store>,
        http_port: u16,
        ui_dir: Option<PathBuf>,
    ) -> Result<Self> {
        let auth_token = load_or_create_auth_token(store.run_dir())?;
        let default_slot = SpaceSlot::from_store(store);
        let registry = SpaceRegistry::new(default_slot.clone(), auth_token, http_port, ui_dir);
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
        let report = self.sync.run_sync(self.store.clone(), force).await?;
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
            .run_compact(self.store.clone(), local_only, prune_now)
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
/// (`X-Kernel-Space` header -> `?space=` / `?ns=` query param -> `X-Kernel-Cwd` auto-route -> `"default"`).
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
        let query_sp = parts.uri.query().and_then(|q| {
            extract_query_param(q, "space").or_else(|| extract_query_param(q, "ns"))
        });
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
    fs::write(&path, format!("{}\n", token))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn sample_mem(id: &str, key: &str, title: &str) -> OpPayload {
        OpPayload::MemoryUpsert {
            id: id.into(),
            key: key.into(),
            name: key.into(),
            title: title.into(),
            layer: "semantic".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "desc".into(),
            body: "body".into(),
            base_op_id: String::new(),
            pattern_key: String::new(),
            component: String::new(),
            kind: "rule".into(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            last_updated_at: "2026-01-16T00:00:00Z".into(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: serde_json::Value::Null,
        }
    }

    #[test]
    fn daily_citation_buffer_dedup_caps_rollover_and_idle_seal() {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        store
            .commit_ops(
                ActorRef {
                    kind: "agent".into(),
                    client: "test".into(),
                    session_id: None,
                },
                Some("personal"),
                vec![
                    sample_mem("01MEM_A", "alpha.one", "Alpha One"),
                    sample_mem("01MEM_B", "alpha.two", "Alpha Two"),
                    sample_mem("01MEM_C", "alpha.three", "Alpha Three"),
                ],
            )
            .unwrap();
        store.seal_wal().unwrap();
        assert_eq!(store.wal_op_count(), 0);

        // 1. Empty flush / invalid inputs are safe no-ops
        let buf = DailyCitationBuffer::with_limits(2, 3);
        assert_eq!(buf.flush(&store), 0);
        buf.record_cli_get(&store, "   ", "2026-01-17T10:00:00Z");
        buf.record_cli_get(&store, "alpha.one", "bad-ts");
        assert_eq!(buf.pending_count(), 0);

        // 2. Duplicate same-day reads deduplicate; max_daily_seen=2 caps the 3rd distinct key
        buf.record_cli_get(&store, "alpha.one", "2026-01-17T10:00:00Z");
        buf.record_cli_get(&store, "alpha.one", "2026-01-17T11:00:00Z");
        assert_eq!(buf.pending_count(), 1);
        buf.record_cli_get(&store, "alpha.two", "2026-01-17T12:00:00Z");
        buf.record_cli_get(&store, "alpha.three", "2026-01-17T13:00:00Z");
        assert_eq!(buf.pending_count(), 2);
        assert_eq!(store.wal_op_count(), 0);

        // 3. UTC day rollover flushes previous day's pending keys and resets seen_hashes
        buf.record_cli_get(&store, "alpha.three", "2026-01-18T01:00:00Z");
        assert_eq!(buf.pending_count(), 1);
        assert_eq!(store.wal_op_count(), 1);
        assert_eq!(
            store.graph().nodes_by_key["alpha.one"].citation_days,
            1
        );
        assert_eq!(buf.flush(&store), 1);
        assert_eq!(
            store.graph().nodes_by_key["alpha.three"].citation_days,
            1
        );

        // 4. Threshold auto-flush (threshold = 2)
        let thresh_buf = DailyCitationBuffer::with_limits(10, 2);
        thresh_buf.record_cli_get(&store, "alpha.one", "2026-01-19T09:00:00Z");
        assert_eq!(thresh_buf.pending_count(), 1);
        thresh_buf.record_cli_get(&store, "alpha.two", "2026-01-19T09:05:00Z");
        assert_eq!(thresh_buf.pending_count(), 0);
        assert_eq!(
            store.graph().nodes_by_key["alpha.one"].citation_days,
            2
        );

        // 5. Idle seal_all_wals keeps wal_op_count == 0 when WAL is clean, while flush_and_seal_all_wals flushes
        store.seal_wal().unwrap();
        assert_eq!(store.wal_op_count(), 0);
        let app = AppState::new(store.clone(), 0).unwrap();
        app.citations
            .record_cli_get(&store, "alpha.two", "2026-01-20T08:00:00Z");
        assert_eq!(app.citations.pending_count(), 1);
        app.registry.seal_all_wals();
        assert_eq!(app.citations.pending_count(), 1);
        assert_eq!(store.wal_op_count(), 0);
        app.registry.flush_and_seal_all_wals();
        assert_eq!(app.citations.pending_count(), 0);
        assert_eq!(
            store.graph().nodes_by_key["alpha.two"].citation_days,
            3
        );

        // 6. SessionCueTracker taxonomy cooldown
        let tracker = SessionCueTracker::new();
        assert!(tracker.should_emit_taxonomy_nudge("r.root", 10_000, 5_000));
        assert!(!tracker.should_emit_taxonomy_nudge("r.root", 12_000, 5_000));
        assert!(tracker.should_emit_taxonomy_nudge("r.root", 16_000, 5_000));
    }

    #[tokio::test]
    async fn sync_runtime_recovers_from_worker_panic_and_early_caller_drop() {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let rt = Arc::new(SyncRuntime::new(&store));

        // 1. Panicking blocking task MUST reset in_progress = false and populate last_error
        let err = rt
            .run_blocking_slot(
                "compaction",
                Box::new(|| -> Result<Box<dyn FnOnce(&mut SyncStatus) + Send>> {
                    panic!("simulated compact worker panic");
                }),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("compaction worker task failed"));
        let st_after_panic = rt.snapshot(&store);
        assert!(!st_after_panic.in_progress);
        assert!(st_after_panic
            .last_error
            .as_deref()
            .unwrap_or_default()
            .contains("compaction worker task failed"));

        // 2. Dropping caller future mid-flight MUST NOT release gate early or leave in_progress stuck
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (entered_async_tx, entered_async_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::task::spawn_blocking(move || {
            let _ = entered_rx.recv();
            let _ = entered_async_tx.send(());
        });
        {
            use std::future::Future;
            let mut drop_fut = Box::pin(rt.run_blocking_slot(
                "compaction",
                Box::new(move || {
                    let _ = entered_tx.send(());
                    let _ = release_rx.recv();
                    Ok(Box::new(|st: &mut SyncStatus| {
                        st.last_snapshot_id = Some("snap-drop-safe".into());
                    }))
                }),
            ));
            let waker = futures_util::task::noop_waker();
            let mut cx = std::task::Context::from_waker(&waker);
            assert!(drop_fut.as_mut().poll(&mut cx).is_pending());
            let _ = entered_async_rx.await;
        }
        assert!(rt.snapshot(&store).in_progress);
        // Blocking worker is still holding the gate; now release it and verify clean state update
        let _ = release_tx.send(());
        let _ = rt.gate.lock().await;
        let st_done = rt.snapshot(&store);
        assert!(!st_done.in_progress);
        assert_eq!(st_done.last_snapshot_id.as_deref(), Some("snap-drop-safe"));
        assert!(st_done.last_error.is_none());
    }

    #[test]
    fn space_registry_resolve_reuses_slot_inserted_while_waiting_for_write_lock() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.spaces.insert(
            "cold_dcl".into(),
            kernel_core::config::SpaceConfig {
                label: "Cold DCL".into(),
                ..Default::default()
            },
        );
        cfg.save(dir.path()).unwrap();

        let default_store = Arc::new(Store::open(dir.path()).unwrap());
        let app = AppState::new(default_store, 0).unwrap();
        let reg = Arc::clone(&app.registry);

        let paths = resolve_space_paths(dir.path(), &cfg, "cold_dcl").unwrap();
        let mut slots = reg.slots.write().unwrap();
        // 1. Cold open populates slot
        let opened = reg
            .resolve_or_open_slot_locked(&mut slots, "cold_dcl".into(), &paths)
            .unwrap();
        // 2. Second caller entering write lock after slot was inserted reuses exact same Store
        let reused = reg
            .resolve_or_open_slot_locked(&mut slots, "cold_dcl".into(), &paths)
            .unwrap();
        assert!(Arc::ptr_eq(&reused.store, &opened.store));
        // 3. Open error path (memory_dir is a regular file) returns 500 cleanly
        let blocker = dir.path().join("blocked-space-file");
        fs::write(&blocker, "not-a-dir").unwrap();
        let mut bad_paths = paths;
        bad_paths.memory_dir = blocker;
        let err = reg
            .resolve_or_open_slot_locked(&mut slots, "bad_space".into(), &bad_paths)
            .err()
            .expect("opening store on regular file must fail");
        assert_eq!(err.0, StatusCode::INTERNAL_SERVER_ERROR);
    }
}
