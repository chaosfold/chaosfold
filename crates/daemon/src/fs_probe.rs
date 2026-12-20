use std::any::Any;
use std::collections::HashMap;
use std::path::{Component, Path};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

pub const PASSIVE_FS_PROBE_TIMEOUT: Duration = Duration::from_millis(500);
pub const EXPLICIT_FS_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const DEFAULT_MAX_CONCURRENT_FS_PROBES: usize = 4;
const DEFAULT_BREAKER_COOLDOWN: Duration = Duration::from_secs(300);

#[derive(Debug, PartialEq, Eq)]
pub enum FsProbeError {
    CircuitOpen(String),
    Saturated(String),
    TimedOut(String),
    TaskPanicked,
}

impl std::fmt::Display for FsProbeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CircuitOpen(root) => write!(
                f,
                "local filesystem probe paused for '{}' after a recent timeout (check macOS folder permissions or slow mount)",
                root
            ),
            Self::Saturated(root) => write!(
                f,
                "local filesystem probe concurrency limit reached while checking '{}'",
                root
            ),
            Self::TimedOut(root) => write!(
                f,
                "local filesystem probe timed out for '{}' (check macOS folder permissions or slow mount)",
                root
            ),
            Self::TaskPanicked => write!(f, "local filesystem probe worker task aborted"),
        }
    }
}

/// Normalize a local path into a circuit-breaker bucket key so a single TCC-blocked
/// or hung-mount timeout pauses redundant probes across that entire protected root
/// (`/Users/<user>/{Downloads,Desktop,Documents,Library/Mobile Documents}` or `/Volumes/<vol>`).
pub fn circuit_breaker_key(path: &Path) -> String {
    let comps: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(os) => Some(os.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();

    if comps.len() >= 3 && comps[0] == "Users" {
        if matches!(comps[2].as_str(), "Downloads" | "Desktop" | "Documents") {
            return format!("/{}/{}/{}", comps[0], comps[1], comps[2]);
        }
        if comps.len() >= 4 && comps[2] == "Library" && comps[3] == "Mobile Documents" {
            return format!("/{}/{}/{}/{}", comps[0], comps[1], comps[2], comps[3]);
        }
    }
    if comps.len() >= 2 && comps[0] == "Volumes" {
        return format!("/{}/{}", comps[0], comps[1]);
    }
    let target = if path.extension().is_some() {
        path.parent().unwrap_or(path)
    } else {
        path
    };
    let s = target.to_string_lossy();
    if s.is_empty() {
        "/".to_string()
    } else {
        s.into_owned()
    }
}

/// Bounded blocking executor with per-root timeout circuit breaker for arbitrary user paths.
/// Guarantees hung macOS TCC prompts (`~/Downloads`, `~/Desktop`, `~/Documents`) or stalled
/// mounts can never block Tokio async worker threads or starve HTTP/UDS request handling.
pub struct FsProbeGuard {
    semaphore: Arc<Semaphore>,
    cooldown: Duration,
    open_until: Mutex<HashMap<String, Instant>>,
}

impl FsProbeGuard {
    pub fn new(max_concurrency: usize, cooldown: Duration) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(max_concurrency.max(1))),
            cooldown,
            open_until: Mutex::new(HashMap::new()),
        }
    }

    pub fn is_circuit_open(&self, key: &str) -> bool {
        let now = Instant::now();
        let mut map = self
            .open_until
            .lock()
            .expect("fs probe breaker lock poisoned");
        if let Some(&until) = map.get(key) {
            if now < until {
                return true;
            }
            map.remove(key);
        }
        false
    }

    fn trip_circuit(&self, key: String) {
        let mut map = self
            .open_until
            .lock()
            .expect("fs probe breaker lock poisoned");
        map.insert(key, Instant::now() + self.cooldown);
    }

    async fn run_probe_erased(
        &self,
        path: &Path,
        timeout: Duration,
        f: Box<dyn FnOnce() -> Box<dyn Any + Send> + Send>,
    ) -> Result<Box<dyn Any + Send>, FsProbeError> {
        let key = circuit_breaker_key(path);
        if self.is_circuit_open(&key) {
            return Err(FsProbeError::CircuitOpen(key));
        }
        let Ok(permit) = Arc::clone(&self.semaphore).try_acquire_owned() else {
            return Err(FsProbeError::Saturated(key));
        };
        let handle = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            f()
        });
        match tokio::time::timeout(timeout, handle).await {
            Ok(Ok(val)) => Ok(val),
            Ok(Err(_)) => Err(FsProbeError::TaskPanicked),
            Err(_) => {
                self.trip_circuit(key.clone());
                Err(FsProbeError::TimedOut(key))
            }
        }
    }

    pub async fn run_probe<T, F>(
        &self,
        path: &Path,
        timeout: Duration,
        f: F,
    ) -> Result<T, FsProbeError>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        self.run_probe_erased(path, timeout, Box::new(move || Box::new(f())))
            .await
            .map(|boxed| *boxed.downcast::<T>().expect("fs probe type mismatch"))
    }

    pub async fn run_probe_result<T, F>(
        &self,
        path: &Path,
        timeout: Duration,
        f: F,
    ) -> anyhow::Result<T>
    where
        T: Send + 'static,
        F: FnOnce() -> anyhow::Result<T> + Send + 'static,
    {
        match self.run_probe(path, timeout, f).await {
            Ok(inner) => inner,
            Err(e) => Err(anyhow::anyhow!(e.to_string())),
        }
    }
}

