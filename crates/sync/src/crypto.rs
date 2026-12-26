use anyhow::{anyhow, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use kernel_core::config::{SyncConfig, SyncEncryptionMode};
use rand::rngs::OsRng;
use rand::RngCore;
use std::fs;
use std::path::{Path, PathBuf};

pub const SYNC_KEY_ENV: &str = kernel_core::branding::ENV_SYNC_KEY;
const ENC_MAGIC: &[u8; 8] = kernel_core::protocol::ENC_MAGIC;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncCipher {
    None,
    XChaCha20Poly1305([u8; 32]),
}

impl SyncCipher {
    pub fn from_config(home: &Path, cfg: &SyncConfig) -> Result<Self> {
        match cfg.encryption {
            SyncEncryptionMode::None => Ok(Self::None),
            SyncEncryptionMode::XChaCha20Poly1305 => {
                let key = load_key(home, cfg)?;
                Ok(Self::XChaCha20Poly1305(key))
            }
        }
    }

    pub fn mode(&self) -> SyncEncryptionMode {
        match self {
            Self::None => SyncEncryptionMode::None,
            Self::XChaCha20Poly1305(_) => SyncEncryptionMode::XChaCha20Poly1305,
        }
    }

    pub fn name(&self) -> &'static str {
        self.mode().as_str()
    }

    pub fn key_fingerprint(&self) -> Option<String> {
        match self {
            Self::None => None,
            Self::XChaCha20Poly1305(key) => Some(key_fingerprint(key)),
        }
    }

    pub fn remote_filename(&self, local_seg_name: &str) -> String {
        match self {
            Self::None => local_seg_name.to_string(),
            Self::XChaCha20Poly1305(_) => format!("{}.enc", local_seg_name),
        }
    }

    pub fn local_filename<'a>(&self, remote_name: &'a str) -> Option<&'a str> {
        match self {
            Self::None => {
                if remote_name.ends_with(".seg.zst") {
                    Some(remote_name)
                } else {
                    None
                }
            }
            Self::XChaCha20Poly1305(_) => remote_name
                .strip_suffix(".enc")
                .filter(|s| s.ends_with(".seg.zst")),
        }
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
        Ok(match self {
            Self::None => plain,
            Self::XChaCha20Poly1305(_) => format!("{}.enc", plain),
        })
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
        Ok(match self {
            Self::None => plain,
            Self::XChaCha20Poly1305(_) => format!("{}.enc", plain),
        })
    }

    pub fn encode_segment(&self, aad: &str, plain_zst: &[u8]) -> Result<Vec<u8>> {
        match self {
            Self::None => Ok(plain_zst.to_vec()),
            Self::XChaCha20Poly1305(key) => encrypt_segment(key, aad, plain_zst),
        }
    }

    pub fn decode_segment(&self, aad: &str, wire_bytes: &[u8]) -> Result<Vec<u8>> {
        match self {
            Self::None => Ok(wire_bytes.to_vec()),
            Self::XChaCha20Poly1305(key) => decrypt_segment(key, aad, wire_bytes),
        }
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

pub fn generate_key_bytes() -> [u8; 32] {
    let mut key = [0u8; 32];
    OsRng.fill_bytes(&mut key);
    key
}

/// Deterministically derive a 32-byte XChaCha20-Poly1305 key from a user-chosen passphrase
/// using domain-separated iterated keyed BLAKE3 stretching so users can recover encrypted
/// cloud data on another machine with the same passphrase instead of copying random key files.
pub fn derive_key_from_passphrase(passphrase: &str) -> Result<[u8; 32]> {
    let trimmed = passphrase.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("passphrase cannot be empty"));
    }
    let mut key = blake3::derive_key(kernel_core::protocol::KDF_CONTEXT, trimmed.as_bytes());
    for i in 0u32..50_000 {
        let mut h = blake3::Hasher::new_keyed(&key);
        h.update(kernel_core::protocol::KDF_DOMAIN_PREFIX);
        h.update(&i.to_le_bytes());
        h.update(trimmed.as_bytes());
        key = *h.finalize().as_bytes();
    }
    Ok(key)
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

