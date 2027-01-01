use anyhow::{anyhow, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use kernel_core::config::{ConfigPath, SyncConfig, SyncEncryptionMode};
use rand::rngs::OsRng;
use rand::RngCore;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

pub const SYNC_KEY_ENV: &str = kernel_core::branding::ENV_SYNC_KEY;
pub const ARGON2_DEFAULT_M_COST_KIB: u32 = 65_536;
pub const ARGON2_DEFAULT_T_COST: u32 = 3;
pub const ARGON2_DEFAULT_P_COST: u32 = 1;
pub const ARGON2_MIN_M_COST_KIB: u32 = 16_384;
pub const ARGON2_MAX_M_COST_KIB: u32 = 262_144;
pub const ARGON2_MIN_T_COST: u32 = 1;
pub const ARGON2_MAX_T_COST: u32 = 10;
pub const ARGON2_MIN_P_COST: u32 = 1;
pub const ARGON2_MAX_P_COST: u32 = 4;
pub const ARGON2_SALT_LEN: usize = 16;
pub const ARGON2_KDF_ID_V13: u8 = 1;
pub const ARGON2_MAX_PASSPHRASE_BYTES: usize = 65_536;
const ENC_MAGIC: &[u8; 8] = kernel_core::protocol::ENC_MAGIC;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
pub const AEAD_WIRE_OVERHEAD_LEN: usize = ENC_MAGIC.len() + NONCE_LEN + TAG_LEN;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncCipher {
    XChaCha20Poly1305([u8; 32]),
}

impl SyncCipher {
    pub fn from_config(home: &Path, cfg: &SyncConfig) -> Result<Self> {
        match cfg.encryption {
            SyncEncryptionMode::None => Err(anyhow!(
                "plaintext Control Plane remote sync (encryption = \"none\") is not permitted; use encryption = \"xchacha20poly1305\" and create a random 256-bit key via `chaosfold sync keygen`"
            )),
            SyncEncryptionMode::XChaCha20Poly1305 => {
                let key = load_key(home, cfg)?;
                Ok(Self::XChaCha20Poly1305(key))
            }
        }
    }

    pub fn mode(&self) -> SyncEncryptionMode {
        SyncEncryptionMode::XChaCha20Poly1305
    }

    pub fn name(&self) -> &'static str {
        self.mode().as_str()
    }

    pub fn key_fingerprint(&self) -> Option<String> {
        let Self::XChaCha20Poly1305(key) = self;
        Some(key_fingerprint(key))
    }

    pub fn remote_filename(&self, local_seg_name: &str) -> String {
        format!("{}.enc", local_seg_name)
    }

    pub fn local_filename<'a>(&self, remote_name: &'a str) -> Option<&'a str> {
        remote_name
            .strip_suffix(".enc")
            .filter(|s| s.ends_with(".seg.zst"))
    }

    pub fn plain_snapshot_manifest_name(&self, epoch: u64, snapshot_id: &str) -> Result<String> {
        if epoch == 0 || snapshot_id.is_empty() {
            return Err(anyhow!(
                "invalid remote snapshot manifest naming inputs (epoch={}, snapshot_id={:?})",
                epoch,
                snapshot_id
            ));
        }
        Ok(format!("e{}-{}.json", epoch, snapshot_id))
    }

    pub fn remote_snapshot_manifest_name(&self, epoch: u64, snapshot_id: &str) -> Result<String> {
        let plain = self.plain_snapshot_manifest_name(epoch, snapshot_id)?;
        Ok(format!("{}.enc", plain))
    }

    pub fn plain_chunk_name(
        &self,
        epoch: u64,
        origin_snapshot_id: &str,
        blake3_hash: &str,
    ) -> Result<String> {
        if epoch == 0 || origin_snapshot_id.is_empty() || blake3_hash.is_empty() {
            return Err(anyhow!(
                "invalid remote chunk naming inputs (epoch={}, origin={:?}, hash={:?})",
                epoch,
                origin_snapshot_id,
                blake3_hash
            ));
        }
        Ok(format!("e{}-{}-{}.chunk.zst", epoch, origin_snapshot_id, blake3_hash))
    }

    pub fn remote_chunk_name(
        &self,
        epoch: u64,
        origin_snapshot_id: &str,
        blake3_hash: &str,
    ) -> Result<String> {
        let plain = self.plain_chunk_name(epoch, origin_snapshot_id, blake3_hash)?;
        Ok(format!("{}.enc", plain))
    }

    pub fn encode_segment(&self, aad: &str, plain_zst: &[u8]) -> Result<Vec<u8>> {
        let Self::XChaCha20Poly1305(key) = self;
        encrypt_segment(key, aad, plain_zst)
    }

    pub fn decode_segment(&self, aad: &str, wire_bytes: &[u8]) -> Result<Vec<u8>> {
        let Self::XChaCha20Poly1305(key) = self;
        decrypt_segment(key, aad, wire_bytes)
    }
}

