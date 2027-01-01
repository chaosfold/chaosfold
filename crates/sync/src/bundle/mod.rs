mod slots;
mod wire;

use crate::crypto::{decode_key_base64, encode_key_base64, write_key_file};
use anyhow::{anyhow, Context, Result};
#[cfg(test)]
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
#[cfg(test)]
use base64::Engine;
use kernel_core::config::{Config, ConfigPath, CredentialsFile};
use kernel_core::space::{resolve_space_paths_with_home, validate_space_layouts_with_home};
use serde::{Deserialize, Serialize};
use slots::{
    canonicalize_parent_keep_leaf, collect_allowed_bundle_paths, decode_slot_to_target_path,
    encode_slot_for_path, is_portable_cross_space_slot, normalize_slot_comparable_path,
    portable_tilde_rel, relativize_home_bound_paths_with_home, resolve_key_path_with_home,
    strip_logical_prefix, virtual_slot_dest, VirtualSlotDest,
};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use wire::{compute_checksum, decode_and_verify_bundle_payload, encode_bundle_wire};

pub const BUNDLE_VERSION: u32 = 1;
pub const PLAIN_BUNDLE_PREFIX: &str = "cfg1_";
pub const ENCRYPTED_BUNDLE_PREFIX: &str = "cfge2_";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConfigBundlePayload {
    pub version: u32,
    pub config_toml: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credentials_toml: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub space_credentials: BTreeMap<String, String>,
    #[serde(default)]
    pub keys: BTreeMap<String, String>,
    pub checksum_blake3: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportBundleSummary {
    pub bundle: String,
    pub encrypted: bool,
    pub has_credentials: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub space_credential_slots: Vec<String>,
    pub key_slots: Vec<String>,
    pub char_len: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportBundleSummary {
    pub ok: bool,
    pub home: String,
    pub encrypted: bool,
    pub wrote_config: bool,
    pub wrote_credentials: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub written_space_credentials: Vec<String>,
    pub written_keys: Vec<String>,
}

fn read_cached_sync_key(
    source_cache: &mut std::collections::HashMap<PathBuf, [u8; 32]>,
    key_path: &Path,
) -> Result<[u8; 32]> {
    let norm_src = normalize_slot_comparable_path(key_path);
    if let Some(cached) = source_cache.get(&norm_src) {
        return Ok(*cached);
    }
    let raw_key = fs::read_to_string(key_path).context("read sync key file")?;
    let decoded = decode_key_base64(&raw_key)?;
    source_cache.insert(norm_src, decoded);
    Ok(decoded)
}

struct ExportSlotMap {
    kind: &'static str,
    entries: BTreeMap<String, String>,
    dests: HashMap<VirtualSlotDest, String>,
}

impl ExportSlotMap {
    fn new(kind: &'static str) -> Self {
        Self {
            kind,
            entries: BTreeMap::new(),
            dests: HashMap::new(),
        }
    }

    fn insert(&mut self, cfg: &Config, slot: String, value: String) -> Result<()> {
        let dest = virtual_slot_dest(cfg, &slot)?;
        if let Some(existing) = self.dests.get(&dest) {
            if *existing != value {
                return Err(anyhow!(
                    "conflicting {} map to the same bundle destination '{}' (slot '{}')",
                    self.kind,
                    dest,
                    slot
                ));
            }
            return Ok(());
        }
        self.dests.insert(dest, value.clone());
        self.entries.insert(slot, value);
        Ok(())
    }
}

fn export_space_key_slots(
    home: &Path,
    cfg: &mut Config,
    sp_roots: &[(String, PathBuf)],
    user_home: Option<&str>,
    source_cache: &mut HashMap<PathBuf, [u8; 32]>,
    keys: &mut ExportSlotMap,
) -> Result<bool> {
    let mut cfg_changed = false;
    for (sp_id, sp_mem_dir) in sp_roots {
        let configured_kp =
            resolve_key_path_with_home(sp_mem_dir, &cfg.spaces[sp_id].sync.key_file, user_home)?;
        let kp_exists = configured_kp.is_file();
        let own_space_rel = strip_logical_prefix(sp_mem_dir, &configured_kp);
        // Relativize literal absolute paths belonging to this space even when the file does not
        // exist yet, while preserving absent `~/...` out-of-band references across `$HOME` changes.
        if let Some(ref rel) = own_space_rel {
            let raw_kf = &cfg.spaces[sp_id].sync.key_file;
            if kp_exists || !raw_kf.starts_with_tilde() {
                let expanded = raw_kf.try_expand_tilde_with_home(user_home)?;
                if expanded.is_absolute() {
                    if let Some(sp_cfg) = cfg.spaces.get_mut(sp_id) {
                        sp_cfg.sync.key_file = ConfigPath::from(rel.to_string_lossy().to_string());
                        cfg_changed = true;
                    }
                }
            }
        }
        if kp_exists {
            let slot = if let Some(rel) = own_space_rel {
                format!("space:{}:{}", sp_id, rel.to_string_lossy())
            } else if let Some(rel_home) = strip_logical_prefix(home, &configured_kp) {
                let rel_target = format!("shared-keys/{}", rel_home.to_string_lossy());
                if let Some(sp_cfg) = cfg.spaces.get_mut(sp_id) {
                    sp_cfg.sync.key_file = ConfigPath::from(rel_target.clone());
                    cfg_changed = true;
                }
                format!("space:{}:{}", sp_id, rel_target)
            } else if let Some(tilde_rel) = portable_tilde_rel(&cfg.spaces[sp_id].sync.key_file) {
                let rel_target = format!("shared-keys/{}", tilde_rel);
                if let Some(sp_cfg) = cfg.spaces.get_mut(sp_id) {
                    sp_cfg.sync.key_file = ConfigPath::from(rel_target.clone());
                    cfg_changed = true;
                }
                format!("space:{}:{}", sp_id, rel_target)
            } else if let Some(cand) = sp_roots.iter().find_map(|(id, root)| {
                strip_logical_prefix(root, &configured_kp).and_then(|rel| {
                    let slot = format!("space:{}:{}", id, rel.to_string_lossy());
                    is_portable_cross_space_slot(
                        cfg,
                        Some(sp_id),
                        &cfg.spaces[sp_id].sync.key_file,
                        &slot,
                    )
                    .then_some(slot)
                })
            }) {
                cand
            } else {
                let keep = canonicalize_parent_keep_leaf(&configured_kp);
                format!("ext:{}", keep.to_string_lossy())
            };
            let decoded = read_cached_sync_key(source_cache, &configured_kp)?;
            keys.insert(cfg, slot, encode_key_base64(&decoded))?;
        }
        let default_sp_kp = sp_mem_dir.join("sync.key");
        if default_sp_kp != configured_kp && default_sp_kp.is_file() {
            let decoded = read_cached_sync_key(source_cache, &default_sp_kp)?;
            keys.insert(
                cfg,
                format!("space:{}:sync.key", sp_id),
                encode_key_base64(&decoded),
            )?;
        }
    }
    Ok(cfg_changed)
}

fn export_space_credential_slots(
    home: &Path,
    cfg: &mut Config,
    sp_roots: &[(String, PathBuf)],
    sp_resolved: &[(String, kernel_core::space::SpacePaths)],
) -> Result<(bool, BTreeMap<String, String>)> {
    let mut cfg_changed = false;
    let mut space_credentials = ExportSlotMap::new("space credentials");
    for (sp_id, p) in sp_resolved {
        let Some(sp_cred_path) = p.credentials_file.as_ref().filter(|cp| cp.is_file()) else {
            continue;
        };
        let raw = fs::read_to_string(sp_cred_path).context("read space credentials_file")?;
        let _: CredentialsFile =
            toml::from_str(&raw).context("validate space credentials_file")?;
        let external = strip_logical_prefix(home, sp_cred_path).is_none();
        let slot = if external {
            if let Some(tilde_rel) = portable_tilde_rel(&cfg.spaces[sp_id].credentials_file) {
                let rel_target = format!("spaces/{}/credentials/{}", sp_id, tilde_rel);
                if let Some(sp_cfg) = cfg.spaces.get_mut(sp_id) {
                    sp_cfg.credentials_file = ConfigPath::from(rel_target.clone());
                    cfg_changed = true;
                }
                format!("home:{}", rel_target)
            } else {
                encode_slot_for_path(
                    home,
                    cfg,
                    sp_roots,
                    None,
                    &cfg.spaces[sp_id].credentials_file,
                    sp_cred_path,
                )
            }
        } else {
            encode_slot_for_path(
                home,
                cfg,
                sp_roots,
                None,
                &cfg.spaces[sp_id].credentials_file,
                sp_cred_path,
            )
        };
        if slot == "home:credentials.toml" {
            continue;
        }
        space_credentials.insert(cfg, slot, raw)?;
    }
    Ok((cfg_changed, space_credentials.entries))
}

fn export_default_key_slots(
    home: &Path,
    cfg: &mut Config,
    sp_roots: &[(String, PathBuf)],
    user_home: Option<&str>,
    source_cache: &mut HashMap<PathBuf, [u8; 32]>,
    keys: &mut ExportSlotMap,
) -> Result<bool> {
    let mut cfg_changed = false;
    let default_cfg_kp = resolve_key_path_with_home(home, &cfg.sync.key_file, user_home)?;
    if default_cfg_kp.is_file() {
        let default_slot = if let Some(rel) = strip_logical_prefix(home, &default_cfg_kp) {
            format!("home:{}", rel.to_string_lossy())
        } else if let Some(tilde_rel) = portable_tilde_rel(&cfg.sync.key_file) {
            let rel_target = format!("shared-keys/{}", tilde_rel);
            cfg.sync.key_file = ConfigPath::from(rel_target.clone());
            cfg_changed = true;
            format!("home:{}", rel_target)
        } else if let Some(cand) = sp_roots.iter().find_map(|(id, root)| {
            strip_logical_prefix(root, &default_cfg_kp).and_then(|rel| {
                let slot = format!("space:{}:{}", id, rel.to_string_lossy());
                is_portable_cross_space_slot(cfg, None, &cfg.sync.key_file, &slot).then_some(slot)
            })
        }) {
            cand
        } else {
            let keep = canonicalize_parent_keep_leaf(&default_cfg_kp);
            format!("ext:{}", keep.to_string_lossy())
        };
        let decoded = read_cached_sync_key(source_cache, &default_cfg_kp)?;
        keys.insert(cfg, default_slot, encode_key_base64(&decoded))?;
    }
    let default_sync_key = home.join("sync.key");
    if default_sync_key.is_file() {
        let decoded = read_cached_sync_key(source_cache, &default_sync_key)?;
        keys.insert(cfg, "home:sync.key".to_string(), encode_key_base64(&decoded))?;
    }
    Ok(cfg_changed)
}

fn collect_export_space_credentials_and_keys(
    home: &Path,
    cfg: &mut Config,
    user_home: Option<&str>,
) -> Result<(bool, BTreeMap<String, String>, BTreeMap<String, String>)> {
    // Relativize home-bound config paths FIRST so `sp_resolved` and slot encoding always use
    // the exact post-relativization paths (including symlink-leaf paths inside `home`).
    let mut cfg_changed = relativize_home_bound_paths_with_home(home, cfg, user_home)?;
    let mut sp_roots = Vec::new();
    let mut sp_resolved = Vec::new();
    for sp_id in cfg.spaces.keys() {
        let p = resolve_space_paths_with_home(home, cfg, sp_id, user_home)
            .map_err(anyhow::Error::msg)
            .context("resolve space during export")?;
        sp_roots.push((sp_id.clone(), p.memory_dir.clone()));
        sp_resolved.push((sp_id.clone(), p));
    }
    let (cred_changed, space_credentials) =
        export_space_credential_slots(home, cfg, &sp_roots, &sp_resolved)?;
    cfg_changed |= cred_changed;
    let mut keys = ExportSlotMap::new("sync keys");
    let mut source_cache = std::collections::HashMap::new();
    cfg_changed |= export_default_key_slots(
        home,
        cfg,
        &sp_roots,
        user_home,
        &mut source_cache,
        &mut keys,
    )?;
    cfg_changed |=
        export_space_key_slots(home, cfg, &sp_roots, user_home, &mut source_cache, &mut keys)?;
    Ok((cfg_changed, space_credentials, keys.entries))
}

/// Export `config.toml`, `credentials.toml`, dedicated space credential files, and all referenced
/// `sync.key` files from `home` into a single URL-safe Base64 token (`cfg1_...` or `cfge2_...`).
pub fn export_config_bundle(
    home: &Path,
    passphrase: Option<&str>,
) -> Result<ExportBundleSummary> {
    let user_home = std::env::var("HOME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("USERPROFILE")
                .ok()
                .filter(|s| !s.trim().is_empty())
        });
    export_config_bundle_with_user_home(home, passphrase, user_home.as_deref())
}

fn export_config_bundle_with_user_home(
    home: &Path,
    passphrase: Option<&str>,
    user_home: Option<&str>,
) -> Result<ExportBundleSummary> {
    let (config_toml, credentials_toml, space_credentials, keys) = if !home.exists() {
        (
            toml::to_string_pretty(&Config::default()).context("serialize default config.toml")?,
            None,
            BTreeMap::new(),
            BTreeMap::new(),
        )
    } else {
        // Hold the shared config mutation lock while snapshotting config, credentials, and keys so
        // concurrent `config import` / `sync keygen` / `sync init` writers cannot produce a torn
        // cross-generation bundle; release before compression/encryption.
        let _export_lock = kernel_core::config::lock_config_mutation(home)
            .context("acquire shared config lock for export")?;
        let cfg_path = home.join("config.toml");
        let mut config_toml = if cfg_path.is_file() {
            fs::read_to_string(&cfg_path).context("read config.toml")?
        } else {
            toml::to_string_pretty(&Config::default()).context("serialize default config.toml")?
        };
        let mut cfg: Config =
            toml::from_str(&config_toml).context("validate config.toml before export")?;
        validate_space_layouts_with_home(home, &cfg, user_home)
            .map_err(anyhow::Error::msg)
            .context("validate space layouts before export")?;

        let cred_path = home.join("credentials.toml");
        let credentials_toml = if cred_path.is_file() {
            let raw = fs::read_to_string(&cred_path).context("read credentials.toml")?;
            let _: CredentialsFile =
                toml::from_str(&raw).context("validate credentials.toml before export")?;
            Some(raw)
        } else {
            None
        };

        let (cfg_changed, space_credentials, keys) =
            collect_export_space_credentials_and_keys(home, &mut cfg, user_home)?;
        if cfg_changed {
            config_toml = toml::to_string_pretty(&cfg).context("serialize portable config.toml")?;
        }
        (config_toml, credentials_toml, space_credentials, keys)
    };
    let checksum_blake3 = compute_checksum(
        &config_toml,
        credentials_toml.as_deref(),
        &space_credentials,
        &keys,
    );
    let payload = ConfigBundlePayload {
        version: BUNDLE_VERSION,
        config_toml,
        credentials_toml: credentials_toml.clone(),
        space_credentials: space_credentials.clone(),
        keys: keys.clone(),
        checksum_blake3,
    };

    let (bundle, encrypted) = encode_bundle_wire(&payload, passphrase)?;
    let char_len = bundle.len();
    Ok(ExportBundleSummary {
        bundle,
        encrypted,
        has_credentials: credentials_toml.is_some() || !space_credentials.is_empty(),
        space_credential_slots: space_credentials.into_keys().collect(),
        key_slots: keys.into_keys().collect(),
        char_len,
    })
}

struct PlannedImportFile {
    path: PathBuf,
    bytes: Vec<u8>,
    mode_600: bool,
    is_key: bool,
}

struct PriorImportSnapshot {
    path: PathBuf,
    existed: bool,
    bytes: Vec<u8>,
    mode_600: bool,
}

fn ensure_no_import_conflicts(planned: &[PlannedImportFile]) -> Result<()> {
    let mut conflicts = Vec::new();
    for item in planned {
        if item.path.exists() {
            conflicts.push(item.path.display().to_string());
        }
    }
    if !conflicts.is_empty() {
        return Err(anyhow!(
            "refusing to overwrite existing file(s) without --force: {}",
            conflicts.join(", ")
        ));
    }
    Ok(())
}

fn snapshot_prior_import_files(planned: &[PlannedImportFile]) -> Result<Vec<PriorImportSnapshot>> {
    let mut snaps = Vec::with_capacity(planned.len());
    for item in planned {
        if item.path.is_dir() {
            return Err(anyhow!(
                "import destination '{}' is an existing directory",
                item.path.display()
            ));
        }
        if item.path.exists() {
            let bytes = fs::read(&item.path).context("snapshot existing import file")?;
            #[cfg(unix)]
            let mode_600 = {
                use std::os::unix::fs::PermissionsExt;
                fs::metadata(&item.path)
                    .map(|m| (m.permissions().mode() & 0o077) == 0)
                    .unwrap_or(item.mode_600)
            };
            #[cfg(not(unix))]
            let mode_600 = item.mode_600;
            snaps.push(PriorImportSnapshot {
                path: item.path.clone(),
                existed: true,
                bytes,
                mode_600,
            });
        } else {
            snaps.push(PriorImportSnapshot {
                path: item.path.clone(),
                existed: false,
                bytes: Vec::new(),
                mode_600: item.mode_600,
            });
        }
    }
    Ok(snaps)
}

fn rollback_import_writes(applied: &[PriorImportSnapshot]) -> Vec<String> {
    let mut failures = Vec::new();
    for snap in applied.iter().rev() {
        if snap.existed {
            if fs::read(&snap.path).ok().as_deref() == Some(snap.bytes.as_slice()) {
                continue;
            }
            if let Err(err) = kernel_core::atomic_fs::atomic_write_bytes_with_mode(
                &snap.path,
                &snap.bytes,
                snap.mode_600,
            ) {
                failures.push(format!("{} ({})", snap.path.display(), err));
            }
        } else if let Err(err) = fs::remove_file(&snap.path) {
            if !matches!(
                err.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) {
                failures.push(format!("{} ({})", snap.path.display(), err));
            }
        }
    }
    failures
}

fn format_import_rollback_context(path: &Path, rolled_back: usize, rb_failures: &[String]) -> String {
    if rb_failures.is_empty() {
        format!(
            "config import failed while writing '{}' (rolled back {} earlier file(s))",
            path.display(),
            rolled_back
        )
    } else {
        format!(
            "config import failed while writing '{}' (INCOMPLETE ROLLBACK — failed to restore: {})",
            path.display(),
            rb_failures.join(", ")
        )
    }
}

fn commit_planned_import_files(
    target_home: &Path,
    planned: &[PlannedImportFile],
    force: bool,
) -> Result<()> {
    let snapshots = snapshot_prior_import_files(planned)?;
    // Apply 0700 hardening only after plan validation, conflict checks, and prior-file preflight
    // succeed so a rejected import never alters permissions on an existing directory.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(target_home, fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = target_home;
    for (idx, item) in planned.iter().enumerate() {
        let write_res = if item.is_key {
            let mut key = [0u8; 32];
            key.copy_from_slice(&item.bytes);
            write_key_file(&item.path, &key, force)
        } else if force {
            kernel_core::atomic_fs::atomic_write_bytes_with_mode(
                &item.path,
                &item.bytes,
                item.mode_600,
            )
            .map_err(Into::into)
        } else {
            kernel_core::atomic_fs::atomic_write_bytes_create_new_with_mode(
                &item.path,
                &item.bytes,
                item.mode_600,
            )
            .map_err(Into::into)
        };
        if let Err(err) = write_res {
            let is_conflict = !force
                && (err
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|io_err| io_err.kind() == std::io::ErrorKind::AlreadyExists)
                    || err.to_string().contains("already exists"));
            // On a non-forced conflict, preserve `planned[idx]` untouched (belongs to a competing
            // writer). On forced overwrites or post-publication errors (e.g. `sync_parent_dir`),
            // include `idx` in rollback while holding `config.lock`.
            let rollback_slice = if is_conflict {
                &snapshots[..idx]
            } else {
                &snapshots[..=idx]
            };
            let rb_failures = rollback_import_writes(rollback_slice);
            return Err(err.context(format_import_rollback_context(
                &item.path,
                rollback_slice.len(),
                &rb_failures,
            )));
        }
    }
    Ok(())
}