pub fn key_fingerprint(key: &[u8; 32]) -> String {
    blake3::hash(key).to_hex()[..16].to_string()
}

pub fn resolve_key_path(home: &Path, key_file: &str) -> PathBuf {
    let expanded = kernel_core::space::expand_tilde(key_file);
    if expanded.is_absolute() {
        expanded
    } else {
        home.join(expanded)
    }
}

pub fn write_key_file(path: &Path, key: &[u8; 32], overwrite: bool) -> Result<()> {
    if path.exists() && !overwrite {
        return Err(anyhow!(
            "sync key file already exists at {} (pass --force to overwrite)",
            path.display()
        ));
    }
    kernel_core::atomic_fs::atomic_write_bytes_secure(
        path,
        format!("{}\n", encode_key_base64(key)).as_bytes(),
    )?;
    Ok(())
}

pub fn load_key(home: &Path, cfg: &SyncConfig) -> Result<[u8; 32]> {
    if let Ok(env_val) = std::env::var(SYNC_KEY_ENV) {
        if !env_val.trim().is_empty() {
            return decode_key_base64(&env_val);
        }
    }
    let path = resolve_key_path(home, &cfg.key_file);
    let raw = fs::read_to_string(&path).with_context(|| {
        format!(
            "read sync key file {} (run `chaosfold sync keygen` or set {})",
            path.display(),
            SYNC_KEY_ENV
        )
    })?;
    decode_key_base64(&raw)
}

pub fn encrypt_segment(key: &[u8; 32], aad: &str, plain: &[u8]) -> Result<Vec<u8>> {
    let cipher = XChaCha20Poly1305::new(key.into());
    let mut nonce_bytes = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = XNonce::from_slice(&nonce_bytes);
    let ct = cipher
        .encrypt(
            nonce,
            Payload {
                msg: plain,
                aad: aad.as_bytes(),
            },
        )
        .expect("XChaCha20-Poly1305 encryption");
    let mut out = Vec::with_capacity(ENC_MAGIC.len() + NONCE_LEN + ct.len());
    out.extend_from_slice(ENC_MAGIC);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ct);
    Ok(out)
}

