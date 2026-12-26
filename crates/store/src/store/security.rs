use kernel_core::config::{Config, CredentialsFile};
use kernel_core::redact::{
    extract_known_secrets_from_credentials, is_sensitive_env_key, SecretGuard,
};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    exists: bool,
    len: u64,
    modified_ns: u128,
    ino: u64,
}

impl FileStamp {
    fn capture(path: &Path) -> Self {
        match fs::metadata(path) {
            Ok(meta) => {
                let modified_ns = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                #[cfg(unix)]
                let ino = {
                    use std::os::unix::fs::MetadataExt;
                    meta.ino()
                };
                #[cfg(not(unix))]
                let ino = 0;
                Self {
                    exists: true,
                    len: meta.len(),
                    modified_ns,
                    ino,
                }
            }
            Err(_) => Self {
                exists: false,
                len: 0,
                modified_ns: 0,
                ino: 0,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SecurityFileStamps {
    config: FileStamp,
    global_creds: FileStamp,
    space_creds: Option<FileStamp>,
}

impl SecurityFileStamps {
    pub(super) fn capture(global_home: &Path, explicit_creds: Option<&Path>) -> Self {
        Self {
            config: FileStamp::capture(&global_home.join("config.toml")),
            global_creds: FileStamp::capture(&global_home.join("credentials.toml")),
            space_creds: explicit_creds.map(FileStamp::capture),
        }
    }
}

/// Versioned runtime snapshot coupling live space `Config`, live `CredentialsFile`,
/// and a `SecretGuard` that monotonically retains all credentials observed in this process
/// lifetime across credential rotation windows (`P2-13`).
#[derive(Debug, Clone)]
pub struct LiveSecurityBundle {
    pub config: Config,
    pub global_credentials: CredentialsFile,
    pub space_credentials: CredentialsFile,
    pub secret_guard: SecretGuard,
    credentials_file: Option<PathBuf>,
    retained_secrets: BTreeSet<String>,
    stamps: SecurityFileStamps,
}

fn collect_sensitive_env_secrets() -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (k, v) in std::env::vars() {
        if is_sensitive_env_key(&k) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                out.insert(trimmed.to_string());
            }
        }
    }
    out
}

fn build_guard_from_retained(
    retained: &BTreeSet<String>,
    global_creds: &CredentialsFile,
    space_creds: &CredentialsFile,
) -> (BTreeSet<String>, SecretGuard) {
    let mut next_retained = retained.clone();
    for s in extract_known_secrets_from_credentials(global_creds) {
        next_retained.insert(s);
    }
    for s in extract_known_secrets_from_credentials(space_creds) {
        next_retained.insert(s);
    }
    let list: Vec<String> = next_retained.iter().cloned().collect();
    let guard = SecretGuard::from_known_secrets(&list);
    (next_retained, guard)
}

impl LiveSecurityBundle {
    pub(super) fn load_initial(
        global_home: &Path,
        space_id: &str,
        explicit_creds: Option<&Path>,
        initial_config: Config,
    ) -> Self {
        let stamps = SecurityFileStamps::capture(global_home, explicit_creds);
        let global_credentials = CredentialsFile::load_or_default(global_home);
        let space_credentials =
            CredentialsFile::load_for_space(global_home, space_id, explicit_creds);
        let env_secrets = collect_sensitive_env_secrets();
        let (retained_secrets, secret_guard) =
            build_guard_from_retained(&env_secrets, &global_credentials, &space_credentials);
        Self {
            config: initial_config,
            global_credentials,
            space_credentials,
            secret_guard,
            credentials_file: explicit_creds.map(Path::to_path_buf),
            retained_secrets,
            stamps,
        }
    }

    pub(super) fn credentials_file(&self) -> Option<&Path> {
        self.credentials_file.as_deref()
    }

    pub(super) fn stamps_match(&self, current: &SecurityFileStamps) -> bool {
        self.stamps == *current
    }

    /// Reload config, dynamically re-resolved space `credentials_file` (`R12-P1-12`), credentials,
    /// and monotonic `SecretGuard` as one coherent generation (`R13-P1-16`: capture file stamps
    /// BEFORE and AFTER reads and retry on concurrent mutation so stale bytes are never paired
    /// with a newer file stamp).
    pub(super) fn reload_from(&self, global_home: &Path, space_id: &str) -> Self {
        let mut last_attempt = None;
        for _ in 0..3 {
            let cfg_before = SecurityFileStamps::capture(global_home, None);
            let (config, next_creds_file, cfg_ok) = match Config::load_strict(global_home) {
                Ok(global_cfg) => {
                    let eff_cfg = global_cfg.effective_for_space(space_id);
                    let resolved_creds = kernel_core::space::resolve_space_paths(
                        global_home,
                        &global_cfg,
                        space_id,
                    )
                    .map(|sp| sp.credentials_file)
                    .unwrap_or_else(|_| self.credentials_file.clone());
                    (eff_cfg, resolved_creds, true)
                }
                Err(err) => {
                    tracing::error!(
                        error = %err,
                        "config.toml is invalid; retaining last known-good space configuration"
                    );
                    (self.config.clone(), self.credentials_file.clone(), false)
                }
            };
            let creds_before = SecurityFileStamps::capture(global_home, next_creds_file.as_deref());
            let global_credentials = CredentialsFile::load_or_default(global_home);
            let space_credentials =
                CredentialsFile::load_for_space(global_home, space_id, next_creds_file.as_deref());
            let after = SecurityFileStamps::capture(global_home, next_creds_file.as_deref());
            // Always stamp with pre-read stamps on mismatch so a newer edit triggers reload.
            let coherent = cfg_before.config == creds_before.config && creds_before == after;
            let stamps = if coherent {
                after
            } else {
                SecurityFileStamps {
                    config: cfg_before.config,
                    global_creds: creds_before.global_creds,
                    space_creds: creds_before.space_creds,
                }
            };
            let (retained_secrets, secret_guard) = build_guard_from_retained(
                &self.retained_secrets,
                &global_credentials,
                &space_credentials,
            );
            let candidate = Self {
                config,
                global_credentials,
                space_credentials,
                secret_guard,
                credentials_file: next_creds_file,
                retained_secrets,
                stamps,
            };
            if coherent || !cfg_ok {
                return candidate;
            }
            last_attempt = Some(candidate);
        }
        last_attempt.expect("reload loop runs at least once")
    }
}