fn push_unique_import_item(
    planned: &mut Vec<PlannedImportFile>,
    seen: &mut HashMap<PathBuf, (bool, bool, Vec<u8>)>,
    item: PlannedImportFile,
) -> Result<bool> {
    // Preserve distinct leaf symlinks (matching `rename(2)` directory-entry semantics) while
    // retaining full canonicalization for existing regular files and directory symlinks (including
    // canonical case spelling on case-insensitive filesystems).
    let norm = if fs::symlink_metadata(&item.path).is_ok_and(|m| m.file_type().is_symlink()) {
        canonicalize_parent_keep_leaf(&item.path)
    } else {
        normalize_slot_comparable_path(&item.path)
    };
    let sig = (item.is_key, item.mode_600, item.bytes.clone());
    if let Some(existing) = seen.get(&norm) {
        if *existing == sig {
            return Ok(false);
        }
        return Err(anyhow!(
            "conflicting duplicate destination '{}' in config bundle import plan",
            item.path.display()
        ));
    }
    seen.insert(norm, sig);
    planned.push(item);
    Ok(true)
}

fn plan_space_credential_slots(
    target_home: &Path,
    parsed_cfg: &Config,
    payload: &ConfigBundlePayload,
    allowed_creds: &std::collections::HashSet<PathBuf>,
    allow_external_paths: bool,
    planned: &mut Vec<PlannedImportFile>,
    seen: &mut HashMap<PathBuf, (bool, bool, Vec<u8>)>,
) -> Result<Vec<String>> {
    let mut written = Vec::new();
    for (slot, raw_creds) in &payload.space_credentials {
        let _: CredentialsFile =
            toml::from_str(raw_creds).context("parse bundled space credentials")?;
        let target_path = decode_slot_to_target_path(
            target_home,
            parsed_cfg,
            slot,
            allowed_creds,
            allow_external_paths,
        )?;
        let display = target_path.to_string_lossy().to_string();
        if push_unique_import_item(
            planned,
            seen,
            PlannedImportFile {
                path: target_path,
                bytes: raw_creds.as_bytes().to_vec(),
                mode_600: true,
                is_key: false,
            },
        )? {
            written.push(display);
        }
    }
    Ok(written)
}

fn plan_key_slots(
    target_home: &Path,
    parsed_cfg: &Config,
    payload: &ConfigBundlePayload,
    allowed_keys: &std::collections::HashSet<PathBuf>,
    allow_external_paths: bool,
    planned: &mut Vec<PlannedImportFile>,
    seen: &mut HashMap<PathBuf, (bool, bool, Vec<u8>)>,
) -> Result<Vec<String>> {
    let mut written = Vec::new();
    for (slot, b64_key) in &payload.keys {
        let target_key_path = decode_slot_to_target_path(
            target_home,
            parsed_cfg,
            slot,
            allowed_keys,
            allow_external_paths,
        )?;
        let key_bytes = decode_key_base64(b64_key)?;
        let display = target_key_path.to_string_lossy().to_string();
        if push_unique_import_item(
            planned,
            seen,
            PlannedImportFile {
                path: target_key_path,
                bytes: key_bytes.to_vec(),
                mode_600: true,
                is_key: true,
            },
        )? {
            written.push(display);
        }
    }
    Ok(written)
}

