use crate::config::{build_s3_operator, non_empty, resolve_secret_with_creds, S3OperatorParams};
use crate::types::{map_metadata, RemoteListEntry, RemoteObjectMeta};
use anyhow::Result;
use futures_util::TryStreamExt;
use kernel_core::config::{Config, CredentialsFile, MountConfig};
use kernel_core::url_parser::{ExternalBackend, ParsedAssetUrl};
use opendal::Operator;

/// Capability-gated read/stat/list handle over an external user cloud mount.
/// Exposes zero write/delete/copy operations so preview, probe, listing, and
/// analytical hydration callers can never mutate external buckets.
#[derive(Clone)]
pub struct ReadOnlyCloudAsset {
    op: Operator,
}

impl ReadOnlyCloudAsset {
    pub async fn stat(&self, path: &str) -> Result<RemoteObjectMeta> {
        let meta = self.op.stat(path).await?;
        Ok(map_metadata(&meta))
    }

    pub async fn read(&self, path: &str) -> Result<Vec<u8>> {
        Ok(self.op.read(path).await?.to_vec())
    }

    /// Non-recursive bounded listing under `prefix`, skipping prefix self-markers before
    /// counting and stopping immediately once `limit` usable entries are collected so
    /// extra pages are never fetched unnecessarily.
    pub async fn list_bounded(&self, prefix: &str, limit: usize) -> Result<Vec<RemoteListEntry>> {
        let cap = limit.max(1);
        let mut lister = self.op.lister_with(prefix).limit(cap).await?;
        let mut out = Vec::with_capacity(cap);
        while let Some(e) = lister.try_next().await? {
            let path = e.path().to_string();
            let trimmed = path
                .strip_prefix(prefix)
                .unwrap_or(&path)
                .trim_matches('/');
            if path == prefix || trimmed.is_empty() {
                continue;
            }
            out.push(RemoteListEntry {
                path,
                meta: map_metadata(e.metadata()),
            });
            if out.len() >= cap {
                break;
            }
        }
        Ok(out)
    }

    /// Bounded recursive file listing under `prefix`, skipping directories and optionally
    /// filtering by one or more lowercase filename suffixes (e.g. `&[".jsonl", ".ndjson"]`).
    /// Stops once `max_matches` files are collected and reports `truncated = true` if at least
    /// one more matching file exists.
    pub async fn list_recursive_files_bounded(
        &self,
        prefix: &str,
        page_limit: usize,
        max_matches: usize,
        suffixes_lower: &[&str],
    ) -> Result<(Vec<RemoteListEntry>, bool)> {
        let cap = max_matches.max(1);
        let mut lister = self
            .op
            .lister_with(prefix)
            .recursive(true)
            .limit(page_limit.max(1))
            .await?;
        let mut matched = Vec::new();
        let mut truncated = false;
        while let Some(e) = lister.try_next().await? {
            let meta = map_metadata(e.metadata());
            if meta.is_dir {
                continue;
            }
            let path = e.path().to_string();
            if !suffixes_lower.is_empty() {
                let lower = path.to_ascii_lowercase();
                if !suffixes_lower.iter().any(|sfx| lower.ends_with(sfx)) {
                    continue;
                }
            }
            if matched.len() >= cap {
                truncated = true;
                break;
            }
            matched.push(RemoteListEntry { path, meta });
        }
        Ok((matched, truncated))
    }
}

pub enum CloudOperatorResult {
    Ready {
        op: ReadOnlyCloudAsset,
        mount_name: String,
    },
    CredentialsRequired {
        mount_name: String,
        hint: String,
    },
    NotCloud,
}

/// Resolve an S3-compatible mount configuration by bucket name (`backend = "s3"` or `"r2"`).
pub fn resolve_cloud_mount<'a>(
    config: &'a Config,
    parsed: &ParsedAssetUrl,
) -> (ExternalBackend, String, Option<&'a MountConfig>) {
    if matches!(parsed.backend, ExternalBackend::Http | ExternalBackend::Fs) {
        return (parsed.backend.clone(), String::new(), None);
    }
    for (name, cfg) in &config.mounts {
        if cfg.bucket == parsed.bucket
            && matches!(
                cfg.backend.trim().to_ascii_lowercase().as_str(),
                "s3" | "r2"
            )
        {
            return (ExternalBackend::S3, name.clone(), Some(cfg));
        }
    }
    (
        parsed.backend.clone(),
        format!("{}:{}", parsed.backend.as_str(), parsed.bucket),
        None,
    )
}

