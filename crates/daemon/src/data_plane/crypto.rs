use anyhow::{anyhow, Context, Result};
use kernel_core::config::{
    lock_config_mutation, Config, CredentialsFile, SyncEncryptionMode, TranscriptEncryptionMode,
};
use kernel_store::Store;
use kernel_sync::crypto::{encrypt_segment, key_fingerprint, load_key};
use std::fs;
use std::path::Path;

/// Immutable `(config, credentials, sync_key)` snapshot captured once under `lock_config_mutation`
/// at Data Plane entry (`SEAM_02`), guaranteeing a single sync/rekey/hydration pass cannot drift
/// across keys or mount configs mid-run and enforcing optional `expected_key_fingerprint` pinning.
pub(super) struct DataPlaneRunSnapshot {
    pub(super) cfg: Config,
    pub(super) creds: CredentialsFile,
    sync_key: std::result::Result<[u8; 32], String>,
}

impl DataPlaneRunSnapshot {
    pub(super) fn capture(
        store: &Store,
        expected_key_fingerprint: Option<&str>,
    ) -> Result<Self> {
        let (cfg, creds, sync_key) = {
            let _cfg_lock = lock_config_mutation(store.global_home())
                .context("failed to lock config/key snapshot for data plane run")?;
            let (cfg, creds) = store.live_config_and_credentials();
            let sync_key = load_key(store.home(), &cfg.sync).map_err(|e| e.to_string());
            (cfg, creds, sync_key)
        };
        if let Some(raw_expected) = expected_key_fingerprint {
            let expected = raw_expected.trim();
            if expected.is_empty() {
                return Err(anyhow!("expected_key_fingerprint must not be empty"));
            }
            match &sync_key {
                Ok(key) => {
                    let actual = key_fingerprint(key);
                    if !actual.eq_ignore_ascii_case(expected) {
                        return Err(anyhow!(
                            "sync key fingerprint mismatch: expected '{}', actual '{}'",
                            expected,
                            actual
                        ));
                    }
                }
                Err(err) => {
                    return Err(anyhow!(
                        "sync key fingerprint mismatch: expected '{}', but no usable sync key is loaded ({})",
                        expected,
                        err
                    ));
                }
            }
        }
        Ok(Self {
            cfg,
            creds,
            sync_key,
        })
    }

    fn require_pinned_key(&self, context_msg: &str) -> Result<[u8; 32]> {
        self.sync_key
            .as_ref()
            .copied()
            .map_err(|e| anyhow!("{}: {}", context_msg, e))
    }

    pub(super) fn resolve_transcript_sync_key(&self) -> Result<Option<[u8; 32]>> {
        match self.cfg.data_plane.transcript_encryption {
            TranscriptEncryptionMode::Unset => Err(anyhow!(
                "Layer 0 transcript upload paused because [data_plane].transcript_encryption is 'unset'. Prompt the user to choose: (1) enable encryption via `chaosfold sync keygen` and set transcript_encryption = \"xchacha20poly1305\", or (2) explicitly allow plaintext upload to their private bucket by setting transcript_encryption = \"none\"."
            )),
            TranscriptEncryptionMode::None => Ok(None),
            TranscriptEncryptionMode::XChaCha20Poly1305 => Ok(Some(self.require_pinned_key(
                "Layer 0 transcript sync with transcript_encryption='xchacha20poly1305' requires an XChaCha20-Poly1305 sync key (fail-closed)",
            )?)),
        }
    }

    pub(super) fn resolve_table_sync_key(&self) -> Result<Option<[u8; 32]>> {
        if self.cfg.data_plane.encrypt_tables {
            Ok(Some(self.require_pinned_key(
                "encrypt_tables=true requires an XChaCha20-Poly1305 sync key",
            )?))
        } else {
            Ok(self.sync_key.as_ref().copied().ok())
        }
    }

    pub(super) fn resolve_todo_image_key(&self) -> Result<Option<[u8; 32]>> {
        if todo_image_wants_encryption(&self.cfg) {
            Ok(Some(self.require_pinned_key(
                "encrypted todo image sync requires an XChaCha20-Poly1305 sync key (fail-closed)",
            )?))
        } else if self.cfg.data_plane.todo_image_encryption == TranscriptEncryptionMode::None {
            Ok(None)
        } else {
            Err(anyhow!(
                "Todo image upload paused because [data_plane].todo_image_encryption is 'unset'. Prompt the user to choose: (1) enable encryption via `chaosfold sync keygen` and set todo_image_encryption = \"xchacha20poly1305\", or (2) explicitly allow plaintext upload by setting todo_image_encryption = \"none\"."
            ))
        }
    }
}

pub(super) fn require_table_sync_key<'a>(
    opt_key: &'a Option<[u8; 32]>,
    label: &str,
) -> Result<&'a [u8; 32]> {
    opt_key.as_ref().ok_or_else(|| {
        anyhow!(
            "encrypted {} requires an XChaCha20-Poly1305 sync key",
            label
        )
    })
}

pub(super) fn todo_image_wants_encryption(cfg: &Config) -> bool {
    let sync_backend = cfg.sync.backend.trim();
    cfg.data_plane.todo_image_encryption == TranscriptEncryptionMode::XChaCha20Poly1305
        || (cfg.sync.enabled
            && !sync_backend.is_empty()
            && !sync_backend.eq_ignore_ascii_case("none")
            && cfg.sync.encryption == SyncEncryptionMode::XChaCha20Poly1305)
        || cfg.data_plane.encrypt_tables
        || cfg.data_plane.transcript_encryption == TranscriptEncryptionMode::XChaCha20Poly1305
}

pub(super) fn todo_image_decision_required(cfg: &Config) -> bool {
    cfg.data_plane.sync_todo_images
        && cfg.data_plane.todo_image_encryption == TranscriptEncryptionMode::Unset
        && !todo_image_wants_encryption(cfg)
}

pub(super) fn encrypt_if_needed(
    opt_key: &Option<[u8; 32]>,
    want_enc: bool,
    remote_key: &str,
    plain: &[u8],
    label: &str,
) -> Result<Vec<u8>> {
    if want_enc {
        let k = require_table_sync_key(opt_key, label)?;
        encrypt_segment(k, remote_key, plain)
    } else {
        Ok(plain.to_vec())
    }
}

pub(super) fn read_verified_local_blob(path: &Path, expected_blake3: &str) -> Option<Vec<u8>> {
    let bytes = fs::read(path).ok()?;
    if expected_blake3.len() == 64 && blake3::hash(&bytes).to_hex().as_str() != expected_blake3 {
        return None;
    }
    Some(bytes)
}

pub(super) fn blob_failure_reason(path: &Path) -> &'static str {
    if path.is_file() {
        "corrupted (BLAKE3 mismatch)"
    } else {
        "missing on disk"
    }
}