fn build_import_plan(
    target_home: &Path,
    parsed_cfg: &Config,
    final_config_toml: String,
    payload: &ConfigBundlePayload,
    allow_external_paths: bool,
) -> Result<(Vec<PlannedImportFile>, Vec<String>, Vec<String>)> {
    let allowed = collect_allowed_bundle_paths(target_home, parsed_cfg)?;
    let mut planned = Vec::new();
    let mut seen = HashMap::new();
    // Write dependencies (credentials & keys) strictly BEFORE `config.toml` so live readers
    // never observe a new configuration referencing missing credentials or keys.
    if let Some(ref raw_creds) = payload.credentials_toml {
        let _: CredentialsFile =
            toml::from_str(raw_creds).context("parse bundled credentials.toml")?;
        push_unique_import_item(
            &mut planned,
            &mut seen,
            PlannedImportFile {
                path: target_home.join("credentials.toml"),
                bytes: raw_creds.as_bytes().to_vec(),
                mode_600: true,
                is_key: false,
            },
        )?;
    }
    let written_space_credentials = plan_space_credential_slots(
        target_home,
        parsed_cfg,
        payload,
        &allowed.creds,
        allow_external_paths,
        &mut planned,
        &mut seen,
    )?;
    let written_keys = plan_key_slots(
        target_home,
        parsed_cfg,
        payload,
        &allowed.keys,
        allow_external_paths,
        &mut planned,
        &mut seen,
    )?;
    push_unique_import_item(
        &mut planned,
        &mut seen,
        PlannedImportFile {
            path: target_home.join("config.toml"),
            bytes: final_config_toml.into_bytes(),
            mode_600: false,
            is_key: false,
        },
    )?;
    Ok((planned, written_space_credentials, written_keys))
}

fn acquire_config_import_lock(target_home: &Path) -> Result<kernel_core::config::ConfigLockGuard> {
    #[cfg(unix)]
    if !target_home.exists() {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(target_home)
            .context("create target home for config import lock")?;
    }
    fs::create_dir_all(target_home).context("create target home for config import lock")?;
    kernel_core::config::lock_config_mutation(target_home)
        .context("acquire shared config mutation lock")
}

/// Import a `cfg1_...`/`cfge2_...` bundle token into `target_home` without touching `replica.json`.
/// Rejects any slot resolving outside `target_home` (`ext:`, external space roots, or symlinked
/// subdirs) by default; use `import_config_bundle_with_options` with `allow_external_paths = true`
/// to explicitly opt in.
pub fn import_config_bundle(
    target_home: &Path,
    raw_token: &str,
    passphrase: Option<&str>,
    force: bool,
    device_label: Option<&str>,
) -> Result<ImportBundleSummary> {
    import_config_bundle_with_options(target_home, raw_token, passphrase, force, device_label, false)
}

