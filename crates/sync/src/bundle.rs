use crate::crypto::{
    decode_key_base64, derive_key_from_passphrase, decrypt_segment, encode_key_base64,
    encrypt_segment, resolve_key_path, write_key_file,
};
use anyhow::{anyhow, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use kernel_core::config::{Config, CredentialsFile};
use kernel_core::space::{normalize_path_comparable, resolve_space_paths};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const BUNDLE_VERSION: u32 = 1;
pub const PLAIN_BUNDLE_PREFIX: &str = "cfg1_";
pub const ENCRYPTED_BUNDLE_PREFIX: &str = "cfge1_";
const BUNDLE_AAD: &str = "config-bundle-v1";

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

fn compute_checksum(
    config_toml: &str,
    credentials_toml: Option<&str>,
    space_credentials: &BTreeMap<String, String>,
    keys: &BTreeMap<String, String>,
) -> String {
    let mut h = blake3::Hasher::new();
    h.update(kernel_core::protocol::BUNDLE_CHECKSUM_PREFIX);
    h.update(config_toml.as_bytes());
    h.update(b"\0");
    if let Some(creds) = credentials_toml {
        h.update(b"1\0");
        h.update(creds.as_bytes());
    } else {
        h.update(b"0\0");
    }
    for (slot, val) in keys {
        h.update(b"\0");
        h.update(slot.as_bytes());
        h.update(b"=");
        h.update(val.as_bytes());
    }
    if !space_credentials.is_empty() {
        h.update(b"\0__space_credentials__\0");
        for (slot, val) in space_credentials {
            h.update(slot.as_bytes());
            h.update(b"=");
            h.update(val.as_bytes());
            h.update(b"\0");
        }
    }
    h.finalize().to_hex().to_string()
}

fn encode_slot_for_path(
    global_home: &Path,
    sp_roots: &[(String, PathBuf)],
    resolved_key_path: &Path,
) -> String {
    let norm_home = normalize_path_comparable(global_home);
    let norm_key = normalize_path_comparable(resolved_key_path);
    if let Ok(rel) = norm_key.strip_prefix(&norm_home) {
        return format!("home:{}", rel.to_string_lossy());
    }
    for (sp_id, sp_mem_dir) in sp_roots {
        let norm_sp = normalize_path_comparable(sp_mem_dir);
        if let Ok(rel) = norm_key.strip_prefix(&norm_sp) {
            return format!("space:{}:{}", sp_id, rel.to_string_lossy());
        }
    }
    format!("ext:{}", norm_key.to_string_lossy())
}

fn is_safe_relative_slot_path(rel: &str) -> bool {
    if rel.is_empty() || rel.starts_with('/') || rel.starts_with('\\') || rel.contains('\0') {
        return false;
    }
    Path::new(rel)
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
}

fn normalize_slot_comparable_path(path: &Path) -> PathBuf {
    let norm = normalize_path_comparable(path);
    if norm.exists() {
        return norm;
    }
    let mut tail = Vec::new();
    let mut cur = norm.as_path();
    while let (Some(name), Some(parent)) = (cur.file_name(), cur.parent()) {
        tail.push(name.to_os_string());
        cur = parent;
        if let Ok(mut canon) = fs::canonicalize(cur) {
            for part in tail.into_iter().rev() {
                canon.push(part);
            }
            return canon;
        }
    }
    norm
}

struct AllowedBundlePaths {
    keys: HashSet<PathBuf>,
    creds: HashSet<PathBuf>,
}

fn collect_allowed_bundle_paths(target_home: &Path, cfg: &Config) -> Result<AllowedBundlePaths> {
    let mut keys = HashSet::new();
    let mut creds = HashSet::new();
    keys.insert(normalize_slot_comparable_path(&resolve_key_path(
        target_home,
        &cfg.sync.key_file,
    )));
    keys.insert(normalize_slot_comparable_path(&target_home.join("sync.key")));
    let norm_global_cred = normalize_slot_comparable_path(&target_home.join("credentials.toml"));
    for (sp_id, sp_cfg) in &cfg.spaces {
        let sp_paths = resolve_space_paths(target_home, cfg, sp_id)
            .map_err(anyhow::Error::msg)
            .context("resolve space in bundle")?;
        keys.insert(normalize_slot_comparable_path(&resolve_key_path(
            &sp_paths.memory_dir,
            &sp_cfg.sync.key_file,
        )));
        keys.insert(normalize_slot_comparable_path(
            &sp_paths.memory_dir.join("sync.key"),
        ));
        if let Some(cred_path) = sp_paths.credentials_file {
            let norm_c = normalize_slot_comparable_path(&cred_path);
            if norm_c != norm_global_cred {
                creds.insert(norm_c);
            }
        }
    }
    Ok(AllowedBundlePaths { keys, creds })
}

fn relativize_under(base: &Path, raw: &mut String) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let expanded = kernel_core::space::expand_tilde(trimmed);
    if !expanded.is_absolute() {
        return false;
    }
    let norm = normalize_slot_comparable_path(&expanded);
    if let Ok(rel) = norm.strip_prefix(base) {
        if !rel.as_os_str().is_empty() {
            *raw = rel.to_string_lossy().to_string();
            return true;
        }
    }
    false
}