pub fn parse_remote_snapshot_manifest_epoch(remote_name: &str) -> Option<u64> {
    let plain = remote_name.strip_suffix(".enc").unwrap_or(remote_name);
    let stem = plain.strip_suffix(".json")?;
    parse_epoch_prefixed_stem(stem)
}

pub fn parse_remote_chunk_epoch(remote_name: &str) -> Option<u64> {
    let plain = remote_name.strip_suffix(".enc").unwrap_or(remote_name);
    let stem = plain.strip_suffix(".chunk.zst")?;
    parse_epoch_prefixed_stem(stem)
}

fn parse_epoch_prefixed_stem(stem: &str) -> Option<u64> {
    let (digits, rest) = stem.strip_prefix('e')?.split_once('-')?;
    let epoch = digits.parse::<u64>().ok()?;
    (epoch >= 1 && !rest.is_empty()).then_some(epoch)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Argon2Params {
    pub m_cost_kib: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl Argon2Params {
    pub const DEFAULT: Self = Self {
        m_cost_kib: ARGON2_DEFAULT_M_COST_KIB,
        t_cost: ARGON2_DEFAULT_T_COST,
        p_cost: ARGON2_DEFAULT_P_COST,
    };

    pub fn validate(&self) -> Result<()> {
        if !(ARGON2_MIN_M_COST_KIB..=ARGON2_MAX_M_COST_KIB).contains(&self.m_cost_kib) {
            return Err(anyhow!(
                "unsupported Argon2id memory cost {} KiB (allowed {}..={})",
                self.m_cost_kib,
                ARGON2_MIN_M_COST_KIB,
                ARGON2_MAX_M_COST_KIB
            ));
        }
        if !(ARGON2_MIN_T_COST..=ARGON2_MAX_T_COST).contains(&self.t_cost) {
            return Err(anyhow!(
                "unsupported Argon2id time cost {} (allowed {}..={})",
                self.t_cost,
                ARGON2_MIN_T_COST,
                ARGON2_MAX_T_COST
            ));
        }
        if !(ARGON2_MIN_P_COST..=ARGON2_MAX_P_COST).contains(&self.p_cost) {
            return Err(anyhow!(
                "unsupported Argon2id parallelism {} (allowed {}..={})",
                self.p_cost,
                ARGON2_MIN_P_COST,
                ARGON2_MAX_P_COST
            ));
        }
        Ok(())
    }
}

pub fn generate_key_bytes() -> [u8; 32] {
    let mut key = [0u8; 32];
    OsRng.fill_bytes(&mut key);
    key
}

pub fn generate_kdf_salt() -> [u8; ARGON2_SALT_LEN] {
    let mut salt = [0u8; ARGON2_SALT_LEN];
    OsRng.fill_bytes(&mut salt);
    salt
}

/// Derive a 32-byte key from exact non-blank UTF-8 passphrase bytes and a per-bundle random
/// 16-byte salt using memory-hard Argon2id v0x13 with strictly bounded cost parameters.
pub fn derive_argon2id_key(
    passphrase: &str,
    params: &Argon2Params,
    salt: &[u8; ARGON2_SALT_LEN],
) -> Result<Zeroizing<[u8; 32]>> {
    if passphrase.trim().is_empty() {
        return Err(anyhow!("passphrase cannot be empty"));
    }
    if passphrase.len() > ARGON2_MAX_PASSPHRASE_BYTES {
        return Err(anyhow!(
            "passphrase exceeds maximum length of {} bytes",
            ARGON2_MAX_PASSPHRASE_BYTES
        ));
    }
    params.validate()?;
    let a2_params = argon2::Params::new(params.m_cost_kib, params.t_cost, params.p_cost, Some(32))
        .expect("validated Argon2id parameters");
    let argon2 = argon2::Argon2::new(
        argon2::Algorithm::Argon2id,
        argon2::Version::V0x13,
        a2_params,
    );
    let mut out = Zeroizing::new([0u8; 32]);
    argon2
        .hash_password_into(passphrase.as_bytes(), salt, out.as_mut())
        .expect("Argon2id derivation with validated parameters and fixed salt/output lengths");
    Ok(out)
}

pub fn encode_key_base64(key: &[u8; 32]) -> String {
    STANDARD.encode(key)
}

pub fn decode_key_base64(raw: &str) -> Result<[u8; 32]> {
    let decoded = STANDARD
        .decode(raw.trim())
        .context("decode base64 sync key")?;
    let key: [u8; 32] = decoded
        .try_into()
        .map_err(|v: Vec<u8>| anyhow!("sync key must be 32 bytes, got {}", v.len()))?;
    Ok(key)
}

/// Domain-separated non-sensitive sync key identifier (`kid2_<16hex>`).
pub fn key_fingerprint(key: &[u8; 32]) -> String {
    let derived = blake3::derive_key(kernel_core::protocol::KEY_ID_CONTEXT, key);
    let mut out = String::with_capacity(5 + 16);
    out.push_str("kid2_");
    for b in &derived[..8] {
        let _ = write!(&mut out, "{:02x}", b);
    }
    out
}

pub fn resolve_key_path(home: &Path, key_file: &ConfigPath) -> Result<PathBuf> {
    Ok(key_file.try_resolve_against(home)?)
}

pub fn write_key_file(path: &Path, key: &[u8; 32], overwrite: bool) -> Result<()> {
    let payload = format!("{}\n", encode_key_base64(key));
    if overwrite {
        kernel_core::atomic_fs::atomic_write_bytes_secure(path, payload.as_bytes())?;
        return Ok(());
    }
    kernel_core::atomic_fs::atomic_write_bytes_create_new_secure(path, payload.as_bytes())
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::AlreadyExists {
                anyhow!(
                    "sync key file already exists at {} (pass --force to overwrite)",
                    path.display()
                )
            } else {
                err.into()
            }
        })
}

