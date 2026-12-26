use anyhow::{anyhow, Context, Result};
use kernel_core::config::{Config, SyncEncryptionMode, TranscriptEncryptionMode};
use kernel_store::Store;
use kernel_sync::crypto::{encrypt_segment, load_key};
use std::fs;
use std::path::Path;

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

pub(super) fn resolve_transcript_sync_key(store: &Store, cfg: &Config) -> Result<Option<[u8; 32]>> {
    match cfg.data_plane.transcript_encryption {
        TranscriptEncryptionMode::Unset => Err(anyhow!(
            "Layer 0 transcript upload paused because [data_plane].transcript_encryption is 'unset'. Prompt the user to choose: (1) enable encryption via `chaosfold sync keygen --passphrase <passphrase>` (or keyfile) and set transcript_encryption = \"xchacha20poly1305\", or (2) explicitly allow plaintext upload to their private bucket by setting transcript_encryption = \"none\"."
        )),
        TranscriptEncryptionMode::None => Ok(None),
        TranscriptEncryptionMode::XChaCha20Poly1305 => Ok(Some(load_key(store.home(), &cfg.sync).context(
            "Layer 0 transcript sync with transcript_encryption='xchacha20poly1305' requires an XChaCha20-Poly1305 sync key (fail-closed)",
        )?)),
    }
}

pub(super) fn resolve_table_sync_key(store: &Store, cfg: &Config) -> Result<Option<[u8; 32]>> {
    if cfg.data_plane.encrypt_tables {
        Ok(Some(
            load_key(store.home(), &cfg.sync)
                .context("encrypt_tables=true requires an XChaCha20-Poly1305 sync key")?,
        ))
    } else {
        Ok(load_key(store.home(), &cfg.sync).ok())
    }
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

pub(super) fn resolve_todo_image_key(store: &Store, cfg: &Config) -> Result<Option<[u8; 32]>> {
    if todo_image_wants_encryption(cfg) {
        let key_res = load_key(store.home(), &cfg.sync).context(
            "encrypted todo image sync requires an XChaCha20-Poly1305 sync key (fail-closed)",
        );
        Ok(Some(key_res?))
    } else if cfg.data_plane.todo_image_encryption == TranscriptEncryptionMode::None {
        Ok(None)
    } else {
        Err(anyhow!(
            "Todo image upload paused because [data_plane].todo_image_encryption is 'unset'. Prompt the user to choose: (1) enable encryption via `chaosfold sync keygen` and set todo_image_encryption = \"xchacha20poly1305\", or (2) explicitly allow plaintext upload by setting todo_image_encryption = \"none\"."
        ))
    }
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