fn relativize_home_bound_paths(home: &Path, cfg: &mut Config, sp_roots: &[(String, PathBuf)]) -> bool {
    let norm_home = normalize_slot_comparable_path(home);
    let mut changed = relativize_under(&norm_home, &mut cfg.sync.key_file);
    for (sp_id, _) in sp_roots {
        if let Some(sp_cfg) = cfg.spaces.get_mut(sp_id) {
            changed |= relativize_under(&norm_home, &mut sp_cfg.root_dir);
            changed |= relativize_under(&norm_home, &mut sp_cfg.memory_dir);
            changed |= relativize_under(&norm_home, &mut sp_cfg.data_dir);
            changed |= relativize_under(&norm_home, &mut sp_cfg.credentials_file);
        }
    }
    changed
}

fn decode_slot_to_target_path(
    target_home: &Path,
    cfg: &Config,
    slot: &str,
    allowed_paths: &HashSet<PathBuf>,
) -> Result<PathBuf> {
    let candidate = if let Some(rel) = slot.strip_prefix("home:") {
        if !is_safe_relative_slot_path(rel) {
            return Err(anyhow!("invalid home slot '{}' in bundle", slot));
        }
        target_home.join(rel)
    } else if let Some(rest) = slot.strip_prefix("space:") {
        let (sp_id, rel) = rest
            .split_once(':')
            .ok_or_else(|| anyhow!("invalid space slot '{}' in bundle", slot))?;
        if !is_safe_relative_slot_path(rel) {
            return Err(anyhow!("invalid space path '{}' in bundle", slot));
        }
        let paths = resolve_space_paths(target_home, cfg, sp_id)
            .map_err(|e| anyhow!("resolve space '{}' in bundle: {}", sp_id, e))?;
        paths.memory_dir.join(rel)
    } else if let Some(ext) = slot.strip_prefix("ext:") {
        let trimmed = ext.trim();
        if trimmed.is_empty() || trimmed.contains('\0') {
            return Err(anyhow!("invalid external slot '{}' in bundle", slot));
        }
        let ext_path = PathBuf::from(trimmed);
        if !ext_path.is_absolute()
            || ext_path
                .components()
                .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(anyhow!(
                "external bundle slot '{}' must be a clean absolute path without '..'",
                slot
            ));
        }
        ext_path
    } else {
        return Err(anyhow!("unknown slot '{}' in bundle", slot));
    };
    let norm = normalize_slot_comparable_path(&candidate);
    if candidate
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("replica.json"))
        || norm
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("replica.json"))
    {
        return Err(anyhow!(
            "refusing to overwrite machine-local replica.json via bundle slot '{}'",
            slot
        ));
    }
    if !allowed_paths.contains(&norm) {
        return Err(anyhow!(
            "bundle slot '{}' is not referenced by bundled config.toml",
            slot
        ));
    }
    Ok(candidate)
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