/// Return the fingerprint of `CHAOSFOLD_SYNC_KEY` when set and non-empty in the current process
/// environment (`Ok(None)` when unset/blank, `Err` when set to malformed Base64/length).
pub fn env_key_fingerprint() -> Result<Option<String>> {
    match std::env::var(SYNC_KEY_ENV) {
        Ok(env_val) if !env_val.trim().is_empty() => {
            Ok(Some(key_fingerprint(&decode_key_base64(&env_val)?)))
        }
        _ => Ok(None),
    }
}

/// Return the status-display fingerprint of `CHAOSFOLD_SYNC_KEY` (`None` when unset/blank,
/// `Some("<invalid>")` when set to malformed Base64/length). Single semantic owner shared by
/// daemon `SyncRuntime::snapshot` and offline `SyncStatus`.
pub fn env_key_fingerprint_status() -> Option<String> {
    match env_key_fingerprint() {
        Ok(fp) => fp,
        Err(_) => Some("<invalid>".to_string()),
    }
}

/// Return the effective sync key fingerprint resolved for `(home, cfg)` in the current process
/// (`Some(fp)` when valid, `Some("<invalid>")` on malformed env/file/path, `None` when no env
/// override is set and the configured key file does not exist on disk).
pub fn resolved_key_fingerprint_status(home: &Path, cfg: &SyncConfig) -> Option<String> {
    match env_key_fingerprint() {
        Ok(Some(fp)) => return Some(fp),
        Err(_) => return Some("<invalid>".to_string()),
        Ok(None) => {}
    }
    let Ok(path) = resolve_key_path(home, &cfg.key_file) else {
        return Some("<invalid>".to_string());
    };
    match fs::read_to_string(&path) {
        Ok(raw) => match decode_key_base64(&raw) {
            Ok(key) => Some(key_fingerprint(&key)),
            Err(_) => Some("<invalid>".to_string()),
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => Some("<invalid>".to_string()),
    }
}

/// Load the 32-byte sync key strictly from `cfg.key_file` on disk (ignoring `CHAOSFOLD_SYNC_KEY`).
pub fn load_key_from_file(home: &Path, cfg: &SyncConfig) -> Result<[u8; 32]> {
    let path = resolve_key_path(home, &cfg.key_file)?;
    let raw = fs::read_to_string(&path).with_context(|| {
        format!(
            "read sync key file {} (run `chaosfold sync keygen` or set {})",
            path.display(),
            SYNC_KEY_ENV
        )
    })?;
    decode_key_base64(&raw)
}

pub fn load_key(home: &Path, cfg: &SyncConfig) -> Result<[u8; 32]> {
    if let Ok(env_val) = std::env::var(SYNC_KEY_ENV) {
        if !env_val.trim().is_empty() {
            return decode_key_base64(&env_val);
        }
    }
    load_key_from_file(home, cfg)
}

pub fn encrypt_aead_bytes(key: &[u8; 32], aad: &[u8], plain: &[u8]) -> Result<Vec<u8>> {
    let cipher = XChaCha20Poly1305::new(key.into());
    let mut nonce_bytes = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = XNonce::from_slice(&nonce_bytes);
    let ct = cipher
        .encrypt(nonce, Payload { msg: plain, aad })
        .expect("XChaCha20-Poly1305 encryption");
    let mut out = Vec::with_capacity(ENC_MAGIC.len() + NONCE_LEN + ct.len());
    out.extend_from_slice(ENC_MAGIC);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ct);
    Ok(out)
}

