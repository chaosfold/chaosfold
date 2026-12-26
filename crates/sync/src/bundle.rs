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
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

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
    #[serde(default)]
    pub keys: BTreeMap<String, String>,
    pub checksum_blake3: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportBundleSummary {
    pub bundle: String,
    pub encrypted: bool,
    pub has_credentials: bool,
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
    pub written_keys: Vec<String>,
}

fn compute_checksum(
    config_toml: &str,
    credentials_toml: Option<&str>,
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
    !rel.is_empty() && !rel.contains("..") && !rel.starts_with('/') && !rel.starts_with('\\')
}

fn decode_slot_to_target_path(target_home: &Path, cfg: &Config, slot: &str) -> Result<PathBuf> {
    if let Some(rel) = slot.strip_prefix("home:") {
        if !is_safe_relative_slot_path(rel) {
            return Err(anyhow!("invalid home key slot '{}' in bundle", slot));
        }
        return Ok(target_home.join(rel));
    }
    if let Some(rest) = slot.strip_prefix("space:") {
        let (sp_id, rel) = rest
            .split_once(':')
            .ok_or_else(|| anyhow!("invalid space key slot '{}' in bundle", slot))?;
        if !is_safe_relative_slot_path(rel) {
            return Err(anyhow!("invalid space key path '{}' in bundle", slot));
        }
        let paths = resolve_space_paths(target_home, cfg, sp_id)
            .map_err(|e| anyhow!("resolve space '{}' in bundle: {}", sp_id, e))?;
        return Ok(paths.memory_dir.join(rel));
    }
    if let Some(ext) = slot.strip_prefix("ext:") {
        if ext.trim().is_empty() {
            return Err(anyhow!("empty external key slot in bundle"));
        }
        return Ok(PathBuf::from(ext));
    }
    Err(anyhow!("unknown key slot '{}' in bundle", slot))
}

fn write_atomic_text(path: &Path, content: &str, mode_600: bool) -> Result<()> {
    kernel_core::atomic_fs::atomic_write_bytes_with_mode(path, content.as_bytes(), mode_600)
        .map_err(Into::into)
}