pub fn build_cloud_operator(
    config: &Config,
    creds: &CredentialsFile,
    parsed: &ParsedAssetUrl,
) -> Result<CloudOperatorResult> {
    let (effective_backend, mount_name, mount_cfg) = resolve_cloud_mount(config, parsed);
    if let Some(m) = mount_cfg {
        m.parsed_access_mode()?;
    }
    match effective_backend {
        ExternalBackend::S3 => {
            let cred_entry = creds.find_mount(&mount_name, &parsed.bucket);
            let region = non_empty(&[
                parsed.region.as_str(),
                mount_cfg.map(|m| m.region.as_str()).unwrap_or(""),
                cred_entry.map(|c| c.region.as_str()).unwrap_or(""),
                &std::env::var("AWS_REGION").unwrap_or_default(),
                "us-east-1",
            ]);
            let ak = resolve_secret_with_creds(
                mount_cfg.map(|m| m.access_key_id_env.as_str()),
                cred_entry.map(|c| c.access_key_id.as_str()),
                &["AWS_ACCESS_KEY_ID"],
            );
            let sk = resolve_secret_with_creds(
                mount_cfg.map(|m| m.secret_access_key_env.as_str()),
                cred_entry.map(|c| c.secret_access_key.as_str()),
                &["AWS_SECRET_ACCESS_KEY"],
            );
            if ak.is_empty() || sk.is_empty() {
                return Ok(CloudOperatorResult::CredentialsRequired {
                    mount_name,
                    hint: format!(
                        "S3 credentials missing for bucket '{}'. Configure [mounts.<name>] in ~/.chaosfold/credentials.toml (mode 0600) or export AWS_ACCESS_KEY_ID & AWS_SECRET_ACCESS_KEY, then retry.",
                        parsed.bucket
                    ),
                });
            }
            let endpoint = non_empty(&[
                parsed.endpoint.as_str(),
                mount_cfg.map(|m| m.endpoint.as_str()).unwrap_or(""),
                cred_entry.map(|c| c.endpoint.as_str()).unwrap_or(""),
            ]);
            let op = build_s3_operator(&S3OperatorParams {
                bucket: &parsed.bucket,
                region: &region,
                endpoint: &endpoint,
                access_key_id: &ak,
                secret_access_key: &sk,
                virtual_host_style: mount_cfg.is_some_and(|m| m.virtual_host_style),
                disable_write_with_if_match: mount_cfg.is_some_and(|m| m.disable_write_with_if_match),
            })?;
            Ok(CloudOperatorResult::Ready {
                op: ReadOnlyCloudAsset { op },
                mount_name,
            })
        }
        ExternalBackend::Http | ExternalBackend::Fs => Ok(CloudOperatorResult::NotCloud),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn w2_2_list_recursive_files_bounded_matches_jsonl_and_ndjson_suffixes() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("logs/part");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("a.jsonl"), "{\"id\":1}\n").unwrap();
        std::fs::write(sub.join("b.NDJSON"), "{\"id\":2}\n").unwrap();
        std::fs::write(sub.join("ignore.txt"), "nope").unwrap();

        let builder = opendal::services::Fs::default().root(&dir.path().to_string_lossy());
        let op = ReadOnlyCloudAsset {
            op: opendal::Operator::new(builder).unwrap().finish(),
        };
        let (matched, truncated) = op
            .list_recursive_files_bounded("logs/", 20, 10, &[".jsonl", ".ndjson"])
            .await
            .unwrap();
        assert!(!truncated);
        let paths: Vec<String> = matched.into_iter().map(|e| e.path).collect();
        assert_eq!(paths.len(), 2, "expected both .jsonl and .NDJSON: {paths:?}");
        assert!(paths.iter().any(|p| p.ends_with("a.jsonl")));
        assert!(paths.iter().any(|p| p.ends_with("b.NDJSON")));
    }
}