pub fn validate_aead_wire_framing(wire: &[u8]) -> Result<()> {
    if wire.len() < AEAD_WIRE_OVERHEAD_LEN {
        return Err(anyhow!(
            "encrypted payload is truncated ({} bytes)",
            wire.len()
        ));
    }
    if &wire[..ENC_MAGIC.len()] != ENC_MAGIC {
        return Err(anyhow!("encrypted payload has invalid header magic"));
    }
    Ok(())
}

pub fn decrypt_aead_bytes(key: &[u8; 32], aad: &[u8], wire: &[u8]) -> Result<Vec<u8>> {
    validate_aead_wire_framing(wire)?;
    let nonce = XNonce::from_slice(&wire[ENC_MAGIC.len()..ENC_MAGIC.len() + NONCE_LEN]);
    let ct = &wire[ENC_MAGIC.len() + NONCE_LEN..];
    let cipher = XChaCha20Poly1305::new(key.into());
    cipher
        .decrypt(nonce, Payload { msg: ct, aad })
        .map_err(|_| anyhow!("AEAD decryption failed (wrong key/passphrase or tampered ciphertext)"))
}

pub fn encrypt_segment(key: &[u8; 32], aad: &str, plain: &[u8]) -> Result<Vec<u8>> {
    encrypt_aead_bytes(key, aad.as_bytes(), plain)
}