fn record_unique_dest_key(
    exported_dests: &mut std::collections::HashMap<PathBuf, [u8; 32]>,
    dest_norm: PathBuf,
    decoded: [u8; 32],
) -> Result<bool> {
    if let Some(existing) = exported_dests.get(&dest_norm) {
        if *existing == decoded {
            return Ok(false);
        }
        return Err(anyhow!(
            "conflicting sync keys map to the same bundle destination '{}'",
            dest_norm.display()
        ));
    }
    exported_dests.insert(dest_norm, decoded);
    Ok(true)
}

fn export_space_key_slots(
    home: &Path,
    cfg: &mut Config,
    sp_roots: &[(String, PathBuf)],
    source_cache: &mut std::collections::HashMap<PathBuf, [u8; 32]>,
    exported_dests: &mut std::collections::HashMap<PathBuf, [u8; 32]>,
    keys: &mut BTreeMap<String, String>,
) -> Result<bool> {
    let norm_home = normalize_slot_comparable_path(home);
    let mut cfg_changed = relativize_home_bound_paths(home, cfg, sp_roots);
    for (sp_id, sp_mem_dir) in sp_roots {
        let norm_sp = normalize_slot_comparable_path(sp_mem_dir);
        let configured_kp = resolve_key_path(sp_mem_dir, &cfg.spaces[sp_id].sync.key_file);
        let norm_kp = normalize_slot_comparable_path(&configured_kp);
        let (slot, dest_norm) = if let Ok(rel) = norm_kp.strip_prefix(&norm_sp) {
            let expanded_key_file =
                kernel_core::space::expand_tilde(cfg.spaces[sp_id].sync.key_file.trim());
            if expanded_key_file.is_absolute() {
                if let Some(sp_cfg) = cfg.spaces.get_mut(sp_id) {
                    sp_cfg.sync.key_file = rel.to_string_lossy().to_string();
                    cfg_changed = true;
                }
            }
            (format!("space:{}:{}", sp_id, rel.to_string_lossy()), norm_kp)
        } else if let Ok(rel_home) = norm_kp.strip_prefix(&norm_home) {
            let rel_target = format!("shared-keys/{}", rel_home.to_string_lossy());
            if let Some(sp_cfg) = cfg.spaces.get_mut(sp_id) {
                sp_cfg.sync.key_file = rel_target.clone();
                cfg_changed = true;
            }
            let dest = normalize_slot_comparable_path(&sp_mem_dir.join(&rel_target));
            (format!("space:{}:{}", sp_id, rel_target), dest)
        } else {
            (format!("ext:{}", norm_kp.to_string_lossy()), norm_kp)
        };
        if configured_kp.is_file() {
            let decoded = read_cached_sync_key(source_cache, &configured_kp)?;
            if record_unique_dest_key(exported_dests, dest_norm, decoded)? {
                keys.entry(slot).or_insert(encode_key_base64(&decoded));
            }
        }
        let default_sp_kp = sp_mem_dir.join("sync.key");
        let default_dest = normalize_slot_comparable_path(&default_sp_kp);
        if default_sp_kp != configured_kp && default_sp_kp.is_file() {
            let decoded = read_cached_sync_key(source_cache, &default_sp_kp)?;
            if record_unique_dest_key(exported_dests, default_dest, decoded)? {
                keys.entry(format!("space:{}:sync.key", sp_id))
                    .or_insert(encode_key_base64(&decoded));
            }
        }
    }
    Ok(cfg_changed)
}

