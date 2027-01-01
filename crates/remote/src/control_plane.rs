use crate::config::{
    build_hardened_fs_operator, build_s3_operator, is_tmp_entry_path, normalize_key_prefix,
    resolve_secret_with_creds, resolve_sync_opendal_mount, S3OperatorParams,
};
use crate::types::{
    map_metadata, CasWriteOutcome, RemoteCapabilities, RemoteListEntry, RemoteObjectMeta,
};
use anyhow::{anyhow, Context, Result};
use kernel_core::config::{
    Config, ConfigPath, CredentialsFile, MountCredentials, ResolvedOpenDalSyncTarget, SyncConfig,
};
use opendal::{ErrorKind, Operator};
use std::path::{Path, PathBuf};

fn validate_fs_rel_key(key: &str) -> Result<PathBuf> {
    let mut rel = PathBuf::new();
    for seg in key.split('/') {
        let mut comps = Path::new(seg).components();
        let is_single_normal = matches!(
            (comps.next(), comps.next()),
            (Some(std::path::Component::Normal(_)), None)
        );
        if !is_single_normal || seg.contains('\\') || seg.contains('\0') {
            return Err(anyhow!("invalid relative fs key '{}'", key));
        }
        rel.push(seg);
    }
    Ok(rel)
}

/// Atomic create-if-absent for local `fs` control-plane backends delegating to the sole atomic FS
/// owner (`kernel_core::atomic_fs::atomic_write_bytes_create_new_with_mode`).
fn create_fs_if_absent(fs_root: &Path, key: &str, bytes: &[u8]) -> Result<CasWriteOutcome> {
    let rel = validate_fs_rel_key(key)?;
    let target = fs_root.join(&rel);
    match kernel_core::atomic_fs::atomic_write_bytes_create_new_with_mode(&target, bytes, false) {
        Ok(()) => Ok(CasWriteOutcome::SwitchedWithCas),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(CasWriteOutcome::Conflict),
        Err(e) => Err(e).context("atomic create remote meta/manifest.json"),
    }
}

/// Capability-gated object-storage handle for Control Plane synchronization.
#[derive(Clone)]
pub struct ControlPlaneObjectStore {
    op: Operator,
    provider: String,
    bucket: String,
    key_prefix: String,
    fs_root: Option<PathBuf>,
}

fn build_control_plane_s3(
    resolved: &ResolvedOpenDalSyncTarget,
    root: &str,
    creds: &CredentialsFile,
    cred: &MountCredentials,
    cred_lookup_key: &str,
) -> Result<(Operator, String)> {
    let (region, endpoint) = resolved.effective_non_secret_s3_params(creds);
    let ak = resolve_secret_with_creds(
        Some(resolved.ak_env.as_str()),
        Some(cred.access_key_id.as_str()),
        &["AWS_ACCESS_KEY_ID"],
    );
    let sk = resolve_secret_with_creds(
        Some(resolved.sk_env.as_str()),
        Some(cred.secret_access_key.as_str()),
        &["AWS_SECRET_ACCESS_KEY"],
    );
    if resolved.bucket.is_empty() || ak.is_empty() || sk.is_empty() {
        return Err(anyhow!(
            "S3/R2 credentials or bucket missing for sync.opendal '{}'",
            cred_lookup_key
        ));
    }
    let op = build_s3_operator(&S3OperatorParams {
        bucket: &resolved.bucket,
        region: &region,
        endpoint: &endpoint,
        access_key_id: &ak,
        secret_access_key: &sk,
        virtual_host_style: resolved.virtual_host_style,
        disable_write_with_if_match: resolved.disable_if_match,
    })?;
    Ok((op, normalize_key_prefix(root)))
}

impl ControlPlaneObjectStore {
    pub fn from_configs(
        full_cfg: &Config,
        creds: &CredentialsFile,
        sync_cfg: &SyncConfig,
    ) -> Result<Self> {
        let od = &sync_cfg.opendal;
        let resolved = resolve_sync_opendal_mount(full_cfg, od)?;
        let cred_lookup_key = resolved.cred_lookup_key();
        let default_cred = MountCredentials::default();
        let cred = creds
            .find_mount(cred_lookup_key, &resolved.bucket)
            .unwrap_or(&default_cred);

        let eff_root = resolved.validate_control_plane()?;
        let (op, key_prefix, fs_root) = match resolved.provider.as_str() {
            "fs" => {
                let (op, canonical_root) = build_hardened_fs_operator(
                    &ConfigPath::from(eff_root),
                    &resolved.mount_sentinel,
                    true,
                )?;
                (op, String::new(), Some(PathBuf::from(canonical_root)))
            }
            "s3" | "r2" => {
                let (op, prefix) =
                    build_control_plane_s3(&resolved, &eff_root, creds, cred, cred_lookup_key)?;
                (op, prefix, None)
            }
            other => {
                return Err(anyhow!(
                    "unsupported sync.opendal provider '{}' (expected s3 | r2 | fs)",
                    other
                ));
            }
        };

        Ok(Self {
            op,
            provider: resolved.provider,
            bucket: resolved.bucket,
            key_prefix,
            fs_root,
        })
    }

