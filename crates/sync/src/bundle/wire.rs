use super::{ConfigBundlePayload, BUNDLE_VERSION, ENCRYPTED_BUNDLE_PREFIX, PLAIN_BUNDLE_PREFIX};
use crate::crypto::{
    decrypt_aead_bytes, derive_argon2id_key, encrypt_aead_bytes, generate_kdf_salt,
    validate_aead_wire_framing, Argon2Params, AEAD_WIRE_OVERHEAD_LEN, ARGON2_KDF_ID_V13,
    ARGON2_SALT_LEN,
};
use anyhow::{anyhow, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use std::collections::BTreeMap;

const LEGACY_ENCRYPTED_BUNDLE_PREFIX: &str = "cfge1_";
const BUNDLE_V2_AAD_PREFIX: &[u8] = b"config-bundle-v2\0";
const BUNDLE_V2_HEADER_LEN: usize = 32;
// Upper bound on wire bytes before Base64url decoding: max decompressed JSON + worst-case zstd
// expansion headroom (64 KiB) + v2 KDF header (32 B) + AEAD framing (48 B).
const MAX_BUNDLE_WIRE_BYTES: usize = kernel_core::limits::MAX_DECOMPRESSED_CONFIG_BUNDLE_BYTES
    + (64 * 1024)
    + BUNDLE_V2_HEADER_LEN
    + AEAD_WIRE_OVERHEAD_LEN;
const MAX_BUNDLE_B64_LEN: usize = MAX_BUNDLE_WIRE_BYTES.div_ceil(3) * 4;

pub(super) fn compute_checksum(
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

fn encode_bundle_v2_header(
    params: &Argon2Params,
    salt: &[u8; ARGON2_SALT_LEN],
) -> [u8; BUNDLE_V2_HEADER_LEN] {
    let mut header = [0u8; BUNDLE_V2_HEADER_LEN];
    header[0..8].copy_from_slice(kernel_core::protocol::BUNDLE_V2_MAGIC);
    header[8] = ARGON2_KDF_ID_V13;
    header[9] = u8::try_from(params.p_cost).expect("validated Argon2id p_cost fits u8");
    header[10..12].copy_from_slice(
        &u16::try_from(params.t_cost)
            .expect("validated Argon2id t_cost fits u16")
            .to_le_bytes(),
    );
    header[12..16].copy_from_slice(&params.m_cost_kib.to_le_bytes());
    header[16..32].copy_from_slice(salt);
    header
}

fn build_bundle_v2_aad(header: &[u8]) -> Vec<u8> {
    let mut aad = Vec::with_capacity(BUNDLE_V2_AAD_PREFIX.len() + header.len());
    aad.extend_from_slice(BUNDLE_V2_AAD_PREFIX);
    aad.extend_from_slice(header);
    aad
}

fn parse_bundle_v2_header(
    wire: &[u8],
) -> Result<(Argon2Params, [u8; ARGON2_SALT_LEN], &[u8], &[u8])> {
    if wire.len() < BUNDLE_V2_HEADER_LEN {
        return Err(anyhow!(
            "encrypted config bundle header is truncated ({} bytes)",
            wire.len()
        ));
    }
    let (header, ct) = wire.split_at(BUNDLE_V2_HEADER_LEN);
    if &header[0..8] != kernel_core::protocol::BUNDLE_V2_MAGIC {
        return Err(anyhow!("encrypted config bundle has invalid v2 header magic"));
    }
    if header[8] != ARGON2_KDF_ID_V13 {
        return Err(anyhow!(
            "unsupported encrypted config bundle KDF id {}",
            header[8]
        ));
    }
    let params = Argon2Params {
        p_cost: u32::from(header[9]),
        t_cost: u32::from(u16::from_le_bytes([header[10], header[11]])),
        m_cost_kib: u32::from_le_bytes([header[12], header[13], header[14], header[15]]),
    };
    params.validate()?;
    let mut salt = [0u8; ARGON2_SALT_LEN];
    salt.copy_from_slice(&header[16..32]);
    Ok((params, salt, header, ct))
}

pub(super) fn encode_bundle_wire(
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
            let params = Argon2Params::DEFAULT;
            let salt = generate_kdf_salt();
            let key = derive_argon2id_key(pw, &params, &salt)?;
            let header = encode_bundle_v2_header(&params, &salt);
            let aad = build_bundle_v2_aad(&header);
            let ct = encrypt_aead_bytes(&key, &aad, &compressed)?;
            let mut framed = Vec::with_capacity(header.len() + ct.len());
            framed.extend_from_slice(&header);
            framed.extend_from_slice(&ct);
            (ENCRYPTED_BUNDLE_PREFIX, framed, true)
        }
        None => (PLAIN_BUNDLE_PREFIX, compressed, false),
    };
    Ok((
        format!("{}{}", prefix, URL_SAFE_NO_PAD.encode(&wire_bytes)),
        encrypted,
    ))
}

fn parse_bundle_token_envelope<'a>(
    raw_token: &'a str,
    passphrase: Option<&str>,
) -> Result<(bool, &'a str)> {
    let token = raw_token.trim();
    if token.starts_with(LEGACY_ENCRYPTED_BUNDLE_PREFIX) {
        return Err(anyhow!(
            "legacy '{}' config bundle format is no longer supported; restore it into an isolated home with v0.2.0 first, verify the restored key files, and re-export with v0.2.1 `chaosfold config export --passphrase <secret>` to produce a '{}' Argon2id bundle",
            LEGACY_ENCRYPTED_BUNDLE_PREFIX,
            ENCRYPTED_BUNDLE_PREFIX
        ));
    }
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

    if !encrypted && passphrase.is_some() {
        return Err(anyhow!(
            "refusing to import unencrypted '{}' config bundle when --passphrase was provided (expected encrypted '{}...')",
            PLAIN_BUNDLE_PREFIX,
            ENCRYPTED_BUNDLE_PREFIX
        ));
    }
    if b64_body.len() > MAX_BUNDLE_B64_LEN {
        return Err(anyhow!(
            "config bundle encoded payload ({} bytes) exceeded hard limit of {} bytes",
            b64_body.len(),
            MAX_BUNDLE_B64_LEN
        ));
    }
    Ok((encrypted, b64_body))
}

pub(super) fn decode_and_verify_bundle_payload(
    raw_token: &str,
    passphrase: Option<&str>,
) -> Result<(bool, ConfigBundlePayload)> {
    let (encrypted, b64_body) = parse_bundle_token_envelope(raw_token, passphrase)?;
    let wire_bytes = URL_SAFE_NO_PAD
        .decode(b64_body)
        .context("decode URL-safe Base64 config bundle")?;
    let compressed = if encrypted {
        let pw = passphrase.ok_or_else(|| {
            anyhow!(
                "config bundle is passphrase-encrypted ('{}...'); pass --passphrase <secret>",
                ENCRYPTED_BUNDLE_PREFIX
            )
        })?;
        let (params, salt, header, ct) = parse_bundle_v2_header(&wire_bytes)?;
        validate_aead_wire_framing(ct)?;
        let key = derive_argon2id_key(pw, &params, &salt)?;
        let aad = build_bundle_v2_aad(header);
        decrypt_aead_bytes(&key, &aad, ct)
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
