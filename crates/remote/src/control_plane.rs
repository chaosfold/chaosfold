use crate::config::{
    build_hardened_fs_operator, build_s3_operator, is_tmp_entry_path, non_empty,
    normalize_key_prefix, resolve_secret_with_creds, resolve_sync_opendal_mount,
    ResolvedSyncOpenDalMount, S3OperatorParams,
};
use crate::types::{
    map_metadata, CasWriteOutcome, RemoteCapabilities, RemoteListEntry, RemoteObjectMeta,
};
use anyhow::{anyhow, Context, Result};
use kernel_core::config::{Config, CredentialsFile, MountCredentials, SyncConfig};
use opendal::{ErrorKind, Operator};

/// Capability-gated object-storage handle for Control Plane synchronization.
#[derive(Clone)]
pub struct ControlPlaneObjectStore {
    op: Operator,
    provider: String,
    bucket: String,
    key_prefix: String,
}

fn build_control_plane_s3(
    resolved: &ResolvedSyncOpenDalMount,
    root: &str,
    cred: &MountCredentials,
    cred_lookup_key: &str,
) -> Result<(Operator, String)> {
    let region = non_empty(&[
        resolved.region.as_str(),
        cred.region.as_str(),
        &std::env::var("AWS_REGION").unwrap_or_default(),
        "us-east-1",
    ]);
    let endpoint = non_empty(&[resolved.endpoint.as_str(), cred.endpoint.as_str()]);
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
        let cred_lookup_key = if !resolved.mount_name.is_empty() {
            resolved.mount_name.as_str()
        } else {
            resolved.provider.as_str()
        };
        let default_cred = MountCredentials::default();
        let cred = creds
            .find_mount(cred_lookup_key, &resolved.bucket)
            .unwrap_or(&default_cred);

        let (op, key_prefix) = match resolved.provider.as_str() {
            "fs" => (
                build_hardened_fs_operator(&od.root, &od.mount_sentinel)?.0,
                String::new(),
            ),
            "s3" | "r2" => build_control_plane_s3(&resolved, &od.root, cred, cred_lookup_key)?,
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

    /// Switches or initializes a manifest key using atomic conditional writes when supported.
    pub async fn write_cas(
        &self,
        key: &str,
        bytes: Vec<u8>,
        expected_exists: bool,
        expected_etag: Option<&str>,
    ) -> Result<CasWriteOutcome> {
        let cap = self.op.info().full_capability();
        let (used_cas, res) = match (expected_exists, expected_etag) {
            (false, _) if cap.write_with_if_not_exists => {
                (true, self.op.write_with(key, bytes).if_not_exists(true).await)
            }
            (true, Some(etag)) if cap.write_with_if_match => {
                (true, self.op.write_with(key, bytes).if_match(etag).await)
            }
            _ => (false, self.op.write(key, bytes).await),
        };
        match res {
            Ok(_) if used_cas => Ok(CasWriteOutcome::SwitchedWithCas),
            Ok(_) => Ok(CasWriteOutcome::SwitchedWithoutCas),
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