    pub fn provider(&self) -> &str {
        &self.provider
    }

    pub fn bucket(&self) -> &str {
        &self.bucket
    }

    pub fn key_prefix(&self) -> &str {
        &self.key_prefix
    }

    pub fn capabilities(&self) -> RemoteCapabilities {
        let cap = self.op.info().full_capability();
        RemoteCapabilities {
            write_with_if_match: cap.write_with_if_match,
            write_with_if_not_exists: cap.write_with_if_not_exists,
        }
    }

    pub async fn stat_optional(&self, key: &str) -> Result<Option<RemoteObjectMeta>> {
        match self.op.stat(key).await {
            Ok(meta) => Ok(Some(map_metadata(&meta))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub async fn read_optional(&self, key: &str) -> Result<Option<Vec<u8>>> {
        match self.op.read(key).await {
            Ok(buf) => Ok(Some(buf.to_vec())),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub async fn write(&self, key: &str, bytes: Vec<u8>) -> Result<()> {
        self.op.write(key, bytes).await?;
        Ok(())
    }

    /// Explicitly performs a non-CAS manifest write for single-writer or non-CAS create paths.
    pub async fn write_unconditional(&self, key: &str, bytes: Vec<u8>) -> Result<()> {
        self.op
            .write(key, bytes)
            .await
            .context("write remote meta/manifest.json unconditionally")?;
        Ok(())
    }

    /// Switches or initializes a manifest key strictly via atomic conditional writes (`S1_06`).
    /// Never downgrades to an unconditional write when preconditions or backend CAS support are missing.
    pub async fn write_cas(
        &self,
        key: &str,
        bytes: Vec<u8>,
        expected_exists: bool,
        expected_etag: Option<&str>,
    ) -> Result<CasWriteOutcome> {
        let cap = self.op.info().full_capability();
        let norm_etag = expected_etag.map(str::trim).filter(|s| !s.is_empty());
        let res = match (expected_exists, norm_etag) {
            (false, _) if cap.write_with_if_not_exists => {
                self.op.write_with(key, bytes).if_not_exists(true).await
            }
            (false, _) => {
                if let Some(root) = self.fs_root.as_deref() {
                    return create_fs_if_absent(root, key, &bytes);
                }
                return Err(anyhow!(
                    "refusing conditional create of '{}' on provider '{}': backend lacks If-None-Match support",
                    key,
                    self.provider
                ));
            }
            (true, Some(etag)) if cap.write_with_if_match => {
                self.op.write_with(key, bytes).if_match(etag).await
            }
            (true, None) => {
                return Err(anyhow!(
                    "refusing conditional overwrite of '{}' on provider '{}': remote object ETag is missing",
                    key,
                    self.provider
                ));
            }
            (true, Some(_)) => {
                return Err(anyhow!(
                    "refusing conditional overwrite of '{}' on provider '{}': backend lacks If-Match support",
                    key,
                    self.provider
                ));
            }
        };
        match res {
            Ok(_) => Ok(CasWriteOutcome::SwitchedWithCas),
            Err(e) if e.kind() == ErrorKind::ConditionNotMatch => Ok(CasWriteOutcome::Conflict),
            Err(e) => Err(e).context("write remote meta/manifest.json"),
        }
    }

    pub async fn delete(&self, key: &str) -> Result<()> {
        self.op.delete(key).await?;
        Ok(())
    }

    pub async fn list_recursive_non_tmp(&self, prefix: &str) -> Result<Vec<RemoteListEntry>> {
        let entries = self
            .op
            .list_with(prefix)
            .recursive(true)
            .await
            .context("list remote prefix")?;
        Ok(entries
            .into_iter()
            .filter(|e| !is_tmp_entry_path(e.path()))
            .map(|e| RemoteListEntry {
                path: e.path().to_string(),
                meta: map_metadata(e.metadata()),
            })
            .collect())
    }

    pub async fn collect_eligible_gc_keys(
        &self,
        candidate_keys: Vec<String>,
        grace_secs: u64,
    ) -> Vec<String> {
        if grace_secs == 0 {
            return candidate_keys;
        }
        let cutoff_ms = chrono::Utc::now().timestamp_millis() - (grace_secs as i64 * 1000);
        let mut eligible = Vec::new();
        for key in candidate_keys {
            let is_old = self
                .op
                .stat(&key)
                .await
                .ok()
                .and_then(|m| m.last_modified())
                .is_some_and(|dt| dt.timestamp_millis() <= cutoff_ms);
            if is_old {
                eligible.push(key);
            }
        }
        eligible
    }
}