pub fn decrypt_segment(key: &[u8; 32], aad: &str, wire: &[u8]) -> Result<Vec<u8>> {
    if wire.len() < ENC_MAGIC.len() + NONCE_LEN + TAG_LEN {
        return Err(anyhow!("encrypted segment is truncated ({} bytes)", wire.len()));
    }
    if &wire[..ENC_MAGIC.len()] != ENC_MAGIC {
        return Err(anyhow!("encrypted segment has invalid header magic"));
    }
    let nonce = XNonce::from_slice(&wire[ENC_MAGIC.len()..ENC_MAGIC.len() + NONCE_LEN]);
    let ct = &wire[ENC_MAGIC.len() + NONCE_LEN..];
    let cipher = XChaCha20Poly1305::new(key.into());
    cipher
        .decrypt(
            nonce,
            Payload {
                msg: ct,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| anyhow!("segment decryption failed (wrong sync key or tampered ciphertext)"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn cipher_none_and_xchacha_roundtrip_and_tamper_guards() {
        let _g = ENV_LOCK.lock().unwrap();
        let prev = std::env::var(SYNC_KEY_ENV).ok();
        std::env::remove_var(SYNC_KEY_ENV);

        let dir = tempfile::tempdir().unwrap();
        let mut cfg = SyncConfig::default();

        // None mode
        let none = SyncCipher::from_config(dir.path(), &cfg).unwrap();
        assert_eq!(none.mode(), SyncEncryptionMode::None);
        assert_eq!(none.name(), "none");
        assert_eq!(none.key_fingerprint(), None);
        assert_eq!(none.remote_filename("000001-0123456789abcdef.seg.zst"), "000001-0123456789abcdef.seg.zst");
        assert_eq!(none.local_filename("000001-0123456789abcdef.seg.zst"), Some("000001-0123456789abcdef.seg.zst"));
        assert_eq!(none.local_filename("000001-0123456789abcdef.seg.zst.enc"), None);
        let h64 = "a".repeat(64);
        assert!(none.plain_snapshot_manifest_name(0, "snap-1").is_err());
        assert!(none.remote_snapshot_manifest_name(1, "").is_err());
        assert_eq!(
            none.remote_snapshot_manifest_name(3, "snap-1").unwrap(),
            "e3-snap-1.json"
        );
        assert!(none.plain_chunk_name(0, "snap-1", &h64).is_err());
        assert!(none.remote_chunk_name(1, "", &h64).is_err());
        assert!(none.remote_chunk_name(1, "snap-1", "").is_err());
        assert_eq!(
            none.remote_chunk_name(3, "snap-1", &h64).unwrap(),
            format!("e3-snap-1-{}.chunk.zst", h64)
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
        assert_eq!(none.encode_segment("ops/r/s", raw).unwrap(), raw);
        assert_eq!(none.decode_segment("ops/r/s", raw).unwrap(), raw);

        // Key generation, save, overwrite protection, absolute & relative path
        let key = generate_key_bytes();
        let rel_path = resolve_key_path(dir.path(), &cfg.key_file);
        assert_eq!(rel_path, dir.path().join("sync.key"));
        assert_eq!(resolve_key_path(dir.path(), "/tmp/abs.key"), PathBuf::from("/tmp/abs.key"));
        let home_env = std::env::var("HOME").unwrap();
        assert_eq!(
            resolve_key_path(dir.path(), "~/.chaosfold/sync.key"),
            PathBuf::from(home_env).join(".chaosfold/sync.key")
        );

        // Missing key file fails cleanly
        cfg.encryption = SyncEncryptionMode::XChaCha20Poly1305;
        assert!(SyncCipher::from_config(dir.path(), &cfg).is_err());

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
        assert_eq!(
            enc.remote_snapshot_manifest_name(4, "snap-1").unwrap(),
            "e4-snap-1.json.enc"
        );
        assert_eq!(
            enc.remote_chunk_name(4, "snap-1", &h64).unwrap(),
            format!("e4-snap-1-{}.chunk.zst.enc", h64)
        );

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

        // Passphrase KDF determinism, differentiation, and empty guard
        assert!(derive_key_from_passphrase("   ").is_err());
        let pk1 = derive_key_from_passphrase("my-secret-passphrase").unwrap();
        let pk2 = derive_key_from_passphrase("  my-secret-passphrase  ").unwrap();
        let pk3 = derive_key_from_passphrase("different-passphrase").unwrap();
        assert_eq!(pk1, pk2);
        assert_ne!(pk1, pk3);

        // Bad key decode lengths / base64
        assert!(decode_key_base64("not!!base64").is_err());
        assert!(decode_key_base64(&STANDARD.encode([1u8; 16])).is_err());

        // Whitespace-only env var falls through to file; valid env var takes precedence
        std::env::set_var(SYNC_KEY_ENV, "   ");
        assert_eq!(load_key(dir.path(), &cfg).unwrap(), key);

        // P2-19: key file created with 0o600 permissions directly; overwrite=false rejects existing target
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&rel_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "sync.key must have 0600 permissions");
        }
        assert!(write_key_file(&rel_path, &other_key, false).is_err());

        std::env::set_var(SYNC_KEY_ENV, encode_key_base64(&other_key));
        let loaded_from_env = load_key(dir.path(), &cfg).unwrap();
        assert_eq!(loaded_from_env, other_key);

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