pub fn decrypt_segment(key: &[u8; 32], aad: &str, wire: &[u8]) -> Result<Vec<u8>> {
    decrypt_aead_bytes(key, aad.as_bytes(), wire)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn cipher_mandatory_xchacha_roundtrip_and_tamper_guards() {
        let _g = ENV_LOCK.lock().unwrap();
        let prev = std::env::var(SYNC_KEY_ENV).ok();
        std::env::remove_var(SYNC_KEY_ENV);

        let dir = tempfile::tempdir().unwrap();
        let mut cfg = SyncConfig::default();
        assert_eq!(cfg.encryption, SyncEncryptionMode::XChaCha20Poly1305);

        // Plaintext mode MUST fail closed even if hand-edited in config.toml
        cfg.encryption = SyncEncryptionMode::None;
        let none_err = SyncCipher::from_config(dir.path(), &cfg).unwrap_err();
        assert!(none_err
            .to_string()
            .contains("plaintext Control Plane remote sync"));

        // Missing key file fails cleanly in default mandatory E2EE mode
        cfg.encryption = SyncEncryptionMode::XChaCha20Poly1305;
        assert!(SyncCipher::from_config(dir.path(), &cfg).is_err());

        // Key generation, save, overwrite protection, absolute & relative path
        let key = generate_key_bytes();
        let rel_path = resolve_key_path(dir.path(), &cfg.key_file).unwrap();
        assert_eq!(rel_path, dir.path().join("sync.key"));
        assert_eq!(
            resolve_key_path(dir.path(), &ConfigPath::from("/tmp/abs.key")).unwrap(),
            PathBuf::from("/tmp/abs.key")
        );
        let home_env = std::env::var("HOME").unwrap();
        assert_eq!(
            resolve_key_path(dir.path(), &ConfigPath::from("~/.chaosfold/sync.key")).unwrap(),
            PathBuf::from(&home_env).join(".chaosfold/sync.key")
        );
        std::env::remove_var("HOME");
        assert!(resolve_key_path(dir.path(), &ConfigPath::from("~/.chaosfold/sync.key")).is_err());
        std::env::set_var("HOME", &home_env);

        write_key_file(&rel_path, &key, false).unwrap();
        assert!(write_key_file(&rel_path, &key, false).is_err());
        write_key_file(&rel_path, &key, true).unwrap();

        let enc = SyncCipher::from_config(dir.path(), &cfg).unwrap();
        assert_eq!(enc.mode(), SyncEncryptionMode::XChaCha20Poly1305);
        assert_eq!(enc.name(), "xchacha20poly1305");
        assert_eq!(enc.key_fingerprint(), Some(key_fingerprint(&key)));
        assert_eq!(
            enc.remote_filename("000001-0123456789abcdef.seg.zst"),
            "000001-0123456789abcdef.seg.zst.enc"
        );
        assert_eq!(
            enc.local_filename("000001-0123456789abcdef.seg.zst.enc"),
            Some("000001-0123456789abcdef.seg.zst")
        );
        assert_eq!(enc.local_filename("000001-0123456789abcdef.seg.zst"), None);
        let h64 = "a".repeat(64);
        assert!(enc.plain_snapshot_manifest_name(0, "snap-1").is_err());
        assert!(enc.remote_snapshot_manifest_name(1, "").is_err());
        assert_eq!(
            enc.remote_snapshot_manifest_name(4, "snap-1").unwrap(),
            "e4-snap-1.json.enc"
        );
        assert!(enc.plain_chunk_name(0, "snap-1", &h64).is_err());
        assert!(enc.remote_chunk_name(1, "", &h64).is_err());
        assert!(enc.remote_chunk_name(1, "snap-1", "").is_err());
        assert_eq!(
            enc.remote_chunk_name(4, "snap-1", &h64).unwrap(),
            format!("e4-snap-1-{}.chunk.zst.enc", h64)
        );
        assert_eq!(parse_remote_snapshot_manifest_epoch("e3-snap-1.json"), Some(3));
        assert_eq!(parse_remote_snapshot_manifest_epoch("e3-snap-1.json.enc"), Some(3));
        assert_eq!(parse_remote_snapshot_manifest_epoch("snap-1.json"), None);
        assert_eq!(parse_remote_snapshot_manifest_epoch("e0-snap-1.json"), None);
        assert_eq!(parse_remote_snapshot_manifest_epoch("e3-.json"), None);
        assert_eq!(parse_remote_snapshot_manifest_epoch("ex-snap.json"), None);
        assert_eq!(parse_remote_snapshot_manifest_epoch(".json"), None);
        assert_eq!(parse_remote_snapshot_manifest_epoch("bad.txt"), None);
        assert_eq!(
            parse_remote_chunk_epoch(&format!("e7-snap-1-{}.chunk.zst.enc", h64)),
            Some(7)
        );
        assert_eq!(parse_remote_chunk_epoch(&format!("{}.chunk.zst", h64)), None);
        assert_eq!(parse_remote_chunk_epoch(".chunk.zst"), None);
        assert_eq!(parse_remote_chunk_epoch("bad.txt"), None);

        let raw = b"plain zst bytes";

        let ct = enc.encode_segment("ops/rep_1/000001-0123456789abcdef.seg.zst", raw).unwrap();
        assert_ne!(ct, raw);
        let pt = enc.decode_segment("ops/rep_1/000001-0123456789abcdef.seg.zst", &ct).unwrap();
        assert_eq!(pt, raw);

        // Wrong AAD, tampered ciphertext, bad magic, truncated input, wrong key all fail
        assert!(enc.decode_segment("ops/rep_2/000001-0123456789abcdef.seg.zst", &ct).is_err());
        let mut tampered = ct.clone();
        *tampered.last_mut().unwrap() ^= 0xff;
        assert!(enc.decode_segment("ops/rep_1/000001-0123456789abcdef.seg.zst", &tampered).is_err());
        let mut bad_magic = ct.clone();
        bad_magic[0] = b'X';
        assert!(enc.decode_segment("ops/rep_1/000001-0123456789abcdef.seg.zst", &bad_magic).is_err());
        assert!(enc.decode_segment("ops/rep_1/s", b"short").is_err());

        let other_key = generate_key_bytes();
        assert!(decrypt_segment(&other_key, "ops/rep_1/000001-0123456789abcdef.seg.zst", &ct).is_err());

        // Domain-separated key_fingerprint never equals raw unsalted blake3(key)
        let fp = key_fingerprint(&key);
        assert!(fp.starts_with("kid2_"));
        assert_eq!(fp.len(), 21);
        assert_ne!(fp, blake3::hash(&key).to_hex()[..16].to_string());

        // Argon2id KDF bounds, exact UTF-8 bytes, per-salt uniqueness, and empty guard
        let default_params = Argon2Params::DEFAULT;
        assert_eq!(default_params, default_params.clone());
        assert!(format!("{default_params:?}").contains("65536"));
        let salt_a = generate_kdf_salt();
        let salt_b = generate_kdf_salt();
        assert_ne!(salt_a, salt_b);
        assert!(derive_argon2id_key("   ", &default_params, &salt_a).is_err());
        assert!(derive_argon2id_key(
            &"a".repeat(ARGON2_MAX_PASSPHRASE_BYTES + 1),
            &default_params,
            &salt_a
        )
        .is_err());
        let pk1 = derive_argon2id_key("my-secret-passphrase", &default_params, &salt_a).unwrap();
        let pk1_again =
            derive_argon2id_key("my-secret-passphrase", &default_params, &salt_a).unwrap();
        let pk_ws =
            derive_argon2id_key(" my-secret-passphrase ", &default_params, &salt_a).unwrap();
        let pk_salt_b =
            derive_argon2id_key("my-secret-passphrase", &default_params, &salt_b).unwrap();
        let pk_other =
            derive_argon2id_key("different-passphrase", &default_params, &salt_a).unwrap();
        assert_eq!(*pk1, *pk1_again);
        assert_ne!(*pk1, *pk_ws);
        assert_ne!(*pk1, *pk_salt_b);
        assert_ne!(*pk1, *pk_other);
        for bad_params in [
            Argon2Params { m_cost_kib: ARGON2_MIN_M_COST_KIB - 1, ..default_params },
            Argon2Params { m_cost_kib: ARGON2_MAX_M_COST_KIB + 1, ..default_params },
            Argon2Params { t_cost: 0, ..default_params },
            Argon2Params { t_cost: ARGON2_MAX_T_COST + 1, ..default_params },
            Argon2Params { p_cost: 0, ..default_params },
            Argon2Params { p_cost: ARGON2_MAX_P_COST + 1, ..default_params },
        ] {
            assert!(bad_params.validate().is_err());
            assert!(derive_argon2id_key("my-secret-passphrase", &bad_params, &salt_a).is_err());
        }

        // Bad key decode lengths / base64
        assert!(decode_key_base64("not!!base64").is_err());
        assert!(decode_key_base64(&STANDARD.encode([1u8; 16])).is_err());

        // Whitespace-only env var falls through to file; valid env var takes precedence
        std::env::set_var(SYNC_KEY_ENV, "   ");
        assert_eq!(env_key_fingerprint().unwrap(), None);
        assert_eq!(env_key_fingerprint_status(), None);
        assert_eq!(
            resolved_key_fingerprint_status(dir.path(), &cfg),
            Some(key_fingerprint(&key))
        );
        assert_eq!(load_key(dir.path(), &cfg).unwrap(), key);
        assert_eq!(load_key_from_file(dir.path(), &cfg).unwrap(), key);

        // resolved_key_fingerprint_status covers missing, corrupt, unreadable-dir, and unexpandable-tilde
        let mut missing_cfg = cfg.clone();
        missing_cfg.key_file = ConfigPath::from("missing.key");
        assert_eq!(resolved_key_fingerprint_status(dir.path(), &missing_cfg), None);
        fs::write(dir.path().join("bad.key"), "not!!base64").unwrap();
        let mut bad_cfg = cfg.clone();
        bad_cfg.key_file = ConfigPath::from("bad.key");
        assert_eq!(
            resolved_key_fingerprint_status(dir.path(), &bad_cfg),
            Some("<invalid>".to_string())
        );
        let dir_as_key = dir.path().join("key-dir");
        fs::create_dir_all(&dir_as_key).unwrap();
        let mut dir_cfg = cfg.clone();
        dir_cfg.key_file = ConfigPath::from("key-dir");
        assert_eq!(
            resolved_key_fingerprint_status(dir.path(), &dir_cfg),
            Some("<invalid>".to_string())
        );
        let mut tilde_cfg = cfg.clone();
        tilde_cfg.key_file = ConfigPath::from("~/no-home.key");
        std::env::remove_var("HOME");
        assert_eq!(
            resolved_key_fingerprint_status(dir.path(), &tilde_cfg),
            Some("<invalid>".to_string())
        );
        std::env::set_var("HOME", &home_env);

        // P2-19 + atomic no-replace: key file created with 0o600; overwrite=false rejects existing
        // target atomically and propagates non-AlreadyExists I/O errors cleanly.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&rel_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "sync.key must have 0600 permissions");
        }
        assert!(write_key_file(&rel_path, &other_key, false)
            .unwrap_err()
            .to_string()
            .contains("already exists"));
        let non_dir_parent = dir.path().join("not-a-dir");
        fs::write(&non_dir_parent, b"blocker").unwrap();
        let io_err =
            write_key_file(&non_dir_parent.join("nested").join("sync.key"), &other_key, false)
                .unwrap_err();
        assert!(!io_err.to_string().contains("already exists"));

        // Concurrent no-replace keygen race: exactly 1 writer wins and key is never clobbered
        let race_path = std::sync::Arc::new(dir.path().join("race.key"));
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let rp = std::sync::Arc::clone(&race_path);
            let b = std::sync::Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                let candidate = generate_key_bytes();
                b.wait();
                write_key_file(&rp, &candidate, false).ok().map(|()| candidate)
            }));
        }
        let winners: Vec<[u8; 32]> = handles
            .into_iter()
            .filter_map(|h| h.join().unwrap())
            .collect();
        assert_eq!(winners.len(), 1);
        assert_eq!(
            decode_key_base64(&fs::read_to_string(&*race_path).unwrap()).unwrap(),
            winners[0]
        );

        std::env::set_var(SYNC_KEY_ENV, "not!!base64");
        assert!(env_key_fingerprint().is_err());
        assert_eq!(env_key_fingerprint_status(), Some("<invalid>".to_string()));
        assert_eq!(
            resolved_key_fingerprint_status(dir.path(), &cfg),
            Some("<invalid>".to_string())
        );
        std::env::set_var(SYNC_KEY_ENV, encode_key_base64(&other_key));
        assert_eq!(
            env_key_fingerprint().unwrap(),
            Some(key_fingerprint(&other_key))
        );
        assert_eq!(
            env_key_fingerprint_status(),
            Some(key_fingerprint(&other_key))
        );
        assert_eq!(
            resolved_key_fingerprint_status(dir.path(), &cfg),
            Some(key_fingerprint(&other_key))
        );
        let loaded_from_env = load_key(dir.path(), &cfg).unwrap();
        assert_eq!(loaded_from_env, other_key);
        // load_key_from_file ignores SYNC_KEY_ENV and still reads on-disk key
        assert_eq!(load_key_from_file(dir.path(), &cfg).unwrap(), key);

        let restore = |v: Option<String>| {
            if let Some(val) = v {
                std::env::set_var(SYNC_KEY_ENV, val);
            } else {
                std::env::remove_var(SYNC_KEY_ENV);
            }
        };
        restore(Some("temp".into()));
        restore(prev);
    }
}