fn collect_export_space_credentials_and_keys(
    home: &Path,
    cfg: &mut Config,
) -> Result<(bool, BTreeMap<String, String>, BTreeMap<String, String>)> {
    let mut sp_roots = Vec::new();
    let mut sp_resolved = Vec::new();
    for sp_id in cfg.spaces.keys() {
        let p = resolve_space_paths(home, cfg, sp_id)
            .map_err(anyhow::Error::msg)
            .context("resolve space during export")?;
        sp_roots.push((sp_id.clone(), p.memory_dir.clone()));
        sp_resolved.push((sp_id.clone(), p));
    }
    let norm_global_cred = normalize_slot_comparable_path(&home.join("credentials.toml"));
    let mut space_credentials = BTreeMap::new();
    for (_, p) in &sp_resolved {
        if let Some(sp_cred_path) = p.credentials_file.as_ref().filter(|cp| cp.is_file()) {
            if normalize_slot_comparable_path(sp_cred_path) == norm_global_cred {
                continue;
            }
            let raw = fs::read_to_string(sp_cred_path).context("read space credentials_file")?;
            let _: CredentialsFile =
                toml::from_str(&raw).context("validate space credentials_file")?;
            let slot = encode_slot_for_path(home, &sp_roots, sp_cred_path);
            space_credentials.insert(slot, raw);
        }
    }
    let mut keys = BTreeMap::new();
    let mut source_cache = std::collections::HashMap::new();
    let mut exported_dests = std::collections::HashMap::new();
    for kp in [resolve_key_path(home, &cfg.sync.key_file), home.join("sync.key")] {
        if !kp.is_file() {
            continue;
        }
        let dest_norm = normalize_slot_comparable_path(&kp);
        let decoded = read_cached_sync_key(&mut source_cache, &kp)?;
        if !record_unique_dest_key(&mut exported_dests, dest_norm, decoded)? {
            continue;
        }
        let slot = encode_slot_for_path(home, &sp_roots, &kp);
        keys.entry(slot).or_insert(encode_key_base64(&decoded));
    }
    let cfg_changed = export_space_key_slots(
        home,
        cfg,
        &sp_roots,
        &mut source_cache,
        &mut exported_dests,
        &mut keys,
    )?;
    Ok((cfg_changed, space_credentials, keys))
}