pub fn default_fs_probe_guard() -> &'static FsProbeGuard {
    static GUARD: OnceLock<FsProbeGuard> = OnceLock::new();
    GUARD.get_or_init(|| {
        FsProbeGuard::new(DEFAULT_MAX_CONCURRENT_FS_PROBES, DEFAULT_BREAKER_COOLDOWN)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn circuit_breaker_key_groups_macos_tcc_roots_volumes_and_generic_paths() {
        assert_eq!(
            circuit_breaker_key(Path::new("/Users/alice/Downloads/data/a.parquet")),
            "/Users/alice/Downloads"
        );
        assert_eq!(
            circuit_breaker_key(Path::new("/Users/alice/Desktop/notes")),
            "/Users/alice/Desktop"
        );
        assert_eq!(
            circuit_breaker_key(Path::new("/Users/alice/Documents/q1.csv")),
            "/Users/alice/Documents"
        );
        assert_eq!(
            circuit_breaker_key(Path::new(
                "/Users/alice/Library/Mobile Documents/com~apple~CloudDocs/file.md"
            )),
            "/Users/alice/Library/Mobile Documents"
        );
        assert_eq!(
            circuit_breaker_key(Path::new("/Users/alice/projects/app/a.csv")),
            "/Users/alice/projects/app"
        );
        assert_eq!(
            circuit_breaker_key(Path::new("/Volumes/NASShare/metrics/2026")),
            "/Volumes/NASShare"
        );
        assert_eq!(
            circuit_breaker_key(Path::new("/var/data/metrics/a.parquet")),
            "/var/data/metrics"
        );
        assert_eq!(
            circuit_breaker_key(Path::new("/var/data/metrics")),
            "/var/data/metrics"
        );
        assert_eq!(circuit_breaker_key(Path::new("")), "/");
        assert_eq!(circuit_breaker_key(Path::new("file.csv")), "/");
    }

    fn probe_ok_value() -> usize {
        42
    }

    fn probe_ok_result() -> anyhow::Result<usize> {
        Ok(7)
    }

    #[tokio::test]
    async fn fs_probe_guard_handles_ok_timeout_breaker_saturation_panic_and_cooldown() {
        let guard = FsProbeGuard::new(1, Duration::from_millis(60));
        let p = Path::new("/Users/alice/Downloads/sub/a.parquet");
        let p_sibling = Path::new("/Users/alice/Downloads/other/b.csv");

        // Fast success
        let v = guard
            .run_probe(p, Duration::from_millis(200), probe_ok_value)
            .await
            .unwrap();
        assert_eq!(v, 42);

        // `run_probe_result` passes through Ok and inner Err
        let r_ok = guard
            .run_probe_result(p, Duration::from_millis(200), probe_ok_result)
            .await
            .unwrap();
        assert_eq!(r_ok, 7);
        let r_inner_err = guard
            .run_probe_result(p, Duration::from_millis(200), || {
                Err::<usize, _>(anyhow::anyhow!("inner fail"))
            })
            .await
            .unwrap_err();
        assert!(r_inner_err.to_string().contains("inner fail"));

        // Task panic maps cleanly to TaskPanicked
        let panic_err = guard
            .run_probe(p, Duration::from_millis(200), || -> usize {
                panic!("simulated worker panic")
            })
            .await
            .unwrap_err();
        assert_eq!(panic_err, FsProbeError::TaskPanicked);
        assert!(panic_err.to_string().contains("aborted"));

        // Timed-out probe trips circuit breaker for the whole TCC root AND holds its permit until unblocked
        let (tx, rx) = mpsc::channel::<()>();
        let to_err = guard
            .run_probe(p, Duration::from_millis(25), move || {
                let _ = rx.recv_timeout(Duration::from_secs(2));
                1usize
            })
            .await
            .unwrap_err();
        assert_eq!(
            to_err,
            FsProbeError::TimedOut("/Users/alice/Downloads".to_string())
        );
        assert!(to_err.to_string().contains("timed out"));

        // Sibling file under same TCC root fast-fails via CircuitOpen without blocking
        let open_err = guard
            .run_probe_result(p_sibling, Duration::from_millis(200), probe_ok_result)
            .await
            .unwrap_err();
        assert!(open_err.to_string().contains("paused"));
        assert!(FsProbeError::CircuitOpen("/Users/alice/Downloads".into())
            .to_string()
            .contains("paused"));

        // Unrelated path while the single permit is still held fast-fails via Saturated
        let sat_err = guard
            .run_probe(
                Path::new("/tmp/other/dir"),
                Duration::from_millis(200),
                probe_ok_value,
            )
            .await
            .unwrap_err();
        assert_eq!(sat_err, FsProbeError::Saturated("/tmp/other/dir".to_string()));
        assert!(sat_err.to_string().contains("concurrency limit"));

        // Unblock stuck thread + wait for cooldown expiry -> circuit auto-recovers
        let _ = tx.send(());
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(!guard.is_circuit_open("/Users/alice/Downloads"));
        let recovered = guard
            .run_probe(p_sibling, Duration::from_millis(200), probe_ok_value)
            .await
            .unwrap();
        assert_eq!(recovered, 42);

        // Exercise process-wide default singleton
        let def_v = default_fs_probe_guard()
            .run_probe(Path::new("/tmp/singleton-probe"), Duration::from_millis(200), || true)
            .await
            .unwrap();
        assert!(def_v);
    }
}