/// Export `config.toml`, `credentials.toml`, and all referenced `sync.key` files from `home`
/// into a single URL-safe Base64 token (`cfg1_...` or passphrase-encrypted `cfge1_...`).
pub fn export_config_bundle(
    home: &Path,
    passphrase: Option<&str>,
) -> Result<ExportBundleSummary> {
    let cfg_path = home.join("config.toml");
    let config_toml = if cfg_path.is_file() {
        fs::read_to_string(&cfg_path).context("read config.toml")?
    } else {
        toml::to_string_pretty(&Config::default()).context("serialize default config.toml")?
    };
    let cfg: Config = toml::from_str(&config_toml).context("validate config.toml before export")?;

    let cred_path = home.join("credentials.toml");
    let credentials_toml = if cred_path.is_file() {
        let raw = fs::read_to_string(&cred_path).context("read credentials.toml")?;
        let _: CredentialsFile =
            toml::from_str(&raw).context("validate credentials.toml before export")?;
        Some(raw)
    } else {
        None
    };

    let mut sp_roots = Vec::new();
    for sp_id in cfg.spaces.keys() {
        let p = resolve_space_paths(home, &cfg, sp_id)
            .map_err(|e| anyhow!("resolve space '{}': {}", sp_id, e))?;
        sp_roots.push((sp_id.clone(), p.memory_dir));
    }

    let mut candidate_key_paths = vec![
        resolve_key_path(home, &cfg.sync.key_file),
        home.join("sync.key"),
    ];
    for (sp_id, sp_mem_dir) in &sp_roots {
        let sp_cfg = &cfg.spaces[sp_id];
        candidate_key_paths.push(resolve_key_path(sp_mem_dir, &sp_cfg.sync.key_file));
        candidate_key_paths.push(sp_mem_dir.join("sync.key"));
    }

    let mut keys = BTreeMap::new();
    for kp in candidate_key_paths {
        if !kp.is_file() {
            continue;
        }
        let raw_key = fs::read_to_string(&kp).context("read sync key file")?;
        let decoded = decode_key_base64(&raw_key)?;
        let slot = encode_slot_for_path(home, &sp_roots, &kp);
        keys.insert(slot, encode_key_base64(&decoded));
    }

    let checksum_blake3 = compute_checksum(&config_toml, credentials_toml.as_deref(), &keys);
    let payload = ConfigBundlePayload {
        version: BUNDLE_VERSION,
        config_toml,
        credentials_toml: credentials_toml.clone(),
        keys: keys.clone(),
        checksum_blake3,
    };

    let (bundle, encrypted) = encode_bundle_wire(&payload, passphrase)?;
    let char_len = bundle.len();
    Ok(ExportBundleSummary {
        bundle,
        encrypted,
        has_credentials: credentials_toml.is_some(),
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
        &payload.keys,
    );
    if payload.checksum_blake3 != expected_sum {
        return Err(anyhow!("config bundle BLAKE3 checksum mismatch"));
    }
    Ok((encrypted, payload))
}

fn ensure_no_import_conflicts(
    cfg_path: &Path,
    cred_path: &Path,
    has_credentials: bool,
    decoded_keys: &[(PathBuf, [u8; 32])],
) -> Result<()> {
    let mut conflicts = Vec::new();
    if cfg_path.exists() {
        conflicts.push(cfg_path.display().to_string());
    }
    if has_credentials && cred_path.exists() {
        conflicts.push(cred_path.display().to_string());
    }
    for (kp, _) in decoded_keys {
        if kp.exists() {
            conflicts.push(kp.display().to_string());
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
    let final_config_toml = if let Some(lbl) = device_label.map(str::trim).filter(|s| !s.is_empty())
    {
        parsed_cfg.device_label = lbl.to_string();
        toml::to_string_pretty(&parsed_cfg).context("re-serialize config.toml")?
    } else {
        payload.config_toml
    };

    if let Some(ref raw_creds) = payload.credentials_toml {
        let _: CredentialsFile =
            toml::from_str(raw_creds).context("parse bundled credentials.toml")?;
    }

    let mut decoded_keys = Vec::new();
    for (slot, b64_key) in &payload.keys {
        let target_key_path = decode_slot_to_target_path(target_home, &parsed_cfg, slot)?;
        let key_bytes = decode_key_base64(b64_key)?;
        decoded_keys.push((target_key_path, key_bytes));
    }

    let cfg_path = target_home.join("config.toml");
    let cred_path = target_home.join("credentials.toml");
    if !force {
        ensure_no_import_conflicts(
            &cfg_path,
            &cred_path,
            payload.credentials_toml.is_some(),
            &decoded_keys,
        )?;
    }

    fs::create_dir_all(target_home)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(target_home, fs::Permissions::from_mode(0o700));
    }

    write_atomic_text(&cfg_path, &final_config_toml, false)?;
    let mut wrote_credentials = false;
    if let Some(ref raw_creds) = payload.credentials_toml {
        write_atomic_text(&cred_path, raw_creds, true)?;
        wrote_credentials = true;
    }

    let mut written_keys = Vec::new();
    for (kp, key_bytes) in decoded_keys {
        write_key_file(&kp, &key_bytes, true)?;
        written_keys.push(kp.to_string_lossy().to_string());
    }

    Ok(ImportBundleSummary {
        ok: true,
        home: target_home.to_string_lossy().to_string(),
        encrypted,
        wrote_config: true,
        wrote_credentials,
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
            keys: BTreeMap::new(),
            checksum_blake3: "deadbeef".into(),
        };
        assert!(import_config_bundle(&dst_b, &encode_raw_payload(&bad_sum), None, true, None)
            .unwrap_err()
            .to_string()
            .contains("checksum"));

        // Slot validation errors (legacy `ns:` prefix is rejected in v2)
        assert!(decode_slot_to_target_path(&dst_b, &cfg, "space:corp:corp.key").is_ok());
        for bad_slot in [
            "home:../escape",
            "home:/etc/passwd",
            "home:\\escape",
            "space:missing_colon",
            "space:corp:../escape",
            "space:corp:/etc/passwd",
            "space:corp:\\escape",
            "space:unknown_sp:sync.key",
            "ns:corp:corp.key",
            "ns:unknown_ns:sync.key",
            "ext:   ",
            "bogus:sync.key",
        ] {
            assert!(decode_slot_to_target_path(&dst_b, &cfg, bad_slot).is_err());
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
}