/// Export `config.toml`, `credentials.toml`, dedicated space credential files, and all referenced
/// `sync.key` files from `home` into a single URL-safe Base64 token (`cfg1_...` or `cfge1_...`).
pub fn export_config_bundle(
    home: &Path,
    passphrase: Option<&str>,
) -> Result<ExportBundleSummary> {
    let cfg_path = home.join("config.toml");
    let mut config_toml = if cfg_path.is_file() {
        fs::read_to_string(&cfg_path).context("read config.toml")?
    } else {
        toml::to_string_pretty(&Config::default()).context("serialize default config.toml")?
    };
    let mut cfg: Config =
        toml::from_str(&config_toml).context("validate config.toml before export")?;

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
        collect_export_space_credentials_and_keys(home, &mut cfg)?;
    if cfg_changed {
        config_toml = toml::to_string_pretty(&cfg).context("serialize portable config.toml")?;
    }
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

fn encode_bundle_wire(
    payload: &ConfigBundlePayload,
    passphrase: Option<&str>,
) -> Result<(String, bool)> {
    let json_bytes = serde_json::to_vec(payload)?;
    let compressed = kernel_core::limits::zstd_encode_bounded(
        json_bytes.as_slice(),
        kernel_core::limits::MAX_DECOMPRESSED_CONFIG_BUNDLE_BYTES,
        9,
        "config bundle",
    )?;
    let (prefix, wire_bytes, encrypted) = match passphrase {
        Some(pw) => {
            let key = derive_key_from_passphrase(pw)?;
            let ct = encrypt_segment(&key, BUNDLE_AAD, &compressed)?;
            (ENCRYPTED_BUNDLE_PREFIX, ct, true)
        }
        None => (PLAIN_BUNDLE_PREFIX, compressed, false),
    };
    Ok((format!("{}{}", prefix, URL_SAFE_NO_PAD.encode(&wire_bytes)), encrypted))
}

fn decode_and_verify_bundle_payload(
    raw_token: &str,
    passphrase: Option<&str>,
) -> Result<(bool, ConfigBundlePayload)> {
    let token = raw_token.trim();
    let (encrypted, b64_body) = if let Some(rest) = token.strip_prefix(ENCRYPTED_BUNDLE_PREFIX) {
        (true, rest)
    } else if let Some(rest) = token.strip_prefix(PLAIN_BUNDLE_PREFIX) {
        (false, rest)
    } else {
        return Err(anyhow!(
            "invalid config bundle prefix (expected '{}' or '{}')",
            PLAIN_BUNDLE_PREFIX,
            ENCRYPTED_BUNDLE_PREFIX
        ));
    };

    let wire_bytes = URL_SAFE_NO_PAD
        .decode(b64_body)
        .context("decode URL-safe Base64 config bundle")?;
    let compressed = if encrypted {
        let pw = passphrase.ok_or_else(|| {
            anyhow!("config bundle is passphrase-encrypted ('{}...'); pass --passphrase <secret>", ENCRYPTED_BUNDLE_PREFIX)
        })?;
        let key = derive_key_from_passphrase(pw)?;
        decrypt_segment(&key, BUNDLE_AAD, &wire_bytes)
            .context("decrypt passphrase-protected config bundle")?
    } else {
        wire_bytes
    };

    let json_bytes = kernel_core::limits::zstd_decode_bounded(
        compressed.as_slice(),
        kernel_core::limits::MAX_DECOMPRESSED_CONFIG_BUNDLE_BYTES,
        "config bundle",
    )
    .context("decompress zstd config bundle")?;
    let payload: ConfigBundlePayload =
        serde_json::from_slice(&json_bytes).context("parse config bundle JSON")?;

    if payload.version != BUNDLE_VERSION {
        return Err(anyhow!(
            "unsupported config bundle version {} (expected {})",
            payload.version,
            BUNDLE_VERSION
        ));
    }
    let expected_sum = compute_checksum(
        &payload.config_toml,
        payload.credentials_toml.as_deref(),
        &payload.space_credentials,
        &payload.keys,
    );
    if payload.checksum_blake3 != expected_sum {
        return Err(anyhow!("config bundle BLAKE3 checksum mismatch"));
    }
    Ok((encrypted, payload))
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

fn commit_planned_import_files(planned: &[PlannedImportFile]) -> Result<()> {
    let snapshots = snapshot_prior_import_files(planned)?;
    for (idx, item) in planned.iter().enumerate() {
        let write_res = if item.is_key {
            let mut key = [0u8; 32];
            key.copy_from_slice(&item.bytes);
            write_key_file(&item.path, &key, true)
        } else {
            kernel_core::atomic_fs::atomic_write_bytes_with_mode(
                &item.path,
                &item.bytes,
                item.mode_600,
            )
            .map_err(Into::into)
        };
        if let Err(err) = write_res {
            let rb_failures = rollback_import_writes(&snapshots[..=idx]);
            return Err(err.context(format_import_rollback_context(
                &item.path,
                idx + 1,
                &rb_failures,
            )));
        }
    }
    Ok(())
}

fn push_unique_import_item(
    planned: &mut Vec<PlannedImportFile>,
    seen: &mut HashSet<PathBuf>,
    item: PlannedImportFile,
) -> Result<()> {
    let norm = normalize_slot_comparable_path(&item.path);
    if !seen.insert(norm) {
        return Err(anyhow!(
            "duplicate destination '{}' in config bundle import plan",
            item.path.display()
        ));
    }
    planned.push(item);
    Ok(())
}

fn build_import_plan(
    target_home: &Path,
    parsed_cfg: &Config,
    final_config_toml: String,
    payload: &ConfigBundlePayload,
) -> Result<(Vec<PlannedImportFile>, Vec<String>, Vec<String>)> {
    let allowed = collect_allowed_bundle_paths(target_home, parsed_cfg)?;
    let mut planned = Vec::new();
    let mut seen = HashSet::new();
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
    let mut written_space_credentials = Vec::new();
    for (slot, raw_creds) in &payload.space_credentials {
        let _: CredentialsFile =
            toml::from_str(raw_creds).context("parse bundled space credentials")?;
        let target_path =
            decode_slot_to_target_path(target_home, parsed_cfg, slot, &allowed.creds)?;
        written_space_credentials.push(target_path.to_string_lossy().to_string());
        push_unique_import_item(
            &mut planned,
            &mut seen,
            PlannedImportFile {
                path: target_path,
                bytes: raw_creds.as_bytes().to_vec(),
                mode_600: true,
                is_key: false,
            },
        )?;
    }
    let mut written_keys = Vec::new();
    for (slot, b64_key) in &payload.keys {
        let target_key_path =
            decode_slot_to_target_path(target_home, parsed_cfg, slot, &allowed.keys)?;
        let key_bytes = decode_key_base64(b64_key)?;
        written_keys.push(target_key_path.to_string_lossy().to_string());
        push_unique_import_item(
            &mut planned,
            &mut seen,
            PlannedImportFile {
                path: target_key_path,
                bytes: key_bytes.to_vec(),
                mode_600: true,
                is_key: true,
            },
        )?;
    }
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

fn acquire_config_import_lock(target_home: &Path) -> Result<fs::File> {
    let run_dir = target_home.join("run");
    fs::create_dir_all(&run_dir).context("create run dir for config import lock")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(target_home, fs::Permissions::from_mode(0o700));
    }
    kernel_core::atomic_fs::acquire_exclusive_file_lock(&run_dir.join("config-import.lock"))
        .context("acquire config import lock")
}

/// Import a `cfg1_...`/`cfge1_...` bundle token into `target_home` without touching `replica.json`.
pub fn import_config_bundle(
    target_home: &Path,
    raw_token: &str,
    passphrase: Option<&str>,
    force: bool,
    device_label: Option<&str>,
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

    let (planned, written_space_credentials, written_keys) =
        build_import_plan(target_home, &parsed_cfg, final_config_toml, &payload)?;
    let _import_lock = acquire_config_import_lock(target_home)?;
    if !force {
        ensure_no_import_conflicts(&planned)?;
    }

    commit_planned_import_files(&planned)?;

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
    use crate::crypto::generate_key_bytes;
    use kernel_core::config::{MountCredentials, SpaceConfig, SyncConfig};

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
                root_dir: ns_ext_dir.to_string_lossy().to_string(),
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
                    key_file: ext_key_path.to_string_lossy().to_string(),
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

        // Overwrite protection before --force when ext_key_path / ns_ext_dir/corp.key already exist on disk
        assert!(import_config_bundle(&dst_b, &plain.bundle, None, false, None).is_err());
        fs::remove_file(&ext_key_path).unwrap();
        fs::remove_file(ns_ext_dir.join("corp.key")).unwrap();

        let imp_b = import_config_bundle(
            &dst_b,
            &format!("  {}\n", plain.bundle),
            None,
            false,
            Some("node-b"),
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
        assert!(import_config_bundle(&dst_b, &plain.bundle, None, false, None)
            .unwrap_err()
            .to_string()
            .contains("--force"));
        // With --force succeeds
        assert!(import_config_bundle(&dst_b, &plain.bundle, None, true, None).is_ok());

        // 2) Passphrase-encrypted export (cfge1_...) & guards
        let enc = export_config_bundle(&src_home, Some("correct-horse-battery")).unwrap();
        assert!(enc.encrypted);
        assert!(enc.bundle.starts_with(ENCRYPTED_BUNDLE_PREFIX));
        assert!(import_config_bundle(&dst_b, &enc.bundle, None, true, None).is_err());
        assert!(import_config_bundle(&dst_b, &enc.bundle, Some("wrong-pw"), true, None).is_err());
        assert!(import_config_bundle(
            &dst_b,
            &enc.bundle,
            Some("correct-horse-battery"),
            true,
            None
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

        // Slot validation errors (legacy `ns:` prefix, replica.json, and unreferenced slots rejected)
        let allowed = collect_allowed_bundle_paths(&dst_b, &cfg).unwrap();
        assert!(
            decode_slot_to_target_path(&dst_b, &cfg, "space:corp:corp.key", &allowed.keys).is_ok()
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
                decode_slot_to_target_path(&dst_b, &cfg, bad_slot, &allowed.keys).is_err(),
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
                root_dir: sp_dir.to_string_lossy().to_string(),
                credentials_file: sp_cred_path.to_string_lossy().to_string(),
                sync: SyncConfig {
                    key_file: ext_key_path.to_string_lossy().to_string(),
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
        let imp =
            import_config_bundle(&dst_ok, &exp.bundle, Some("bundle-pw"), false, None).unwrap();
        assert_eq!(imp.written_space_credentials.len(), 1);
        assert!(sp_cred_path.is_file());
        assert!(fs::read_to_string(&sp_cred_path).unwrap().contains("team_r2"));

        // Inject a directory collision at ext_key_path -> preflight fails before touching config.toml
        fs::remove_file(&ext_key_path).unwrap();
        fs::create_dir_all(&ext_key_path).unwrap();
        let dst_dir_fail = tmp.path().join("dst-dir-fail");
        assert!(
            import_config_bundle(&dst_dir_fail, &exp.bundle, Some("bundle-pw"), true, None)
                .is_err()
        );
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

        let err = import_config_bundle(&dst_rb, &exp.bundle, Some("bundle-pw"), true, None)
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
        let err_existing = import_config_bundle(&dst_rb, &exp.bundle, Some("bundle-pw"), true, None)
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
        cfg2.sync.key_file = in_home_key.to_string_lossy().to_string();
        cfg2.spaces.insert(
            "alpha".into(),
            SpaceConfig {
                credentials_file: in_home_cred.to_string_lossy().to_string(),
                sync: SyncConfig {
                    key_file: in_sp_key.to_string_lossy().to_string(),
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
        let mut seen_set = HashSet::new();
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
                    key_file: global_key_path.to_string_lossy().to_string(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cfg3.spaces.insert(
            "extra".into(),
            SpaceConfig {
                sync: SyncConfig {
                    key_file: home_shared_key.to_string_lossy().to_string(),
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
        let sp_shared_key =
            resolve_key_path(&sp_shared_paths.memory_dir, &cfg3_dst.spaces["shared"].sync.key_file);
        assert_eq!(
            decode_key_base64(&fs::read_to_string(&sp_shared_key).unwrap()).unwrap(),
            k_global
        );
        let sp_extra_paths = resolve_space_paths(&dst_home3, &cfg3_dst, "extra").unwrap();
        let sp_extra_key =
            resolve_key_path(&sp_extra_paths.memory_dir, &cfg3_dst.spaces["extra"].sync.key_file);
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
                root_dir: ext_vault.to_string_lossy().to_string(),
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
                root_dir: src_home4.join("rel-inside-home").to_string_lossy().to_string(),
                sync: SyncConfig {
                    key_file: ext_vault.join("sync.key").to_string_lossy().to_string(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cfg4.spaces.insert(
            "dots".into(),
            SpaceConfig {
                sync: SyncConfig {
                    key_file: src_home4.join("team..backup.key").to_string_lossy().to_string(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cfg4.save(&src_home4).unwrap();
        let exp4 = export_config_bundle(&src_home4, None).unwrap();
        let dst_home4 = tmp.path().join("machine-f-home");
        let imp4 = import_config_bundle(&dst_home4, &exp4.bundle, None, true, None).unwrap();
        assert!(imp4.wrote_config);
        let cfg4_dst = Config::load_strict(&dst_home4).unwrap();
        assert_eq!(cfg4_dst.spaces["ext-b"].root_dir, "rel-inside-home");
        assert_eq!(
            cfg4_dst.spaces["dots"].sync.key_file,
            "shared-keys/team..backup.key"
        );
        let dots_paths = resolve_space_paths(&dst_home4, &cfg4_dst, "dots").unwrap();
        let dots_key =
            resolve_key_path(&dots_paths.memory_dir, &cfg4_dst.spaces["dots"].sync.key_file);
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
                root_dir: dst_collide.join("shared-slot").to_string_lossy().to_string(),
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
                    key_file: src_kconf.join("team.key").to_string_lossy().to_string(),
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
    }
}
