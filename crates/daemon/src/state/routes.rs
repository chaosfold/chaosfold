use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionRoute {
    pub space: String,
    pub cwd: String,
}

/// Machine-local session-to-space routing index (`run/session_routes.json`, never synced).
/// Guarantees Layer 0 transcript archiving never leaks conversations across spaces.
pub struct SessionRouteIndex {
    path: PathBuf,
    routes: RwLock<BTreeMap<String, SessionRoute>>,
    corrupted_on_load: bool,
}

impl SessionRouteIndex {
    pub fn load(run_dir: &Path) -> Self {
        let path = run_dir.join("session_routes.json");
        let mut corrupted_on_load = false;
        let map = if path.exists() {
            match fs::read_to_string(&path)
                .ok()
                .and_then(|raw| serde_json::from_str::<BTreeMap<String, SessionRoute>>(&raw).ok())
            {
                Some(parsed) => parsed,
                None => {
                    corrupted_on_load = true;
                    tracing::warn!(
                        path = %path.display(),
                        "session_routes.json could not be parsed; starting with empty route index"
                    );
                    BTreeMap::new()
                }
            }
        } else {
            BTreeMap::new()
        };
        Self {
            path,
            routes: RwLock::new(map),
            corrupted_on_load,
        }
    }

    pub fn corrupted_on_load(&self) -> bool {
        self.corrupted_on_load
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
        let text = serde_json::to_string_pretty(&*map).unwrap_or_default();
        if let Err(err) = kernel_core::atomic_fs::atomic_write_bytes(&self.path, text.as_bytes()) {
            tracing::warn!(
                path = %self.path.display(),
                error = %err,
                "failed to persist session_routes.json"
            );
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
