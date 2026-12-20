use crate::external_assets::{non_empty, resolve_secret_with_creds};
use anyhow::{anyhow, Context, Result};
use kernel_core::config::{Config, CredentialsFile, TranscriptEncryptionMode};
use kernel_core::models::{now_utc_rfc3339, AssetDescriptor, AssetRecord};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::store::sanitize_session_dir_name;
use kernel_store::{Store, TableImportPrecondition};
use kernel_sync::crypto::{decrypt_segment, encrypt_segment, load_key};
use opendal::services;
use opendal::Operator;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::sync::Arc;
use tokio::sync::Mutex as AsyncMutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataPlaneStatusReport {
    pub mode: String,
    pub configured: bool,
    pub ready: bool,
    pub provider: String,
    pub mount_name: String,
    pub bucket: String,
    pub root: String,
    pub sync_transcripts: bool,
    pub transcript_encryption: String,
    pub transcript_decision_required: bool,
    pub sync_tables: bool,
    pub encrypt_tables: bool,
    pub encryption_key_ready: bool,
    pub max_cache_bytes: u64,
    pub local_transcript_chunks: usize,
    pub remote_unhydrated_chunks: usize,
    pub uploaded_objects: i64,
    pub uploaded_bytes: i64,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DataPlaneSyncRequest {
    #[serde(default)]
    pub sync_transcripts: Option<bool>,
    #[serde(default)]
    pub sync_tables: Option<bool>,
    #[serde(default)]
    pub sync_todo_images: Option<bool>,
    /// Force re-upload of locally available selected objects to the current `data_plane`
    /// destination/prefix/encryption key (rewriting historical `object_key`s while never
    /// downgrading previously encrypted versions to plaintext).
    #[serde(default)]
    pub rekey: bool,
}

pub fn auto_data_plane_sync_request(cfg: &Config) -> Option<DataPlaneSyncRequest> {
    if !cfg.data_plane.mode.eq_ignore_ascii_case("opendal") {
        return None;
    }
    if cfg.data_plane.sync_transcripts
        && cfg.data_plane.transcript_encryption == TranscriptEncryptionMode::Unset
    {
        Some(DataPlaneSyncRequest {
            sync_transcripts: Some(false),
            sync_tables: None,
            sync_todo_images: None,
            rekey: false,
        })
    } else {
        Some(DataPlaneSyncRequest::default())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DataPlaneSyncReport {
    pub synced_at: String,
    pub transcripts_pushed: usize,
    pub transcripts_hydrated: usize,
    pub turns_hydrated: usize,
    pub tables_pushed: usize,
    pub tables_pulled: usize,
    #[serde(default)]
    pub todo_images_pushed: usize,
    #[serde(default)]
    pub todo_images_hydrated: usize,
    #[serde(default)]
    pub skipped_missing_blobs: usize,
    #[serde(default)]
    pub incomplete: bool,
    pub bytes_uploaded: i64,
    pub bytes_downloaded: i64,
    pub skipped: bool,
    pub notes: Vec<String>,
}

/// Serializes Data Plane sync runs on a single daemon instance.
pub struct DataPlaneRuntime {
    gate: AsyncMutex<()>,
    commit_lock: Arc<AsyncMutex<()>>,
}

impl Default for DataPlaneRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl DataPlaneRuntime {
    pub fn new() -> Self {
        Self::new_with_commit_lock(Arc::new(AsyncMutex::new(())))
    }

    pub fn new_with_commit_lock(commit_lock: Arc<AsyncMutex<()>>) -> Self {
        Self {
            gate: AsyncMutex::new(()),
            commit_lock,
        }
    }

    pub fn status(&self, store: &Store) -> Result<DataPlaneStatusReport> {
        data_plane_status(store)
    }

    pub async fn sync(
        &self,
        store: Arc<Store>,
        req: DataPlaneSyncRequest,
    ) -> Result<DataPlaneSyncReport> {
        let _guard = self.gate.lock().await;
        sync_data_plane_with_commit_lock(&store, req, Some(&self.commit_lock)).await
    }
}

pub(crate) struct ResolvedDataPlane {
    pub(crate) provider: String,
    pub(crate) mount_name: String,
    pub(crate) bucket: String,
    pub(crate) endpoint: String,
    pub(crate) root: String,
    pub(crate) key_prefix: String,
    pub(crate) op: Operator,
}

impl ResolvedDataPlane {
    pub(crate) fn destination_id(&self) -> String {
        let (bucket, endpoint) = if self.provider == "fs" {
            ("", "")
        } else {
            (self.bucket.as_str(), self.endpoint.as_str())
        };
        let raw = format!("{}\0{}\0{}\0{}", self.provider, bucket, endpoint, self.root);
        blake3::hash(raw.as_bytes()).to_hex()[..16].to_string()
    }

    pub(crate) fn upload_marker(&self, category: &str, key: &str) -> String {
        format!("{}:{}:{}", category, self.destination_id(), key)
    }
}

fn require_table_sync_key<'a>(opt_key: &'a Option<[u8; 32]>, label: &str) -> Result<&'a [u8; 32]> {
    opt_key.as_ref().ok_or_else(|| {
        anyhow!(
            "encrypted {} requires an XChaCha20-Poly1305 sync key",
            label
        )
    })
}

fn resolve_transcript_sync_key(store: &Store, cfg: &Config) -> Result<Option<[u8; 32]>> {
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

fn resolve_table_sync_key(store: &Store, cfg: &Config) -> Result<Option<[u8; 32]>> {
    if cfg.data_plane.encrypt_tables {
        Ok(Some(
            load_key(store.home(), &cfg.sync)
                .context("encrypt_tables=true requires an XChaCha20-Poly1305 sync key")?,
        ))
    } else {
        Ok(load_key(store.home(), &cfg.sync).ok())
    }
}

fn encrypt_if_needed(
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

fn format_data_plane_source_url(dp: &ResolvedDataPlane, remote_key: &str) -> String {
    if dp.bucket.is_empty() {
        format!("fs://{}/{}", dp.root, remote_key)
    } else {
        format!("{}://{}/{}", dp.provider, dp.bucket, remote_key)
    }
}

fn parquet_dataset_blob_hash(ast: &AssetRecord) -> &str {
    if !ast.local_blob_sha256.is_empty() {
        ast.local_blob_sha256.as_str()
    } else {
        ast.provenance
            .get("blake3_hash")
            .and_then(|v| v.as_str())
            .unwrap_or("")
    }
}

fn parquet_dataset_is_encrypted(ast: &AssetRecord) -> bool {
    ast.provenance
        .get("encrypted")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || ast.remote_prefix.ends_with(".enc")
}

fn read_verified_local_blob(path: &std::path::Path, expected_blake3: &str) -> Option<Vec<u8>> {
    let bytes = fs::read(path).ok()?;
    if expected_blake3.len() == 64 && blake3::hash(&bytes).to_hex().as_str() != expected_blake3 {
        return None;
    }
    Some(bytes)
}

fn blob_failure_reason(path: &std::path::Path) -> &'static str {
    if path.is_file() {
        "corrupted (BLAKE3 mismatch)"
    } else {
        "missing on disk"
    }
}

fn collect_local_todo_image_files(store: &Store) -> Vec<(String, std::path::PathBuf)> {
    let mut local_files: Vec<(String, std::path::PathBuf)> = Vec::new();
    let images_dir = store.data_store_dir().join("blobs").join("images");
    if let Ok(entries) = fs::read_dir(&images_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if kernel_core::models::mime_for_valid_image_blob_file(&name).is_some() {
                local_files.push((name, entry.path()));
            }
        }
        local_files.sort();
    }
    local_files
}

struct PendingUploadRecord {
    local_key: String,
    remote_key: String,
    kind: String,
    blake3_hash: String,
    byte_size: i64,
    encrypted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptPurgeReport {
    pub ok: bool,
    pub session_id: String,
    pub removed_blobs: usize,
    pub removed_remote_blobs: usize,
    pub retained_other_destinations: usize,
    pub unresolved_remote_blobs: usize,
}

pub(crate) fn resolve_ready_data_plane(store: &Store) -> Option<ResolvedDataPlane> {
    let cfg = store.live_config();
    let creds = store.live_credentials();
    match resolve_data_plane(&cfg, &creds) {
        ResolveOutcome::Ready(dp) => Some(dp),
        _ => None,
    }
}

enum ResolveOutcome {
    LocalOnly,
    Ready(ResolvedDataPlane),
    Unavailable {
        provider: String,
        mount_name: String,
        bucket: String,
        root: String,
        detail: String,
    },
}

fn normalize_key_prefix(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("{}/", trimmed)
    }
}

fn transcript_remote_key(
    prefix: &str,
    session_id: &str,
    chunk_id: &str,
    blake3_hash: &str,
    encrypted: bool,
) -> String {
    let safe_sid = sanitize_session_dir_name(session_id);
    let short_hash: String = blake3_hash.chars().take(16).collect();
    let ext = if encrypted { ".jsonl.zst.enc" } else { ".jsonl.zst" };
    format!(
        "{}transcripts/{}/{}-{}{}",
        prefix, safe_sid, chunk_id, short_hash, ext
    )
}

fn resolve_data_plane(cfg: &Config, creds: &CredentialsFile) -> ResolveOutcome {
    if !cfg.data_plane.mode.eq_ignore_ascii_case("opendal") {
        return ResolveOutcome::LocalOnly;
    }

    let (
        provider,
        mount_name,
        bucket,
        region,
        endpoint,
        root,
        mount_sentinel,
        ak_env,
        sk_env,
        virtual_host_style,
        disable_if_match,
    ) = if !cfg.data_plane.mount_name.trim().is_empty() {
            let mname = cfg.data_plane.mount_name.trim().to_string();
            let Some(m) = cfg.mounts.get(&mname) else {
                return ResolveOutcome::Unavailable {
                    provider: String::new(),
                    mount_name: mname.clone(),
                    bucket: String::new(),
                    root: cfg.data_plane.root.clone(),
                    detail: format!("data_plane.mount_name '{}' not found in [mounts]", mname),
                };
            };
            (
                m.backend.clone(),
                mname,
                m.bucket.clone(),
                m.region.clone(),
                m.endpoint.clone(),
                cfg.data_plane.root.clone(),
                cfg.data_plane.mount_sentinel.clone(),
                m.access_key_id_env.clone(),
                m.secret_access_key_env.clone(),
                m.virtual_host_style,
                m.disable_write_with_if_match,
            )
        } else if cfg.data_plane.share_sync_opendal && !cfg.sync.opendal.provider.trim().is_empty() {
            let od = &cfg.sync.opendal;
            let root = non_empty(&[cfg.data_plane.root.as_str(), od.root.as_str()]);
            let sentinel = non_empty(&[
                cfg.data_plane.mount_sentinel.as_str(),
                od.mount_sentinel.as_str(),
            ]);
            (
                od.provider.clone(),
                "sync_opendal".into(),
                od.bucket.clone(),
                od.region.clone(),
                od.endpoint.clone(),
                root,
                sentinel,
                od.access_key_id_env.clone(),
                od.secret_access_key_env.clone(),
                od.virtual_host_style,
                od.disable_write_with_if_match,
            )
        } else {
            return ResolveOutcome::Unavailable {
                provider: String::new(),
                mount_name: String::new(),
                bucket: String::new(),
                root: cfg.data_plane.root.clone(),
                detail: "data_plane.mode is 'opendal' but neither data_plane.mount_name nor [sync.opendal] is configured".into(),
            };
        };

    let prov = provider.trim().to_ascii_lowercase();
    let cred_entry = creds.find_mount(&mount_name, &bucket);

    let build_res: Result<(Operator, String, String)> = (|| match prov.as_str() {
        "fs" => Ok((
            kernel_sync::opendal_remote::build_hardened_fs_operator(&root, &mount_sentinel)?,
            String::new(),
            String::new(),
        )),
        "s3" | "r2" => {
            let eff_region = non_empty(&[
                region.as_str(),
                cred_entry.map(|c| c.region.as_str()).unwrap_or(""),
                &std::env::var("AWS_REGION").unwrap_or_default(),
                "us-east-1",
            ]);
            let ak = resolve_secret_with_creds(
                Some(ak_env.as_str()),
                cred_entry.map(|c| c.access_key_id.as_str()),
                &["AWS_ACCESS_KEY_ID"],
            );
            let sk = resolve_secret_with_creds(
                Some(sk_env.as_str()),
                cred_entry.map(|c| c.secret_access_key.as_str()),
                &["AWS_SECRET_ACCESS_KEY"],
            );
            if bucket.trim().is_empty() || ak.is_empty() || sk.is_empty() {
                Err(anyhow!(
                    "S3/R2 credentials or bucket missing for mount '{}'",
                    mount_name
                ))
            } else {
                let mut builder = services::S3::default()
                    .bucket(&bucket)
                    .region(&eff_region)
                    .access_key_id(&ak)
                    .secret_access_key(&sk);
                let eff_ep = non_empty(&[
                    endpoint.as_str(),
                    cred_entry.map(|c| c.endpoint.as_str()).unwrap_or(""),
                ]);
                if !eff_ep.is_empty() {
                    builder = builder.endpoint(&eff_ep);
                }
                if virtual_host_style {
                    builder = builder.enable_virtual_host_style();
                }
                if disable_if_match {
                    builder = builder.disable_write_with_if_match();
                }
                Ok((
                    Operator::new(builder)?.finish(),
                    normalize_key_prefix(&root),
                    eff_ep,
                ))
            }
        }
        other => Err(anyhow!("unsupported data_plane provider '{}'", other)),
    })();

    match build_res {
        Ok((op, key_prefix, eff_endpoint)) => ResolveOutcome::Ready(ResolvedDataPlane {
            provider: prov,
            mount_name,
            bucket,
            endpoint: eff_endpoint,
            root,
            key_prefix,
            op,
        }),
        Err(e) => ResolveOutcome::Unavailable {
            provider: prov,
            mount_name,
            bucket,
            root,
            detail: e.to_string(),
        },
    }
}

pub async fn purge_transcript_session_with_remote(
    store: &Store,
    session_id: &str,
    actor: ActorRef,
) -> Result<TranscriptPurgeReport> {
    let durable_records = store.list_transcript_remote_objects(session_id)?;
    let legacy_records = store.list_legacy_transcript_upload_records(session_id)?;

    let mut existing_keys: HashSet<(String, String)> = durable_records
        .iter()
        .map(|r| (r.destination_id.clone(), r.remote_key.clone()))
        .collect();
    let mut targets: std::collections::BTreeMap<(String, String), Vec<String>> =
        std::collections::BTreeMap::new();
    for r in durable_records {
        targets.entry((r.destination_id, r.remote_key)).or_default();
    }
    let mut promote_ops: Vec<OpPayload> = Vec::new();
    for (lk, dest_id, chunk_id, rk, b3, enc) in legacy_records {
        let pair = (dest_id.clone(), rk.clone());
        targets.entry(pair.clone()).or_default().push(lk);
        if existing_keys.insert(pair) {
            promote_ops.push(OpPayload::TranscriptRemoteObjectRecorded {
                session_id: session_id.to_string(),
                chunk_id,
                destination_id: dest_id,
                remote_key: rk,
                blake3_hash: b3,
                encrypted: enc,
                timestamp: now_utc_rfc3339(),
            });
        }
    }
    if !promote_ops.is_empty() {
        store.commit_ops(actor.clone(), None, promote_ops)?;
    }

    let removed_blobs = store.purge_transcript_session(session_id, actor.clone())?;
    let mut removed_remote_blobs = 0usize;
    let mut retained_other_destinations = 0usize;
    let mut unresolved_remote_blobs = 0usize;
    let mut deleted_ops: Vec<OpPayload> = Vec::new();

    if !targets.is_empty() {
        let cfg = store.live_config();
        let creds = store.live_credentials();
        if let ResolveOutcome::Ready(dp) = resolve_data_plane(&cfg, &creds) {
            let cur_dest = dp.destination_id();
            for ((dest_id, rk), lks) in targets {
                let belongs_here = dest_id == cur_dest || dest_id.is_empty();
                if !belongs_here {
                    retained_other_destinations += 1;
                    continue;
                }
                if dp.op.delete(&rk).await.is_ok() {
                    for lk in lks {
                        let _ = store.delete_data_plane_upload_key(&lk);
                    }
                    deleted_ops.push(OpPayload::TranscriptRemoteObjectDeleted {
                        destination_id: dest_id,
                        remote_key: rk,
                        timestamp: now_utc_rfc3339(),
                    });
                    removed_remote_blobs += 1;
                } else {
                    unresolved_remote_blobs += 1;
                }
            }
        } else {
            unresolved_remote_blobs = targets.len();
        }
    }

    if !deleted_ops.is_empty() {
        store.commit_ops(actor, None, deleted_ops)?;
    }

    Ok(TranscriptPurgeReport {
        ok: true,
        session_id: session_id.to_string(),
        removed_blobs,
        removed_remote_blobs,
        retained_other_destinations,
        unresolved_remote_blobs,
    })
}

fn todo_image_remote_key(key_prefix: &str, blob_file: &str, encrypted: bool) -> String {
    if encrypted {
        format!("{}todo_images/{}.enc", key_prefix, blob_file)
    } else {
        format!("{}todo_images/{}", key_prefix, blob_file)
    }
}

fn resolve_todo_image_key(store: &Store, cfg: &Config) -> Result<Option<[u8; 32]>> {
    match cfg.sync.encryption {
        kernel_core::config::SyncEncryptionMode::XChaCha20Poly1305 => {
            let key_res = load_key(store.home(), &cfg.sync).context(
                "sync.encryption='xchacha20poly1305' requires an XChaCha20-Poly1305 sync key for todo image sync",
            );
            Ok(Some(key_res?))
        }
        kernel_core::config::SyncEncryptionMode::None => Ok(None),
    }
}

async fn push_single_todo_image_staged(
    store: &Store,
    dp: &ResolvedDataPlane,
    opt_key: &Option<[u8; 32]>,
    blob_file: &str,
    plain_bytes: &[u8],
    force: bool,
) -> Result<Option<PendingUploadRecord>> {
    let encrypted = opt_key.is_some();
    let remote_key = todo_image_remote_key(&dp.key_prefix, blob_file, encrypted);
    let local_marker = dp.upload_marker("todo_image", &remote_key);
    if !force && store.is_data_plane_uploaded(&local_marker)? {
        return Ok(None);
    }
    let wire = match opt_key {
        Some(k) => encrypt_segment(k, &remote_key, plain_bytes)?,
        None => plain_bytes.to_vec(),
    };
    let sz = wire.len() as i64;
    dp.op.write(&remote_key, wire).await?;
    Ok(Some(PendingUploadRecord {
        local_key: local_marker,
        remote_key,
        kind: "todo_image".into(),
        blake3_hash: blob_file[..64].to_string(),
        byte_size: sz,
        encrypted,
    }))
}

async fn hydrate_single_todo_image(
    store: &Store,
    dp: &ResolvedDataPlane,
    opt_key: &Option<[u8; 32]>,
    blob_file: &str,
) -> Result<Option<(Vec<u8>, i64)>> {
    let encrypted = opt_key.is_some();
    let remote_key = todo_image_remote_key(&dp.key_prefix, blob_file, encrypted);
    let wire_bytes = match dp.op.read(&remote_key).await {
        Ok(buf) => buf.to_vec(),
        Err(e) if e.kind() == opendal::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let dl_sz = wire_bytes.len() as i64;
    let plain = match opt_key {
        Some(k) => decrypt_segment(k, &remote_key, &wire_bytes)?,
        None => wire_bytes,
    };
    let actual_hash = blake3::hash(&plain).to_hex();
    let expected_hash = &blob_file[..64];
    if actual_hash.as_str() != expected_hash {
        return Err(anyhow!("todo image BLAKE3 mismatch for {}", blob_file));
    }
    let ext = &blob_file[65..];
    let write_res = store.write_todo_image_blob(&plain, ext);
    write_res?;
    let local_marker = dp.upload_marker("todo_image", &remote_key);
    let rec = store.record_data_plane_upload(
        &local_marker,
        &remote_key,
        "todo_image",
        expected_hash,
        dl_sz,
        encrypted,
    );
    rec?;
    Ok(Some((plain, dl_sz)))
}

pub async fn push_todo_image_if_configured(store: &Store, blob_file: &str, plain_bytes: &[u8]) {
    let cfg = store.live_config();
    let creds = store.live_credentials();
    if let (ResolveOutcome::Ready(dp), Ok(opt_key)) =
        (resolve_data_plane(&cfg, &creds), resolve_todo_image_key(store, &cfg))
    {
        if let Ok(Some(rec)) =
            push_single_todo_image_staged(store, &dp, &opt_key, blob_file, plain_bytes, false).await
        {
            let _ = store.record_data_plane_upload(
                &rec.local_key,
                &rec.remote_key,
                &rec.kind,
                &rec.blake3_hash,
                rec.byte_size,
                rec.encrypted,
            );
        }
    }
}

pub async fn hydrate_todo_image_on_demand(store: &Store, blob_file: &str) -> Option<Vec<u8>> {
    let cfg = store.live_config();
    let creds = store.live_credentials();
    let ResolveOutcome::Ready(dp) = resolve_data_plane(&cfg, &creds) else {
        return None;
    };
    let opt_key = resolve_todo_image_key(store, &cfg).ok()?;
    let hydrated = hydrate_single_todo_image(store, &dp, &opt_key, blob_file)
        .await
        .ok()
        .flatten();
    match hydrated {
        Some((plain, _)) => Some(plain),
        None => None,
    }
}

/// On-demand Layer 0 transcript session hydration when a user opens a cold/cross-replica session
/// in Daily View or runs `chaosfold dream read-transcript` before the periodic Data Plane loop runs.
pub async fn hydrate_transcript_session_on_demand(store: &Store, session_id: &str) -> usize {
    let chunks = store.list_transcript_chunks_for_sync().unwrap_or_default();
    let pending: Vec<_> = chunks
        .into_iter()
        .filter(|c| !c.indexed_local && c.session_id == session_id)
        .collect();
    if pending.is_empty() {
        return 0;
    }
    let cfg = store.live_config();
    let creds = store.live_credentials();
    let ResolveOutcome::Ready(dp) = resolve_data_plane(&cfg, &creds) else {
        return 0;
    };
    let tx_key: Option<[u8; 32]> = match cfg.data_plane.transcript_encryption {
        TranscriptEncryptionMode::Unset => return 0,
        TranscriptEncryptionMode::None => None,
        TranscriptEncryptionMode::XChaCha20Poly1305 => match load_key(store.home(), &cfg.sync) {
            Ok(k) => Some(k),
            Err(_) => return 0,
        },
    };
    let encrypted = tx_key.is_some();
    let mut hydrated_turns = 0usize;
    for chunk in pending {
        let remote_key = transcript_remote_key(
            &dp.key_prefix,
            &chunk.session_id,
            &chunk.chunk_id,
            &chunk.blake3_hash,
            encrypted,
        );
        let Ok(buf) = dp.op.read(&remote_key).await else {
            continue;
        };
        let wire_bytes = buf.to_vec();
        let plain_zst = match tx_key {
            Some(ref key) => match decrypt_segment(key, &remote_key, &wire_bytes) {
                Ok(p) => p,
                Err(_) => continue,
            },
            None => wire_bytes.clone(),
        };
        let Ok(turns) = store.hydrate_local_transcript_chunk(
            &chunk.chunk_id,
            &chunk.blob_rel_path,
            &chunk.blake3_hash,
            &plain_zst,
        ) else {
            continue;
        };
        let local_key =
            dp.upload_marker("transcript", &format!("{}:{}", chunk.chunk_id, remote_key));
        let _ = store.record_data_plane_upload(
            &local_key,
            &remote_key,
            "transcript_chunk",
            &chunk.blake3_hash,
            wire_bytes.len() as i64,
            encrypted,
        );
        hydrated_turns += turns;
    }
    hydrated_turns
}

pub fn data_plane_status(store: &Store) -> Result<DataPlaneStatusReport> {
    let cfg = store.live_config();
    let creds = store.live_credentials();
    let chunks = store.list_transcript_chunks_for_sync()?;
    let local_transcript_chunks = chunks.iter().filter(|c| c.indexed_local).count();
    let remote_unhydrated_chunks = chunks.iter().filter(|c| !c.indexed_local).count();
    let outcome = resolve_data_plane(&cfg, &creds);
    let (uploaded_objects, uploaded_bytes) = match &outcome {
        ResolveOutcome::Ready(dp) => {
            store.count_data_plane_uploads_for_destination(&dp.destination_id())?
        }
        _ => store.count_data_plane_uploads()?,
    };
    let encryption_key_ready = load_key(store.home(), &cfg.sync).is_ok();
    let transcript_encryption = cfg.data_plane.transcript_encryption.as_str().to_string();
    let transcript_decision_required = cfg.data_plane.sync_transcripts
        && cfg.data_plane.transcript_encryption == TranscriptEncryptionMode::Unset;

    match outcome {
        ResolveOutcome::LocalOnly => Ok(DataPlaneStatusReport {
            mode: cfg.data_plane.mode.clone(),
            configured: false,
            ready: false,
            provider: "local".into(),
            mount_name: String::new(),
            bucket: String::new(),
            root: String::new(),
            sync_transcripts: cfg.data_plane.sync_transcripts,
            transcript_encryption,
            transcript_decision_required,
            sync_tables: cfg.data_plane.sync_tables,
            encrypt_tables: cfg.data_plane.encrypt_tables,
            encryption_key_ready,
            max_cache_bytes: cfg.data_plane.max_cache_bytes(),
            local_transcript_chunks,
            remote_unhydrated_chunks,
            uploaded_objects,
            uploaded_bytes,
            detail: "Local-only data plane (configure [data_plane] mode = \"opendal\" to enable remote object-storage sync)".into(),
        }),
        ResolveOutcome::Unavailable {
            provider,
            mount_name,
            bucket,
            root,
            detail,
        } => Ok(DataPlaneStatusReport {
            mode: cfg.data_plane.mode.clone(),
            configured: true,
            ready: false,
            provider,
            mount_name,
            bucket,
            root,
            sync_transcripts: cfg.data_plane.sync_transcripts,
            transcript_encryption,
            transcript_decision_required,
            sync_tables: cfg.data_plane.sync_tables,
            encrypt_tables: cfg.data_plane.encrypt_tables,
            encryption_key_ready,
            max_cache_bytes: cfg.data_plane.max_cache_bytes(),
            local_transcript_chunks,
            remote_unhydrated_chunks,
            uploaded_objects,
            uploaded_bytes,
            detail,
        }),
        ResolveOutcome::Ready(dp) => Ok(DataPlaneStatusReport {
            mode: cfg.data_plane.mode.clone(),
            configured: true,
            ready: true,
            provider: dp.provider,
            mount_name: dp.mount_name,
            bucket: dp.bucket,
            root: dp.root,
            sync_transcripts: cfg.data_plane.sync_transcripts,
            transcript_encryption,
            transcript_decision_required,
            sync_tables: cfg.data_plane.sync_tables,
            encrypt_tables: cfg.data_plane.encrypt_tables,
            encryption_key_ready,
            max_cache_bytes: cfg.data_plane.max_cache_bytes(),
            local_transcript_chunks,
            remote_unhydrated_chunks,
            uploaded_objects,
            uploaded_bytes,
            detail: "Personal Data Plane ready".into(),
        }),
    }
}

fn preflight_rekey_completeness(
    store: &Store,
    cfg: &Config,
    do_transcripts: bool,
    do_tables: bool,
    do_todo_images: bool,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    if do_transcripts {
        let _ = resolve_transcript_sync_key(store, cfg)?;
        for chunk in store.list_transcript_chunks_for_sync()? {
            let blob_path = kernel_store::apply::safe_transcript_blob_path(
                store.data_store_dir(),
                &chunk.blob_rel_path,
            )
            .unwrap_or_default();
            if !chunk.indexed_local
                || read_verified_local_blob(&blob_path, &chunk.blake3_hash).is_none()
            {
                report.skipped_missing_blobs += 1;
                report.notes.push(format!(
                    "local transcript chunk {} {}; rekey preflight failed",
                    chunk.chunk_id,
                    blob_failure_reason(&blob_path)
                ));
            }
        }
    }

    if do_tables {
        let opt_key = resolve_table_sync_key(store, cfg)?;
        let all_assets = store.list_all_active_assets()?;
        let local_table_names: HashSet<String> = store
            .tables_db()
            .list_tables()?
            .into_iter()
            .map(|t| t.name)
            .collect();
        let mut need_key = false;

        for ast in &all_assets {
            if ast
                .provenance
                .get("table_snapshot_key")
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.is_empty())
            {
                let tbl_name = ast
                    .provenance
                    .get("table_name")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&ast.title);
                if !local_table_names.contains(tbl_name) {
                    report.skipped_missing_blobs += 1;
                    report.notes.push(format!(
                        "local crystallized table '{}' missing; rekey preflight failed",
                        tbl_name
                    ));
                    continue;
                }
                let prev_enc = ast
                    .provenance
                    .get("table_snapshot_encrypted")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                    || ast.remote_prefix.ends_with(".enc");
                need_key |= prev_enc || cfg.data_plane.encrypt_tables;
            } else if kernel_core::models::is_structured_data_uri(&ast.uri)
                && matches!(ast.kind.as_str(), "structured_dataset" | "structured_json")
            {
                let Some(vers) = ast
                    .provenance
                    .get("versions")
                    .and_then(|v| v.as_array())
                else {
                    continue;
                };
                for v_obj in vers.iter().filter_map(|v| v.as_object()) {
                    let ver_tag = v_obj
                        .get("version")
                        .and_then(|x| x.as_str())
                        .unwrap_or("v1");
                    let blob_hash = v_obj
                        .get("local_blob_sha256")
                        .and_then(|x| x.as_str())
                        .unwrap_or("");
                    let b3 = v_obj
                        .get("blake3")
                        .and_then(|x| x.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(blob_hash);
                    let blob_path = store.managed_blob_path(blob_hash);
                    if blob_hash.is_empty() || read_verified_local_blob(&blob_path, b3).is_none() {
                        report.skipped_missing_blobs += 1;
                        report.notes.push(format!(
                            "local artifact blob {} for {} ({}); rekey preflight failed",
                            blob_failure_reason(&blob_path),
                            ast.uri,
                            ver_tag
                        ));
                        continue;
                    }
                    let prev_enc = v_obj
                        .get("encrypted")
                        .and_then(|x| x.as_bool())
                        .unwrap_or(false);
                    need_key |= prev_enc || cfg.data_plane.encrypt_tables;
                }
            } else if ast.storage_mode == "managed" && ast.kind == "parquet_dataset" {
                let blob_hash = parquet_dataset_blob_hash(ast);
                let blob_path = store.managed_blob_path(blob_hash);
                if blob_hash.is_empty() || read_verified_local_blob(&blob_path, blob_hash).is_none()
                {
                    report.skipped_missing_blobs += 1;
                    report.notes.push(format!(
                        "local dataset blob {} for {}; rekey preflight failed",
                        blob_failure_reason(&blob_path),
                        ast.uri
                    ));
                    continue;
                }
                need_key |= parquet_dataset_is_encrypted(ast) || cfg.data_plane.encrypt_tables;
            }
        }
        if need_key {
            require_table_sync_key(&opt_key, "rekey tables/artifacts")?;
        }
    }

    if do_todo_images {
        let _ = resolve_todo_image_key(store, cfg)?;
        let mut check_blobs: Vec<String> = store
            .list_all_todos_in_scope(&ScopeFilter::All)?
            .into_iter()
            .flat_map(|t| t.attachments.into_iter().map(|a| a.blob_file))
            .collect();
        for (name, _) in collect_local_todo_image_files(store) {
            check_blobs.push(name);
        }
        let mut seen_blobs = HashSet::new();
        for bf in check_blobs {
            if !seen_blobs.insert(bf.clone()) {
                continue;
            }
            if let Some((p, _)) = store
                .todo_image_blob_path(&bf)
                .filter(|(p, _)| read_verified_local_blob(p, &bf[..64]).is_none())
            {
                report.skipped_missing_blobs += 1;
                report.notes.push(format!(
                    "local todo image {} {}; rekey preflight failed",
                    bf,
                    blob_failure_reason(&p)
                ));
            }
        }
    }

    Ok(())
}

struct PendingArtifactVersionPatch {
    ver_tag: String,
    blake3: String,
    remote_key: String,
    encrypted: bool,
}

struct PendingArtifactPatch {
    uri: String,
    versions: Vec<PendingArtifactVersionPatch>,
}

struct PendingCrystDatasetPatch {
    uri: String,
    expected_blob_hash: String,
    remote_key: String,
    encrypted: bool,
}

fn build_fresh_artifact_patch_op(
    store: &Store,
    dp: &ResolvedDataPlane,
    patch: &PendingArtifactPatch,
) -> Result<Option<(String, OpPayload)>> {
    let Some(latest) = store.get_asset(&patch.uri)? else {
        return Ok(None);
    };
    let Some((mut prov_obj, mut vers)) = latest.provenance.as_object().and_then(|o| {
        let v = o.get("versions")?.as_array()?.clone();
        Some((o.clone(), v))
    }) else {
        return Ok(None);
    };
    let mut matched_any = false;
    let mut latest_remote_key = latest.remote_prefix.clone();
    let mut latest_source_url = latest.source_url.clone();
    let mut latest_mount_name = latest.mount_name.clone();

    for vp in &patch.versions {
        for v_obj in vers.iter_mut().filter_map(|v| v.as_object_mut()) {
            let v_tag = v_obj.get("version").and_then(|x| x.as_str()).unwrap_or("");
            let v_b3 = v_obj
                .get("blake3")
                .and_then(|x| x.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| v_obj.get("local_blob_sha256").and_then(|x| x.as_str()))
                .unwrap_or("");
            if v_tag == vp.ver_tag && v_b3 == vp.blake3 {
                v_obj.insert("object_key".into(), json!(vp.remote_key));
                v_obj.insert("encrypted".into(), json!(vp.encrypted));
                matched_any = true;
                if vp.ver_tag == latest.current_version {
                    latest_remote_key = vp.remote_key.clone();
                    latest_source_url = format_data_plane_source_url(dp, &vp.remote_key);
                    latest_mount_name = dp.mount_name.clone();
                    prov_obj.insert("encrypted".into(), json!(vp.encrypted));
                }
            }
        }
    }
    if !matched_any {
        return Ok(None);
    }
    prov_obj.insert("versions".into(), Value::Array(vers));
    Ok(Some((
        latest.scope_id,
        OpPayload::AssetUpsert {
            id: latest.id,
            uri: latest.uri,
            title: latest.title,
            description: latest.description,
            kind: latest.kind,
            storage_mode: "managed".into(),
            source_url: latest_source_url,
            mount_name: latest_mount_name,
            remote_prefix: latest_remote_key,
            local_blob_sha256: latest.local_blob_sha256,
            mime_type: latest.mime_type,
            byte_size: latest.byte_size,
            object_count: latest.object_count,
            etag: latest.etag,
            schema: latest.schema,
            descriptor: latest.descriptor,
            current_version: latest.current_version,
            tags: latest.tags,
            derived_from: latest.derived_from,
            provenance: Value::Object(prov_obj),
            verification_status: latest.verification_status,
            timestamp: now_utc_rfc3339(),
        },
    )))
}

fn build_fresh_cryst_patch_op(
    store: &Store,
    dp: &ResolvedDataPlane,
    patch: &PendingCrystDatasetPatch,
) -> Result<Option<(String, OpPayload)>> {
    let Some(latest) = store.get_asset(&patch.uri)? else {
        return Ok(None);
    };
    if parquet_dataset_blob_hash(&latest) != patch.expected_blob_hash {
        return Ok(None);
    }
    let mut prov_obj = latest.provenance.as_object().cloned().unwrap_or_default();
    prov_obj.insert("encrypted".into(), json!(patch.encrypted));
    Ok(Some((
        latest.scope_id,
        OpPayload::AssetUpsert {
            id: latest.id,
            uri: latest.uri,
            title: latest.title,
            description: latest.description,
            kind: latest.kind,
            storage_mode: "managed".into(),
            source_url: format_data_plane_source_url(dp, &patch.remote_key),
            mount_name: dp.mount_name.clone(),
            remote_prefix: patch.remote_key.clone(),
            local_blob_sha256: patch.expected_blob_hash.clone(),
            mime_type: latest.mime_type,
            byte_size: latest.byte_size,
            object_count: latest.object_count,
            etag: latest.etag,
            schema: latest.schema,
            descriptor: latest.descriptor,
            current_version: latest.current_version,
            tags: latest.tags,
            derived_from: latest.derived_from,
            provenance: Value::Object(prov_obj),
            verification_status: latest.verification_status,
            timestamp: now_utc_rfc3339(),
        },
    )))
}

pub async fn sync_data_plane(
    store: &Store,
    req: DataPlaneSyncRequest,
) -> Result<DataPlaneSyncReport> {
    sync_data_plane_with_commit_lock(store, req, None).await
}

async fn sync_data_plane_with_commit_lock(
    store: &Store,
    req: DataPlaneSyncRequest,
    commit_lock: Option<&AsyncMutex<()>>,
) -> Result<DataPlaneSyncReport> {
    let cfg = store.live_config();
    let creds = store.live_credentials();
    let now = now_utc_rfc3339();

    let dp = match resolve_data_plane(&cfg, &creds) {
        ResolveOutcome::LocalOnly => {
            if req.rekey {
                return Err(anyhow!(
                    "cannot run --rekey when data_plane.mode is 'local'; configure [data_plane] mode = \"opendal\" first"
                ));
            }
            return Ok(DataPlaneSyncReport {
                synced_at: now,
                skipped: true,
                notes: vec!["data_plane.mode is 'local'; nothing to sync".into()],
                ..Default::default()
            });
        }
        ResolveOutcome::Unavailable { detail, .. } => return Err(anyhow!(detail)),
        ResolveOutcome::Ready(dp) => dp,
    };

    let do_transcripts = req.sync_transcripts.unwrap_or(cfg.data_plane.sync_transcripts);
    let do_tables = req.sync_tables.unwrap_or(cfg.data_plane.sync_tables);
    let do_todo_images = req.sync_todo_images.unwrap_or_else(|| {
        !(req.sync_transcripts == Some(true) && req.sync_tables == Some(false))
            && !(req.sync_tables == Some(true) && req.sync_transcripts == Some(false))
    });
    let mut report = DataPlaneSyncReport {
        synced_at: now,
        ..Default::default()
    };

    if req.rekey {
        preflight_rekey_completeness(
            store,
            &cfg,
            do_transcripts,
            do_tables,
            do_todo_images,
            &mut report,
        )?;
        if report.skipped_missing_blobs > 0 {
            report.incomplete = true;
            return Ok(report);
        }
    }

    let mut pending_uploads: Vec<PendingUploadRecord> = Vec::new();
    let mut pending_ops: Vec<(String, OpPayload)> = Vec::new();
    let mut pending_artifact_patches: Vec<PendingArtifactPatch> = Vec::new();
    let mut pending_cryst_patches: Vec<PendingCrystDatasetPatch> = Vec::new();
    let mut synced_tables: Vec<(String, String, i64)> = Vec::new();

    let work_res = sync_data_plane_work(
        store,
        &cfg,
        &dp,
        req.rekey,
        do_transcripts,
        do_tables,
        do_todo_images,
        &mut pending_uploads,
        &mut pending_ops,
        &mut pending_artifact_patches,
        &mut pending_cryst_patches,
        &mut synced_tables,
        &mut report,
    )
    .await;
    work_res?;

    // Phase 2 commit: hold data_put_lock only for the fast local re-read + commit_ops window so
    // background sweep uploads can NEVER roll back a concurrently committed `data put v2`,
    // and commit Control Plane pointers BEFORE recording local upload markers.
    let _commit_guard = match commit_lock {
        Some(lk) => Some(lk.lock().await),
        None => None,
    };
    for patch in &pending_artifact_patches {
        pending_ops.extend(build_fresh_artifact_patch_op(store, &dp, patch)?);
    }
    for patch in &pending_cryst_patches {
        pending_ops.extend(build_fresh_cryst_patch_op(store, &dp, patch)?);
    }
    let mut ops_by_scope: std::collections::BTreeMap<String, Vec<OpPayload>> =
        std::collections::BTreeMap::new();
    for (scope_id, op) in pending_ops {
        ops_by_scope.entry(scope_id).or_default().push(op);
    }
    for (scope_id, ops) in ops_by_scope {
        store.commit_ops(ActorRef::default(), Some(&scope_id), ops)?;
    }
    drop(_commit_guard);
    for rec in pending_uploads {
        let up_res = store.record_data_plane_upload(
            &rec.local_key,
            &rec.remote_key,
            &rec.kind,
            &rec.blake3_hash,
            rec.byte_size,
            rec.encrypted,
        );
        up_res?;
    }
    for (tbl_name, content_hash, snap_gen) in synced_tables {
        store
            .tables_db()
            .mark_table_synced(&tbl_name, &content_hash, snap_gen)?;
    }

    report.incomplete = report.skipped_missing_blobs > 0;
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
async fn sync_data_plane_work(
    store: &Store,
    cfg: &Config,
    dp: &ResolvedDataPlane,
    rekey: bool,
    do_transcripts: bool,
    do_tables: bool,
    do_todo_images: bool,
    pending_uploads: &mut Vec<PendingUploadRecord>,
    pending_ops: &mut Vec<(String, OpPayload)>,
    pending_artifact_patches: &mut Vec<PendingArtifactPatch>,
    pending_cryst_patches: &mut Vec<PendingCrystDatasetPatch>,
    synced_tables: &mut Vec<(String, String, i64)>,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    // 1. Explicit-consent Layer 0 transcript chunk push & hydration:
    //    - `unset` (default): never silently generate sync.key or upload; ask user to choose
    //      passphrase/keyfile encryption (`xchacha20poly1305`) or explicit plaintext (`none`).
    //    - `xchacha20poly1305`: fail-closed XChaCha20-Poly1305 encryption with sync key.
    //    - `none`: explicit plaintext ZSTD storage on the user's private bucket (no sync.key required).
    if do_transcripts {
        let tx_key = resolve_transcript_sync_key(store, cfg)?;
        let encrypted = tx_key.is_some();
        let chunks = store.list_transcript_chunks_for_sync()?;
        for chunk in chunks {
            let remote_key = transcript_remote_key(
                &dp.key_prefix,
                &chunk.session_id,
                &chunk.chunk_id,
                &chunk.blake3_hash,
                encrypted,
            );
            let local_key =
                dp.upload_marker("transcript", &format!("{}:{}", chunk.chunk_id, remote_key));
            if chunk.indexed_local {
                if !rekey && store.is_data_plane_uploaded(&local_key)? {
                    continue;
                }
                let blob_path = kernel_store::apply::safe_transcript_blob_path(
                    store.data_store_dir(),
                    &chunk.blob_rel_path,
                )
                .unwrap_or_default();
                let Some(plain_zst) = read_verified_local_blob(&blob_path, &chunk.blake3_hash)
                else {
                    report.skipped_missing_blobs += 1;
                    report.notes.push(format!(
                        "local transcript chunk {} {}; skipped push",
                        chunk.chunk_id,
                        blob_failure_reason(&blob_path)
                    ));
                    continue;
                };
                let wire = if let Some(ref key) = tx_key {
                    encrypt_segment(key, &remote_key, &plain_zst)?
                } else {
                    plain_zst
                };
                let sz = wire.len() as i64;
                // Write-ahead intent: durably record remote ownership BEFORE uploading so neither a
                // later sync error nor an abrupt crash/SIGKILL can strand an untracked remote copy.
                let intent_res = store.commit_ops(
                    ActorRef::default(),
                    None,
                    vec![OpPayload::TranscriptRemoteObjectRecorded {
                        session_id: chunk.session_id,
                        chunk_id: chunk.chunk_id,
                        destination_id: dp.destination_id(),
                        remote_key: remote_key.clone(),
                        blake3_hash: chunk.blake3_hash.clone(),
                        encrypted,
                        timestamp: now_utc_rfc3339(),
                    }],
                );
                intent_res?;
                dp.op.write(&remote_key, wire).await?;
                pending_uploads.push(PendingUploadRecord {
                    local_key,
                    remote_key,
                    kind: "transcript_chunk".into(),
                    blake3_hash: chunk.blake3_hash,
                    byte_size: sz,
                    encrypted,
                });
                report.transcripts_pushed += 1;
                report.bytes_uploaded += sz;
            } else {
                let wire_bytes = match dp.op.read(&remote_key).await {
                    Ok(buf) => buf.to_vec(),
                    Err(e) if e.kind() == opendal::ErrorKind::NotFound => {
                        report.skipped_missing_blobs += 1;
                        report.notes.push(format!(
                            "remote transcript chunk {} not yet uploaded at {}",
                            chunk.chunk_id, remote_key
                        ));
                        continue;
                    }
                    Err(e) => return Err(e.into()),
                };
                report.bytes_downloaded += wire_bytes.len() as i64;
                let plain_zst = if let Some(ref key) = tx_key {
                    decrypt_segment(key, &remote_key, &wire_bytes)?
                } else {
                    wire_bytes.clone()
                };
                let turns_res = store.hydrate_local_transcript_chunk(
                    &chunk.chunk_id,
                    &chunk.blob_rel_path,
                    &chunk.blake3_hash,
                    &plain_zst,
                );
                let turns = turns_res?;
                let rec = store.record_data_plane_upload(
                    &local_key,
                    &remote_key,
                    "transcript_chunk",
                    &chunk.blake3_hash,
                    wire_bytes.len() as i64,
                    encrypted,
                );
                rec?;
                report.transcripts_hydrated += 1;
                report.turns_hydrated += turns;
            }
        }
    }

    // 2. Crystallized tables.db snapshot pull-then-push (default plaintext, opt-in XChaCha20)
    if do_tables {
        let opt_key = resolve_table_sync_key(store, cfg)?;

        let all_assets = store.list_all_active_assets()?;
        let mut local_table_names: HashSet<String> = store
            .tables_db()
            .list_tables()?
            .into_iter()
            .map(|t| t.name)
            .collect();

        // 2a. Pull newer crystallized table snapshots published by other devices FIRST
        for ast in &all_assets {
            let Some(snap_key) = ast
                .provenance
                .get("table_snapshot_key")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(snap_hash) = ast
                .provenance
                .get("table_snapshot_blake3")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let tbl_name = ast
                .provenance
                .get("table_name")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(&ast.title);
            let encrypted = ast
                .provenance
                .get("table_snapshot_encrypted")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
                || snap_key.ends_with(".enc");
            let ext = if encrypted { "json.zst.enc" } else { "json.zst" };
            let push_marker =
                dp.upload_marker("table_push", &format!("{}:{}:{}", tbl_name, snap_hash, ext));
            let pull_marker =
                dp.upload_marker("table_pull", &format!("{}:{}:{}", tbl_name, snap_hash, ext));
            let import_precond = if local_table_names.contains(tbl_name) {
                if rekey
                    || store.is_data_plane_uploaded(&push_marker)?
                    || store.is_data_plane_uploaded(&pull_marker)?
                {
                    continue;
                }
                let local_snap = store.tables_db().export_table_snapshot(tbl_name)?;
                let local_raw = serde_json::to_vec(&local_snap)?;
                let local_compressed = zstd::encode_all(local_raw.as_slice(), 3)?;
                let local_hash = blake3::hash(&local_compressed).to_hex().to_string();
                let sync_meta = store.tables_db().get_table_sync_meta(tbl_name)?;
                if local_hash == snap_hash {
                    if dp.op.stat(snap_key).await.is_ok() {
                        let cur_gen = sync_meta.map(|m| m.local_gen).unwrap_or(1);
                        store.tables_db().mark_table_synced(tbl_name, snap_hash, cur_gen)?;
                        store.record_data_plane_upload(
                            &pull_marker,
                            snap_key,
                            "table_pull",
                            snap_hash,
                            local_compressed.len() as i64,
                            encrypted,
                        )?;
                    }
                    continue;
                }
                let Some(meta) = sync_meta.filter(|m| {
                    !m.local_dirty
                        && !m.base_snapshot_blake3.is_empty()
                        && m.base_snapshot_blake3 == local_hash
                }) else {
                    report.notes.push(format!(
                        "preserved unsynchronized local edits in table '{}' (local {} vs remote {}); skipped destructive pull",
                        tbl_name,
                        &local_hash[..12],
                        &snap_hash[..12.min(snap_hash.len())]
                    ));
                    continue;
                };
                TableImportPrecondition::MustMatchClean {
                    expected_gen: meta.local_gen,
                    expected_base_blake3: meta.base_snapshot_blake3,
                }
            } else {
                TableImportPrecondition::MustNotExist
            };
            let read_res = dp.op.read(snap_key).await;
            if local_table_names.contains(tbl_name)
                && read_res
                    .as_ref()
                    .is_err_and(|e| e.kind() == opendal::ErrorKind::NotFound)
            {
                continue;
            }
            let wire_bytes = read_res?.to_vec();
            report.bytes_downloaded += wire_bytes.len() as i64;
            let compressed = if encrypted {
                let k = require_table_sync_key(&opt_key, &format!("table snapshot '{}'", snap_key))?;
                decrypt_segment(k, snap_key, &wire_bytes)?
            } else {
                wire_bytes
            };
            let actual_hash = blake3::hash(&compressed).to_hex().to_string();
            if actual_hash != snap_hash {
                return Err(anyhow!(
                    "table snapshot '{}' BLAKE3 mismatch: expected {}, got {}",
                    snap_key,
                    snap_hash,
                    actual_hash
                ));
            }
            let json_bytes = zstd::decode_all(compressed.as_slice())?;
            let snapshot: Value = serde_json::from_slice(&json_bytes)?;
            let imported = store.tables_db().import_table_snapshot_checked(
                &snapshot,
                Some(snap_hash),
                &import_precond,
            )?;
            if imported.is_none() {
                report.notes.push(format!(
                    "preserved concurrent local edits in table '{}' during remote pull",
                    tbl_name
                ));
                continue;
            }
            let pull_rec = store.record_data_plane_upload(
                &pull_marker,
                snap_key,
                "table_pull",
                snap_hash,
                compressed.len() as i64,
                encrypted,
            );
            pull_rec?;
            local_table_names.insert(tbl_name.to_string());
            report.tables_pulled += 1;
        }

        // 2b. Push local crystallized tables whose content hash, prefix, or encryption hasn't been synced yet
        let expected_tbl_base = format!("{}tables/", dp.key_prefix);
        let existing_tables = store.tables_db().list_tables()?;
        for tbl in &existing_tables {
            let snap_gen = store
                .tables_db()
                .get_table_sync_meta(&tbl.name)?
                .map(|m| m.local_gen)
                .unwrap_or(1);
            let snap = store.tables_db().export_table_snapshot(&tbl.name)?;
            let raw_json = serde_json::to_vec(&snap)?;
            let compressed = zstd::encode_all(raw_json.as_slice(), 3)?;
            let content_hash = blake3::hash(&compressed).to_hex().to_string();
            let uri = format!("table://crystallized/{}", tbl.name);
            let existing_ast = all_assets.iter().find(|a| a.uri == uri);
            let prev_enc = existing_ast.is_some_and(|a| {
                a.provenance
                    .get("table_snapshot_encrypted")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                    || a.remote_prefix.ends_with(".enc")
            });
            let want_enc = prev_enc || cfg.data_plane.encrypt_tables;
            let ext = if want_enc { "json.zst.enc" } else { "json.zst" };
            let push_marker =
                dp.upload_marker("table_push", &format!("{}:{}:{}", tbl.name, content_hash, ext));
            let pull_marker =
                dp.upload_marker("table_pull", &format!("{}:{}:{}", tbl.name, content_hash, ext));
            let prefix_matches = existing_ast.is_some_and(|a| {
                a.remote_prefix.starts_with(&expected_tbl_base)
                    && a.remote_prefix.ends_with(".enc") == want_enc
            });
            if !rekey
                && prefix_matches
                && (store.is_data_plane_uploaded(&push_marker)?
                    || store.is_data_plane_uploaded(&pull_marker)?)
            {
                continue;
            }
            let remote_key = format!(
                "{}tables/{}/{}-{}.{}",
                dp.key_prefix,
                tbl.name,
                ulid::Ulid::new(),
                &content_hash[..16],
                ext
            );
            let wire_res = encrypt_if_needed(
                &opt_key,
                want_enc,
                &remote_key,
                &compressed,
                &format!("table '{}'", tbl.name),
            );
            let wire_bytes = wire_res?;
            let sz = wire_bytes.len() as i64;
            dp.op.write(&remote_key, wire_bytes).await?;
            pending_uploads.push(PendingUploadRecord {
                local_key: push_marker,
                remote_key: remote_key.clone(),
                kind: "table_snapshot".into(),
                blake3_hash: content_hash.clone(),
                byte_size: sz,
                encrypted: want_enc,
            });
            synced_tables.push((tbl.name.clone(), content_hash.clone(), snap_gen));

            // Stage immutable snapshot pointer in Control Plane assets table (committed after all writes succeed)
            let asset_id = existing_ast
                .map(|a| a.id.clone())
                .unwrap_or_else(|| format!("ast_{}", ulid::Ulid::new()));
            let mut prov_obj = existing_ast
                .and_then(|a| a.provenance.as_object().cloned())
                .unwrap_or_default();
            prov_obj.insert("table_name".into(), json!(tbl.name));
            prov_obj.insert("table_snapshot_key".into(), json!(remote_key));
            prov_obj.insert("table_snapshot_blake3".into(), json!(content_hash));
            prov_obj.insert("table_snapshot_encrypted".into(), json!(want_enc));
            prov_obj.insert("data_plane_bucket".into(), json!(dp.bucket));
            let prov = Value::Object(prov_obj);
            let desc = existing_ast
                .map(|a| a.descriptor.clone())
                .unwrap_or_else(|| AssetDescriptor {
                    virtual_path: "Crystallized/Tables".into(),
                    catalog_status: "cataloged".into(),
                    ..Default::default()
                });
            let source_url = format_data_plane_source_url(dp, &remote_key);
            let op = OpPayload::AssetUpsert {
                id: asset_id,
                uri,
                title: tbl.name.clone(),
                description: format!(
                    "Crystallized SQLite table '{}' ({} rows, synced to personal data plane)",
                    tbl.name, tbl.row_count
                ),
                kind: "crystallized_table".into(),
                storage_mode: "managed".into(),
                source_url,
                mount_name: dp.mount_name.clone(),
                remote_prefix: remote_key,
                local_blob_sha256: String::new(),
                mime_type: "application/json".into(),
                byte_size: sz,
                object_count: 1,
                etag: content_hash[..16].to_string(),
                schema: json!({
                    "columns": tbl.columns,
                    "row_count": tbl.row_count,
                }),
                descriptor: desc,
                current_version: format!("v-{}", &content_hash[..8]),
                tags: vec!["crystallized".into(), "table".into()],
                derived_from: Vec::new(),
                provenance: prov,
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            };
            pending_ops.push(("personal".into(), op));
            report.tables_pushed += 1;
            report.bytes_uploaded += sz;
        }

        // 2c. Sweep-push any locally authored `data://` structured artifacts (`structured_dataset` / `structured_json`)
        let expected_art_base = format!("{}artifacts/", dp.key_prefix);
        for ast in &all_assets {
            if !kernel_core::models::is_structured_data_uri(&ast.uri)
                || !matches!(ast.kind.as_str(), "structured_dataset" | "structured_json")
            {
                continue;
            }
            let Some(vers) = ast
                .provenance
                .as_object()
                .and_then(|o| o.get("versions")?.as_array())
            else {
                continue;
            };
            let ext = if ast.kind == "structured_json" {
                "json"
            } else {
                "parquet"
            };
            let rel_base = kernel_core::models::strip_structured_data_scheme(&ast.uri)
                .unwrap_or(&ast.uri);
            let mut version_patches: Vec<PendingArtifactVersionPatch> = Vec::new();

            for v_obj in vers.iter().filter_map(|v| v.as_object()) {
                let ver_tag = v_obj
                    .get("version")
                    .and_then(|x| x.as_str())
                    .unwrap_or("v1")
                    .to_string();
                let blob_hash = v_obj
                    .get("local_blob_sha256")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let b3 = v_obj
                    .get("blake3")
                    .and_then(|x| x.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&blob_hash)
                    .to_string();
                let existing_obj_key = v_obj
                    .get("object_key")
                    .and_then(|x| x.as_str())
                    .filter(|s| !s.is_empty());
                let prev_enc = v_obj
                    .get("encrypted")
                    .and_then(|x| x.as_bool())
                    .unwrap_or(false);
                // Monotonic encryption: never downgrade encrypted versions, and always honor `encrypt_tables=true`
                let want_enc = prev_enc || cfg.data_plane.encrypt_tables;
                let prefix_matches = existing_obj_key
                    .map(|k| k.starts_with(&expected_art_base) && k.ends_with(".enc") == want_enc)
                    .unwrap_or(false);
                let remote_key = if !rekey && prefix_matches {
                    existing_obj_key.expect("prefix_matches implies Some").to_string()
                } else {
                    format!(
                        "{}artifacts/{}/{}-{}.{}{}",
                        dp.key_prefix,
                        rel_base,
                        ver_tag,
                        &b3[..16.min(b3.len())],
                        ext,
                        if want_enc { ".enc" } else { "" }
                    )
                };
                let marker = dp.upload_marker("data_artifact", &format!("{}:{}", ast.uri, remote_key));
                if !rekey && prefix_matches && store.is_data_plane_uploaded(&marker)? {
                    continue;
                }
                let blob_path = store.managed_blob_path(&blob_hash);
                let Some(plain) = (!blob_hash.is_empty())
                    .then(|| read_verified_local_blob(&blob_path, &b3))
                    .flatten()
                else {
                    report.skipped_missing_blobs += 1;
                    report.notes.push(format!(
                        "local artifact blob {} for {} ({}); skipped push",
                        blob_failure_reason(&blob_path),
                        ast.uri,
                        ver_tag
                    ));
                    continue;
                };
                let wire_res = encrypt_if_needed(
                    &opt_key,
                    want_enc,
                    &remote_key,
                    &plain,
                    &format!("artifact '{}' ({})", ast.uri, ver_tag),
                );
                let wire = wire_res?;
                let sz = wire.len() as i64;
                dp.op.write(&remote_key, wire).await?;
                pending_uploads.push(PendingUploadRecord {
                    local_key: marker,
                    remote_key: remote_key.clone(),
                    kind: ast.kind.clone(),
                    blake3_hash: b3.clone(),
                    byte_size: sz,
                    encrypted: want_enc,
                });
                report.tables_pushed += 1;
                report.bytes_uploaded += sz;
                version_patches.push(PendingArtifactVersionPatch {
                    ver_tag,
                    blake3: b3,
                    remote_key,
                    encrypted: want_enc,
                });
            }

            if !version_patches.is_empty() {
                pending_artifact_patches.push(PendingArtifactPatch {
                    uri: ast.uri.clone(),
                    versions: version_patches,
                });
            }
        }

        // 2d. Sweep-push managed `parquet_dataset` (`dataset://crystallized/*`) assets
        let expected_cryst_base = format!("{}crystallized/", dp.key_prefix);
        for ast in &all_assets {
            if ast.storage_mode != "managed" || ast.kind != "parquet_dataset" {
                continue;
            }
            let blob_hash = parquet_dataset_blob_hash(ast).to_string();
            let prev_enc = parquet_dataset_is_encrypted(ast);
            let want_enc = prev_enc || cfg.data_plane.encrypt_tables;
            let prefix_matches = !ast.remote_prefix.is_empty()
                && ast.remote_prefix.starts_with(&expected_cryst_base)
                && ast.remote_prefix.ends_with(".enc") == want_enc;
            let slug = ast
                .uri
                .strip_prefix("dataset://crystallized/")
                .unwrap_or(&ast.title);
            let ver_tag = if ast.current_version.is_empty() { "v1" } else { ast.current_version.as_str() };
            let remote_key = if !rekey && prefix_matches {
                ast.remote_prefix.clone()
            } else {
                format!(
                    "{}crystallized/{}/{}-{}.parquet{}",
                    dp.key_prefix,
                    slug,
                    ver_tag,
                    &blob_hash[..16.min(blob_hash.len())],
                    if want_enc { ".enc" } else { "" }
                )
            };
            let marker = dp.upload_marker("crystallized", &format!("{}:{}", ast.uri, remote_key));
            if !rekey && prefix_matches && store.is_data_plane_uploaded(&marker)? {
                continue;
            }
            let blob_path = store.managed_blob_path(&blob_hash);
            let Some(plain) = (!blob_hash.is_empty())
                .then(|| read_verified_local_blob(&blob_path, &blob_hash))
                .flatten()
            else {
                report.skipped_missing_blobs += 1;
                report.notes.push(format!(
                    "local dataset blob {} for {}; skipped push",
                    blob_failure_reason(&blob_path),
                    ast.uri
                ));
                continue;
            };
            let wire_res = encrypt_if_needed(
                &opt_key,
                want_enc,
                &remote_key,
                &plain,
                &format!("dataset '{}'", ast.uri),
            );
            let wire = wire_res?;
            let sz = wire.len() as i64;
            dp.op.write(&remote_key, wire).await?;
            pending_uploads.push(PendingUploadRecord {
                local_key: marker,
                remote_key: remote_key.clone(),
                kind: "crystallized_parquet".into(),
                blake3_hash: blob_hash.clone(),
                byte_size: sz,
                encrypted: want_enc,
            });
            report.tables_pushed += 1;
            report.bytes_uploaded += sz;
            pending_cryst_patches.push(PendingCrystDatasetPatch {
                uri: ast.uri.clone(),
                expected_blob_hash: blob_hash,
                remote_key,
                encrypted: want_enc,
            });
        }
    }

    // 3. Content-addressed Todo image blobs (synced via Data Plane `todo_images/`, never registered in `assets`)
    if do_todo_images {
        let opt_img_key = resolve_todo_image_key(store, cfg)?;
        for (bf, path) in collect_local_todo_image_files(store) {
            let Some(bytes) = read_verified_local_blob(&path, &bf[..64]) else {
                report.skipped_missing_blobs += 1;
                report.notes.push(format!(
                    "local todo image {} corrupted (BLAKE3 mismatch); skipped push",
                    bf
                ));
                continue;
            };
            let push_res =
                push_single_todo_image_staged(store, dp, &opt_img_key, &bf, &bytes, rekey).await;
            if let Some(rec) = push_res? {
                report.todo_images_pushed += 1;
                report.bytes_uploaded += rec.byte_size;
                pending_uploads.push(rec);
            }
        }

        let all_todos = store.list_all_todos_in_scope(&ScopeFilter::All)?;
        let mut seen_blobs = HashSet::new();
        for todo in all_todos {
            for att in todo.attachments {
                let bf = att.blob_file;
                if !seen_blobs.insert(bf.clone()) {
                    continue;
                }
                let Some((local_path, _)) = store.todo_image_blob_path(&bf) else {
                    continue;
                };
                if local_path.is_file() {
                    continue;
                }
                let hyd_res = hydrate_single_todo_image(store, dp, &opt_img_key, &bf).await;
                match hyd_res? {
                    Some((_, dl_sz)) => {
                        report.todo_images_hydrated += 1;
                        report.bytes_downloaded += dl_sz;
                    }
                    None => {
                        report.skipped_missing_blobs += 1;
                        report.notes.push(format!(
                            "remote todo image {} not yet uploaded",
                            bf
                        ));
                    }
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kernel_core::config::{DataPlaneConfig, MountConfig, MountCredentials};
    use kernel_store::tables_db::ColumnDef;
    use kernel_store::OpLogManager;
    use kernel_sync::crypto::{generate_key_bytes, resolve_key_path, write_key_file};
    use serde_json::Map;
    use tempfile::tempdir;

    fn mk_mount(backend: &str, bucket: &str, region: &str, endpoint: &str) -> MountConfig {
        MountConfig {
            backend: backend.into(),
            bucket: bucket.into(),
            region: region.into(),
            endpoint: endpoint.into(),
            access_mode: "read_write".into(),
            ..MountConfig::default()
        }
    }

    fn write_config(home: &std::path::Path, cfg: &Config) {
        cfg.save(home).unwrap();
    }

    #[tokio::test]
    async fn data_plane_status_resolution_covers_local_cloud_providers_and_errors() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let rt = DataPlaneRuntime::default();

        // 1. Default local mode
        let st = rt.status(&store).unwrap();
        assert!(!st.configured);
        assert!(!st.ready);
        assert_eq!(st.provider, "local");
        let noop = rt
            .sync(Arc::new(Store::open(dir.path()).unwrap()), DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert!(noop.skipped);

        // Rekey against local-only data_plane must fail cleanly rather than reporting skipped
        assert!(rt
            .sync(
                Arc::new(Store::open(dir.path()).unwrap()),
                DataPlaneSyncRequest {
                    rekey: true,
                    ..Default::default()
                }
            )
            .await
            .is_err());

        // 2. mode=opendal without mount or sync.opendal -> unavailable
        let mut cfg = Config::default();
        cfg.data_plane = DataPlaneConfig {
            mode: "opendal".into(),
            share_sync_opendal: false,
            ..Default::default()
        };
        write_config(dir.path(), &cfg);
        assert!(!data_plane_status(&store).unwrap().ready);
        assert!(sync_data_plane(&store, DataPlaneSyncRequest::default())
            .await
            .is_err());

        // 3. Unknown mount_name
        cfg.data_plane.mount_name = "missing_mount".into();
        write_config(dir.path(), &cfg);
        assert!(data_plane_status(&store)
            .unwrap()
            .detail
            .contains("not found"));

        // 4. Unsupported provider + empty fs root
        cfg.mounts.insert("bad".into(), mk_mount("ftp", "", "", ""));
        cfg.data_plane.mount_name = "bad".into();
        write_config(dir.path(), &cfg);
        assert!(data_plane_status(&store)
            .unwrap()
            .detail
            .contains("unsupported"));

        cfg.mounts
            .insert("fs_empty".into(), mk_mount("fs", "", "", ""));
        cfg.data_plane.mount_name = "fs_empty".into();
        cfg.data_plane.root = String::new();
        write_config(dir.path(), &cfg);
        assert!(!data_plane_status(&store).unwrap().ready);

        // 5. S3 / R2 provider resolution (missing creds -> unavailable; valid creds + virtual_host_style/disable_if_match -> ready)
        for (name, backend, region, endpoint, vhost, no_if_match) in [
            ("m_s3", "s3", "us-west-2", "https://s3.example.com", false, false),
            ("m_s3_default_ep", "s3", "us-east-1", "", false, false),
            ("m_r2_vhost", "r2", "auto", "https://storage.example.com", true, true),
        ] {
            let mut m = mk_mount(backend, "test-bucket-123", region, endpoint);
            m.virtual_host_style = vhost;
            m.disable_write_with_if_match = no_if_match;
            cfg.mounts.insert(name.into(), m);
            cfg.data_plane.mount_name = name.into();
            cfg.data_plane.root = "/cf/".into();
            write_config(dir.path(), &cfg);

            // Without credentials -> unavailable
            let missing = data_plane_status(&store).unwrap();
            assert!(!missing.ready);

            // With credentials.toml -> ready
            let mut creds = CredentialsFile::default();
            creds.mounts.insert(
                name.into(),
                MountCredentials {
                    region: region.into(),
                    endpoint: endpoint.into(),
                    access_key_id: "test-access-key-id".into(),
                    secret_access_key: "SECRET_DUMMY".into(),
                },
            );
            creds.save_secure(dir.path()).unwrap();
            let ok_st = data_plane_status(&store).unwrap();
            assert!(ok_st.ready, "expected ready for {name}: {}", ok_st.detail);
            let resolved_dp = resolve_ready_data_plane(&store).unwrap();
            assert_eq!(resolved_dp.destination_id().len(), 16);
            if name == "m_s3" {
                let mut alt_dp = resolved_dp;
                let id_a = alt_dp.destination_id();
                alt_dp.endpoint = "https://other-s3.example.com".into();
                assert_ne!(
                    id_a,
                    alt_dp.destination_id(),
                    "cloud destination_id must include effective endpoint"
                );
            }
            fs::remove_file(dir.path().join("credentials.toml")).unwrap();
        }

        // S3 empty bucket branch
        cfg.mounts
            .insert("m_s3_nobkt".into(), mk_mount("s3", "", "", ""));
        cfg.data_plane.mount_name = "m_s3_nobkt".into();
        write_config(dir.path(), &cfg);
        assert!(!data_plane_status(&store).unwrap().ready);

        // share_sync_opendal fallback using fs
        let shared_root = dir.path().join("shared_dp");
        cfg.data_plane.mount_name = String::new();
        cfg.data_plane.share_sync_opendal = true;
        cfg.data_plane.root = String::new();
        cfg.sync.opendal.provider = "fs".into();
        cfg.sync.opendal.root = shared_root.to_string_lossy().to_string();
        write_config(dir.path(), &cfg);
        let shared_st = data_plane_status(&store).unwrap();
        assert!(shared_st.ready);
        assert_eq!(shared_st.mount_name, "sync_opendal");
        assert!(shared_root.join(".tmp").is_dir());

        // Guardrails: missing mount sentinel or missing parent directory fails closed!
        cfg.sync.opendal.mount_sentinel = ".cf-mounted".into();
        write_config(dir.path(), &cfg);
        assert!(!data_plane_status(&store).unwrap().ready);
        std::fs::write(shared_root.join(".cf-mounted"), b"ok").unwrap();
        assert!(data_plane_status(&store).unwrap().ready);

        cfg.sync.opendal.mount_sentinel = String::new();
        let unmounted_nested = dir.path().join("disconnected_nas/sub_dp");
        cfg.sync.opendal.root = unmounted_nested.to_string_lossy().to_string();
        write_config(dir.path(), &cfg);
        assert!(!data_plane_status(&store).unwrap().ready);
        assert!(!dir.path().join("disconnected_nas").exists());

        assert_eq!(normalize_key_prefix(""), "");
        assert_eq!(normalize_key_prefix("/a/b/"), "a/b/");
    }

    #[tokio::test]
    async fn two_replica_encrypted_transcript_and_table_sync_roundtrip() {
        let remote_bucket = tempdir().unwrap();
        let home_a = tempdir().unwrap();
        let home_b = tempdir().unwrap();

        let make_cfg = |encrypt_tables: bool| {
            let mut cfg = Config::default();
            cfg.mounts.insert(
                "personal_storage".into(),
                mk_mount("fs", "demo-storage", "", ""),
            );
            cfg.data_plane = DataPlaneConfig {
                mode: "opendal".into(),
                mount_name: "personal_storage".into(),
                root: remote_bucket.path().to_string_lossy().to_string(),
                mount_sentinel: String::new(),
                share_sync_opendal: false,
                sync_transcripts: true,
                transcript_encryption: TranscriptEncryptionMode::XChaCha20Poly1305,
                sync_tables: true,
                encrypt_tables,
                max_cache_gb: 2,
            };
            cfg
        };

        write_config(home_a.path(), &make_cfg(false));
        write_config(home_b.path(), &make_cfg(false));

        let store_a = Store::open(home_a.path()).unwrap();
        let store_b = Store::open(home_b.path()).unwrap();

        // Replica A ingests a real transcript file + creates a crystallized table
        let transcript_src = home_a.path().join("session.jsonl");
        fs::write(
            &transcript_src,
            concat!(
                "{\"role\":\"user\",\"timestamp\":\"2026-01-18T01:00:00Z\",\"content\":\"We decided to use DataFusion for analytical SQL\"}\n",
                "{\"role\":\"assistant\",\"timestamp\":\"2026-01-18T01:00:05Z\",\"content\":\"Recorded decision: embedded Apache DataFusion.\"}\n"
            ),
        )
        .unwrap();
        let ingest = store_a
            .ingest_transcript_file(
                &transcript_src,
                "generic",
                Some("ses_cross_device"),
                None,
                "/tmp/repo",
                "/tmp/repo",
                ActorRef::default(),
            )
            .unwrap();
        assert!(!ingest.skipped);
        assert_eq!(ingest.new_turns, 2);

        store_a
            .tables_db()
            .create_table(
                "service_scores",
                &[
                    ColumnDef {
                        name: "service".into(),
                        col_type: "TEXT".into(),
                    },
                    ColumnDef {
                        name: "score".into(),
                        col_type: "REAL".into(),
                    },
                ],
            )
            .unwrap();
        let mut r = Map::new();
        r.insert("service".into(), json!("api-gateway"));
        r.insert("score".into(), json!(0.93));
        store_a.tables_db().upsert_rows("service_scores", &[r]).unwrap();

        // Fail-closed check: without sync.key, transcript sync MUST error (never plaintext!)
        assert!(sync_data_plane(&store_a, DataPlaneSyncRequest::default())
            .await
            .is_err());

        // Provision identical 32-byte XChaCha20-Poly1305 key on Replica A and Replica B
        let key = generate_key_bytes();
        write_key_file(&resolve_key_path(home_a.path(), "sync.key"), &key, true).unwrap();
        write_key_file(&resolve_key_path(home_b.path(), "sync.key"), &key, true).unwrap();

        // Replica A pushes encrypted transcript + plaintext table snapshot
        let rep_a = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(rep_a.transcripts_pushed, 1);
        assert_eq!(rep_a.tables_pushed, 1);
        assert!(rep_a.bytes_uploaded > 0);

        // Second sync on Replica A is an idempotent no-op
        let rep_a2 = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(rep_a2.transcripts_pushed, 0);
        assert_eq!(rep_a2.tables_pushed, 0);

        // Replicate Control Plane sealed segment from Replica A -> Replica B (simulating Git sync)
        store_a.seal_wal().unwrap();
        let (ops_a, _, _) = OpLogManager::read_all_ops(store_a.store_dir()).unwrap();
        store_b.commit_ops(
            ActorRef::default(),
            Some("personal"),
            ops_a.into_iter().map(|e| e.payload).collect(),
        )
        .unwrap();

        // Before Data Plane sync, Replica B has 1 remote unhydrated chunk & 0 local tables
        let st_b_before = data_plane_status(&store_b).unwrap();
        assert_eq!(st_b_before.remote_unhydrated_chunks, 1);
        assert!(store_b.tables_db().list_tables().unwrap().is_empty());

        // Replica B runs Data Plane sync -> decrypts & hydrates transcript + pulls crystallized table!
        let rep_b = sync_data_plane(&store_b, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(rep_b.transcripts_hydrated, 1);
        assert_eq!(rep_b.turns_hydrated, 2);
        assert_eq!(rep_b.tables_pulled, 1);
        assert!(rep_b.bytes_downloaded > 0);

        let st_b_after = data_plane_status(&store_b).unwrap();
        assert_eq!(st_b_after.remote_unhydrated_chunks, 0);
        assert_eq!(st_b_after.local_transcript_chunks, 1);
        assert_eq!(
            store_b
                .read_transcript_turns("ses_cross_device", 0, 10)
                .unwrap()
                .len(),
            2
        );
        let q = store_b
            .tables_db()
            .query_readonly("SELECT service, score FROM service_scores", 10)
            .unwrap();
        assert_eq!(q.row_count, 1);
        assert_eq!(q.rows[0]["service"], json!("api-gateway"));
        // Golden Invariant stays 100% green on Replica B after hydration!
        assert!(store_b.doctor_verify().unwrap().ok);

        // Encrypted table snapshot roundtrip + missing key & hash mismatch guards
        write_config(home_a.path(), &make_cfg(true));
        let mut r2 = Map::new();
        r2.insert("service".into(), json!("auth-edge"));
        r2.insert("score".into(), json!(0.88));
        store_a.tables_db().upsert_rows("service_scores", &[r2]).unwrap();
        let enc_push = sync_data_plane(
            &store_a,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: None,
                rekey: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(enc_push.tables_pushed, 1);

        // Propagate updated asset pointer to Replica B and pull encrypted snapshot
        let latest_ast = store_a
            .list_assets(None, None, 100, &ScopeFilter::All)
            .unwrap()
            .into_iter()
            .find(|a| a.uri == "table://crystallized/service_scores")
            .unwrap();
        store_b
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::AssetUpsert {
                    id: latest_ast.id.clone(),
                    uri: latest_ast.uri.clone(),
                    title: latest_ast.title.clone(),
                    description: latest_ast.description.clone(),
                    kind: latest_ast.kind.clone(),
                    storage_mode: latest_ast.storage_mode.clone(),
                    source_url: latest_ast.source_url.clone(),
                    mount_name: latest_ast.mount_name.clone(),
                    remote_prefix: latest_ast.remote_prefix.clone(),
                    local_blob_sha256: String::new(),
                    mime_type: latest_ast.mime_type.clone(),
                    byte_size: latest_ast.byte_size,
                    object_count: 1,
                    etag: latest_ast.etag.clone(),
                    schema: latest_ast.schema.clone(),
                    descriptor: latest_ast.descriptor.clone(),
                    current_version: "v2".into(),
                    tags: latest_ast.tags.clone(),
                    derived_from: Vec::new(),
                    provenance: latest_ast.provenance.clone(),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();

        // Missing key fails closed on encrypted table pull
        fs::remove_file(resolve_key_path(home_b.path(), "sync.key")).unwrap();
        assert!(sync_data_plane(
            &store_b,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: None,
                rekey: false,
            },
        )
        .await
        .is_err());

        // Restoring key pulls encrypted table cleanly
        write_key_file(&resolve_key_path(home_b.path(), "sync.key"), &key, true).unwrap();
        let enc_pull = sync_data_plane(
            &store_b,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: None,
                rekey: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(enc_pull.tables_pulled, 1);
        assert_eq!(
            store_b
                .tables_db()
                .query_readonly("SELECT COUNT(*) AS n FROM service_scores", 10)
                .unwrap()
                .rows[0]["n"],
            json!(2)
        );

        // Missing remote transcript chunk is noted gracefully without failing
        store_b
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::TranscriptChunkRecorded {
                    chunk_id: "chk_not_uploaded".into(),
                    session_id: "ses_missing".into(),
                    host: "codex".into(),
                    cwd: "/tmp".into(),
                    repo_root: "/tmp".into(),
                    workstream_id: None,
                    blob_rel_path: "blobs/transcripts/ses_missing/c1.jsonl.zst".into(),
                    blake3_hash: "0123456789abcdef0123456789abcdef".into(),
                    start_turn_index: 0,
                    end_turn_index: 0,
                    turn_count: 1,
                    user_turn_count: 1,
                    signal_count: 0,
                    first_ts: now_utc_rfc3339(),
                    last_ts: now_utc_rfc3339(),
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();
        let not_found_rep = sync_data_plane(
            &store_b,
            DataPlaneSyncRequest {
                sync_transcripts: Some(true),
                sync_tables: Some(false),
                sync_todo_images: None,
                rekey: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(not_found_rep.notes.len(), 1);

        // Tampered remote table snapshot triggers fail-closed BLAKE3 mismatch error
        let bad_snap_path = remote_bucket.path().join("tables/tampered.json.zst");
        fs::create_dir_all(bad_snap_path.parent().unwrap()).unwrap();
        fs::write(&bad_snap_path, b"corrupted").unwrap();
        store_b
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::AssetUpsert {
                    id: "ast_tampered".into(),
                    uri: "table://crystallized/tampered".into(),
                    title: "tampered".into(),
                    description: "tampered".into(),
                    kind: "crystallized_table".into(),
                    storage_mode: "managed".into(),
                    source_url: "fs://tampered".into(),
                    mount_name: "personal_storage".into(),
                    remote_prefix: "tables/tampered.json.zst".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/json".into(),
                    byte_size: 9,
                    object_count: 1,
                    etag: "bad".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "table_name": "tampered",
                        "table_snapshot_key": "tables/tampered.json.zst",
                        "table_snapshot_blake3": "expected_different_hash",
                        "table_snapshot_encrypted": false
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();
        assert!(sync_data_plane(
            &store_b,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: None,
                rekey: false,
            },
        )
        .await
        .is_err());

        // Cover non-table asset skip branches, empty-bucket fs:// source_url, and non-NotFound read error
        let home_c = tempdir().unwrap();
        let mut cfg_c = make_cfg(false);
        cfg_c.mounts.insert(
            "personal_storage".into(),
            mk_mount("fs", "", "", ""),
        );
        write_config(home_c.path(), &cfg_c);
        write_key_file(&resolve_key_path(home_c.path(), "sync.key"), &key, true).unwrap();
        let store_c = Store::open(home_c.path()).unwrap();
        store_c
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![
                    OpPayload::AssetUpsert {
                        id: "ast_plain".into(),
                        uri: "file:///tmp/plain.csv".into(),
                        title: "plain".into(),
                        description: "plain".into(),
                        kind: "raw_blob".into(),
                        storage_mode: "external".into(),
                        source_url: "file:///tmp/plain.csv".into(),
                        mount_name: "local_fs".into(),
                        remote_prefix: "/tmp/plain.csv".into(),
                        local_blob_sha256: String::new(),
                        mime_type: "text/csv".into(),
                        byte_size: 10,
                        object_count: 1,
                        etag: "e".into(),
                        schema: json!({}),
                        descriptor: AssetDescriptor::default(),
                        current_version: "v1".into(),
                        tags: vec![],
                        derived_from: vec![],
                        provenance: json!({}),
                        verification_status: "draft".into(),
                        timestamp: now_utc_rfc3339(),
                    },
                    OpPayload::AssetUpsert {
                        id: "ast_partial_snap".into(),
                        uri: "table://crystallized/partial".into(),
                        title: "partial".into(),
                        description: "partial".into(),
                        kind: "crystallized_table".into(),
                        storage_mode: "managed".into(),
                        source_url: "fs://partial".into(),
                        mount_name: "personal_storage".into(),
                        remote_prefix: "tables/partial.json.zst".into(),
                        local_blob_sha256: String::new(),
                        mime_type: "application/json".into(),
                        byte_size: 10,
                        object_count: 1,
                        etag: "e".into(),
                        schema: json!({}),
                        descriptor: AssetDescriptor::default(),
                        current_version: "v1".into(),
                        tags: vec![],
                        derived_from: vec![],
                        provenance: json!({ "table_snapshot_key": "tables/partial.json.zst" }),
                        verification_status: "draft".into(),
                        timestamp: now_utc_rfc3339(),
                    },
                ],
            )
            .unwrap();
        store_c
            .tables_db()
            .create_table(
                "local_fs_tbl",
                &[ColumnDef {
                    name: "id".into(),
                    col_type: "INTEGER".into(),
                }],
            )
            .unwrap();
        let rep_c = sync_data_plane(
            &store_c,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: None,
                rekey: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(rep_c.tables_pushed, 1);

        let tx_gone_c = home_c.path().join("tx_gone_c.jsonl");
        fs::write(&tx_gone_c, "{\"role\":\"user\",\"content\":\"gone\"}\n").unwrap();
        store_c
            .ingest_transcript_file(
                &tx_gone_c,
                "generic",
                Some("ses_gone_c"),
                None,
                "",
                "",
                ActorRef::default(),
            )
            .unwrap();
        for ch in store_c.list_transcript_chunks_for_sync().unwrap() {
            assert_eq!(ch.session_id, "ses_gone_c");
            let _ = fs::remove_file(store_c.data_store_dir().join(&ch.blob_rel_path));
        }
        let rep_c_gone = sync_data_plane(
            &store_c,
            DataPlaneSyncRequest {
                sync_transcripts: Some(true),
                sync_tables: Some(false),
                sync_todo_images: None,
                rekey: false,
            },
        )
        .await
        .unwrap();
        assert!(rep_c_gone
            .notes
            .iter()
            .any(|n| n.contains("missing on disk; skipped push")));

        // Create a directory at the exact transcript remote_key to trigger non-NotFound (IsADirectory) error
        let dir_key = transcript_remote_key("", "ses_isdir", "chk_isdir", "abcdef0123456789abcdef01", true);
        fs::create_dir_all(remote_bucket.path().join(&dir_key)).unwrap();
        store_c
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::TranscriptChunkRecorded {
                    chunk_id: "chk_isdir".into(),
                    session_id: "ses_isdir".into(),
                    host: "codex".into(),
                    cwd: "/tmp".into(),
                    repo_root: "/tmp".into(),
                    workstream_id: None,
                    blob_rel_path: "blobs/transcripts/ses_isdir/c1.jsonl.zst".into(),
                    blake3_hash: "abcdef0123456789abcdef01".into(),
                    start_turn_index: 0,
                    end_turn_index: 0,
                    turn_count: 1,
                    user_turn_count: 1,
                    signal_count: 0,
                    first_ts: now_utc_rfc3339(),
                    last_ts: now_utc_rfc3339(),
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();
        assert!(sync_data_plane(
            &store_c,
            DataPlaneSyncRequest {
                sync_transcripts: Some(true),
                sync_tables: Some(false),
                sync_todo_images: None,
                rekey: false,
            },
        )
        .await
        .is_err());

        // Explicit-consent coverage: `unset` pauses upload without generating sync.key;
        // explicit `none` allows plaintext push & hydration across replicas with zero sync.key.
        let plain_bucket = tempdir().unwrap();
        let home_p1 = tempdir().unwrap();
        let home_p2 = tempdir().unwrap();
        let mk_plain_cfg = |mode: TranscriptEncryptionMode| {
            let mut cfg = Config::default();
            cfg.mounts
                .insert("personal_storage".into(), mk_mount("fs", "priv-bucket", "", ""));
            cfg.data_plane = DataPlaneConfig {
                mode: "opendal".into(),
                mount_name: "personal_storage".into(),
                root: plain_bucket.path().to_string_lossy().to_string(),
                mount_sentinel: String::new(),
                share_sync_opendal: false,
                sync_transcripts: true,
                transcript_encryption: mode,
                sync_tables: false,
                encrypt_tables: false,
                max_cache_gb: 2,
            };
            cfg
        };
        write_config(home_p1.path(), &mk_plain_cfg(TranscriptEncryptionMode::Unset));
        let store_p1 = Store::open(home_p1.path()).unwrap();
        let st_unset = data_plane_status(&store_p1).unwrap();
        assert_eq!(st_unset.transcript_encryption, "unset");
        assert!(st_unset.transcript_decision_required);
        let unset_err = sync_data_plane(&store_p1, DataPlaneSyncRequest::default())
            .await
            .unwrap_err();
        assert!(unset_err.to_string().contains("unset"));
        assert!(!home_p1.path().join("sync.key").exists());

        // User explicitly opts into plaintext (`none`) on private bucket
        write_config(home_p1.path(), &mk_plain_cfg(TranscriptEncryptionMode::None));
        write_config(home_p2.path(), &mk_plain_cfg(TranscriptEncryptionMode::None));
        let store_p2 = Store::open(home_p2.path()).unwrap();
        let p_src = home_p1.path().join("plain_ses.jsonl");
        fs::write(
            &p_src,
            "{\"role\":\"user\",\"timestamp\":\"2026-01-18T02:00:00Z\",\"content\":\"Plaintext opt-in transcript test\"}\n",
        )
        .unwrap();
        store_p1
            .ingest_transcript_file(
                &p_src,
                "generic",
                Some("ses_plain_optin"),
                None,
                "/tmp/repo",
                "/tmp/repo",
                ActorRef::default(),
            )
            .unwrap();
        let rep_p1 = sync_data_plane(&store_p1, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(rep_p1.transcripts_pushed, 1);
        assert!(!home_p1.path().join("sync.key").exists());

        store_p1.seal_wal().unwrap();
        let (ops_p1, _, _) = OpLogManager::read_all_ops(store_p1.store_dir()).unwrap();
        store_p2
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                ops_p1.into_iter().map(|e| e.payload).collect(),
            )
            .unwrap();
        let rep_p2 = sync_data_plane(&store_p2, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(rep_p2.transcripts_hydrated, 1);
        assert_eq!(rep_p2.turns_hydrated, 1);

        // Todo image Data Plane sync & on-demand hydration (encrypted + plaintext + error/edge paths, zero AssetUpsert pollution)
        let png_1x1: &[u8] = &[
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H',
            b'D', b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, b'I', b'D', b'A', b'T', 0x78,
            0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
            0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
        ];
        // `auto_data_plane_sync_request`: LocalOnly -> None; Unset -> sync_transcripts=Some(false); Ready -> default
        assert!(auto_data_plane_sync_request(&Config::default()).is_none());
        let auto_unset = auto_data_plane_sync_request(&mk_plain_cfg(TranscriptEncryptionMode::Unset)).unwrap();
        assert_eq!(auto_unset.sync_transcripts, Some(false));
        let auto_ok = auto_data_plane_sync_request(&mk_plain_cfg(TranscriptEncryptionMode::None)).unwrap();
        assert_eq!(auto_ok.sync_transcripts, None);

        // LocalOnly push/hydrate helpers are safe no-ops
        let local_only_dir = tempdir().unwrap();
        let local_only_store = Store::open(local_only_dir.path()).unwrap();
        push_todo_image_if_configured(&local_only_store, &"a".repeat(64), png_1x1).await;
        assert!(hydrate_todo_image_on_demand(&local_only_store, &format!("{}.png", "a".repeat(64)))
            .await
            .is_none());

        // Plaintext Data Plane: write image + stray non-image file on p1, sweep-push via sync_data_plane, then hydrate on p2
        let (bf_plain, _) = store_p1.write_todo_image_blob(png_1x1, "png").unwrap();
        fs::write(
            store_p1.data_store_dir().join("blobs/images/.ignore-me"),
            b"junk",
        )
        .unwrap();
        let rep_img_push = sync_data_plane(&store_p1, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(rep_img_push.todo_images_pushed, 1);
        // Second push is idempotent (0 pushed)
        let rep_img_push2 = sync_data_plane(&store_p1, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(rep_img_push2.todo_images_pushed, 0);

        // Seed Todos on p2 covering: valid remote image, duplicate attachment, invalid blob_file, already-local image, and missing remote image
        let gif_min: &[u8] = b"GIF89a\x01\x00\x01\x00\x00\x00\x00;";
        let (bf_already_local, _) = store_p2.write_todo_image_blob(gif_min, "gif").unwrap();
        let bf_missing_remote = format!("{}.png", "f".repeat(64));
        let mk_att = |bf: &str| kernel_core::models::TodoAttachment {
            blob_file: bf.to_string(),
            filename: "shot.png".into(),
            mime_type: "image/png".into(),
            byte_size: 67,
            local_path: String::new(),
        };
        store_p2
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![
                    OpPayload::TodoUpsert {
                        id: "tod_img_1".into(),
                        workstream_id: None,
                        title: "Has remote + duplicate + invalid + local + missing".into(),
                        description: String::new(),
                        status: "next".into(),
                        priority: 2,
                        blocker_reason: String::new(),
                        due_at: None,
                        tags: vec![],
                        source: "user".into(),
                        attachments: vec![
                            mk_att(&bf_plain),
                            mk_att(&bf_plain),
                            mk_att("invalid-blob-name"),
                            mk_att(&bf_already_local),
                            mk_att(&bf_missing_remote),
                        ],
                        timestamp: now_utc_rfc3339(),
                    },
                ],
            )
            .unwrap();
        let rep_img_pull = sync_data_plane(&store_p2, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(rep_img_pull.todo_images_hydrated, 1);
        assert!(rep_img_pull
            .notes
            .iter()
            .any(|n| n.contains(&bf_missing_remote)));
        // Assets table on p2 MUST remain completely empty (no Data Panel dataset pollution!)
        assert!(store_p2
            .list_assets(None, None, 50, &ScopeFilter::All)
            .unwrap()
            .is_empty());

        // Encrypted Data Plane: missing sync.key error + immediate push_todo_image_if_configured + on-demand hydrate + BLAKE3 mismatch + read error
        let enc_bucket = tempdir().unwrap();
        let home_e1 = tempdir().unwrap();
        let home_e2 = tempdir().unwrap();
        let mk_enc_img_cfg = || {
            let mut cfg = Config::default();
            cfg.sync.encryption = kernel_core::config::SyncEncryptionMode::XChaCha20Poly1305;
            cfg.mounts
                .insert("enc_m".into(), mk_mount("fs", "enc-bucket", "", ""));
            cfg.data_plane = DataPlaneConfig {
                mode: "opendal".into(),
                mount_name: "enc_m".into(),
                root: enc_bucket.path().to_string_lossy().to_string(),
                mount_sentinel: String::new(),
                share_sync_opendal: false,
                sync_transcripts: false,
                transcript_encryption: TranscriptEncryptionMode::Unset,
                sync_tables: false,
                encrypt_tables: false,
                max_cache_gb: 2,
            };
            cfg
        };
        write_config(home_e1.path(), &mk_enc_img_cfg());
        write_config(home_e2.path(), &mk_enc_img_cfg());
        let store_e1 = Store::open(home_e1.path()).unwrap();
        let store_e2 = Store::open(home_e2.path()).unwrap();

        // Missing sync.key -> sync_data_plane fails closed, hydrate_todo_image_on_demand returns None
        assert!(sync_data_plane(&store_e1, DataPlaneSyncRequest::default())
            .await
            .is_err());
        assert!(hydrate_todo_image_on_demand(&store_e2, &bf_plain)
            .await
            .is_none());

        let img_key = generate_key_bytes();
        write_key_file(&resolve_key_path(home_e1.path(), "sync.key"), &img_key, true).unwrap();
        write_key_file(&resolve_key_path(home_e2.path(), "sync.key"), &img_key, true).unwrap();

        let (bf_enc, _) = store_e1.write_todo_image_blob(png_1x1, "png").unwrap();
        push_todo_image_if_configured(&store_e1, &bf_enc, png_1x1).await;
        assert!(enc_bucket
            .path()
            .join(format!("todo_images/{}.enc", bf_enc))
            .is_file());

        // On-demand hydration on e2 (missing returns None, valid decrypts & caches)
        assert!(hydrate_todo_image_on_demand(&store_e2, &bf_missing_remote)
            .await
            .is_none());
        let hydrated_bytes = hydrate_todo_image_on_demand(&store_e2, &bf_enc)
            .await
            .expect("should hydrate encrypted todo image on demand");
        assert_eq!(hydrated_bytes, png_1x1);

        // Tampered plaintext under valid XChaCha20 ciphertext -> BLAKE3 mismatch error
        let bf_tampered = format!("{}.png", "b".repeat(64));
        let tampered_rkey = todo_image_remote_key("", &bf_tampered, true);
        let tampered_wire = encrypt_segment(&img_key, &tampered_rkey, png_1x1).unwrap();
        fs::write(enc_bucket.path().join(&tampered_rkey), tampered_wire).unwrap();
        store_e2
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::TodoUpsert {
                    id: "tod_tampered".into(),
                    workstream_id: None,
                    title: "Tampered".into(),
                    description: String::new(),
                    status: "next".into(),
                    priority: 2,
                    blocker_reason: String::new(),
                    due_at: None,
                    tags: vec![],
                    source: "user".into(),
                    attachments: vec![mk_att(&bf_tampered)],
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();
        assert!(sync_data_plane(&store_e2, DataPlaneSyncRequest::default())
            .await
            .is_err());

        // Directory at remote_key triggers non-NotFound OpenDAL read error
        let home_e3 = tempdir().unwrap();
        write_config(home_e3.path(), &mk_enc_img_cfg());
        write_key_file(&resolve_key_path(home_e3.path(), "sync.key"), &img_key, true).unwrap();
        let store_e3 = Store::open(home_e3.path()).unwrap();
        let bf_isdir = format!("{}.png", "c".repeat(64));
        let isdir_rkey = todo_image_remote_key("", &bf_isdir, true);
        fs::create_dir_all(enc_bucket.path().join(&isdir_rkey)).unwrap();
        store_e3
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::TodoUpsert {
                    id: "tod_isdir".into(),
                    workstream_id: None,
                    title: "IsDir".into(),
                    description: String::new(),
                    status: "next".into(),
                    priority: 2,
                    blocker_reason: String::new(),
                    due_at: None,
                    tags: vec![],
                    source: "user".into(),
                    attachments: vec![mk_att(&bf_isdir)],
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();
        assert!(sync_data_plane(&store_e3, DataPlaneSyncRequest::default())
            .await
            .is_err());
    }

    #[tokio::test]
    async fn sync_data_plane_sweeps_local_structured_artifacts() {
        let dp_dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.mounts
            .insert("m_data".into(), mk_mount("fs", "data-bkt", "", ""));
        cfg.data_plane = DataPlaneConfig {
            mode: "opendal".into(),
            mount_name: "m_data".into(),
            root: dp_dir.path().to_string_lossy().to_string(),
            mount_sentinel: String::new(),
            share_sync_opendal: false,
            sync_transcripts: false,
            transcript_encryption: TranscriptEncryptionMode::None,
            sync_tables: true,
            encrypt_tables: false,
            max_cache_gb: 2,
        };
        write_config(home.path(), &cfg);
        let k = generate_key_bytes();
        write_key_file(&resolve_key_path(home.path(), "sync.key"), &k, true).unwrap();

        let store = Store::open(home.path()).unwrap();
        let b_v1 = store.write_managed_blob(b"PAR1v1").unwrap();
        let b_v2 = store.write_managed_blob(b"PAR1v2").unwrap();
        let b_json = store.write_managed_blob(b"{\"ok\":true}").unwrap();
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![
                    OpPayload::AssetUpsert {
                        id: "ast_ext".into(),
                        uri: "file:///tmp/ext.csv".into(),
                        title: "Ext".into(),
                        description: String::new(),
                        kind: "csv".into(),
                        storage_mode: "external".into(),
                        source_url: String::new(),
                        mount_name: "local_fs".into(),
                        remote_prefix: String::new(),
                        local_blob_sha256: String::new(),
                        mime_type: "text/csv".into(),
                        byte_size: 0,
                        object_count: 1,
                        etag: String::new(),
                        schema: json!({}),
                        descriptor: AssetDescriptor::default(),
                        current_version: "v1".into(),
                        tags: vec![],
                        derived_from: vec![],
                        provenance: json!({}),
                        verification_status: "verified".into(),
                        timestamp: now_utc_rfc3339(),
                    },
                    OpPayload::AssetUpsert {
                        id: "ast_no_v".into(),
                        uri: "data://ws/demo/no_vers".into(),
                        title: "NoVers".into(),
                        description: String::new(),
                        kind: "structured_dataset".into(),
                        storage_mode: "managed".into(),
                        source_url: String::new(),
                        mount_name: "managed_local".into(),
                        remote_prefix: String::new(),
                        local_blob_sha256: String::new(),
                        mime_type: "application/vnd.apache.parquet".into(),
                        byte_size: 0,
                        object_count: 1,
                        etag: String::new(),
                        schema: json!({}),
                        descriptor: AssetDescriptor::default(),
                        current_version: "v1".into(),
                        tags: vec![],
                        derived_from: vec![],
                        provenance: json!({}),
                        verification_status: "verified".into(),
                        timestamp: now_utc_rfc3339(),
                    },
                    OpPayload::AssetUpsert {
                        id: "ast_ds".into(),
                        uri: "data://ws/demo/sweep".into(),
                        title: "Sweep".into(),
                        description: String::new(),
                        kind: "structured_dataset".into(),
                        storage_mode: "managed".into(),
                        source_url: String::new(),
                        mount_name: "managed_local".into(),
                        remote_prefix: String::new(),
                        local_blob_sha256: b_v2.clone(),
                        mime_type: "application/vnd.apache.parquet".into(),
                        byte_size: 6,
                        object_count: 1,
                        etag: b_v2[..16].to_string(),
                        schema: json!({}),
                        descriptor: AssetDescriptor::default(),
                        current_version: "v2".into(),
                        tags: vec![],
                        derived_from: vec![],
                        provenance: json!({
                            "versions": [
                                { "version": "v0", "local_blob_sha256": "missing_blob" },
                                { "version": "v1", "local_blob_sha256": b_v1, "blake3": b_v1, "encrypted": true, "object_key": "custom/v1.parquet.enc" },
                                { "version": "v2", "local_blob_sha256": b_v2, "blake3": b_v2, "encrypted": false }
                            ]
                        }),
                        verification_status: "verified".into(),
                        timestamp: now_utc_rfc3339(),
                    },
                ],
            )
            .unwrap();

        let r1 = sync_data_plane(&store, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(r1.tables_pushed, 2);
        assert_eq!(r1.skipped_missing_blobs, 1);
        assert!(
            !dp_dir.path().join("custom/v1.parquet.enc").exists(),
            "stale non-conforming object_key must not be written back to old prefix"
        );
        let refreshed_ds = store.get_asset("data://ws/demo/sweep").unwrap().unwrap();
        assert!(refreshed_ds.remote_prefix.starts_with("artifacts/ws/demo/sweep/"));

        // Immediate second sync on the same destination is an idempotent no-op for uploaded versions
        let r_noop = sync_data_plane(&store, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(r_noop.tables_pushed, 0);

        // Changing bucket identity triggers destination-scoped re-upload of existing versions alongside
        // empty-bucket `fs://` URL on `structured_json` and reusing a conforming `artifacts/...` object_key.
        cfg.mounts.get_mut("m_data").unwrap().bucket = String::new();
        write_config(home.path(), &cfg);
        let b_conf = store.write_managed_blob(b"PAR1conf").unwrap();
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![
                    OpPayload::AssetUpsert {
                        id: "ast_jdoc".into(),
                        uri: "data://ws/demo/cfg_doc".into(),
                        title: "CfgDoc".into(),
                        description: String::new(),
                        kind: "structured_json".into(),
                        storage_mode: "managed".into(),
                        source_url: String::new(),
                        mount_name: "managed_local".into(),
                        remote_prefix: String::new(),
                        local_blob_sha256: b_json.clone(),
                        mime_type: "application/json".into(),
                        byte_size: 11,
                        object_count: 1,
                        etag: b_json[..16].to_string(),
                        schema: json!({}),
                        descriptor: AssetDescriptor::default(),
                        current_version: "v1".into(),
                        tags: vec![],
                        derived_from: vec![],
                        provenance: json!({
                            "versions": [{ "version": "v1", "local_blob_sha256": b_json }]
                        }),
                        verification_status: "verified".into(),
                        timestamp: now_utc_rfc3339(),
                    },
                    OpPayload::AssetUpsert {
                        id: "ast_conf".into(),
                        uri: "data://ws/demo/conforming".into(),
                        title: "Conforming".into(),
                        description: String::new(),
                        kind: "structured_dataset".into(),
                        storage_mode: "managed".into(),
                        source_url: String::new(),
                        mount_name: "managed_local".into(),
                        remote_prefix: String::new(),
                        local_blob_sha256: b_conf.clone(),
                        mime_type: "application/vnd.apache.parquet".into(),
                        byte_size: 8,
                        object_count: 1,
                        etag: b_conf[..16].to_string(),
                        schema: json!({}),
                        descriptor: AssetDescriptor::default(),
                        current_version: "v1".into(),
                        tags: vec![],
                        derived_from: vec![],
                        provenance: json!({
                            "versions": [{
                                "version": "v1",
                                "local_blob_sha256": b_conf,
                                "blake3": b_conf,
                                "object_key": "artifacts/ws/demo/conforming/v1-kept.parquet"
                            }]
                        }),
                        verification_status: "verified".into(),
                        timestamp: now_utc_rfc3339(),
                    },
                ],
            )
            .unwrap();
        let r2 = sync_data_plane(&store, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(r2.tables_pushed, 2);
        assert!(dp_dir
            .path()
            .join("artifacts/ws/demo/conforming/v1-kept.parquet")
            .is_file());

        // Add a local crystallized table, sync once, then run `--rekey` against a fresh Data Plane root
        // with encryption enabled to verify rekey re-pushes tables + artifacts + todo images cleanly.
        store
            .tables_db()
            .create_table(
                "rekey_tbl",
                &[ColumnDef {
                    name: "k".into(),
                    col_type: "TEXT".into(),
                }],
            )
            .unwrap();
        let mut rekey_row = Map::new();
        rekey_row.insert("k".into(), json!("v1"));
        store
            .tables_db()
            .upsert_rows("rekey_tbl", &[rekey_row])
            .unwrap();
        let (img_blob, _) = store
            .write_todo_image_blob(b"\x89PNG\r\n\x1a\nrekey", "png")
            .unwrap();
        // Attach `img_blob` to two todos to exercise preflight present-file & duplicate-blob dedup
        let mk_img_todo = |id: &str| OpPayload::TodoUpsert {
            id: id.into(),
            workstream_id: None,
            title: id.into(),
            description: String::new(),
            status: "next".into(),
            priority: 2,
            blocker_reason: String::new(),
            due_at: None,
            tags: vec![],
            source: "user".into(),
            attachments: vec![kernel_core::models::TodoAttachment {
                blob_file: img_blob.clone(),
                filename: "r.png".into(),
                mime_type: "image/png".into(),
                byte_size: 13,
                local_path: String::new(),
            }],
            timestamp: now_utc_rfc3339(),
        };
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![mk_img_todo("tod_rekey_img_1"), mk_img_todo("tod_rekey_img_2")],
            )
            .unwrap();
        let r_pre = sync_data_plane(&store, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(r_pre.tables_pushed, 1);
        assert_eq!(r_pre.todo_images_pushed, 1);

        let dp_dir_new = tempdir().unwrap();
        cfg.data_plane.root = dp_dir_new.path().to_string_lossy().to_string();
        cfg.data_plane.encrypt_tables = true;
        cfg.sync.encryption = kernel_core::config::SyncEncryptionMode::XChaCha20Poly1305;
        write_config(home.path(), &cfg);
        let conf_before = store.get_asset("data://ws/demo/conforming").unwrap().unwrap();
        // Atomic rekey preflight: because `ast_ds` still has `v0` with `missing_blob`,
        // `--rekey` MUST abort before writing anything or mutating any Control Plane metadata!
        let r_abort = sync_data_plane(
            &store,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: Some(true),
                rekey: true,
            },
        )
        .await
        .unwrap();
        assert_eq!(r_abort.tables_pushed, 0);
        assert_eq!(r_abort.todo_images_pushed, 0);
        assert_eq!(r_abort.skipped_missing_blobs, 1);
        assert!(r_abort.incomplete);
        assert!(!dp_dir_new
            .path()
            .join(format!("todo_images/{}.enc", img_blob))
            .exists());
        let conf_after_abort = store.get_asset("data://ws/demo/conforming").unwrap().unwrap();
        assert_eq!(conf_after_abort.remote_prefix, conf_before.remote_prefix);
        assert_eq!(
            data_plane_status(&store).unwrap().uploaded_objects,
            0,
            "destination-scoped status count must be 0 for untouched fresh target"
        );

        // Once the missing `v0` blob is present on disk, `--rekey` completes cleanly!
        let b_v0 = store.write_managed_blob(b"PAR1v0").unwrap();
        let mut fixed_ds = store.get_asset("data://ws/demo/sweep").unwrap().unwrap();
        fixed_ds.provenance["versions"][0]["local_blob_sha256"] = json!(b_v0);
        fixed_ds.provenance["versions"][0]["blake3"] = json!(b_v0);
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::AssetUpsert {
                    id: fixed_ds.id,
                    uri: fixed_ds.uri,
                    title: fixed_ds.title,
                    description: fixed_ds.description,
                    kind: fixed_ds.kind,
                    storage_mode: fixed_ds.storage_mode,
                    source_url: fixed_ds.source_url,
                    mount_name: fixed_ds.mount_name,
                    remote_prefix: fixed_ds.remote_prefix,
                    local_blob_sha256: fixed_ds.local_blob_sha256,
                    mime_type: fixed_ds.mime_type,
                    byte_size: fixed_ds.byte_size,
                    object_count: fixed_ds.object_count,
                    etag: fixed_ds.etag,
                    schema: fixed_ds.schema,
                    descriptor: fixed_ds.descriptor,
                    current_version: fixed_ds.current_version,
                    tags: fixed_ds.tags,
                    derived_from: fixed_ds.derived_from,
                    provenance: fixed_ds.provenance,
                    verification_status: fixed_ds.verification_status,
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();

        let r_rekey = sync_data_plane(
            &store,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: Some(true),
                rekey: true,
            },
        )
        .await
        .unwrap();
        assert_eq!(r_rekey.tables_pushed, 6);
        assert_eq!(r_rekey.todo_images_pushed, 1);
        assert_eq!(r_rekey.skipped_missing_blobs, 0);
        assert!(!r_rekey.incomplete);
        assert!(dp_dir_new
            .path()
            .join(format!("todo_images/{}.enc", img_blob))
            .is_file());
        let rekeyed_conf = store.get_asset("data://ws/demo/conforming").unwrap().unwrap();
        assert!(rekeyed_conf.remote_prefix.ends_with(".parquet.enc"));
        assert!(dp_dir_new.path().join(&rekeyed_conf.remote_prefix).is_file());
        assert_eq!(
            data_plane_status(&store).unwrap().uploaded_objects,
            7,
            "destination-scoped status count must reflect only objects uploaded to current target"
        );
    }

    #[tokio::test]
    async fn sync_data_plane_handles_same_digest_rollback_parquet_datasets_and_atomic_rekey_preflight() {
        let dp_dir_1 = tempdir().unwrap();
        let dp_dir_2 = tempdir().unwrap();
        let dp_dir_3 = tempdir().unwrap();
        let home = tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.mounts
            .insert("m_fs".into(), mk_mount("fs", "", "", ""));
        cfg.data_plane = DataPlaneConfig {
            mode: "opendal".into(),
            mount_name: "m_fs".into(),
            root: dp_dir_1.path().to_string_lossy().to_string(),
            mount_sentinel: String::new(),
            share_sync_opendal: false,
            sync_transcripts: true,
            transcript_encryption: TranscriptEncryptionMode::None,
            sync_tables: true,
            encrypt_tables: false,
            max_cache_gb: 2,
        };
        write_config(home.path(), &cfg);
        let key = generate_key_bytes();
        write_key_file(&resolve_key_path(home.path(), "sync.key"), &key, true).unwrap();

        let store = Store::open(home.path()).unwrap();
        // 1. Same-digest rollback versions (v1=1, v2=2, v3=1) must ALL sync without marker collision
        let b1 = store.write_managed_blob(b"PAR1_val1_PAR1").unwrap();
        let b2 = store.write_managed_blob(b"PAR1_val2_PAR1").unwrap();
        // 2. Managed parquet_dataset (both normal with local_blob_sha256 & legacy with empty local_blob_sha256)
        let pq_plain = b"PAR1_cryst_plain_PAR1";
        let pq_enc = b"PAR1_cryst_enc_PAR1";
        let b_pq_plain = store.write_managed_blob(pq_plain).unwrap();
        let b_pq_enc = store.write_managed_blob(pq_enc).unwrap();
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![
                    OpPayload::AssetUpsert {
                        id: "ast_rollback".into(),
                        uri: "data://ws/demo/rollback".into(),
                        title: "Rollback".into(),
                        description: String::new(),
                        kind: "structured_dataset".into(),
                        storage_mode: "managed".into(),
                        source_url: String::new(),
                        mount_name: "managed_local".into(),
                        remote_prefix: String::new(),
                        local_blob_sha256: b1.clone(),
                        mime_type: "application/vnd.apache.parquet".into(),
                        byte_size: 14,
                        object_count: 1,
                        etag: b1[..16].to_string(),
                        schema: json!({}),
                        descriptor: AssetDescriptor::default(),
                        current_version: "v3".into(),
                        tags: vec![],
                        derived_from: vec![],
                        provenance: json!({
                            "versions": [
                                { "version": "v1", "local_blob_sha256": b1, "blake3": b1, "encrypted": false },
                                { "version": "v2", "local_blob_sha256": b2, "blake3": b2, "encrypted": false },
                                { "version": "v3", "local_blob_sha256": b1, "blake3": b1, "encrypted": false }
                            ]
                        }),
                        verification_status: "verified".into(),
                        timestamp: now_utc_rfc3339(),
                    },
                    OpPayload::AssetUpsert {
                        id: "ast_pq_plain".into(),
                        uri: "dataset://crystallized/pq_plain".into(),
                        title: "pq_plain".into(),
                        description: String::new(),
                        kind: "parquet_dataset".into(),
                        storage_mode: "managed".into(),
                        source_url: String::new(),
                        mount_name: "managed_local".into(),
                        remote_prefix: String::new(),
                        local_blob_sha256: b_pq_plain.clone(),
                        mime_type: "application/vnd.apache.parquet".into(),
                        byte_size: pq_plain.len() as i64,
                        object_count: 1,
                        etag: b_pq_plain[..16].to_string(),
                        schema: json!({}),
                        descriptor: AssetDescriptor::default(),
                        current_version: "v1".into(),
                        tags: vec![],
                        derived_from: vec![],
                        provenance: json!({ "blake3_hash": b_pq_plain, "encrypted": false }),
                        verification_status: "verified".into(),
                        timestamp: now_utc_rfc3339(),
                    },
                    OpPayload::AssetUpsert {
                        id: "ast_pq_enc".into(),
                        uri: "dataset://crystallized/pq_enc".into(),
                        title: "pq_enc".into(),
                        description: String::new(),
                        kind: "parquet_dataset".into(),
                        storage_mode: "managed".into(),
                        source_url: String::new(),
                        mount_name: "managed_local".into(),
                        remote_prefix: String::new(),
                        local_blob_sha256: String::new(), // legacy fallback via provenance.blake3_hash
                        mime_type: "application/vnd.apache.parquet".into(),
                        byte_size: pq_enc.len() as i64,
                        object_count: 1,
                        etag: b_pq_enc[..16].to_string(),
                        schema: json!({}),
                        descriptor: AssetDescriptor::default(),
                        current_version: "v1".into(),
                        tags: vec![],
                        derived_from: vec![],
                        provenance: json!({ "blake3_hash": b_pq_enc, "encrypted": true }),
                        verification_status: "verified".into(),
                        timestamp: now_utc_rfc3339(),
                    },
                    OpPayload::AssetUpsert {
                        id: "ast_pq_missing".into(),
                        uri: "dataset://crystallized/pq_missing".into(),
                        title: "pq_missing".into(),
                        description: String::new(),
                        kind: "parquet_dataset".into(),
                        storage_mode: "managed".into(),
                        source_url: String::new(),
                        mount_name: "managed_local".into(),
                        remote_prefix: String::new(),
                        local_blob_sha256: "deadbeef_missing".into(),
                        mime_type: "application/vnd.apache.parquet".into(),
                        byte_size: 10,
                        object_count: 1,
                        etag: "deadbeef".into(),
                        schema: json!({}),
                        descriptor: AssetDescriptor::default(),
                        current_version: "v1".into(),
                        tags: vec![],
                        derived_from: vec![],
                        provenance: json!({}),
                        verification_status: "verified".into(),
                        timestamp: now_utc_rfc3339(),
                    },
                ],
            )
            .unwrap();

        let r1 = sync_data_plane(&store, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(r1.tables_pushed, 5); // v1, v2, v3 + pq_plain + pq_enc
        assert_eq!(r1.skipped_missing_blobs, 1); // pq_missing
        assert!(r1.incomplete);
        let rb = store.get_asset("data://ws/demo/rollback").unwrap().unwrap();
        for idx in 0..3 {
            let rk = rb.provenance["versions"][idx]["object_key"].as_str().unwrap();
            assert!(dp_dir_1.path().join(rk).is_file(), "version index {idx} must exist on dp_dir_1");
        }
        // Idempotent re-run skips all 5 already-uploaded objects
        let r1_noop = sync_data_plane(&store, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(r1_noop.tables_pushed, 0);
        assert_eq!(r1_noop.skipped_missing_blobs, 1);

        // Switch to fresh dp_dir_2 -> ordinary sync MUST push ALL 3 versions (including v3 sharing v1's blake3!)
        cfg.data_plane.root = dp_dir_2.path().to_string_lossy().to_string();
        write_config(home.path(), &cfg);
        assert_eq!(data_plane_status(&store).unwrap().uploaded_objects, 0);
        let r2 = sync_data_plane(&store, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(r2.tables_pushed, 5);
        assert_eq!(data_plane_status(&store).unwrap().uploaded_objects, 5);
        for idx in 0..3 {
            let rk = rb.provenance["versions"][idx]["object_key"].as_str().unwrap();
            assert!(
                dp_dir_2.path().join(rk).is_file(),
                "rollback version index {idx} must be copied to fresh dp_dir_2 despite duplicate blake3"
            );
        }

        // Now add missing local transcript, missing local crystallized table, and missing todo image
        // to test ALL preflight_rekey_completeness categories atomically against fresh dp_dir_3!
        let tx_file = home.path().join("tx_missing.jsonl");
        fs::write(&tx_file, "{\"role\":\"user\",\"content\":\"ephemeral\"}\n").unwrap();
        store
            .ingest_transcript_file(
                &tx_file,
                "generic",
                Some("ses_miss"),
                None,
                "",
                "",
                ActorRef::default(),
            )
            .unwrap();
        let tx_chunk = store.list_transcript_chunks_for_sync().unwrap().pop().unwrap();
        fs::remove_file(store.data_store_dir().join(&tx_chunk.blob_rel_path)).unwrap();

        let missing_img_bf = format!("{}.png", "b".repeat(64));
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![
                    OpPayload::AssetUpsert {
                        id: "ast_tbl_missing".into(),
                        uri: "table://crystallized/remote_only_tbl".into(),
                        title: "remote_only_tbl".into(),
                        description: String::new(),
                        kind: "crystallized_table".into(),
                        storage_mode: "managed".into(),
                        source_url: "fs:///old/tables/remote_only_tbl.json.zst".into(),
                        mount_name: "m_fs".into(),
                        remote_prefix: "tables/remote_only_tbl.json.zst".into(),
                        local_blob_sha256: String::new(),
                        mime_type: "application/json".into(),
                        byte_size: 10,
                        object_count: 1,
                        etag: "e".into(),
                        schema: json!({}),
                        descriptor: AssetDescriptor::default(),
                        current_version: "v1".into(),
                        tags: vec![],
                        derived_from: vec![],
                        provenance: json!({
                            "table_name": "remote_only_tbl",
                            "table_snapshot_key": "tables/remote_only_tbl.json.zst",
                            "table_snapshot_blake3": "abcd"
                        }),
                        verification_status: "verified".into(),
                        timestamp: now_utc_rfc3339(),
                    },
                    OpPayload::TodoUpsert {
                        id: "tod_miss_img".into(),
                        workstream_id: None,
                        title: "Missing img".into(),
                        description: String::new(),
                        status: "next".into(),
                        priority: 2,
                        blocker_reason: String::new(),
                        due_at: None,
                        tags: vec![],
                        source: "user".into(),
                        attachments: vec![kernel_core::models::TodoAttachment {
                            blob_file: missing_img_bf,
                            filename: "m.png".into(),
                            mime_type: "image/png".into(),
                            byte_size: 12,
                            local_path: String::new(),
                        }],
                        timestamp: now_utc_rfc3339(),
                    },
                ],
            )
            .unwrap();

        let pq_enc_before = store
            .get_asset("dataset://crystallized/pq_enc")
            .unwrap()
            .unwrap();
        cfg.data_plane.root = dp_dir_3.path().to_string_lossy().to_string();
        write_config(home.path(), &cfg);
        let r_preflight_abort = sync_data_plane(
            &store,
            DataPlaneSyncRequest {
                sync_transcripts: Some(true),
                sync_tables: Some(true),
                sync_todo_images: Some(true),
                rekey: true,
            },
        )
        .await
        .unwrap();
        assert!(r_preflight_abort.incomplete);
        // 4 missing: tx_chunk + remote_only_tbl + pq_missing + missing_img_bf
        assert_eq!(r_preflight_abort.skipped_missing_blobs, 4);
        assert_eq!(r_preflight_abort.transcripts_pushed, 0);
        assert_eq!(r_preflight_abort.tables_pushed, 0);
        assert_eq!(r_preflight_abort.todo_images_pushed, 0);
        assert_eq!(data_plane_status(&store).unwrap().uploaded_objects, 0);
        assert_eq!(
            store
                .get_asset("dataset://crystallized/pq_enc")
                .unwrap()
                .unwrap()
                .remote_prefix,
            pq_enc_before.remote_prefix,
            "failed rekey preflight must leave existing metadata pointers untouched"
        );

        // Fix the missing dataset & crystallized table and test `--rekey` (tables-only) preserves
        // `pq_enc` encryption even when global `encrypt_tables=false`!
        let b_fixed_pq = store.write_managed_blob(b"PAR1_fixed_PAR1").unwrap();
        store
            .tables_db()
            .create_table(
                "remote_only_tbl",
                &[ColumnDef {
                    name: "k".into(),
                    col_type: "TEXT".into(),
                }],
            )
            .unwrap();
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::AssetUpsert {
                    id: "ast_pq_missing".into(),
                    uri: "dataset://crystallized/pq_missing".into(),
                    title: "pq_missing".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: b_fixed_pq.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 15,
                    object_count: 1,
                    etag: b_fixed_pq[..16].to_string(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({ "blake3_hash": b_fixed_pq, "encrypted": false }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();

        let r_rekey_ok = sync_data_plane(
            &store,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: Some(false),
                rekey: true,
            },
        )
        .await
        .unwrap();
        assert!(!r_rekey_ok.incomplete);
        assert_eq!(r_rekey_ok.skipped_missing_blobs, 0);
        // remote_only_tbl + rollback(3) + pq_plain + pq_enc + pq_missing = 7
        assert_eq!(r_rekey_ok.tables_pushed, 7);
        let pq_enc_after = store
            .get_asset("dataset://crystallized/pq_enc")
            .unwrap()
            .unwrap();
        assert_eq!(pq_enc_after.provenance["encrypted"], json!(true));
        assert!(pq_enc_after.remote_prefix.ends_with(".parquet.enc"));
        assert_eq!(pq_enc_after.local_blob_sha256, b_pq_enc);
        let enc_disk = fs::read(dp_dir_3.path().join(&pq_enc_after.remote_prefix)).unwrap();
        assert!(!enc_disk.starts_with(b"PAR1"));
        assert_eq!(
            decrypt_segment(&key, &pq_enc_after.remote_prefix, &enc_disk).unwrap(),
            pq_enc
        );
    }

    #[tokio::test]
    async fn sync_data_plane_enumerates_beyond_500_active_assets() {
        let dp_dir = tempdir().unwrap();
        let home = tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.mounts
            .insert("m_big".into(), mk_mount("fs", "big-bkt", "", ""));
        cfg.data_plane = DataPlaneConfig {
            mode: "opendal".into(),
            mount_name: "m_big".into(),
            root: dp_dir.path().to_string_lossy().to_string(),
            mount_sentinel: String::new(),
            share_sync_opendal: false,
            sync_transcripts: false,
            transcript_encryption: TranscriptEncryptionMode::None,
            sync_tables: true,
            encrypt_tables: false,
            max_cache_gb: 2,
        };
        write_config(home.path(), &cfg);

        let store = Store::open(home.path()).unwrap();
        let oldest_blob = store.write_managed_blob(b"PAR1oldest501").unwrap();
        let mut ops = Vec::with_capacity(505);
        ops.push(OpPayload::AssetUpsert {
            id: "ast_oldest_501".into(),
            uri: "data://ws/demo/oldest_501".into(),
            title: "Oldest501".into(),
            description: String::new(),
            kind: "structured_dataset".into(),
            storage_mode: "managed".into(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            remote_prefix: String::new(),
            local_blob_sha256: oldest_blob.clone(),
            mime_type: "application/vnd.apache.parquet".into(),
            byte_size: 13,
            object_count: 1,
            etag: oldest_blob[..16].to_string(),
            schema: json!({}),
            descriptor: AssetDescriptor::default(),
            current_version: "v1".into(),
            tags: vec![],
            derived_from: vec![],
            provenance: json!({
                "versions": [{ "version": "v1", "local_blob_sha256": oldest_blob, "blake3": oldest_blob }]
            }),
            verification_status: "verified".into(),
            timestamp: "2026-01-01T00:00:00Z".into(),
        });
        for i in 0..505 {
            ops.push(OpPayload::AssetUpsert {
                id: format!("ast_pad_{:04}", i),
                uri: format!("file:///tmp/pad_{:04}.csv", i),
                title: format!("Pad {}", i),
                description: String::new(),
                kind: "csv".into(),
                storage_mode: "external".into(),
                source_url: format!("file:///tmp/pad_{:04}.csv", i),
                mount_name: "local_fs".into(),
                remote_prefix: String::new(),
                local_blob_sha256: String::new(),
                mime_type: "text/csv".into(),
                byte_size: 0,
                object_count: 1,
                etag: String::new(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: format!("2026-06-01T00:{:02}:{:02}Z", i / 60, i % 60),
            });
        }
        store
            .commit_ops(ActorRef::default(), Some("personal"), ops)
            .unwrap();
        assert_eq!(store.list_all_active_assets().unwrap().len(), 506);

        let rep = sync_data_plane(&store, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(rep.tables_pushed, 1);
        assert!(!rep.incomplete);
        let synced = store.get_asset("data://ws/demo/oldest_501").unwrap().unwrap();
        assert!(dp_dir.path().join(&synced.remote_prefix).is_file());
    }

    #[tokio::test]
    async fn sync_data_plane_rekey_preserves_per_version_encryption_and_destination_scope() {
        let dp_dir_1 = tempdir().unwrap();
        let dp_dir_2 = tempdir().unwrap();
        let dp_dir_3 = tempdir().unwrap();
        let home = tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.mounts
            .insert("m_fs".into(), mk_mount("fs", "", "", ""));
        cfg.data_plane = DataPlaneConfig {
            mode: "opendal".into(),
            mount_name: "m_fs".into(),
            root: dp_dir_1.path().to_string_lossy().to_string(),
            mount_sentinel: String::new(),
            share_sync_opendal: false,
            sync_transcripts: true,
            transcript_encryption: TranscriptEncryptionMode::None,
            sync_tables: true,
            encrypt_tables: false,
            max_cache_gb: 2,
        };
        write_config(home.path(), &cfg);
        let key = generate_key_bytes();
        write_key_file(&resolve_key_path(home.path(), "sync.key"), &key, true).unwrap();

        let store = Store::open(home.path()).unwrap();
        let tx_file = home.path().join("tx.jsonl");
        fs::write(&tx_file, "{\"role\":\"user\",\"content\":\"hello dp\"}\n").unwrap();
        store
            .ingest_transcript_file(
                &tx_file,
                "generic",
                Some("ses_dest"),
                None,
                "",
                "",
                ActorRef::default(),
            )
            .unwrap();
        store
            .tables_db()
            .create_table(
                "enc_tbl",
                &[ColumnDef {
                    name: "k".into(),
                    col_type: "TEXT".into(),
                }],
            )
            .unwrap();
        let mut row = Map::new();
        row.insert("k".into(), json!("secret_row"));
        store.tables_db().upsert_rows("enc_tbl", &[row]).unwrap();

        // Seed 2 per-version encrypted artifacts + 1 plaintext artifact while global encrypt_tables=false
        let p_v1 = b"PAR1_v1_secret_PAR1";
        let p_v2 = b"PAR1_v2_secret_PAR1";
        let p_plain = b"PAR1_plain_PAR1";
        let b_v1 = store.write_managed_blob(p_v1).unwrap();
        let b_v2 = store.write_managed_blob(p_v2).unwrap();
        let b_plain = store.write_managed_blob(p_plain).unwrap();
        let (img1, _) = store
            .write_todo_image_blob(b"\x89PNG\r\n\x1a\nimg1", "png")
            .unwrap();

        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![
                    OpPayload::AssetUpsert {
                        id: "ast_enc_vers".into(),
                        uri: "data://ws/demo/enc_vers".into(),
                        title: "EncVers".into(),
                        description: String::new(),
                        kind: "structured_dataset".into(),
                        storage_mode: "managed".into(),
                        source_url: String::new(),
                        mount_name: "managed_local".into(),
                        remote_prefix: String::new(),
                        local_blob_sha256: b_v2.clone(),
                        mime_type: "application/vnd.apache.parquet".into(),
                        byte_size: p_v2.len() as i64,
                        object_count: 1,
                        etag: b_v2[..16].to_string(),
                        schema: json!({}),
                        descriptor: AssetDescriptor::default(),
                        current_version: "v2".into(),
                        tags: vec![],
                        derived_from: vec![],
                        provenance: json!({
                            "versions": [
                                { "version": "v1", "local_blob_sha256": b_v1, "blake3": b_v1, "encrypted": true },
                                { "version": "v2", "local_blob_sha256": b_v2, "blake3": b_v2, "encrypted": true }
                            ]
                        }),
                        verification_status: "verified".into(),
                        timestamp: now_utc_rfc3339(),
                    },
                ],
            )
            .unwrap();

        // First push to dp_dir_1 with encrypt_tables=true so enc_tbl & enc_vers are encrypted on dp_dir_1
        cfg.data_plane.encrypt_tables = true;
        write_config(home.path(), &cfg);
        let r1 = sync_data_plane(&store, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(r1.transcripts_pushed, 1);
        assert_eq!(r1.tables_pushed, 3); // enc_tbl + enc_vers(v1,v2)
        assert_eq!(r1.todo_images_pushed, 1);
        assert!(!r1.incomplete);

        // Switch to fresh fs target dp_dir_2 -> ORDINARY sync (rekey=false)
        // MUST upload everything to dp_dir_2 (destination-scoped markers) instead of silently skipping!
        cfg.data_plane.root = dp_dir_2.path().to_string_lossy().to_string();
        cfg.data_plane.encrypt_tables = true;
        write_config(home.path(), &cfg);
        let r_switch = sync_data_plane(&store, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(r_switch.transcripts_pushed, 1);
        assert_eq!(r_switch.tables_pushed, 3);
        assert_eq!(r_switch.todo_images_pushed, 1);
        assert!(dp_dir_2
            .path()
            .join(format!("todo_images/{}", img1))
            .is_file());

        // Now add a plaintext artifact while encrypt_tables=false, and force `--rekey` to fresh dp_dir_3:
        // Previously encrypted artifact versions (v1, v2) AND encrypted enc_tbl MUST stay encrypted,
        // while the plaintext artifact stays plaintext until encrypt_tables=true!
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::AssetUpsert {
                    id: "ast_plain_ver".into(),
                    uri: "data://ws/demo/plain_ver".into(),
                    title: "PlainVer".into(),
                    description: String::new(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: b_plain.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: p_plain.len() as i64,
                    object_count: 1,
                    etag: b_plain[..16].to_string(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [
                            { "version": "v1", "local_blob_sha256": b_plain, "blake3": b_plain, "encrypted": false }
                        ]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();
        cfg.data_plane.root = dp_dir_3.path().to_string_lossy().to_string();
        cfg.data_plane.encrypt_tables = false;
        write_config(home.path(), &cfg);
        // First verify missing sync.key fails closed (never panics or downgrades!)
        fs::remove_file(resolve_key_path(home.path(), "sync.key")).unwrap();
        assert!(sync_data_plane(
            &store,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: Some(false),
                rekey: true,
            },
        )
        .await
        .is_err());

        write_key_file(&resolve_key_path(home.path(), "sync.key"), &key, true).unwrap();
        let r_rekey = sync_data_plane(
            &store,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: Some(false),
                rekey: true,
            },
        )
        .await
        .unwrap();
        assert_eq!(r_rekey.tables_pushed, 4);
        assert_eq!(r_rekey.todo_images_pushed, 0);
        assert!(!r_rekey.incomplete);

        let enc_tbl_ast = store
            .get_asset("table://crystallized/enc_tbl")
            .unwrap()
            .unwrap();
        assert_eq!(enc_tbl_ast.provenance["table_snapshot_encrypted"], json!(true));
        assert!(enc_tbl_ast.remote_prefix.ends_with(".json.zst.enc"));
        assert!(dp_dir_3.path().join(&enc_tbl_ast.remote_prefix).is_file());

        let enc_ast = store.get_asset("data://ws/demo/enc_vers").unwrap().unwrap();
        let enc_vers = enc_ast.provenance["versions"].as_array().unwrap();
        for (idx, expected_plain) in [p_v1.as_slice(), p_v2.as_slice()].iter().enumerate() {
            assert_eq!(enc_vers[idx]["encrypted"], json!(true));
            let rk = enc_vers[idx]["object_key"].as_str().unwrap();
            assert!(rk.ends_with(".parquet.enc"));
            let on_disk = fs::read(dp_dir_3.path().join(rk)).unwrap();
            assert!(!on_disk.starts_with(b"PAR1"));
            assert!(!on_disk.ends_with(b"PAR1"));
            let decrypted = decrypt_segment(&key, rk, &on_disk).unwrap();
            assert_eq!(decrypted.as_slice(), *expected_plain);
        }
        let plain_ast = store.get_asset("data://ws/demo/plain_ver").unwrap().unwrap();
        assert_eq!(plain_ast.provenance["versions"][0]["encrypted"], json!(false));
        let plain_rk = plain_ast.provenance["versions"][0]["object_key"]
            .as_str()
            .unwrap();
        assert!(plain_rk.ends_with(".parquet"));
        assert_eq!(fs::read(dp_dir_3.path().join(plain_rk)).unwrap(), p_plain);

        // Upgrading global encrypt_tables=true with `--rekey` upgrades previously plaintext version too
        cfg.data_plane.encrypt_tables = true;
        write_config(home.path(), &cfg);
        let r_upgrade = sync_data_plane(
            &store,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: Some(false),
                rekey: true,
            },
        )
        .await
        .unwrap();
        assert_eq!(r_upgrade.tables_pushed, 4);
        let upgraded_plain = store.get_asset("data://ws/demo/plain_ver").unwrap().unwrap();
        assert_eq!(
            upgraded_plain.provenance["versions"][0]["encrypted"],
            json!(true)
        );
        let up_rk = upgraded_plain.provenance["versions"][0]["object_key"]
            .as_str()
            .unwrap();
        assert!(up_rk.ends_with(".parquet.enc"));
        assert_eq!(
            decrypt_segment(&key, up_rk, &fs::read(dp_dir_3.path().join(up_rk)).unwrap()).unwrap(),
            p_plain
        );

        // Selection flags: transcripts-only leaves new todo images untouched!
        let (img2, _) = store
            .write_todo_image_blob(b"\x89PNG\r\n\x1a\nimg2_excluded", "png")
            .unwrap();
        let r_tx_only = sync_data_plane(
            &store,
            DataPlaneSyncRequest {
                sync_transcripts: Some(true),
                sync_tables: Some(false),
                sync_todo_images: None,
                rekey: true,
            },
        )
        .await
        .unwrap();
        assert_eq!(r_tx_only.transcripts_pushed, 1);
        assert_eq!(r_tx_only.todo_images_pushed, 0);
        assert!(!dp_dir_3
            .path()
            .join(format!("todo_images/{}", img2))
            .exists());
    }

    #[tokio::test]
    async fn sync_data_plane_hydrates_todo_images_beyond_500_todos() {
        let dp_dir = tempdir().unwrap();
        let home_a = tempdir().unwrap();
        let home_b = tempdir().unwrap();
        let make_cfg = || {
            let mut cfg = Config::default();
            cfg.mounts
                .insert("m_img".into(), mk_mount("fs", "", "", ""));
            cfg.data_plane = DataPlaneConfig {
                mode: "opendal".into(),
                mount_name: "m_img".into(),
                root: dp_dir.path().to_string_lossy().to_string(),
                mount_sentinel: String::new(),
                share_sync_opendal: false,
                sync_transcripts: false,
                transcript_encryption: TranscriptEncryptionMode::None,
                sync_tables: false,
                encrypt_tables: false,
                max_cache_gb: 2,
            };
            cfg
        };
        write_config(home_a.path(), &make_cfg());
        write_config(home_b.path(), &make_cfg());

        let store_a = Store::open(home_a.path()).unwrap();
        let store_b = Store::open(home_b.path()).unwrap();
        let png: &[u8] = b"\x89PNG\r\n\x1a\noldest_todo_501";
        let (bf, _) = store_a.write_todo_image_blob(png, "png").unwrap();
        let rep_push = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(rep_push.todo_images_pushed, 1);

        let mut ops = Vec::with_capacity(506);
        ops.push(OpPayload::TodoUpsert {
            id: "tod_oldest_501".into(),
            workstream_id: None,
            title: "Oldest Todo 501".into(),
            description: String::new(),
            status: "done".into(),
            priority: 3,
            blocker_reason: String::new(),
            due_at: None,
            tags: vec![],
            source: "user".into(),
            attachments: vec![kernel_core::models::TodoAttachment {
                blob_file: bf.clone(),
                filename: "old.png".into(),
                mime_type: "image/png".into(),
                byte_size: png.len() as i64,
                local_path: String::new(),
            }],
            timestamp: "2026-01-01T00:00:00Z".into(),
        });
        for i in 0..505 {
            ops.push(OpPayload::TodoUpsert {
                id: format!("tod_pad_{:04}", i),
                workstream_id: None,
                title: format!("Pad Todo {}", i),
                description: String::new(),
                status: "next".into(),
                priority: 2,
                blocker_reason: String::new(),
                due_at: None,
                tags: vec![],
                source: "user".into(),
                attachments: vec![],
                timestamp: format!("2026-06-01T00:{:02}:{:02}Z", i / 60, i % 60),
            });
        }
        store_b
            .commit_ops(ActorRef::default(), Some("personal"), ops)
            .unwrap();

        let rep_pull = sync_data_plane(&store_b, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(rep_pull.todo_images_hydrated, 1);
        assert!(!rep_pull.incomplete);
        let (hydrated_path, _) = store_b.todo_image_blob_path(&bf).unwrap();
        assert_eq!(fs::read(hydrated_path).unwrap(), png);

        // Plaintext-only rekey (`need_key == false`) on hydrated store_b succeeds without sync.key
        let rep_plain_rekey = sync_data_plane(
            &store_b,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: Some(true),
                rekey: true,
            },
        )
        .await
        .unwrap();
        assert!(!rep_plain_rekey.incomplete);
        assert_eq!(rep_plain_rekey.todo_images_pushed, 1);
    }

    #[tokio::test]
    async fn sync_data_plane_monotonic_encryption_blake3_integrity_2phase_commit_and_purge_lifecycle() {
        let dp_dir_1 = tempdir().unwrap();
        let dp_dir_2 = tempdir().unwrap();
        let dp_dir_fail = tempdir().unwrap();
        let home = tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.mounts.insert("m_fs".into(), mk_mount("fs", "", "", ""));
        cfg.data_plane = DataPlaneConfig {
            mode: "opendal".into(),
            mount_name: "m_fs".into(),
            root: dp_dir_1.path().to_string_lossy().to_string(),
            mount_sentinel: String::new(),
            share_sync_opendal: false,
            sync_transcripts: true,
            transcript_encryption: TranscriptEncryptionMode::None,
            sync_tables: true,
            encrypt_tables: false,
            max_cache_gb: 2,
        };
        write_config(home.path(), &cfg);
        let key = generate_key_bytes();
        write_key_file(&resolve_key_path(home.path(), "sync.key"), &key, true).unwrap();

        let store = Store::open(home.path()).unwrap();
        let p_art = b"PAR1_art_intact_payload_PAR1";
        let p_pq = b"PAR1_cryst_intact_payload_PAR1";
        let b_art = store.write_managed_blob(p_art).unwrap();
        let b_pq = store.write_managed_blob(p_pq).unwrap();
        let png_bytes = b"\x89PNG\r\n\x1a\nintact_todo_png";
        let (img_bf, img_path) = store.write_todo_image_blob(png_bytes, "png").unwrap();

        let tx_file = home.path().join("tx_life.jsonl");
        fs::write(&tx_file, "{\"role\":\"user\",\"content\":\"hello purge lifecycle\"}\n").unwrap();
        store
            .ingest_transcript_file(
                &tx_file,
                "generic",
                Some("ses_life"),
                None,
                "",
                "",
                ActorRef::default(),
            )
            .unwrap();

        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![
                    OpPayload::AssetUpsert {
                        id: "ast_art_life".into(),
                        uri: "data://ws/demo/art_life".into(),
                        title: "ArtLife".into(),
                        description: String::new(),
                        kind: "structured_dataset".into(),
                        storage_mode: "managed".into(),
                        source_url: String::new(),
                        mount_name: "managed_local".into(),
                        remote_prefix: String::new(),
                        local_blob_sha256: b_art.clone(),
                        mime_type: "application/vnd.apache.parquet".into(),
                        byte_size: p_art.len() as i64,
                        object_count: 1,
                        etag: b_art[..16].to_string(),
                        schema: json!({}),
                        descriptor: AssetDescriptor::default(),
                        current_version: "v1".into(),
                        tags: vec![],
                        derived_from: vec![],
                        provenance: json!({
                            "versions": [{ "version": "v1", "local_blob_sha256": b_art, "blake3": b_art, "encrypted": false }]
                        }),
                        verification_status: "verified".into(),
                        timestamp: now_utc_rfc3339(),
                    },
                    OpPayload::AssetUpsert {
                        id: "ast_pq_life".into(),
                        uri: "dataset://crystallized/pq_life".into(),
                        title: "pq_life".into(),
                        description: String::new(),
                        kind: "parquet_dataset".into(),
                        storage_mode: "managed".into(),
                        source_url: String::new(),
                        mount_name: "managed_local".into(),
                        remote_prefix: String::new(),
                        local_blob_sha256: b_pq.clone(),
                        mime_type: "application/vnd.apache.parquet".into(),
                        byte_size: p_pq.len() as i64,
                        object_count: 1,
                        etag: b_pq[..16].to_string(),
                        schema: json!({}),
                        descriptor: AssetDescriptor::default(),
                        current_version: "v1".into(),
                        tags: vec![],
                        derived_from: vec![],
                        provenance: json!({ "blake3_hash": b_pq, "encrypted": false }),
                        verification_status: "verified".into(),
                        timestamp: now_utc_rfc3339(),
                    },
                ],
            )
            .unwrap();

        // 1. Initial plaintext sync to dp_dir_1 (+ verify idempotent push_todo_image_if_configured)
        let r1 = sync_data_plane(&store, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(r1.transcripts_pushed, 1);
        assert_eq!(r1.tables_pushed, 2);
        assert_eq!(r1.todo_images_pushed, 1);
        assert!(!r1.incomplete);
        push_todo_image_if_configured(&store, &img_bf, png_bytes).await;

        // 2. Enabling transcript & todo-image encryption on SAME dp_dir_1 -> ORDINARY sync (rekey=false)
        // MUST upload the new `.enc` objects (never skip on old non-enc marker!) AND cold receiver hydrates them!
        cfg.data_plane.transcript_encryption = TranscriptEncryptionMode::XChaCha20Poly1305;
        cfg.sync.encryption = kernel_core::config::SyncEncryptionMode::XChaCha20Poly1305;
        write_config(home.path(), &cfg);
        let r_enc_same = sync_data_plane(&store, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(r_enc_same.transcripts_pushed, 1);
        assert_eq!(r_enc_same.todo_images_pushed, 1);
        assert!(dp_dir_1
            .path()
            .join(format!("todo_images/{}.enc", img_bf))
            .is_file());

        // Cold receiver with encrypted config recovers transcript & todo image from dp_dir_1
        let cold_home = tempdir().unwrap();
        write_config(cold_home.path(), &cfg);
        write_key_file(&resolve_key_path(cold_home.path(), "sync.key"), &key, true).unwrap();
        let cold_store = Store::open(cold_home.path()).unwrap();
        store.seal_wal().unwrap();
        let (ops_src, _, _) = OpLogManager::read_all_ops(store.store_dir()).unwrap();
        for e in ops_src {
            cold_store
                .commit_ops(ActorRef::default(), Some(&e.scope_id), vec![e.payload])
                .unwrap();
        }
        let r_cold = sync_data_plane(&cold_store, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(r_cold.transcripts_hydrated, 1);
        assert!(r_cold.turns_hydrated >= 1);
        let got_png = hydrate_todo_image_on_demand(&cold_store, &img_bf)
            .await
            .unwrap();
        assert_eq!(got_png.as_slice(), png_bytes);

        // 3. Monotonic encryption on startup/ordinary sync: switching to empty dp_dir_2 with
        // `encrypt_tables=true` and running ORDINARY sync MUST write ONLY `.parquet.enc` (ZERO plaintext `PAR1`)!
        cfg.data_plane.root = dp_dir_2.path().to_string_lossy().to_string();
        cfg.data_plane.encrypt_tables = true;
        write_config(home.path(), &cfg);
        let r_mono = sync_data_plane(&store, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(r_mono.tables_pushed, 2);
        let art_after_mono = store.get_asset("data://ws/demo/art_life").unwrap().unwrap();
        let pq_after_mono = store
            .get_asset("dataset://crystallized/pq_life")
            .unwrap()
            .unwrap();
        assert!(art_after_mono.remote_prefix.ends_with(".parquet.enc"));
        assert!(pq_after_mono.remote_prefix.ends_with(".parquet.enc"));
        assert!(!fs::read(dp_dir_2.path().join(&art_after_mono.remote_prefix))
            .unwrap()
            .starts_with(b"PAR1"));
        assert!(!fs::read(dp_dir_2.path().join(&pq_after_mono.remote_prefix))
            .unwrap()
            .starts_with(b"PAR1"));
        // Verify zero plain `.parquet` files exist under dp_dir_2
        for sub in ["artifacts/ws/demo/art_life", "crystallized/pq_life"] {
            for ent in fs::read_dir(dp_dir_2.path().join(sub)).unwrap() {
                let fname = ent.unwrap().file_name().to_string_lossy().to_string();
                assert!(fname.ends_with(".parquet.enc"), "unexpected plaintext file: {}", fname);
            }
        }

        // 4. BLAKE3 integrity guard: truncated & 1-byte-flipped local blobs MUST fail preflight & ordinary sync
        //    and NEVER overwrite healthy remote objects!
        let art_blob_path = store.managed_blob_path(&b_art);
        let pq_blob_path = store.managed_blob_path(&b_pq);
        let tx_chunk = store.list_transcript_chunks_for_sync().unwrap().pop().unwrap();
        let tx_blob_path = store.data_store_dir().join(&tx_chunk.blob_rel_path);
        let orig_tx_bytes = fs::read(&tx_blob_path).unwrap();
        let orig_remote_art = fs::read(dp_dir_2.path().join(&art_after_mono.remote_prefix)).unwrap();

        // Corrupt all 4: truncate art, 1-byte flip pq (preserving length!), corrupt tx, corrupt todo image
        fs::write(&art_blob_path, &p_art[..p_art.len() / 2]).unwrap();
        let mut flipped_pq = p_pq.to_vec();
        flipped_pq[5] ^= 0xFF;
        fs::write(&pq_blob_path, &flipped_pq).unwrap();
        fs::write(&tx_blob_path, b"corrupted_tx").unwrap();
        fs::write(&img_path, b"corrupted_png").unwrap();

        let r_corrupt_rekey = sync_data_plane(
            &store,
            DataPlaneSyncRequest {
                sync_transcripts: Some(true),
                sync_tables: Some(true),
                sync_todo_images: Some(true),
                rekey: true,
            },
        )
        .await
        .unwrap();
        assert!(r_corrupt_rekey.incomplete);
        assert_eq!(r_corrupt_rekey.skipped_missing_blobs, 4);
        assert_eq!(r_corrupt_rekey.tables_pushed, 0);
        assert_eq!(r_corrupt_rekey.transcripts_pushed, 0);
        assert_eq!(r_corrupt_rekey.todo_images_pushed, 0);
        assert_eq!(
            fs::read(dp_dir_2.path().join(&art_after_mono.remote_prefix)).unwrap(),
            orig_remote_art,
            "corrupted local blob must never overwrite intact remote object"
        );

        // Ordinary sync against a fresh root also refuses all 4 corrupted blobs
        let dp_dir_corrupt_ord = tempdir().unwrap();
        cfg.data_plane.root = dp_dir_corrupt_ord.path().to_string_lossy().to_string();
        write_config(home.path(), &cfg);
        let r_corrupt_ord = sync_data_plane(&store, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert!(r_corrupt_ord.incomplete);
        assert_eq!(r_corrupt_ord.skipped_missing_blobs, 4);
        assert_eq!(r_corrupt_ord.tables_pushed, 0);
        assert_eq!(r_corrupt_ord.transcripts_pushed, 0);
        assert_eq!(r_corrupt_ord.todo_images_pushed, 0);

        // Restore all 4 intact blobs
        fs::write(&art_blob_path, p_art).unwrap();
        fs::write(&pq_blob_path, p_pq).unwrap();
        fs::write(&tx_blob_path, &orig_tx_bytes).unwrap();
        fs::write(&img_path, png_bytes).unwrap();

        // 5. 2-phase atomic metadata commit + orphaned transcript tracking:
        //    obstruct `dp_dir_fail/crystallized` with a regular file so `1` (`ses_life`) and `2c` (`art_life`)
        //    write succeed, then `2d` (`pq_life`) fails -> Control Plane asset pointers stay untouched,
        //    while `ses_life`'s physically written remote copy on `dp_dir_fail` IS durably tracked for cleanup!
        fs::write(dp_dir_fail.path().join("crystallized"), b"blocker").unwrap();
        cfg.data_plane.root = dp_dir_fail.path().to_string_lossy().to_string();
        write_config(home.path(), &cfg);
        let art_before_fail = store.get_asset("data://ws/demo/art_life").unwrap().unwrap();
        assert!(sync_data_plane(
            &store,
            DataPlaneSyncRequest {
                sync_transcripts: Some(true),
                sync_tables: Some(true),
                sync_todo_images: Some(false),
                rekey: true,
            },
        )
        .await
        .is_err());
        let art_after_fail = store.get_asset("data://ws/demo/art_life").unwrap().unwrap();
        assert_eq!(
            art_after_fail.source_url, art_before_fail.source_url,
            "mid-sync failure must not mutate earlier asset's source_url"
        );
        assert_eq!(
            data_plane_status(&store).unwrap().uploaded_objects,
            0,
            "mid-sync failure must not commit partial upload markers"
        );
        assert_eq!(
            store.list_transcript_remote_objects("ses_life").unwrap().len(),
            4,
            "dp_dir_1 (plain+enc) + dp_dir_2 (enc) + failed dp_dir_fail (enc) must all be tracked durably"
        );

        // 6. Transcript purge lifecycle across encoding upgrade (dp_dir_1 has BOTH plain + enc!),
        //    cross-destination migration (dp_dir_2 & dp_dir_fail ALSO have enc!), index.db wipe rebuild,
        //    delete failure & retry, legacy upload promotion, and offline retry!
        cfg.data_plane.root = dp_dir_2.path().to_string_lossy().to_string();
        write_config(home.path(), &cfg);
        let tx_rec_dp2 = sync_data_plane(
            &store,
            DataPlaneSyncRequest {
                sync_transcripts: Some(true),
                sync_tables: Some(false),
                sync_todo_images: Some(false),
                rekey: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(tx_rec_dp2.transcripts_pushed, 0); // already pushed during step 3

        // Purging at dp_dir_2 deletes dp_dir_2's 1 copy AND honestly reports dp_dir_1 (2) + dp_dir_fail (1) retained!
        let p_dp2 = purge_transcript_session_with_remote(&store, "ses_life", ActorRef::default())
            .await
            .unwrap();
        assert_eq!(p_dp2.removed_remote_blobs, 1);
        assert_eq!(p_dp2.retained_other_destinations, 3);
        assert_eq!(p_dp2.unresolved_remote_blobs, 0);
        assert_eq!(
            fs::read_dir(dp_dir_2.path().join("transcripts/ses_life"))
                .unwrap()
                .count(),
            0
        );

        // Switching to dp_dir_fail and re-purging cleans up the orphaned transcript written before mid-sync error!
        cfg.data_plane.root = dp_dir_fail.path().to_string_lossy().to_string();
        write_config(home.path(), &cfg);
        let p_fail_dest =
            purge_transcript_session_with_remote(&store, "ses_life", ActorRef::default())
                .await
                .unwrap();
        assert_eq!(p_fail_dest.removed_remote_blobs, 1);
        assert_eq!(p_fail_dest.retained_other_destinations, 2);
        assert_eq!(p_fail_dest.unresolved_remote_blobs, 0);
        assert_eq!(
            fs::read_dir(dp_dir_fail.path().join("transcripts/ses_life"))
                .unwrap()
                .count(),
            0
        );

        // Wipe cache/index.db* and reopen Store BEFORE purging dp_dir_1 -> proves durable ledger survives rebuild!
        drop(store);
        for entry in fs::read_dir(home.path().join("cache")).unwrap().flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with("index.db")
            {
                let _ = fs::remove_file(entry.path());
            }
        }
        let store = Store::open(home.path()).unwrap();

        // Switching back to dp_dir_1 and re-purging deletes BOTH old plain `.jsonl.zst` AND `.jsonl.zst.enc`!
        cfg.data_plane.root = dp_dir_1.path().to_string_lossy().to_string();
        write_config(home.path(), &cfg);
        // Simulate one failed remote delete first by replacing one file with a non-empty dir
        let dp1_tx_dir = dp_dir_1.path().join("transcripts/ses_life");
        let first_dp1_file = fs::read_dir(&dp1_tx_dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::remove_file(&first_dp1_file).unwrap();
        fs::create_dir_all(first_dp1_file.join("blocker_sub")).unwrap();
        fs::write(first_dp1_file.join("blocker_sub/x"), b"1").unwrap();

        let p_dp1_partial =
            purge_transcript_session_with_remote(&store, "ses_life", ActorRef::default())
                .await
                .unwrap();
        assert_eq!(p_dp1_partial.removed_remote_blobs, 1);
        assert_eq!(p_dp1_partial.unresolved_remote_blobs, 1);

        // Clear obstruction and retry -> deletes remaining record cleanly!
        fs::remove_dir_all(&first_dp1_file).unwrap();
        let p_dp1_retry =
            purge_transcript_session_with_remote(&store, "ses_life", ActorRef::default())
                .await
                .unwrap();
        assert_eq!(p_dp1_retry.removed_remote_blobs, 1);
        assert_eq!(p_dp1_retry.unresolved_remote_blobs, 0);
        assert_eq!(p_dp1_retry.retained_other_destinations, 0);
        assert!(store
            .list_transcript_remote_objects("ses_life")
            .unwrap()
            .is_empty());

        // Also cover empty-records purge in unit tests
        let p_empty = purge_transcript_session_with_remote(&store, "ses_life", ActorRef::default())
            .await
            .unwrap();
        assert_eq!(p_empty.removed_remote_blobs, 0);
        assert_eq!(p_empty.unresolved_remote_blobs, 0);

        // Cover legacy ephemeral `data_plane_uploads` promotion during purge (pre-upgrade compatibility)
        let leg_jsonl = home.path().join("ses_legacy.jsonl");
        fs::write(
            &leg_jsonl,
            "{\"role\":\"user\",\"timestamp\":\"2026-02-08T00:00:00Z\",\"content\":\"legacy upload\"}\n",
        )
        .unwrap();
        store
            .ingest_transcript_file(
                &leg_jsonl,
                "generic",
                Some("ses_legacy"),
                None,
                "",
                "",
                ActorRef::default(),
            )
            .unwrap();
        let leg_chunk = store
            .list_transcript_chunks_for_sync()
            .unwrap()
            .into_iter()
            .find(|c| c.session_id == "ses_legacy")
            .unwrap();
        let leg_rk = format!("transcripts/ses_legacy/{}.jsonl.zst", leg_chunk.chunk_id);
        let leg_remote_path = dp_dir_1.path().join(&leg_rk);
        fs::create_dir_all(leg_remote_path.parent().unwrap()).unwrap();
        fs::write(&leg_remote_path, b"legacy_remote").unwrap();
        store
            .record_data_plane_upload(
                &format!("transcript:{}", leg_chunk.chunk_id),
                &leg_rk,
                "transcript_chunk",
                &leg_chunk.blake3_hash,
                13,
                false,
            )
            .unwrap();
        let p_legacy =
            purge_transcript_session_with_remote(&store, "ses_legacy", ActorRef::default())
                .await
                .unwrap();
        assert_eq!(p_legacy.removed_remote_blobs, 1);
        assert_eq!(p_legacy.unresolved_remote_blobs, 0);
        assert!(!leg_remote_path.exists());
        assert!(store
            .list_transcript_remote_objects("ses_legacy")
            .unwrap()
            .is_empty());

        // Cover unavailable Data Plane -> index.db wipe -> reconnect -> retry purge cleanup!
        let dp1_dest = resolve_ready_data_plane(&store).unwrap().destination_id();
        let unavail_rk = "transcripts/ses_unavail/chk_u.jsonl.zst";
        let unavail_remote_path = dp_dir_1.path().join(unavail_rk);
        fs::create_dir_all(unavail_remote_path.parent().unwrap()).unwrap();
        fs::write(&unavail_remote_path, b"retry_me").unwrap();
        store
            .commit_ops(
                ActorRef::default(),
                None,
                vec![OpPayload::TranscriptRemoteObjectRecorded {
                    session_id: "ses_unavail".into(),
                    chunk_id: "chk_u".into(),
                    destination_id: dp1_dest,
                    remote_key: unavail_rk.into(),
                    blake3_hash: "h".into(),
                    encrypted: false,
                    timestamp: "2026-02-08T10:00:00Z".into(),
                }],
            )
            .unwrap();
        cfg.data_plane.mode = "local".into();
        write_config(home.path(), &cfg);
        let p_unavail =
            purge_transcript_session_with_remote(&store, "ses_unavail", ActorRef::default())
                .await
                .unwrap();
        assert_eq!(p_unavail.unresolved_remote_blobs, 1);
        assert!(unavail_remote_path.exists());

        drop(store);
        for entry in fs::read_dir(home.path().join("cache")).unwrap().flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with("index.db")
            {
                let _ = fs::remove_file(entry.path());
            }
        }
        cfg.data_plane.mode = "opendal".into();
        write_config(home.path(), &cfg);
        let store_rebuilt = Store::open(home.path()).unwrap();
        let p_unavail_retry = purge_transcript_session_with_remote(
            &store_rebuilt,
            "ses_unavail",
            ActorRef::default(),
        )
        .await
        .unwrap();
        assert_eq!(p_unavail_retry.removed_remote_blobs, 1);
        assert_eq!(p_unavail_retry.unresolved_remote_blobs, 0);
        assert!(!unavail_remote_path.exists());
    }

    #[tokio::test]
    async fn paired_sanitized_transcript_sessions_purge_isolated_locally_remotely_and_on_clean_home_restore()
    {
        let home_a = tempdir().unwrap();
        let dp_dir = tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.mounts.insert("m_fs".into(), mk_mount("fs", "", "", ""));
        cfg.sync.encryption = kernel_core::config::SyncEncryptionMode::XChaCha20Poly1305;
        cfg.data_plane.mode = "opendal".into();
        cfg.data_plane.mount_name = "m_fs".into();
        cfg.data_plane.root = dp_dir.path().to_string_lossy().to_string();
        cfg.data_plane.sync_transcripts = true;
        cfg.data_plane.transcript_encryption =
            kernel_core::config::TranscriptEncryptionMode::XChaCha20Poly1305;
        cfg.data_plane.sync_tables = false;
        write_config(home_a.path(), &cfg);
        let key = generate_key_bytes();
        write_key_file(&resolve_key_path(home_a.path(), "sync.key"), &key, true).unwrap();

        let store_a = Store::open(home_a.path()).unwrap();
        let f_under = home_a.path().join("u.jsonl");
        let f_colon = home_a.path().join("c.jsonl");
        let f_dot = home_a.path().join("d.jsonl");
        fs::write(
            &f_under,
            "{\"role\":\"user\",\"timestamp\":\"2026-02-08T01:00:00Z\",\"content\":\"underscore session\"}\n",
        )
        .unwrap();
        fs::write(
            &f_colon,
            "{\"role\":\"user\",\"timestamp\":\"2026-02-08T01:00:30Z\",\"content\":\"colon session shares sanitized dir\"}\n",
        )
        .unwrap();
        fs::write(
            &f_dot,
            "{\"role\":\"user\",\"timestamp\":\"2026-02-08T01:01:00Z\",\"content\":\"dot session matches LIKE wildcard\"}\n",
        )
        .unwrap();
        store_a
            .ingest_transcript_file(
                &f_under,
                "generic",
                Some("ses_a_b"),
                None,
                "",
                "",
                ActorRef::default(),
            )
            .unwrap();
        store_a
            .ingest_transcript_file(
                &f_colon,
                "generic",
                Some("ses_a:b"),
                None,
                "",
                "",
                ActorRef::default(),
            )
            .unwrap();
        store_a
            .ingest_transcript_file(
                &f_dot,
                "generic",
                Some("ses_a.b"),
                None,
                "",
                "",
                ActorRef::default(),
            )
            .unwrap();

        let sync_a = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(sync_a.transcripts_pushed, 3);

        let chunks_before = store_a.list_transcript_chunks_for_sync().unwrap();
        let colon_blob_rel = chunks_before
            .iter()
            .find(|c| c.session_id == "ses_a:b")
            .unwrap()
            .blob_rel_path
            .clone();
        let dot_blob_rel = chunks_before
            .iter()
            .find(|c| c.session_id == "ses_a.b")
            .unwrap()
            .blob_rel_path
            .clone();

        // Purge ONLY `ses_a_b` -> must delete exactly 1 local blob & 1 remote object,
        // leaving BOTH `ses_a:b` (same sanitized dir `ses_a_b`!) and `ses_a.b` (SQL LIKE `_` match!) untouched!
        let purge = purge_transcript_session_with_remote(&store_a, "ses_a_b", ActorRef::default())
            .await
            .unwrap();
        assert_eq!(purge.removed_blobs, 1);
        assert_eq!(purge.removed_remote_blobs, 1);
        assert_eq!(purge.unresolved_remote_blobs, 0);
        assert!(store_a.data_store_dir().join(&colon_blob_rel).is_file());
        assert!(store_a.data_store_dir().join(&dot_blob_rel).is_file());
        assert_eq!(
            fs::read_dir(dp_dir.path().join("transcripts/ses_a_b"))
                .unwrap()
                .count(),
            1
        );
        assert_eq!(
            fs::read_dir(dp_dir.path().join("transcripts/ses_a.b"))
                .unwrap()
                .count(),
            1
        );
        assert_eq!(
            store_a
                .list_transcript_remote_objects("ses_a:b")
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            store_a
                .list_transcript_remote_objects("ses_a.b")
                .unwrap()
                .len(),
            1
        );
        assert!(store_a
            .list_transcript_remote_objects("ses_a_b")
            .unwrap()
            .is_empty());

        // Restore into a clean fresh home_b with ONLY OpLog + sync.key + config.toml + dp_dir
        let home_b = tempdir().unwrap();
        write_config(home_b.path(), &cfg);
        fs::copy(
            home_a.path().join("sync.key"),
            home_b.path().join("sync.key"),
        )
        .unwrap();
        let oplog_src = home_a.path().join("store/ops");
        let oplog_dst = home_b.path().join("store/ops");
        fs::create_dir_all(&oplog_dst).unwrap();
        for entry in fs::read_dir(&oplog_src).unwrap().flatten() {
            if entry.path().is_file() {
                fs::copy(entry.path(), oplog_dst.join(entry.file_name())).unwrap();
            }
        }
        let store_b = Store::open(home_b.path()).unwrap();
        let hyd = sync_data_plane(&store_b, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(hyd.skipped_missing_blobs, 0);
        assert_eq!(hyd.transcripts_hydrated, 2);
        let turns_colon = store_b
            .read_transcript_turns("ses_a:b", 0, 10)
            .unwrap();
        assert_eq!(turns_colon.len(), 1);
        assert_eq!(turns_colon[0].content, "colon session shares sanitized dir");
        let turns_dot = store_b
            .read_transcript_turns("ses_a.b", 0, 10)
            .unwrap();
        assert_eq!(turns_dot.len(), 1);
        assert_eq!(turns_dot[0].content, "dot session matches LIKE wildcard");
        assert!(store_b
            .get_transcript_session("ses_a_b")
            .unwrap()
            .unwrap()
            .purged);

        // Write-ahead intent durability: even if `dp.op.write` itself fails mid-upload (or crashes),
        // `TranscriptRemoteObjectRecorded` is ALREADY committed beforehand and purge cleans it up idempotently!
        let dp_tx_fail = tempdir().unwrap();
        fs::write(dp_tx_fail.path().join("transcripts"), b"blocker").unwrap();
        let mut fail_cfg = cfg.clone();
        fail_cfg.data_plane.root = dp_tx_fail.path().to_string_lossy().to_string();
        write_config(home_b.path(), &fail_cfg);
        assert!(sync_data_plane(
            &store_b,
            DataPlaneSyncRequest {
                sync_transcripts: Some(true),
                sync_tables: Some(false),
                sync_todo_images: Some(false),
                rekey: true,
            },
        )
        .await
        .is_err());
        let fail_dest = resolve_ready_data_plane(&store_b).unwrap().destination_id();
        let tracked_for_fail: Vec<_> = store_b
            .list_transcript_remote_objects("ses_a:b")
            .unwrap()
            .into_iter()
            .chain(store_b.list_transcript_remote_objects("ses_a.b").unwrap())
            .filter(|r| r.destination_id == fail_dest)
            .collect();
        assert_eq!(tracked_for_fail.len(), 1);
        let tracked_sid = tracked_for_fail[0].session_id.clone();
        fs::remove_file(dp_tx_fail.path().join("transcripts")).unwrap();
        let p_wa = purge_transcript_session_with_remote(&store_b, &tracked_sid, ActorRef::default())
            .await
            .unwrap();
        assert_eq!(p_wa.removed_remote_blobs, 1);
        assert_eq!(p_wa.unresolved_remote_blobs, 0);
    }

    #[tokio::test]
    async fn data_plane_preserves_unsynchronized_local_table_edits_across_index_rebuild() {
        let dp_dir = tempdir().unwrap();
        let home_a = tempdir().unwrap();
        let home_b = tempdir().unwrap();

        let mut cfg = Config::default();
        cfg.mounts.insert("m_fs".into(), mk_mount("fs", "", "", ""));
        cfg.data_plane.mode = "opendal".into();
        cfg.data_plane.mount_name = "m_fs".into();
        cfg.data_plane.root = dp_dir.path().to_string_lossy().to_string();
        cfg.data_plane.encrypt_tables = false;
        write_config(home_a.path(), &cfg);
        write_config(home_b.path(), &cfg);

        // 1. Device A creates `orders`, inserts row 1, and syncs H1 to Data Plane
        let store_a = Store::open(home_a.path()).unwrap();
        store_a
            .tables_db()
            .create_table(
                "orders",
                &[
                    ColumnDef {
                        name: "id".into(),
                        col_type: "INTEGER".into(),
                    },
                    ColumnDef {
                        name: "note".into(),
                        col_type: "TEXT".into(),
                    },
                ],
            )
            .unwrap();
        let mut row1 = Map::new();
        row1.insert("id".into(), json!(1));
        row1.insert("note".into(), json!("synced_v1"));
        store_a.tables_db().upsert_rows("orders", &[row1]).unwrap();
        let r_push1 = sync_data_plane(
            &store_a,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: Some(false),
                rekey: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(r_push1.tables_pushed, 1);
        assert!(!store_a
            .tables_db()
            .get_table_sync_meta("orders")
            .unwrap()
            .unwrap()
            .local_dirty);

        // Device B pulls H1 cleanly (clean baseline)
        let store_b = Store::open(home_b.path()).unwrap();
        let _ = store_a.seal_wal().unwrap();
        let seg_paths: Vec<_> = OpLogManager::list_sealed_segments(&store_a.store_dir())
            .unwrap()
            .into_iter()
            .map(|s| s.path)
            .collect();
        store_b.ingest_remote_segments(&seg_paths).unwrap();
        let r_pull_b1 = sync_data_plane(
            &store_b,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: Some(false),
                rekey: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(r_pull_b1.tables_pulled, 1);

        // 2. Device A adds local unsynchronized row 2, then wipes cache/index.db (destroying ephemeral upload markers!)
        let mut row2 = Map::new();
        row2.insert("id".into(), json!(2));
        row2.insert("note".into(), json!("local_unsynced_v2"));
        store_a.tables_db().upsert_rows("orders", &[row2]).unwrap();
        drop(store_a);
        fs::remove_file(home_a.path().join("cache/index.db")).unwrap();

        let store_a_rebuilt = Store::open(home_a.path()).unwrap();
        let r_sync_after_rebuild = sync_data_plane(
            &store_a_rebuilt,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: Some(false),
                rekey: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(r_sync_after_rebuild.tables_pulled, 0);
        assert_eq!(r_sync_after_rebuild.tables_pushed, 1);
        assert!(r_sync_after_rebuild
            .notes
            .iter()
            .any(|n| n.contains("preserved unsynchronized local edits")));
        let rows_a = store_a_rebuilt
            .tables_db()
            .query_readonly("SELECT id, note FROM orders ORDER BY id", 10)
            .unwrap();
        assert_eq!(rows_a.row_count, 2);
        assert_eq!(rows_a.rows[1]["note"], "local_unsynced_v2");

        // 3. Rebuilding index.db when local == remote short-circuits cleanly without pull or push
        drop(store_a_rebuilt);
        fs::remove_file(home_a.path().join("cache/index.db")).unwrap();
        let store_a_clean = Store::open(home_a.path()).unwrap();
        let r_same = sync_data_plane(
            &store_a_clean,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: Some(false),
                rekey: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(r_same.tables_pulled, 0);
        assert_eq!(r_same.tables_pushed, 0);

        // 4. Device B (unmodified clean baseline at H1) pulls newer remote H2 cleanly!
        let _ = store_a_clean.seal_wal().unwrap();
        let all_segs_a: Vec<_> = OpLogManager::list_sealed_segments(&store_a_clean.store_dir())
            .unwrap()
            .into_iter()
            .map(|s| s.path)
            .collect();
        store_b.ingest_remote_segments(&all_segs_a).unwrap();

        let r_pull_b2 = sync_data_plane(
            &store_b,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: Some(false),
                rekey: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(r_pull_b2.tables_pulled, 1);
        let rows_b = store_b
            .tables_db()
            .query_readonly("SELECT id, note FROM orders ORDER BY id", 10)
            .unwrap();
        assert_eq!(rows_b.row_count, 2);
        assert_eq!(rows_b.rows[1]["note"], "local_unsynced_v2");

        // 5. If a newer remote table snapshot object is missing on a fresh Data Plane root,
        //    Phase 2a skips NotFound cleanly when the table already exists locally.
        let mut row3 = Map::new();
        row3.insert("id".into(), json!(3));
        row3.insert("note".into(), json!("synced_v3"));
        store_a_clean.tables_db().upsert_rows("orders", &[row3]).unwrap();
        let _ = sync_data_plane(
            &store_a_clean,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: Some(false),
                rekey: false,
            },
        )
        .await
        .unwrap();
        let _ = store_a_clean.seal_wal().unwrap();
        let all_segs_a3: Vec<_> = OpLogManager::list_sealed_segments(&store_a_clean.store_dir())
            .unwrap()
            .into_iter()
            .map(|s| s.path)
            .collect();
        store_b.ingest_remote_segments(&all_segs_a3).unwrap();
        let dp_empty = tempdir().unwrap();
        let mut empty_cfg = cfg.clone();
        empty_cfg.data_plane.root = dp_empty.path().to_string_lossy().to_string();
        write_config(home_b.path(), &empty_cfg);
        let r_missing_b = sync_data_plane(
            &store_b,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: Some(false),
                rekey: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(r_missing_b.tables_pulled, 0);
    }

    #[tokio::test]
    async fn data_plane_sweep_patch_preserves_concurrent_v2_and_skips_stale_or_missing_assets() {
        let dp_dir = tempdir().unwrap();
        let home = tempdir().unwrap();

        let mut cfg = Config::default();
        cfg.mounts.insert("m_fs".into(), mk_mount("fs", "", "", ""));
        cfg.data_plane.mode = "opendal".into();
        cfg.data_plane.mount_name = "m_fs".into();
        cfg.data_plane.root = dp_dir.path().to_string_lossy().to_string();
        cfg.data_plane.sync_transcripts = false;
        cfg.data_plane.sync_tables = true;
        cfg.data_plane.encrypt_tables = false;
        write_config(home.path(), &cfg);

        let store = Arc::new(Store::open(home.path()).unwrap());
        let dp = resolve_ready_data_plane(&store).unwrap();

        let b1 = blake3::hash(b"v1-bytes").to_hex().to_string();
        let b2 = blake3::hash(b"v2-bytes").to_hex().to_string();
        let b1_path = store.managed_blob_path(&b1);
        fs::create_dir_all(b1_path.parent().unwrap()).unwrap();
        fs::write(&b1_path, b"v1-bytes").unwrap();
        let b2_path = store.managed_blob_path(&b2);
        fs::create_dir_all(b2_path.parent().unwrap()).unwrap();
        fs::write(&b2_path, b"v2-bytes").unwrap();

        // Simulate `data put` committing v2 AFTER background sweep already read v1 and uploaded v1's blob
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::AssetUpsert {
                    id: "ast_race".into(),
                    uri: "data://ws/demo/race_tbl".into(),
                    title: "RaceTbl".into(),
                    description: String::new(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: b2.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 8,
                    object_count: 1,
                    etag: b2[..16].to_string(),
                    schema: json!({"v": 2}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v2".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [
                            { "version": "v1", "local_blob_sha256": b1, "blake3": b1 },
                            { "version": "v2", "local_blob_sha256": b2, "blake3": b2 }
                        ]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();

        let v1_patch = PendingArtifactPatch {
            uri: "data://ws/demo/race_tbl".into(),
            versions: vec![PendingArtifactVersionPatch {
                ver_tag: "v1".into(),
                blake3: b1.clone(),
                remote_key: "artifacts/ws/demo/race_tbl/v1-obj.parquet".into(),
                encrypted: false,
            }],
        };
        let (scope, op) = build_fresh_artifact_patch_op(&store, &dp, &v1_patch)
            .unwrap()
            .expect("must emit patch op");
        store.commit_ops(ActorRef::default(), Some(&scope), vec![op]).unwrap();
        let after = store.get_asset("data://ws/demo/race_tbl").unwrap().unwrap();
        // v2 MUST NOT be rolled back to v1!
        assert_eq!(after.current_version, "v2");
        assert_eq!(after.local_blob_sha256, b2);
        assert_eq!(after.etag, b2[..16]);
        // v1's object_key MUST still be backfilled cleanly inside provenance.versions
        let vers = after.provenance["versions"].as_array().unwrap();
        assert_eq!(vers[0]["object_key"], "artifacts/ws/demo/race_tbl/v1-obj.parquet");
        assert!(vers[1].get("object_key").is_none());

        // Edge cases returning Ok(None): missing asset, asset without versions array, mismatched blake3
        assert!(build_fresh_artifact_patch_op(
            &store,
            &dp,
            &PendingArtifactPatch {
                uri: "data://ws/demo/deleted".into(),
                versions: vec![],
            },
        )
        .unwrap()
        .is_none());
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::AssetUpsert {
                    id: "ast_novers".into(),
                    uri: "data://ws/demo/no_vers".into(),
                    title: "NoVers".into(),
                    description: String::new(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: b1.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 8,
                    object_count: 1,
                    etag: b1[..16].to_string(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();
        assert!(build_fresh_artifact_patch_op(
            &store,
            &dp,
            &PendingArtifactPatch {
                uri: "data://ws/demo/no_vers".into(),
                versions: vec![],
            },
        )
        .unwrap()
        .is_none());
        assert!(build_fresh_artifact_patch_op(
            &store,
            &dp,
            &PendingArtifactPatch {
                uri: "data://ws/demo/race_tbl".into(),
                versions: vec![PendingArtifactVersionPatch {
                    ver_tag: "v1".into(),
                    blake3: "deadbeef".into(),
                    remote_key: "x".into(),
                    encrypted: false,
                }],
            },
        )
        .unwrap()
        .is_none());

        // Crystallized parquet dataset patch: missing asset or changed blob hash skips cleanly
        assert!(build_fresh_cryst_patch_op(
            &store,
            &dp,
            &PendingCrystDatasetPatch {
                uri: "dataset://crystallized/missing".into(),
                expected_blob_hash: b1.clone(),
                remote_key: "k".into(),
                encrypted: false,
            },
        )
        .unwrap()
        .is_none());
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::AssetUpsert {
                    id: "ast_cryst_race".into(),
                    uri: "dataset://crystallized/race_ds".into(),
                    title: "RaceDs".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: b2.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 8,
                    object_count: 1,
                    etag: b2[..16].to_string(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v2".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();
        assert!(build_fresh_cryst_patch_op(
            &store,
            &dp,
            &PendingCrystDatasetPatch {
                uri: "dataset://crystallized/race_ds".into(),
                expected_blob_hash: b1,
                remote_key: "k".into(),
                encrypted: false,
            },
        )
        .unwrap()
        .is_none());

        // End-to-end sync through DataPlaneRuntime::new_with_commit_lock exercises commit_lock Some(lk)
        let rt = DataPlaneRuntime::new_with_commit_lock(Arc::new(AsyncMutex::new(())));
        let rep = rt
            .sync(
                store.clone(),
                DataPlaneSyncRequest {
                    sync_transcripts: Some(false),
                    sync_tables: Some(true),
                    sync_todo_images: Some(false),
                    rekey: false,
                },
            )
            .await
            .unwrap();
        assert!(rep.tables_pushed >= 1);
    }

    #[tokio::test]
    async fn concurrent_local_table_upsert_during_remote_pull_is_never_overwritten() {
        use kernel_core::config::{CredentialsFile, MountConfig, MountCredentials};
        use kernel_store::tables_db::ColumnDef;
        use serde_json::Map;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(home.path()).unwrap());

        store
            .tables_db()
            .create_table(
                "live_orders",
                &[
                    ColumnDef { name: "id".into(), col_type: "INTEGER".into() },
                    ColumnDef { name: "label".into(), col_type: "TEXT".into() },
                ],
            )
            .unwrap();
        let mut r1 = Map::new();
        r1.insert("id".into(), json!(1));
        r1.insert("label".into(), json!("v1_base"));
        store.tables_db().upsert_rows("live_orders", &[r1]).unwrap();
        let snap1 = store.tables_db().export_table_snapshot("live_orders").unwrap();
        let zst1 = zstd::encode_all(serde_json::to_vec(&snap1).unwrap().as_slice(), 3).unwrap();
        let h1 = blake3::hash(&zst1).to_hex().to_string();
        let gen1 = store.tables_db().get_table_sync_meta("live_orders").unwrap().unwrap().local_gen;
        store.tables_db().mark_table_synced("live_orders", &h1, gen1).unwrap();

        let snap2 = json!({
            "table_name": "live_orders",
            "columns": snap1["columns"],
            "rows": [{ "id": 1, "label": "v2_remote" }]
        });
        let zst2 = zstd::encode_all(serde_json::to_vec(&snap2).unwrap().as_slice(), 3).unwrap();
        let h2 = blake3::hash(&zst2).to_hex().to_string();
        let snap_key = format!("tables/live_orders/{}.json.zst", h2);

        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::AssetUpsert {
                    id: "ast_cas_tbl".into(),
                    uri: "table://crystallized/live_orders".into(),
                    title: "live_orders".into(),
                    description: String::new(),
                    kind: "crystallized_table".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "pdp_s3".into(),
                    remote_prefix: snap_key.clone(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/json".into(),
                    byte_size: zst2.len() as i64,
                    object_count: 1,
                    etag: h2.clone(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v2".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "table_name": "live_orders",
                        "table_snapshot_key": snap_key,
                        "table_snapshot_blake3": h2,
                        "table_snapshot_encrypted": false
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let store_for_srv = Arc::clone(&store);
        let zst2_for_srv = zst2.clone();
        let injected = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let injected_for_srv = Arc::clone(&injected);
        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                if first.starts_with("GET ") {
                    injected_for_srv.store(true, std::sync::atomic::Ordering::SeqCst);
                    let mut r2 = Map::new();
                    r2.insert("id".into(), json!(2));
                    r2.insert("label".into(), json!("concurrent_local_write"));
                    store_for_srv.tables_db().upsert_rows("live_orders", &[r2]).unwrap();
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"h2\"\r\nConnection: close\r\n\r\n",
                        zst2_for_srv.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(&zst2_for_srv).await;
                } else {
                    let hdr = "HTTP/1.1 200 OK\r\nETag: \"putok\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = sock.write_all(hdr.as_bytes()).await;
                }
                let _ = sock.shutdown().await;
            }
        });

        let mut cfg = Config::default();
        cfg.mounts.insert(
            "pdp_s3".into(),
            MountConfig {
                backend: "s3".into(),
                bucket: "test-bkt".into(),
                region: "us-east-1".into(),
                endpoint: format!("http://{}", addr),
                access_mode: "read_write".into(),
                ..MountConfig::default()
            },
        );
        cfg.data_plane.mode = "opendal".into();
        cfg.data_plane.mount_name = "pdp_s3".into();
        cfg.data_plane.sync_tables = true;
        cfg.data_plane.encrypt_tables = false;
        cfg.save(home.path()).unwrap();
        let mut creds = CredentialsFile::default();
        creds.mounts.insert(
            "pdp_s3".into(),
            MountCredentials {
                access_key_id: "AKIAEXAMPLE".into(),
                secret_access_key: "SECRETEXAMPLE".into(),
                region: "us-east-1".into(),
                endpoint: format!("http://{}", addr),
            },
        );
        creds.save_secure(home.path()).unwrap();

        let rep = sync_data_plane(
            &store,
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: Some(false),
                rekey: false,
            },
        )
        .await
        .unwrap();
        srv.await.unwrap();

        assert!(injected.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(rep.tables_pulled, 0);
        assert!(rep
            .notes
            .iter()
            .any(|n| n.contains("preserved concurrent local edits")));
        let q = store
            .tables_db()
            .query_readonly("SELECT id, label FROM live_orders ORDER BY id", 10)
            .unwrap();
        assert_eq!(q.row_count, 2);
        assert_eq!(q.rows[1]["label"], "concurrent_local_write");
    }
}