/// Import a `cfg1_...`/`cfge2_...` bundle token into `target_home` with explicit external-path opt-in.
pub fn import_config_bundle_with_options(
    target_home: &Path,
    raw_token: &str,
    passphrase: Option<&str>,
    force: bool,
    device_label: Option<&str>,
    allow_external_paths: bool,
) -> Result<ImportBundleSummary> {
    let (encrypted, payload) = decode_and_verify_bundle_payload(raw_token, passphrase)?;

    let mut parsed_cfg: Config =
        toml::from_str(&payload.config_toml).context("parse bundled config.toml")?;
    kernel_core::space::validate_space_layouts(target_home, &parsed_cfg)
        .map_err(anyhow::Error::msg)?;
    let final_config_toml = if let Some(lbl) = device_label.map(str::trim).filter(|s| !s.is_empty())
    {
        parsed_cfg.device_label = lbl.to_string();
        toml::to_string_pretty(&parsed_cfg).context("re-serialize config.toml")?
    } else {
        payload.config_toml.clone()
    };

    let _import_lock = acquire_config_import_lock(target_home)?;
    let (planned, written_space_credentials, written_keys) = build_import_plan(
        target_home,
        &parsed_cfg,
        final_config_toml,
        &payload,
        allow_external_paths,
    )?;
    if !force {
        ensure_no_import_conflicts(&planned)?;
    }

    commit_planned_import_files(target_home, &planned, force)?;

    Ok(ImportBundleSummary {
        ok: true,
        home: target_home.to_string_lossy().to_string(),
        encrypted,
        wrote_config: true,
        wrote_credentials: payload.credentials_toml.is_some(),
        written_space_credentials,
        written_keys,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{generate_key_bytes, resolve_key_path};
    use kernel_core::config::{MountCredentials, SpaceConfig, SyncConfig};
    use kernel_core::space::resolve_space_paths;

    #[test]
    fn bundle_plain_and_encrypted_roundtrips_slots_and_tamper_guards() {
        let tmp = tempfile::tempdir().unwrap();
        let src_home = tmp.path().join("mac-a");
        let ns_ext_dir = tmp.path().join("ns-corp-dir");
        let ext_key_path = tmp.path().join("external-standalone.key");
        fs::create_dir_all(&src_home).unwrap();
        fs::create_dir_all(&ns_ext_dir).unwrap();

        // 0) Empty home (no config.toml, no credentials.toml, no keys) exports default cleanly
        let empty_home = tmp.path().join("empty-home");
        fs::create_dir_all(&empty_home).unwrap();
        let empty_exp = export_config_bundle(&empty_home, None).unwrap();
        assert!(empty_exp.bundle.starts_with(PLAIN_BUNDLE_PREFIX));
        assert!(!empty_exp.has_credentials);
        assert!(empty_exp.key_slots.is_empty());
        let empty_dst = tmp.path().join("empty-dst");
        let empty_imp =
            import_config_bundle(&empty_dst, &empty_exp.bundle, None, false, None).unwrap();
        assert!(empty_imp.wrote_config);
        assert!(!empty_imp.wrote_credentials);

        // 1) Rich multi-namespace home with home: key, ns: key, ext: key, credentials.toml, and replica.json
        let k_home = generate_key_bytes();
        let k_ns = generate_key_bytes();
        let k_ext = generate_key_bytes();
        write_key_file(&src_home.join("sync.key"), &k_home, false).unwrap();
        write_key_file(&ns_ext_dir.join("corp.key"), &k_ns, false).unwrap();
        write_key_file(&ext_key_path, &k_ext, false).unwrap();

        let mut cfg = Config::default();
        cfg.device_label = "node-a".into();
        cfg.spaces.insert(
            "corp".into(),
            SpaceConfig {
                root_dir: ns_ext_dir.to_string_lossy().to_string().into(),
                sync: SyncConfig {
                    key_file: "corp.key".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cfg.spaces.insert(
            "ext-ns".into(),
            SpaceConfig {
                sync: SyncConfig {
                    key_file: ext_key_path.to_string_lossy().to_string().into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cfg.save(&src_home).unwrap();

        let mut creds = CredentialsFile::default();
        creds.mounts.insert(
            "work_store".into(),
            MountCredentials {
                access_key_id: "test-access-key-id".into(),
                secret_access_key: "SK_TEST".into(),
                region: "us-east-1".into(),
                endpoint: "https://s3.example.com".into(),
            },
        );
        creds.save_secure(&src_home).unwrap();
        fs::write(src_home.join("replica.json"), r#"{"replica_id":"rep_NODE_A"}"#).unwrap();

        // Plain export & import with --device-label override; never copies replica.json
        let plain = export_config_bundle(&src_home, None).unwrap();
        assert!(!plain.encrypted);
        assert!(plain.has_credentials);
        assert_eq!(plain.key_slots.len(), 3);

        let dst_b = tmp.path().join("node-b");
        fs::create_dir_all(&dst_b).unwrap();
        fs::write(dst_b.join("replica.json"), r#"{"replica_id":"rep_NODE_B"}"#).unwrap();

        // Without allow_external_paths, ext: slot outside target_home is rejected by default
        let ext_denied = import_config_bundle(&dst_b, &plain.bundle, None, false, None)
            .unwrap_err()
            .to_string();
        assert!(
            ext_denied.contains("--allow-external-paths"),
            "expected --allow-external-paths guard, got: {ext_denied}"
        );

        // Overwrite protection before --force when ext_key_path / ns_ext_dir/corp.key already exist on disk
        assert!(import_config_bundle_with_options(
            &dst_b,
            &plain.bundle,
            None,
            false,
            None,
            true
        )
        .is_err());
        fs::remove_file(&ext_key_path).unwrap();
        fs::remove_file(ns_ext_dir.join("corp.key")).unwrap();

        let imp_b = import_config_bundle_with_options(
            &dst_b,
            &format!("  {}\n", plain.bundle),
            None,
            false,
            Some("node-b"),
            true,
        )
        .unwrap();
        assert!(imp_b.ok);
        assert!(imp_b.wrote_credentials);
        assert_eq!(imp_b.written_keys.len(), 3);
        // replica.json on Node B is 100% untouched!
        assert!(fs::read_to_string(dst_b.join("replica.json"))
            .unwrap()
            .contains("rep_NODE_B"));
        let loaded_b = Config::load_or_default(&dst_b);
        assert_eq!(loaded_b.device_label, "node-b");
        assert_eq!(
            decode_key_base64(&fs::read_to_string(dst_b.join("sync.key")).unwrap()).unwrap(),
            k_home
        );
        assert_eq!(
            decode_key_base64(&fs::read_to_string(&ext_key_path).unwrap()).unwrap(),
            k_ext
        );

        // Second import without --force refuses to clobber config.toml + credentials.toml + keys
        assert!(import_config_bundle_with_options(
            &dst_b,
            &plain.bundle,
            None,
            false,
            None,
            true
        )
        .unwrap_err()
        .to_string()
        .contains("--force"));
        // With --force + allow_external_paths succeeds
        assert!(import_config_bundle_with_options(
            &dst_b,
            &plain.bundle,
            None,
            true,
            None,
            true
        )
        .is_ok());

        // 2) Passphrase-encrypted export (cfge2_... Argon2id) & guards
        let enc = export_config_bundle(&src_home, Some("correct-horse-battery")).unwrap();
        let enc2 = export_config_bundle(&src_home, Some("correct-horse-battery")).unwrap();
        assert!(enc.encrypted);
        assert!(enc.bundle.starts_with(ENCRYPTED_BUNDLE_PREFIX));
        assert!(enc2.bundle.starts_with(ENCRYPTED_BUNDLE_PREFIX));
        assert_ne!(
            enc.bundle, enc2.bundle,
            "identical passphrase exports must use distinct random salts/nonces"
        );
        let raw_enc1 = URL_SAFE_NO_PAD
            .decode(enc.bundle.strip_prefix(ENCRYPTED_BUNDLE_PREFIX).unwrap())
            .unwrap();
        let raw_enc2 = URL_SAFE_NO_PAD
            .decode(enc2.bundle.strip_prefix(ENCRYPTED_BUNDLE_PREFIX).unwrap())
            .unwrap();
        assert_ne!(&raw_enc1[16..32], &raw_enc2[16..32]);
        assert!(import_config_bundle_with_options(&dst_b, &enc.bundle, None, true, None, true).is_err());
        // Downgrade guard: supplying --passphrase against an unencrypted cfg1_ bundle fails closed
        let downgrade_err = import_config_bundle_with_options(
            &dst_b,
            &plain.bundle,
            Some("correct-horse-battery"),
            true,
            None,
            true,
        )
        .unwrap_err()
        .to_string();
        assert!(downgrade_err.contains("refusing to import unencrypted"));
        // Oversized encoded bundle rejected before Base64 decode allocation
        let huge_token = format!("{}{}", ENCRYPTED_BUNDLE_PREFIX, "A".repeat(12 * 1024 * 1024));
        assert!(import_config_bundle_with_options(
            &dst_b,
            &huge_token,
            Some("correct-horse-battery"),
            true,
            None,
            true,
        )
        .unwrap_err()
        .to_string()
        .contains("exceeded hard limit"));
        let wrong_pw_err = format!(
            "{:#}",
            import_config_bundle_with_options(
                &dst_b,
                &enc.bundle,
                Some("wrong-pw"),
                true,
                None,
                true
            )
            .unwrap_err()
        );
        assert!(wrong_pw_err.contains("wrong key/passphrase"));
        // Truncated or bad-magic AEAD payload after valid 32-byte header fails fast before KDF
        let tok_trunc_ct = format!(
            "{}{}",
            ENCRYPTED_BUNDLE_PREFIX,
            URL_SAFE_NO_PAD.encode(&raw_enc1[..40])
        );
        assert!(import_config_bundle_with_options(
            &dst_b,
            &tok_trunc_ct,
            Some("correct-horse-battery"),
            true,
            None,
            true,
        )
        .unwrap_err()
        .to_string()
        .contains("truncated"));
        let mut bad_aead_magic = raw_enc1.clone();
        bad_aead_magic[32] ^= 0xff;
        let tok_bad_aead_magic = format!(
            "{}{}",
            ENCRYPTED_BUNDLE_PREFIX,
            URL_SAFE_NO_PAD.encode(&bad_aead_magic)
        );
        assert!(import_config_bundle_with_options(
            &dst_b,
            &tok_bad_aead_magic,
            Some("correct-horse-battery"),
            true,
            None,
            true,
        )
        .unwrap_err()
        .to_string()
        .contains("magic"));
        assert!(import_config_bundle_with_options(
            &dst_b,
            &enc.bundle,
            Some(" correct-horse-battery "),
            true,
            None,
            true
        )
        .is_err());
        // Tampering with header bytes (salt/m_cost/kdf_id/magic) or truncated header fails closed
        let mut tampered_salt = raw_enc1.clone();
        tampered_salt[16] ^= 0x01;
        let tok_salt = format!(
            "{}{}",
            ENCRYPTED_BUNDLE_PREFIX,
            URL_SAFE_NO_PAD.encode(&tampered_salt)
        );
        assert!(import_config_bundle_with_options(
            &dst_b,
            &tok_salt,
            Some("correct-horse-battery"),
            true,
            None,
            true
        )
        .is_err());
        let mut bad_mcost = raw_enc1.clone();
        bad_mcost[12..16].copy_from_slice(&1024u32.to_le_bytes());
        let tok_mcost = format!(
            "{}{}",
            ENCRYPTED_BUNDLE_PREFIX,
            URL_SAFE_NO_PAD.encode(&bad_mcost)
        );
        assert!(import_config_bundle_with_options(
            &dst_b,
            &tok_mcost,
            Some("correct-horse-battery"),
            true,
            None,
            true
        )
        .unwrap_err()
        .to_string()
        .contains("memory cost"));
        let mut bad_kdf = raw_enc1.clone();
        bad_kdf[8] = 99;
        let tok_kdf = format!(
            "{}{}",
            ENCRYPTED_BUNDLE_PREFIX,
            URL_SAFE_NO_PAD.encode(&bad_kdf)
        );
        assert!(import_config_bundle_with_options(
            &dst_b,
            &tok_kdf,
            Some("correct-horse-battery"),
            true,
            None,
            true
        )
        .unwrap_err()
        .to_string()
        .contains("KDF id"));
        let mut bad_magic = raw_enc1.clone();
        bad_magic[0] = b'X';
        let tok_magic = format!(
            "{}{}",
            ENCRYPTED_BUNDLE_PREFIX,
            URL_SAFE_NO_PAD.encode(&bad_magic)
        );
        assert!(import_config_bundle_with_options(
            &dst_b,
            &tok_magic,
            Some("correct-horse-battery"),
            true,
            None,
            true
        )
        .unwrap_err()
        .to_string()
        .contains("magic"));
        let tok_trunc = format!(
            "{}{}",
            ENCRYPTED_BUNDLE_PREFIX,
            URL_SAFE_NO_PAD.encode(&raw_enc1[..10])
        );
        assert!(import_config_bundle_with_options(
            &dst_b,
            &tok_trunc,
            Some("correct-horse-battery"),
            true,
            None,
            true
        )
        .unwrap_err()
        .to_string()
        .contains("truncated"));
        assert!(import_config_bundle_with_options(
            &dst_b,
            "cfge1_legacy_payload",
            Some("pw"),
            true,
            None,
            true
        )
        .unwrap_err()
        .to_string()
        .contains("no longer supported"));
        assert!(import_config_bundle_with_options(
            &dst_b,
            &enc.bundle,
            Some("correct-horse-battery"),
            true,
            None,
            true
        )
        .is_ok());

        // 3) Error & tamper guards (bad prefix, bad b64, bad version, bad checksum, bad slots)
        assert!(import_config_bundle(&dst_b, "bad_prefix", None, true, None).is_err());
        assert!(import_config_bundle(&dst_b, "cfg1_!!!not_b64!!!", None, true, None).is_err());

        let encode_raw_payload = |p: &ConfigBundlePayload| -> String {
            let jb = serde_json::to_vec(p).unwrap();
            let zb = zstd::encode_all(jb.as_slice(), 3).unwrap();
            format!("{}{}", PLAIN_BUNDLE_PREFIX, URL_SAFE_NO_PAD.encode(zb))
        };
        let bad_ver = ConfigBundlePayload {
            version: 99,
            config_toml: String::new(),
            credentials_toml: None,
            space_credentials: BTreeMap::new(),
            keys: BTreeMap::new(),
            checksum_blake3: String::new(),
        };
        assert!(import_config_bundle(&dst_b, &encode_raw_payload(&bad_ver), None, true, None)
            .unwrap_err()
            .to_string()
            .contains("version"));

        let bad_sum = ConfigBundlePayload {
            version: BUNDLE_VERSION,
            config_toml: String::new(),
            credentials_toml: None,
            space_credentials: BTreeMap::new(),
            keys: BTreeMap::new(),
            checksum_blake3: "deadbeef".into(),
        };
        assert!(import_config_bundle(&dst_b, &encode_raw_payload(&bad_sum), None, true, None)
            .unwrap_err()
            .to_string()
            .contains("checksum"));

        // Slot validation errors (external space roots rejected without opt-in, legacy `ns:` prefix, replica.json, and unreferenced slots rejected)
        let allowed = collect_allowed_bundle_paths(&dst_b, &cfg).unwrap();
        let ext_space_err =
            decode_slot_to_target_path(&dst_b, &cfg, "space:corp:corp.key", &allowed.keys, false)
                .unwrap_err()
                .to_string();
        assert!(
            ext_space_err.contains("--allow-external-paths"),
            "external space root must require --allow-external-paths, got: {ext_space_err}"
        );
        assert!(
            decode_slot_to_target_path(&dst_b, &cfg, "space:corp:corp.key", &allowed.keys, true)
                .is_ok()
        );
        for bad_slot in [
            "home:../escape",
            "home:/etc/passwd",
            "home:\\escape",
            "home:replica.json",
            "home:Replica.JSON",
            "home:unreferenced.key",
            "space:missing_colon",
            "space:corp:../escape",
            "space:corp:/etc/passwd",
            "space:corp:\\escape",
            "space:corp:replica.json",
            "space:unknown_sp:sync.key",
            "ns:corp:corp.key",
            "ns:unknown_ns:sync.key",
            "ext:   ",
            "ext:relative.key",
            "ext:/tmp/../escape.key",
            "ext:/tmp/unreferenced-secret.key",
            "bogus:sync.key",
        ] {
            assert!(
                decode_slot_to_target_path(&dst_b, &cfg, bad_slot, &allowed.keys, true).is_err(),
                "expected slot '{bad_slot}' to be rejected"
            );
        }

        // Invalid space id in config.toml fails export cleanly
        let bad_ns_home = tmp.path().join("bad-ns-home");
        fs::create_dir_all(&bad_ns_home).unwrap();
        fs::write(
            bad_ns_home.join("config.toml"),
            "[spaces.\"BAD NAME\"]\nlabel = \"x\"\n",
        )
        .unwrap();
        assert!(export_config_bundle(&bad_ns_home, None).is_err());
    }

    #[test]
    fn bundle_exports_dedicated_space_credentials_and_rolls_back_on_partial_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let src_home = tmp.path().join("src");
        let sp_dir = tmp.path().join("team-space");
        fs::create_dir_all(&src_home).unwrap();
        fs::create_dir_all(&sp_dir).unwrap();

        let sp_cred_path = sp_dir.join("team-creds.toml");
        let mut sp_creds = CredentialsFile::default();
        sp_creds.mounts.insert(
            "team_r2".into(),
            MountCredentials {
                access_key_id: "team-ak".into(),
                secret_access_key: "team-sk".into(),
                region: "auto".into(),
                endpoint: "https://r2.example.com".into(),
            },
        );
        fs::write(&sp_cred_path, toml::to_string_pretty(&sp_creds).unwrap()).unwrap();

        let ext_key_dir = tmp.path().join("ext-keys");
        let ext_key_path = ext_key_dir.join("team.key");
        let k_team = generate_key_bytes();
        write_key_file(&ext_key_path, &k_team, false).unwrap();

        let mut cfg = Config::default();
        cfg.device_label = "src-node".into();
        cfg.spaces.insert(
            "team".into(),
            SpaceConfig {
                root_dir: sp_dir.to_string_lossy().to_string().into(),
                credentials_file: sp_cred_path.to_string_lossy().to_string().into(),
                sync: SyncConfig {
                    key_file: ext_key_path.to_string_lossy().to_string().into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cfg.save(&src_home).unwrap();

        let exp = export_config_bundle(&src_home, Some("bundle-pw")).unwrap();
        assert_eq!(exp.space_credential_slots.len(), 1);
        assert_eq!(exp.key_slots.len(), 1);

        // Remove source external files before importing into a second home
        fs::remove_file(&sp_cred_path).unwrap();
        fs::remove_file(&ext_key_path).unwrap();
        let dst_ok = tmp.path().join("dst-ok");
        assert!(
            import_config_bundle(&dst_ok, &exp.bundle, Some("bundle-pw"), false, None)
                .unwrap_err()
                .to_string()
                .contains("--allow-external-paths")
        );
        let imp = import_config_bundle_with_options(
            &dst_ok,
            &exp.bundle,
            Some("bundle-pw"),
            false,
            None,
            true,
        )
        .unwrap();
        assert_eq!(imp.written_space_credentials.len(), 1);
        assert!(sp_cred_path.is_file());
        assert!(fs::read_to_string(&sp_cred_path).unwrap().contains("team_r2"));

        // Inject a directory collision at ext_key_path -> preflight fails before touching config.toml
        fs::remove_file(&ext_key_path).unwrap();
        fs::create_dir_all(&ext_key_path).unwrap();
        let dst_dir_fail = tmp.path().join("dst-dir-fail");
        assert!(import_config_bundle_with_options(
            &dst_dir_fail,
            &exp.bundle,
            Some("bundle-pw"),
            true,
            None,
            true,
        )
        .is_err());
        assert!(!dst_dir_fail.join("config.toml").exists());

        // Inject a mid-import write failure (parent of ext_key_path replaced by a regular file)
        // on a target with existing config.toml & space creds -> dependency-first write fails
        // on ext_key_path after writing space_creds, rolling back space_creds cleanly while
        // leaving existing config.toml untouched!
        fs::remove_dir_all(&ext_key_dir).unwrap();
        fs::write(&ext_key_dir, "blocker file").unwrap();
        let dst_rb = tmp.path().join("dst-rollback");
        fs::create_dir_all(&dst_rb).unwrap();
        let orig_cfg = "device_label = \"original-machine\"\n";
        fs::write(dst_rb.join("config.toml"), orig_cfg).unwrap();
        fs::remove_file(&sp_cred_path).unwrap();

        let err = import_config_bundle_with_options(
            &dst_rb,
            &exp.bundle,
            Some("bundle-pw"),
            true,
            None,
            true,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("rolled back"), "unexpected error: {err}");
        assert_eq!(fs::read_to_string(dst_rb.join("config.toml")).unwrap(), orig_cfg);
        assert!(
            !sp_cred_path.exists(),
            "newly written space credentials must be removed on rollback"
        );

        // Existing pre-import space credentials are restored byte-for-byte on mid-import failure.
        let orig_cred = "[mounts]\n";
        fs::write(&sp_cred_path, orig_cred).unwrap();
        let err_existing = import_config_bundle_with_options(
            &dst_rb,
            &exp.bundle,
            Some("bundle-pw"),
            true,
            None,
            true,
        )
        .unwrap_err()
        .to_string();
        assert!(err_existing.contains("rolled back"), "unexpected error: {err_existing}");
        assert_eq!(fs::read_to_string(&sp_cred_path).unwrap(), orig_cred);
        fs::remove_file(&sp_cred_path).unwrap();

        // Absolute space credentials_file & default sync.key inside src_home are relativized on
        // export so importing into a DIFFERENT destination home resolves to the restored file!
        let src_home2 = tmp.path().join("machine-a-home");
        fs::create_dir_all(src_home2.join("spaces/alpha")).unwrap();
        let in_home_cred = src_home2.join("spaces/alpha/creds.toml");
        fs::write(&in_home_cred, toml::to_string_pretty(&sp_creds).unwrap()).unwrap();
        let in_home_key = src_home2.join("custom.key");
        write_key_file(&in_home_key, &k_team, false).unwrap();
        let in_sp_key = src_home2.join("spaces/alpha/alpha.key");
        write_key_file(&in_sp_key, &k_team, false).unwrap();
        let mut cfg2 = Config::default();
        cfg2.sync.key_file = in_home_key.to_string_lossy().to_string().into();
        cfg2.spaces.insert(
            "alpha".into(),
            SpaceConfig {
                credentials_file: in_home_cred.to_string_lossy().to_string().into(),
                sync: SyncConfig {
                    key_file: in_sp_key.to_string_lossy().to_string().into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cfg2.save(&src_home2).unwrap();
        let exp2 = export_config_bundle(&src_home2, None).unwrap();
        assert!(exp2.has_credentials);
        let dst_home2 = tmp.path().join("machine-b-home");
        let imp2 = import_config_bundle(&dst_home2, &exp2.bundle, None, false, None).unwrap();
        assert_eq!(imp2.written_space_credentials.len(), 1);
        let loaded2 = Config::load_strict(&dst_home2).unwrap();
        let resolved2 = resolve_space_paths(&dst_home2, &loaded2, "alpha").unwrap();
        let expected_cred = dst_home2.join("spaces/alpha/creds.toml");
        assert_eq!(resolved2.credentials_file.as_deref(), Some(expected_cred.as_path()));
        assert!(expected_cred.is_file());

        // Duplicate destination rejection & rollback failure reporting
        let dup_item = PlannedImportFile {
            path: dst_home2.join("config.toml"),
            bytes: b"a".to_vec(),
            mode_600: false,
            is_key: false,
        };
        let mut plan_vec = Vec::new();
        let mut seen_set = HashMap::new();
        push_unique_import_item(&mut plan_vec, &mut seen_set, dup_item).unwrap();
        assert!(push_unique_import_item(
            &mut plan_vec,
            &mut seen_set,
            PlannedImportFile {
                path: dst_home2.join("config.toml"),
                bytes: b"b".to_vec(),
                mode_600: false,
                is_key: false,
            }
        )
        .is_err());
        // Space referencing global credentials.toml AND spaces referencing global `sync.key` /
        // another key inside global home relocate portably into destination home with ZERO
        // references left pointing to `src_home3`!
        let src_home3 = tmp.path().join("machine-c-home");
        fs::create_dir_all(&src_home3).unwrap();
        sp_creds.save_secure(&src_home3).unwrap();
        let k_global = generate_key_bytes();
        let global_key_path = src_home3.join("sync.key");
        write_key_file(&global_key_path, &k_global, false).unwrap();
        let home_shared_key = src_home3.join("shared-space.key");
        write_key_file(&home_shared_key, &k_team, false).unwrap();
        let mut cfg3 = Config::default();
        cfg3.spaces.insert(
            "shared".into(),
            SpaceConfig {
                credentials_file: "credentials.toml".into(),
                sync: SyncConfig {
                    key_file: global_key_path.to_string_lossy().to_string().into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cfg3.spaces.insert(
            "extra".into(),
            SpaceConfig {
                sync: SyncConfig {
                    key_file: home_shared_key.to_string_lossy().to_string().into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cfg3.save(&src_home3).unwrap();
        let exp3 = export_config_bundle(&src_home3, None).unwrap();
        assert!(exp3.space_credential_slots.is_empty());
        assert_eq!(exp3.key_slots.len(), 3);
        assert!(exp3.key_slots.contains(&"home:sync.key".to_string()));
        assert!(exp3.key_slots.contains(&"space:shared:shared-keys/sync.key".to_string()));
        assert!(exp3.key_slots.contains(&"space:extra:shared-keys/shared-space.key".to_string()));
        fs::remove_dir_all(&src_home3).unwrap();
        let dst_home3 = tmp.path().join("machine-d-home");
        let imp3 = import_config_bundle(&dst_home3, &exp3.bundle, None, false, None).unwrap();
        assert!(imp3.wrote_credentials);
        let cfg3_dst_raw = fs::read_to_string(dst_home3.join("config.toml")).unwrap();
        assert!(
            !cfg3_dst_raw.contains("machine-c-home"),
            "relocated config must not retain source machine home path: {cfg3_dst_raw}"
        );
        let cfg3_dst = Config::load_strict(&dst_home3).unwrap();
        let sp_shared_paths = resolve_space_paths(&dst_home3, &cfg3_dst, "shared").unwrap();
        let sp_shared_key = resolve_key_path(
            &sp_shared_paths.memory_dir,
            &cfg3_dst.spaces["shared"].sync.key_file,
        )
        .unwrap();
        assert_eq!(
            decode_key_base64(&fs::read_to_string(&sp_shared_key).unwrap()).unwrap(),
            k_global
        );
        let sp_extra_paths = resolve_space_paths(&dst_home3, &cfg3_dst, "extra").unwrap();
        let sp_extra_key = resolve_key_path(
            &sp_extra_paths.memory_dir,
            &cfg3_dst.spaces["extra"].sync.key_file,
        )
        .unwrap();
        assert_eq!(
            decode_key_base64(&fs::read_to_string(&sp_extra_key).unwrap()).unwrap(),
            k_team
        );

        // Bidirectional shared keys, consecutive-dot key names, home-bound absolute root_dir,
        // and destination space-layout collision validation.
        let src_home4 = tmp.path().join("machine-e-home");
        fs::create_dir_all(src_home4.join("spaces/work")).unwrap();
        let ext_vault = tmp.path().join("ext-shared-vault");
        fs::create_dir_all(&ext_vault).unwrap();
        let k_work = generate_key_bytes();
        let k_ext = generate_key_bytes();
        let k_dots = generate_key_bytes();
        write_key_file(&src_home4.join("spaces/work/sync.key"), &k_work, true).unwrap();
        write_key_file(&ext_vault.join("sync.key"), &k_ext, true).unwrap();
        write_key_file(&src_home4.join("team..backup.key"), &k_dots, true).unwrap();
        let mut cfg4 = Config::default();
        cfg4.sync.key_file = "spaces/work/sync.key".into();
        cfg4.spaces.insert(
            "work".into(),
            SpaceConfig {
                sync: SyncConfig {
                    key_file: "sync.key".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cfg4.spaces.insert(
            "ext-a".into(),
            SpaceConfig {
                root_dir: ext_vault.to_string_lossy().to_string().into(),
                sync: SyncConfig {
                    key_file: "sync.key".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cfg4.spaces.insert(
            "ext-b".into(),
            SpaceConfig {
                root_dir: src_home4.join("rel-inside-home").to_string_lossy().to_string().into(),
                sync: SyncConfig {
                    key_file: ext_vault.join("sync.key").to_string_lossy().to_string().into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cfg4.spaces.insert(
            "dots".into(),
            SpaceConfig {
                sync: SyncConfig {
                    key_file: src_home4.join("team..backup.key").to_string_lossy().to_string().into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cfg4.save(&src_home4).unwrap();
        let exp4 = export_config_bundle(&src_home4, None).unwrap();
        let dst_home4 = tmp.path().join("machine-f-home");
        // Space `ext-a` targets `ext_vault` outside `dst_home4`, so default import rejects it.
        let ext_sp_err = import_config_bundle(&dst_home4, &exp4.bundle, None, true, None)
            .unwrap_err()
            .to_string();
        assert!(
            ext_sp_err.contains("--allow-external-paths"),
            "expected external space root rejection, got: {ext_sp_err}"
        );
        assert!(!dst_home4.join("config.toml").exists());
        let imp4 =
            import_config_bundle_with_options(&dst_home4, &exp4.bundle, None, true, None, true)
                .unwrap();
        assert!(imp4.wrote_config);
        let cfg4_dst = Config::load_strict(&dst_home4).unwrap();
        assert_eq!(cfg4_dst.spaces["ext-b"].root_dir, "rel-inside-home");
        assert_eq!(
            cfg4_dst.spaces["dots"].sync.key_file,
            "shared-keys/team..backup.key"
        );
        let dots_paths = resolve_space_paths(&dst_home4, &cfg4_dst, "dots").unwrap();
        let dots_key = resolve_key_path(
            &dots_paths.memory_dir,
            &cfg4_dst.spaces["dots"].sync.key_file,
        )
        .unwrap();
        assert_eq!(
            decode_key_base64(&fs::read_to_string(&dots_key).unwrap()).unwrap(),
            k_dots
        );

        // Importing a bundle whose spaces collide on target_home is rejected before writing files
        let dst_collide = tmp.path().join("collide-dst-home");
        let mut cfg_col = Config::default();
        cfg_col.spaces.insert(
            "s1".into(),
            SpaceConfig {
                root_dir: "shared-slot".into(),
                ..Default::default()
            },
        );
        cfg_col.spaces.insert(
            "s2".into(),
            SpaceConfig {
                root_dir: dst_collide.join("shared-slot").to_string_lossy().to_string().into(),
                ..Default::default()
            },
        );
        let src_col = tmp.path().join("collide-src-home");
        fs::create_dir_all(&src_col).unwrap();
        cfg_col.save(&src_col).unwrap();
        let exp_col = export_config_bundle(&src_col, None).unwrap();
        let err_col =
            import_config_bundle(&dst_collide, &exp_col.bundle, None, false, None).unwrap_err();
        assert!(err_col.to_string().contains("collides"));

        // Conflicting distinct keys targeting the same destination path must fail export loudly
        let src_kconf = tmp.path().join("key-conflict-home");
        fs::create_dir_all(src_kconf.join("spaces/work/shared-keys")).unwrap();
        let k_a = generate_key_bytes();
        let mut k_b = generate_key_bytes();
        if k_b == k_a {
            k_b[0] ^= 0xff;
        }
        write_key_file(&src_kconf.join("spaces/work/shared-keys/team.key"), &k_a, true).unwrap();
        write_key_file(&src_kconf.join("team.key"), &k_b, true).unwrap();
        let mut cfg_kc = Config::default();
        cfg_kc.sync.key_file = "spaces/work/shared-keys/team.key".into();
        cfg_kc.spaces.insert(
            "work".into(),
            SpaceConfig {
                sync: SyncConfig {
                    key_file: src_kconf.join("team.key").to_string_lossy().to_string().into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cfg_kc.save(&src_kconf).unwrap();
        let err_kc = export_config_bundle(&src_kconf, None).unwrap_err();
        assert!(err_kc.to_string().contains("conflicting sync keys"));

        let rb_dir = dst_home2.join("rollback-dir-collision");
        fs::create_dir_all(&rb_dir).unwrap();
        // NotFound on !existed is treated as already rolled back (supports &snapshots[..=idx]).
        assert!(rollback_import_writes(&[PriorImportSnapshot {
            path: dst_home2.join("missing-rollback-target.toml"),
            existed: false,
            bytes: Vec::new(),
            mode_600: true,
        }])
        .is_empty());
        let rb_errs = rollback_import_writes(&[
            PriorImportSnapshot {
                path: rb_dir.clone(),
                existed: false,
                bytes: Vec::new(),
                mode_600: true,
            },
            PriorImportSnapshot {
                path: rb_dir.clone(),
                existed: true,
                bytes: b"prior".to_vec(),
                mode_600: true,
            },
        ]);
        assert_eq!(rb_errs.len(), 2);
        let incomplete_msg = format_import_rollback_context(&rb_dir, 2, &rb_errs);
        assert!(incomplete_msg.contains("INCOMPLETE ROLLBACK"));
        assert_eq!(
            normalize_slot_comparable_path(Path::new("nonexistent-relative-slot.key")),
            PathBuf::from("nonexistent-relative-slot.key")
        );

        // Export from a non-existent home returns default config cleanly without creating home
        let absent_home = tmp.path().join("never-created-home");
        let exp_absent = export_config_bundle(&absent_home, None).unwrap();
        assert!(!absent_home.exists());
        assert!(exp_absent.key_slots.is_empty());

        // Non-forced commit_planned_import_files preserves competing file on AlreadyExists and rolls back prior items
        let race_dir = tmp.path().join("no-force-race");
        fs::create_dir_all(&race_dir).unwrap();
        let first_file = race_dir.join("first.toml");
        let existing_key = race_dir.join("sync.key");
        let competing_key = generate_key_bytes();
        write_key_file(&existing_key, &competing_key, false).unwrap();
        let planned_race = vec![
            PlannedImportFile {
                path: first_file.clone(),
                bytes: b"new-cred = true\n".to_vec(),
                mode_600: true,
                is_key: false,
            },
            PlannedImportFile {
                path: existing_key.clone(),
                bytes: generate_key_bytes().to_vec(),
                mode_600: true,
                is_key: true,
            },
        ];
        let race_err = commit_planned_import_files(&race_dir, &planned_race, false).unwrap_err();
        assert!(race_err.to_string().contains("rolled back 1 earlier file"));
        assert!(!first_file.exists(), "prior item must be rolled back");
        assert_eq!(
            decode_key_base64(&fs::read_to_string(&existing_key).unwrap()).unwrap(),
            competing_key,
            "competing writer's key file must remain untouched on non-forced conflict"
        );

        // Export rejects reserved `[spaces.default]` so bundles can never fail import validation.
        let reserved_home = tmp.path().join("reserved-default-export");
        fs::create_dir_all(&reserved_home).unwrap();
        let mut reserved_cfg = Config::default();
        reserved_cfg
            .spaces
            .insert("default".into(), SpaceConfig::default());
        reserved_cfg.save(&reserved_home).unwrap();
        let reserved_err = export_config_bundle(&reserved_home, None).unwrap_err();
        assert!(format!("{reserved_err:#}").contains("reserved"));

        // Relative symlink-backed sync.key inside home exports under logical `home:sync.key` and
        // round-trips cleanly into an empty destination home without requiring the symlink.
        #[cfg(unix)]
        {
            let sym_src = tmp.path().join("symlink-key-src");
            let sym_dst = tmp.path().join("symlink-key-dst");
            fs::create_dir_all(sym_src.join("keys")).unwrap();
            let sym_key = generate_key_bytes();
            write_key_file(&sym_src.join("keys").join("primary.key"), &sym_key, false).unwrap();
            std::os::unix::fs::symlink(
                Path::new("keys/primary.key"),
                sym_src.join("sync.key"),
            )
            .unwrap();
            Config::default().save(&sym_src).unwrap();
            let sym_exp = export_config_bundle(&sym_src, None).unwrap();
            assert!(sym_exp.key_slots.iter().any(|s| s == "home:sync.key"));
            let sym_imp = import_config_bundle(&sym_dst, &sym_exp.bundle, None, false, None).unwrap();
            assert!(sym_imp.ok);
            assert_eq!(
                decode_key_base64(&fs::read_to_string(sym_dst.join("sync.key")).unwrap()).unwrap(),
                sym_key
            );
        }

        // External `~/...` key_file and space credentials_file outside CHAOSFOLD_HOME are
        // relocated into portable home/space slots without touching the real user `$HOME`.
        let fake_home = tmp.path().join("fake-user-home");
        let ext_dir = fake_home.join(".cache").join("team-alpha");
        fs::create_dir_all(&ext_dir).unwrap();
        let ext_key_path = ext_dir.join("shared.key");
        let ext_cred_path = ext_dir.join("corp-creds.toml");
        let ext_key = generate_key_bytes();
        write_key_file(&ext_key_path, &ext_key, false).unwrap();
        fs::write(&ext_cred_path, "[mounts.corp]\naccess_key_id = \"ak_demo\"\n").unwrap();

        let tilde_src = tmp.path().join("tilde-ext-src");
        let tilde_dst = tmp.path().join("tilde-ext-dst");
        fs::create_dir_all(&tilde_src).unwrap();
        let mut t_cfg = Config::default();
        t_cfg.sync.key_file = "~/.cache/team-alpha/shared.key".into();
        t_cfg.spaces.insert(
            "corp".into(),
            SpaceConfig {
                credentials_file: "~/.cache/team-alpha/corp-creds.toml".into(),
                sync: SyncConfig {
                    key_file: "~/.cache/team-alpha/shared.key".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        // Non-existent `~/...` key path must NOT be rewritten to `shared-keys/...`.
        t_cfg.spaces.insert(
            "missingkey".into(),
            SpaceConfig {
                sync: SyncConfig {
                    key_file: "~/out-of-band/provisioned.key".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        t_cfg.save(&tilde_src).unwrap();
        let t_exp = export_config_bundle_with_user_home(&tilde_src, None, fake_home.to_str())
            .unwrap();
        assert!(
            t_exp.key_slots.iter().all(|s| !s.starts_with("ext:")),
            "external tilde keys must relocate to portable slots: {:?}",
            t_exp.key_slots
        );
        assert!(
            t_exp
                .space_credential_slots
                .iter()
                .all(|s| !s.starts_with("ext:")),
            "external tilde credentials must relocate to portable slots: {:?}",
            t_exp.space_credential_slots
        );
        let t_imp = import_config_bundle(&tilde_dst, &t_exp.bundle, None, false, None).unwrap();
        assert!(t_imp.ok);
        let imported_cfg = Config::load_strict(&tilde_dst).unwrap();
        assert_eq!(
            imported_cfg.spaces["missingkey"].sync.key_file.as_raw(),
            "~/out-of-band/provisioned.key"
        );
        assert_eq!(
            decode_key_base64(
                &fs::read_to_string(
                    resolve_key_path(&tilde_dst, &imported_cfg.sync.key_file).unwrap()
                )
                .unwrap()
            )
            .unwrap(),
            ext_key
        );
        let sp_paths = resolve_space_paths(&tilde_dst, &imported_cfg, "corp").unwrap();
        assert!(sp_paths.credentials_file.unwrap().is_file());

        // Colliding credential relocation destination fails closed instead of silently overwriting.
        let collide_src = tmp.path().join("cred-collide-src");
        fs::create_dir_all(collide_src.join("spaces/a/credentials/.cache/team-alpha")).unwrap();
        fs::write(
            collide_src.join("spaces/a/credentials/.cache/team-alpha/corp-creds.toml"),
            "[mounts.b]\naccess_key_id = \"ak_different\"\n",
        )
        .unwrap();
        let mut collide_cfg = Config::default();
        collide_cfg.spaces.insert(
            "a".into(),
            SpaceConfig {
                credentials_file: "~/.cache/team-alpha/corp-creds.toml".into(),
                ..Default::default()
            },
        );
        collide_cfg.spaces.insert(
            "b".into(),
            SpaceConfig {
                credentials_file: "spaces/a/credentials/.cache/team-alpha/corp-creds.toml".into(),
                ..Default::default()
            },
        );
        collide_cfg.save(&collide_src).unwrap();
        let collide_err =
            export_config_bundle_with_user_home(&collide_src, None, fake_home.to_str())
                .unwrap_err();
        assert!(collide_err.to_string().contains("conflicting space credentials"));

        // Symlink-leaf inside `home` targeting internal/external files + symlinked parent `..`
        // + directory-alias distinct logical slots + relative cred symlink to credentials.toml.
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let sl_src = tmp.path().join("symlink-leaf-src");
            let sl_dst = tmp.path().join("symlink-leaf-dst");
            let vault_dir = tmp.path().join("vault-ext");
            fs::create_dir_all(sl_src.join("spaces/corp")).unwrap();
            fs::create_dir_all(sl_src.join("dir_a")).unwrap();
            fs::create_dir_all(&vault_dir).unwrap();
            let k_vault = generate_key_bytes();
            write_key_file(&vault_dir.join("real.key"), &k_vault, false).unwrap();
            symlink(vault_dir.join("real.key"), sl_src.join("custom.key")).unwrap();
            fs::write(sl_src.join("shared-creds.toml"), "[mounts.corp]\naccess_key_id = \"ak_s\"\n")
                .unwrap();
            symlink(
                sl_src.join("shared-creds.toml"),
                sl_src.join("spaces/corp/creds.toml"),
            )
            .unwrap();
            fs::write(sl_src.join("credentials.toml"), "[mounts.g]\naccess_key_id = \"ak_g\"\n")
                .unwrap();
            symlink(sl_src.join("credentials.toml"), sl_src.join("alias-creds.toml")).unwrap();
            // Symlinked directory + `..` pointing outside `sl_src` (both with leaf and trailing `..`)
            // and `..` inside `base` must NOT be misclassified under `sl_src`.
            let vault_nested = vault_dir.join("nested");
            fs::create_dir_all(&vault_nested).unwrap();
            symlink(&vault_dir, sl_src.join("dirlink")).unwrap();
            symlink(&vault_nested, sl_src.join("dirlink_nested")).unwrap();
            assert!(slots::strip_logical_prefix(&sl_src, &sl_src.join("dirlink/../outside.key")).is_none());
            assert!(slots::strip_logical_prefix(&sl_src, &sl_src.join("dirlink_nested/..")).is_none());
            assert!(slots::strip_logical_prefix(&sl_src.join("dirlink_nested/.."), &sl_src.join("sync.key")).is_none());

            // Source directory symlink aliasing two distinct logical key paths exports BOTH slots,
            // restores cleanly into both a fresh destination and a destination with the same alias.
            let k_dir = generate_key_bytes();
            write_key_file(&sl_src.join("dir_a/shared.key"), &k_dir, false).unwrap();
            symlink(sl_src.join("dir_a"), sl_src.join("dir_b")).unwrap();
            let mut alias_cfg = Config::default();
            alias_cfg.sync.key_file = "dir_a/shared.key".into();
            alias_cfg.spaces.insert(
                "mirror".into(),
                SpaceConfig {
                    root_dir: sl_src.join("dir_b").to_string_lossy().to_string().into(),
                    sync: SyncConfig {
                        key_file: "shared.key".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            // Absent key with absolute path inside its own space still relativizes on export.
            alias_cfg.spaces.insert(
                "absentown".into(),
                SpaceConfig {
                    sync: SyncConfig {
                        key_file: sl_src
                            .join("spaces/absentown/future.key")
                            .to_string_lossy()
                            .to_string()
                            .into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            // Cross-space symlinked root + external absolute key must not emit unimportable `space:` slot.
            alias_cfg.spaces.insert(
                "linkedroot".into(),
                SpaceConfig {
                    root_dir: sl_src.join("dirlink").to_string_lossy().to_string().into(),
                    ..Default::default()
                },
            );
            alias_cfg.spaces.insert(
                "extkeyuser".into(),
                SpaceConfig {
                    sync: SyncConfig {
                        key_file: vault_dir.join("real.key").to_string_lossy().to_string().into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            alias_cfg.save(&sl_src).unwrap();
            let alias_exp = export_config_bundle(&sl_src, None).unwrap();
            assert!(alias_exp.key_slots.iter().any(|s| s == "home:dir_a/shared.key"));
            assert!(alias_exp.key_slots.iter().any(|s| s == "space:mirror:shared.key"));
            assert!(alias_exp.key_slots.iter().any(|s| s.starts_with("ext:")));
            let alias_dst = tmp.path().join("alias-dir-dst");
            assert!(import_config_bundle(&alias_dst, &alias_exp.bundle, None, true, None)
                .unwrap_err()
                .to_string()
                .contains("--allow-external-paths"));
            let alias_imp = import_config_bundle_with_options(
                &alias_dst,
                &alias_exp.bundle,
                None,
                true,
                None,
                true,
            )
            .unwrap();
            assert!(alias_imp.ok);
            assert!(alias_dst.join("dir_a/shared.key").is_file());
            assert!(alias_dst.join("dir_b/shared.key").is_file());
            let alias_dst_cfg = Config::load_strict(&alias_dst).unwrap();
            assert_eq!(alias_dst_cfg.spaces["absentown"].sync.key_file.as_raw(), "future.key");

            // Destination already containing the same directory symlink coalesces identical entries
            // without duplicating `written_keys`, while leaf symlinks still update BOTH files.
            let pre_alias_dst = tmp.path().join("pre-alias-dir-dst");
            fs::create_dir_all(pre_alias_dst.join("dir_a")).unwrap();
            symlink(pre_alias_dst.join("dir_a"), pre_alias_dst.join("dir_b")).unwrap();
            let pre_imp = import_config_bundle_with_options(
                &pre_alias_dst,
                &alias_exp.bundle,
                None,
                true,
                None,
                true,
            )
            .unwrap();
            assert!(pre_imp.ok);
            assert_eq!(pre_imp.written_keys.len(), 2);

            let leaf_dst = tmp.path().join("leaf-symlink-dst");
            fs::create_dir_all(leaf_dst.join("dir_a")).unwrap();
            let old_key = generate_key_bytes();
            let new_key = generate_key_bytes();
            write_key_file(&leaf_dst.join("dir_a/shared.key"), &old_key, false).unwrap();
            symlink(leaf_dst.join("dir_a/shared.key"), leaf_dst.join("alias.key")).unwrap();
            let mut leaf_plan = Vec::new();
            let mut leaf_seen = HashMap::new();
            assert!(push_unique_import_item(
                &mut leaf_plan,
                &mut leaf_seen,
                PlannedImportFile {
                    path: leaf_dst.join("alias.key"),
                    bytes: new_key.to_vec(),
                    mode_600: true,
                    is_key: true,
                }
            )
            .unwrap());
            assert!(push_unique_import_item(
                &mut leaf_plan,
                &mut leaf_seen,
                PlannedImportFile {
                    path: leaf_dst.join("dir_a/shared.key"),
                    bytes: new_key.to_vec(),
                    mode_600: true,
                    is_key: true,
                }
            )
            .unwrap());
            assert_eq!(leaf_plan.len(), 2);

            // User-home-relative (`~/...`) space root and literal absolute default key stay in
            // disjoint symbolic namespaces so export preserves BOTH slots across `$HOME` changes.
            let uh_src = tmp.path().join("user-home-sep-src");
            fs::create_dir_all(&uh_src).unwrap();
            let mut uh_cfg = Config::default();
            uh_cfg.sync.key_file = ext_key_path.to_string_lossy().to_string().into();
            uh_cfg.spaces.insert(
                "alpha".into(),
                SpaceConfig {
                    root_dir: "~/.cache/team-alpha".into(),
                    sync: SyncConfig {
                        key_file: "shared.key".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            uh_cfg.save(&uh_src).unwrap();
            let uh_exp =
                export_config_bundle_with_user_home(&uh_src, None, fake_home.to_str()).unwrap();
            assert!(uh_exp.key_slots.iter().any(|s| s == "space:alpha:shared.key"));
            assert!(uh_exp.key_slots.iter().any(|s| s.starts_with("ext:")));

            // Absent `~/...` key inside a space with a fixed absolute root is preserved untouched.
            let abs_tilde_src = tmp.path().join("absent-tilde-src");
            fs::create_dir_all(&abs_tilde_src).unwrap();
            let mut abs_tilde_cfg = Config::default();
            abs_tilde_cfg.spaces.insert(
                "vault".into(),
                SpaceConfig {
                    root_dir: ext_dir.to_string_lossy().to_string().into(),
                    sync: SyncConfig {
                        key_file: "~/.cache/team-alpha/future-oob.key".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            abs_tilde_cfg.save(&abs_tilde_src).unwrap();
            let abs_tilde_exp =
                export_config_bundle_with_user_home(&abs_tilde_src, None, fake_home.to_str())
                    .unwrap();
            let (_, abs_tilde_payload) =
                decode_and_verify_bundle_payload(&abs_tilde_exp.bundle, None).unwrap();
            let parsed_abs_tilde: Config = toml::from_str(&abs_tilde_payload.config_toml).unwrap();
            assert_eq!(
                parsed_abs_tilde.spaces["vault"].sync.key_file.as_raw(),
                "~/.cache/team-alpha/future-oob.key"
            );

            // Cross-space `~/` key referencing another space's absolute vault relocates portably
            // instead of emitting an unimportable cross-`$HOME` `space:` slot.
            let cross_src = tmp.path().join("cross-tilde-src");
            let cross_dst = tmp.path().join("cross-tilde-dst");
            fs::create_dir_all(&cross_src).unwrap();
            let mut cross_cfg = Config::default();
            cross_cfg.spaces.insert(
                "alpha".into(),
                SpaceConfig {
                    root_dir: ext_dir.to_string_lossy().to_string().into(),
                    ..Default::default()
                },
            );
            cross_cfg.spaces.insert(
                "beta".into(),
                SpaceConfig {
                    sync: SyncConfig {
                        key_file: "~/.cache/team-alpha/shared.key".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            cross_cfg.save(&cross_src).unwrap();
            let cross_exp =
                export_config_bundle_with_user_home(&cross_src, None, fake_home.to_str()).unwrap();
            assert!(cross_exp
                .key_slots
                .iter()
                .any(|s| s == "space:beta:shared-keys/.cache/team-alpha/shared.key"));
            let cross_imp =
                import_config_bundle(&cross_dst, &cross_exp.bundle, None, false, None).unwrap();
            assert!(cross_imp.ok);

            let mut sl_cfg = Config::default();
            sl_cfg.sync.key_file = sl_src.join("custom.key").to_string_lossy().to_string().into();
            sl_cfg.spaces.insert(
                "corp".into(),
                SpaceConfig {
                    credentials_file: sl_src
                        .join("spaces/corp/creds.toml")
                        .to_string_lossy()
                        .to_string()
                        .into(),
                    ..Default::default()
                },
            );
            sl_cfg.spaces.insert(
                "aliased".into(),
                SpaceConfig {
                    credentials_file: "alias-creds.toml".into(),
                    ..Default::default()
                },
            );
            sl_cfg.save(&sl_src).unwrap();
            let sl_exp = export_config_bundle(&sl_src, None).unwrap();
            assert!(sl_exp.key_slots.iter().any(|s| s == "home:custom.key"));
            assert!(sl_exp.space_credential_slots.iter().any(|s| s == "home:spaces/corp/creds.toml"));
            assert!(sl_exp.space_credential_slots.iter().any(|s| s == "home:alias-creds.toml"));
            let sl_imp = import_config_bundle(&sl_dst, &sl_exp.bundle, None, false, None).unwrap();
            assert!(sl_imp.ok);
            assert!(sl_dst.join("custom.key").is_file());
            assert!(sl_dst.join("spaces/corp/creds.toml").is_file());
            assert!(sl_dst.join("alias-creds.toml").is_file());
        }

        // Direct unit coverage for lexical/tilde/canonical/virtual slot helpers + ext/space-key edges.
        assert_eq!(
            slots::normalize_lexical(Path::new("/tmp/a/./b/../c")),
            PathBuf::from("/tmp/a/c")
        );
        assert_eq!(
            slots::normalize_lexical(Path::new("/../a")),
            PathBuf::from("/a")
        );
        assert_eq!(
            slots::normalize_lexical(Path::new("../../cf-home/outside.key")),
            PathBuf::from("../../cf-home/outside.key")
        );
        assert_eq!(
            slots::canonicalize_parent_keep_leaf(Path::new("sync.key")),
            PathBuf::from("sync.key")
        );
        assert_eq!(
            slots::canonicalize_parent_keep_leaf(Path::new("/")),
            PathBuf::from("/")
        );
        let empty_cfg = Config::default();
        assert!(slots::virtual_slot_dest(&empty_cfg, "unknown:slot").is_err());
        assert!(slots::virtual_slot_dest(&empty_cfg, "space:no_colon").is_err());
        assert!(slots::virtual_slot_dest(&empty_cfg, "space:missing:sync.key").is_err());
        assert_eq!(
            slots::virtual_slot_dest(&empty_cfg, "home:sync.key")
                .unwrap()
                .to_string(),
            "home:sync.key"
        );
        let sample_abs = Path::new("/tmp/demo/sync.key");
        assert_eq!(
            slots::virtual_slot_dest(&empty_cfg, "ext:/tmp/demo/sync.key")
                .unwrap()
                .to_string(),
            format!("abs:{}", slots::normalize_lexical(sample_abs).display())
        );
        let mut mem_cfg = Config::default();
        mem_cfg.spaces.insert(
            "memrel".into(),
            SpaceConfig {
                memory_dir: "custom-mem".into(),
                ..Default::default()
            },
        );
        mem_cfg.spaces.insert(
            "memabs".into(),
            SpaceConfig {
                memory_dir: "/tmp/demo-mem".into(),
                ..Default::default()
            },
        );
        mem_cfg.spaces.insert(
            "memtilde".into(),
            SpaceConfig {
                root_dir: "~/../vault".into(),
                ..Default::default()
            },
        );
        mem_cfg.spaces.insert(
            "memhome".into(),
            SpaceConfig {
                root_dir: "~".into(),
                ..Default::default()
            },
        );
        mem_cfg.spaces.insert(
            "memslash".into(),
            SpaceConfig {
                root_dir: "~//".into(),
                ..Default::default()
            },
        );
        assert_eq!(
            slots::virtual_slot_dest(&mem_cfg, "space:memhome:k.key")
                .unwrap()
                .to_string(),
            "user-home:k.key"
        );
        assert_eq!(
            slots::virtual_slot_dest(&mem_cfg, "space:memslash:k.key")
                .unwrap(),
            slots::virtual_slot_dest(&mem_cfg, "space:memhome:k.key").unwrap()
        );
        assert!(slots::is_portable_cross_space_slot(
            &mem_cfg,
            None,
            &ConfigPath::from("~//k.key"),
            "space:memhome:k.key"
        ));
        assert!(!slots::is_portable_cross_space_slot(
            &mem_cfg,
            None,
            &ConfigPath::from("/vault/k.key"),
            "space:memtilde:k.key"
        ));
        assert!(slots::is_portable_cross_space_slot(
            &mem_cfg,
            Some("memtilde"),
            &ConfigPath::from("k.key"),
            "space:memtilde:k.key"
        ));
        assert!(slots::is_portable_cross_space_slot(
            &mem_cfg,
            Some("memrel"),
            &ConfigPath::from("k.key"),
            "space:memrel:k.key"
        ));
        assert!(slots::is_portable_cross_space_slot(
            &mem_cfg,
            Some("memabs"),
            &ConfigPath::from("k.key"),
            "space:memabs:k.key"
        ));
        assert!(!slots::is_portable_cross_space_slot(
            &mem_cfg,
            None,
            &ConfigPath::from("sync.key"),
            "space:missing:sync.key"
        ));
        assert!(!slots::is_portable_cross_space_slot(
            &mem_cfg,
            Some("missing"),
            &ConfigPath::from("sync.key"),
            "home:sync.key"
        ));
        assert_eq!(
            slots::portable_tilde_rel(&ConfigPath::from("~/keys/./team.key")),
            Some("keys/team.key".to_string())
        );
        assert_eq!(slots::portable_tilde_rel(&ConfigPath::from("~/../escape.key")), None);
        assert_eq!(slots::portable_tilde_rel(&ConfigPath::from("/abs/only.key")), None);

        // Export default key inside named space + external absolute key/cred paths (`ext:`).
        let ext_src = tmp.path().join("ext-abs-src");
        let ext_outside = tmp.path().join("ext-outside");
        fs::create_dir_all(ext_src.join("spaces").join("alpha")).unwrap();
        fs::create_dir_all(&ext_outside).unwrap();
        let k_space = generate_key_bytes();
        let k_ext = generate_key_bytes();
        let sp_key_path = ext_src.join("spaces").join("alpha").join("shared.key");
        let abs_key_path = ext_outside.join("ext.key");
        let abs_cred_path = ext_outside.join("ext-creds.toml");
        write_key_file(&sp_key_path, &k_space, false).unwrap();
        write_key_file(&abs_key_path, &k_ext, false).unwrap();
        fs::write(&abs_cred_path, "[mounts.ext]\naccess_key_id = \"ak_ext\"\n").unwrap();

        let mut ext_cfg = Config::default();
        // Default key lives inside a custom-rooted space outside `ext_src` -> hits `space:` branch
        let custom_sp_root = tmp.path().join("custom-alpha-root");
        fs::create_dir_all(&custom_sp_root).unwrap();
        let custom_sp_key = custom_sp_root.join("alpha.key");
        write_key_file(&custom_sp_key, &k_space, false).unwrap();
        ext_cfg.sync.key_file = custom_sp_key.to_string_lossy().to_string().into();
        ext_cfg.spaces.insert(
            "alpha".into(),
            SpaceConfig {
                root_dir: custom_sp_root.to_string_lossy().to_string().into(),
                credentials_file: abs_cred_path.to_string_lossy().to_string().into(),
                sync: SyncConfig {
                    key_file: abs_key_path.to_string_lossy().to_string().into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        ext_cfg.save(&ext_src).unwrap();
        let ext_exp = export_config_bundle(&ext_src, None).unwrap();
        assert!(ext_exp.key_slots.iter().any(|s| s == "space:alpha:alpha.key"));
        assert!(ext_exp.key_slots.iter().any(|s| s.starts_with("ext:")));
        assert!(ext_exp.space_credential_slots.iter().any(|s| s.starts_with("ext:")));

        // Default key pointing to absolute external path outside home & spaces -> hits `ext:` branch.
        let ext_def_src = tmp.path().join("ext-def-src");
        fs::create_dir_all(&ext_def_src).unwrap();
        let mut ext_def_cfg = Config::default();
        ext_def_cfg.sync.key_file = abs_key_path.to_string_lossy().to_string().into();
        ext_def_cfg.save(&ext_def_src).unwrap();
        let ext_def_exp = export_config_bundle(&ext_def_src, None).unwrap();
        assert!(ext_def_exp.key_slots.iter().any(|s| s.starts_with("ext:")));
    }

    #[test]
    fn import_rejects_external_space_roots_and_symlinked_subdirs_without_opt_in() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside-root");
        fs::create_dir_all(&outside).unwrap();
        let k_sp = generate_key_bytes();
        let b64_k = encode_key_base64(&k_sp);

        // 1. Untrusted bundle defining `space:pwn:sync.key` via external absolute `root_dir`.
        let mut cfg_abs = Config::default();
        cfg_abs.spaces.insert(
            "pwn".into(),
            SpaceConfig {
                root_dir: outside.to_string_lossy().to_string().into(),
                sync: SyncConfig {
                    key_file: "sync.key".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        let cfg_abs_toml = toml::to_string_pretty(&cfg_abs).unwrap();
        let mut keys_abs = BTreeMap::new();
        keys_abs.insert("space:pwn:sync.key".into(), b64_k.clone());
        let sum_abs = compute_checksum(&cfg_abs_toml, None, &BTreeMap::new(), &keys_abs);
        let payload_abs = ConfigBundlePayload {
            version: BUNDLE_VERSION,
            config_toml: cfg_abs_toml,
            credentials_toml: None,
            space_credentials: BTreeMap::new(),
            keys: keys_abs,
            checksum_blake3: sum_abs,
        };
        let (tok_abs, _) = encode_bundle_wire(&payload_abs, None).unwrap();

        let dst_abs = tmp.path().join("dst-abs");
        let err_abs = import_config_bundle(&dst_abs, &tok_abs, None, true, None)
            .unwrap_err()
            .to_string();
        assert!(
            err_abs.contains("--allow-external-paths"),
            "external absolute space root must be rejected without opt-in: {err_abs}"
        );
        assert!(!outside.join("sync.key").exists());
        assert!(!dst_abs.join("config.toml").exists());

        // 2. Untrusted bundle using relative traversal `../outside-rel` in `space.root_dir`.
        let mut cfg_rel = Config::default();
        cfg_rel.spaces.insert(
            "relpwn".into(),
            SpaceConfig {
                root_dir: "../outside-rel".into(),
                sync: SyncConfig {
                    key_file: "sync.key".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        let cfg_rel_toml = toml::to_string_pretty(&cfg_rel).unwrap();
        let mut keys_rel = BTreeMap::new();
        keys_rel.insert("space:relpwn:sync.key".into(), b64_k.clone());
        let sum_rel = compute_checksum(&cfg_rel_toml, None, &BTreeMap::new(), &keys_rel);
        let payload_rel = ConfigBundlePayload {
            version: BUNDLE_VERSION,
            config_toml: cfg_rel_toml,
            credentials_toml: None,
            space_credentials: BTreeMap::new(),
            keys: keys_rel,
            checksum_blake3: sum_rel,
        };
        let (tok_rel, _) = encode_bundle_wire(&payload_rel, None).unwrap();

        let dst_rel = tmp.path().join("dst-rel");
        let err_rel = import_config_bundle(&dst_rel, &tok_rel, None, true, None)
            .unwrap_err()
            .to_string();
        assert!(
            err_rel.contains("--allow-external-paths"),
            "relative escape space root must be rejected without opt-in: {err_rel}"
        );
        assert!(!tmp.path().join("outside-rel").join("sync.key").exists());

        // 3. Pre-existing symlinked subdir inside `target_home` pointing outside `target_home`.
        #[cfg(unix)]
        {
            let dst_sym = tmp.path().join("dst-sym");
            fs::create_dir_all(&dst_sym).unwrap();
            let sym_outside = tmp.path().join("sym-escape-target");
            fs::create_dir_all(&sym_outside).unwrap();
            std::os::unix::fs::symlink(&sym_outside, dst_sym.join("sub")).unwrap();

            let mut cfg_sym = Config::default();
            cfg_sym.sync.key_file = "sub/sync.key".into();
            let cfg_sym_toml = toml::to_string_pretty(&cfg_sym).unwrap();
            let mut keys_sym = BTreeMap::new();
            keys_sym.insert("home:sub/sync.key".into(), b64_k.clone());
            let sum_sym = compute_checksum(&cfg_sym_toml, None, &BTreeMap::new(), &keys_sym);
            let payload_sym = ConfigBundlePayload {
                version: BUNDLE_VERSION,
                config_toml: cfg_sym_toml,
                credentials_toml: None,
                space_credentials: BTreeMap::new(),
                keys: keys_sym,
                checksum_blake3: sum_sym,
            };
            let (tok_sym, _) = encode_bundle_wire(&payload_sym, None).unwrap();

            let err_sym = import_config_bundle(&dst_sym, &tok_sym, None, true, None)
                .unwrap_err()
                .to_string();
            assert!(
                err_sym.contains("--allow-external-paths"),
                "symlinked subdir escape must be rejected without opt-in: {err_sym}"
            );
            assert!(!sym_outside.join("sync.key").exists());

            // 3b. Symlinked subdir + `..` + non-existent child dir (`sub_nested/../escape`).
            let sym_nested = tmp.path().join("sym-escape-parent").join("nested");
            fs::create_dir_all(&sym_nested).unwrap();
            std::os::unix::fs::symlink(&sym_nested, dst_sym.join("sub_nested")).unwrap();

            let mut cfg_sym_dotdot = Config::default();
            cfg_sym_dotdot.spaces.insert(
                "pwn_sym".into(),
                SpaceConfig {
                    root_dir: "sub_nested/../escape".into(),
                    sync: SyncConfig {
                        key_file: "sync.key".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            let cfg_sd_toml = toml::to_string_pretty(&cfg_sym_dotdot).unwrap();
            let mut keys_sd = BTreeMap::new();
            keys_sd.insert("space:pwn_sym:sync.key".into(), b64_k.clone());
            let sum_sd = compute_checksum(&cfg_sd_toml, None, &BTreeMap::new(), &keys_sd);
            let payload_sd = ConfigBundlePayload {
                version: BUNDLE_VERSION,
                config_toml: cfg_sd_toml,
                credentials_toml: None,
                space_credentials: BTreeMap::new(),
                keys: keys_sd,
                checksum_blake3: sum_sd,
            };
            let (tok_sd, _) = encode_bundle_wire(&payload_sd, None).unwrap();
            let err_sd = import_config_bundle(&dst_sym, &tok_sd, None, true, None)
                .unwrap_err()
                .to_string();
            assert!(
                err_sd.contains("--allow-external-paths"),
                "symlinked subdir + .. + nonexistent child escape must be rejected: {err_sd}"
            );
            assert!(!tmp
                .path()
                .join("sym-escape-parent")
                .join("escape")
                .join("sync.key")
                .exists());

            // 3c. Non-existent subdir + double `..` escape (`nonexistent/../../escape`).
            let mut cfg_ne_dotdot = Config::default();
            cfg_ne_dotdot.spaces.insert(
                "pwn_ne".into(),
                SpaceConfig {
                    root_dir: "nonexistent/../../escape_ne".into(),
                    sync: SyncConfig {
                        key_file: "sync.key".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            let cfg_ne_toml = toml::to_string_pretty(&cfg_ne_dotdot).unwrap();
            let mut keys_ne = BTreeMap::new();
            keys_ne.insert("space:pwn_ne:sync.key".into(), b64_k.clone());
            let sum_ne = compute_checksum(&cfg_ne_toml, None, &BTreeMap::new(), &keys_ne);
            let payload_ne = ConfigBundlePayload {
                version: BUNDLE_VERSION,
                config_toml: cfg_ne_toml,
                credentials_toml: None,
                space_credentials: BTreeMap::new(),
                keys: keys_ne,
                checksum_blake3: sum_ne,
            };
            let (tok_ne, _) = encode_bundle_wire(&payload_ne, None).unwrap();
            let err_ne = import_config_bundle(&dst_sym, &tok_ne, None, true, None)
                .unwrap_err()
                .to_string();
            assert!(
                err_ne.contains("--allow-external-paths"),
                "nonexistent/../../ escape must be rejected: {err_ne}"
            );
            assert!(!tmp.path().join("escape_ne").join("sync.key").exists());

            // 3d. Dangling symlink ancestor inside `target_home` must fail closed.
            std::os::unix::fs::symlink(
                tmp.path().join("does-not-exist-outside"),
                dst_sym.join("dangling_sub"),
            )
            .unwrap();
            let mut cfg_dang = Config::default();
            cfg_dang.spaces.insert(
                "pwn_dang".into(),
                SpaceConfig {
                    root_dir: "dangling_sub/nested".into(),
                    sync: SyncConfig {
                        key_file: "sync.key".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            let cfg_dang_toml = toml::to_string_pretty(&cfg_dang).unwrap();
            let mut keys_dang = BTreeMap::new();
            keys_dang.insert("space:pwn_dang:sync.key".into(), b64_k.clone());
            let sum_dang = compute_checksum(&cfg_dang_toml, None, &BTreeMap::new(), &keys_dang);
            let payload_dang = ConfigBundlePayload {
                version: BUNDLE_VERSION,
                config_toml: cfg_dang_toml,
                credentials_toml: None,
                space_credentials: BTreeMap::new(),
                keys: keys_dang,
                checksum_blake3: sum_dang,
            };
            let (tok_dang, _) = encode_bundle_wire(&payload_dang, None).unwrap();
            let err_dang = import_config_bundle(&dst_sym, &tok_dang, None, true, None)
                .unwrap_err()
                .to_string();
            assert!(
                err_dang.contains("--allow-external-paths"),
                "dangling symlink ancestor must fail closed: {err_dang}"
            );
        }

        // 4. Explicit opt-in permits writing the external space slot.
        let ok = import_config_bundle_with_options(&dst_abs, &tok_abs, None, true, None, true)
            .unwrap();
        assert!(ok.wrote_config);
        assert!(outside.join("sync.key").is_file());
    }
}
