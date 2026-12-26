use crate::config::{
    build_hardened_fs_operator, build_s3_operator, canonicalize_fs_root_str, non_empty,
    normalize_key_prefix, resolve_secret_with_creds, resolve_sync_opendal_mount, S3OperatorParams,
};
use crate::types::{map_metadata, RemoteObjectMeta};
use anyhow::{anyhow, Result};
use kernel_core::config::{Config, CredentialsFile};
use opendal::{ErrorKind, Operator};

/// Capability-gated Data Plane object-storage handle (keeps `opendal::Operator` private).
#[derive(Clone)]
pub struct DataPlaneObjectStore {
    pub provider: String,
    pub mount_name: String,
    pub bucket: String,
    pub endpoint: String,
    pub root: String,
    pub key_prefix: String,
    legacy_root: Option<String>,
    op: Operator,
}

fn hash_destination_id(provider: &str, bucket: &str, endpoint: &str, root: &str) -> String {
    let raw = format!("{}\0{}\0{}\0{}", provider, bucket, endpoint, root);
    blake3::hash(raw.as_bytes()).to_hex()[..16].to_string()
}

impl DataPlaneObjectStore {
    pub fn destination_id(&self) -> String {
        let (bucket, endpoint) = if self.provider == "fs" {
            ("", "")
        } else {
            (self.bucket.as_str(), self.endpoint.as_str())
        };
        hash_destination_id(&self.provider, bucket, endpoint, &self.root)
    }

    /// Return the canonical `destination_id()` followed by unambiguous same-path legacy `fs`
    /// aliases produced before trailing-slash/whitespace normalization. Intentionally excludes
    /// home-relative `~/...` hashes because `~` is ambiguous across replicas with different
    /// `$HOME` directories and could falsely confirm deletion against an unrelated directory.
    pub fn accepted_destination_ids(&self) -> Vec<String> {
        let mut ids = vec![self.destination_id()];
        if self.provider != "fs" {
            return ids;
        }
        let mut push_root = |r: &str| {
            let id = hash_destination_id("fs", "", "", r);
            if !ids.contains(&id) {
                ids.push(id);
            }
        };
        if let Some(raw) = self.legacy_root.as_deref() {
            if !raw.trim().starts_with('~') {
                push_root(raw);
            }
        }
        if !self.root.is_empty() && self.root != "/" {
            push_root(&format!("{}/", self.root));
        }
        ids
    }

    pub fn matches_destination_id(&self, candidate: &str) -> bool {
        self.accepted_destination_ids()
            .iter()
            .any(|id| id == candidate)
    }

    pub fn upload_marker(&self, category: &str, key: &str) -> String {
        format!("{}:{}:{}", category, self.destination_id(), key)
    }

    pub fn format_source_url(&self, remote_key: &str) -> String {
        if self.provider == "fs" || self.bucket.is_empty() {
            format!("fs://{}/{}", self.root.trim_end_matches('/'), remote_key)
        } else {
            format!("{}://{}/{}", self.provider, self.bucket, remote_key)
        }
    }

    pub async fn stat_optional(&self, key: &str) -> Result<Option<RemoteObjectMeta>> {
        match self.op.stat(key).await {
            Ok(meta) => Ok(Some(map_metadata(&meta))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub async fn stat_etag(&self, key: &str, fallback: &str) -> Result<String> {
        let meta = self.op.stat(key).await?;
        Ok(meta.etag().unwrap_or(fallback).to_string())
    }

    pub async fn exists(&self, key: &str) -> bool {
        self.op.stat(key).await.is_ok()
    }

    pub async fn read(&self, key: &str) -> Result<Vec<u8>> {
        Ok(self.op.read(key).await?.to_vec())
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

    pub async fn write_if_not_exists_or_put(&self, key: &str, bytes: Vec<u8>) -> Result<()> {
        if self.op.info().full_capability().write_with_if_not_exists {
            self.op.write_with(key, bytes).if_not_exists(true).await?;
        } else {
            self.op.write(key, bytes).await?;
        }
        Ok(())
    }

    pub async fn delete(&self, key: &str) -> Result<()> {
        self.op.delete(key).await?;
        Ok(())
    }
}

pub enum DataPlaneResolveOutcome {
    LocalOnly,
    Ready(DataPlaneObjectStore),
    Unavailable {
        provider: String,
        mount_name: String,
        bucket: String,
        root: String,
        detail: String,
    },
}

struct MountSpec {
    provider: String,
    mount_name: String,
    bucket: String,
    region: String,
    endpoint: String,
    root: String,
    mount_sentinel: String,
    ak_env: String,
    sk_env: String,
    virtual_host_style: bool,
    disable_if_match: bool,
}

fn extract_shared_sync_mount_spec(
    cfg: &Config,
) -> std::result::Result<MountSpec, Box<DataPlaneResolveOutcome>> {
    let od = &cfg.sync.opendal;
    let resolved = resolve_sync_opendal_mount(cfg, od).map_err(|err| {
        Box::new(DataPlaneResolveOutcome::Unavailable {
            provider: od.provider.clone(),
            mount_name: od.mount_name.trim().to_string(),
            bucket: od.bucket.clone(),
            root: cfg.data_plane.root.clone(),
            detail: err.to_string(),
        })
    })?;
    let root = non_empty(&[cfg.data_plane.root.as_str(), od.root.as_str()]);
    let sentinel = non_empty(&[
        cfg.data_plane.mount_sentinel.as_str(),
        od.mount_sentinel.as_str(),
    ]);
    let mount_name = if !resolved.mount_name.is_empty() {
        resolved.mount_name
    } else {
        "sync_opendal".into()
    };
    Ok(MountSpec {
        provider: resolved.provider,
        mount_name,
        bucket: resolved.bucket,
        region: resolved.region,
        endpoint: resolved.endpoint,
        root,
        mount_sentinel: sentinel,
        ak_env: resolved.ak_env,
        sk_env: resolved.sk_env,
        virtual_host_style: resolved.virtual_host_style,
        disable_if_match: resolved.disable_if_match,
    })
}

fn extract_mount_spec(cfg: &Config) -> std::result::Result<MountSpec, Box<DataPlaneResolveOutcome>> {
    if !cfg.data_plane.mount_name.trim().is_empty() {
        let mname = cfg.data_plane.mount_name.trim().to_string();
        let Some(m) = cfg.mounts.get(&mname) else {
            return Err(Box::new(DataPlaneResolveOutcome::Unavailable {
                provider: String::new(),
                mount_name: mname.clone(),
                bucket: String::new(),
                root: cfg.data_plane.root.clone(),
                detail: format!("data_plane.mount_name '{}' not found in [mounts]", mname),
            }));
        };
        return Ok(MountSpec {
            provider: m.backend.clone(),
            mount_name: mname,
            bucket: m.bucket.clone(),
            region: m.region.clone(),
            endpoint: m.endpoint.clone(),
            root: cfg.data_plane.root.clone(),
            mount_sentinel: cfg.data_plane.mount_sentinel.clone(),
            ak_env: m.access_key_id_env.clone(),
            sk_env: m.secret_access_key_env.clone(),
            virtual_host_style: m.virtual_host_style,
            disable_if_match: m.disable_write_with_if_match,
        });
    }
    if cfg.data_plane.share_sync_opendal
        && (!cfg.sync.opendal.provider.trim().is_empty()
            || !cfg.sync.opendal.mount_name.trim().is_empty())
    {
        return extract_shared_sync_mount_spec(cfg);
    }
    Err(Box::new(DataPlaneResolveOutcome::Unavailable {
        provider: String::new(),
        mount_name: String::new(),
        bucket: String::new(),
        root: cfg.data_plane.root.clone(),
        detail: "data_plane.mode is 'opendal' but neither data_plane.mount_name nor [sync.opendal] is configured".into(),
    }))
}

fn build_data_plane_s3(
    spec: &MountSpec,
    creds: &CredentialsFile,
) -> Result<(Operator, String, String)> {
    let cred_entry = creds.find_mount(&spec.mount_name, &spec.bucket);
    let eff_region = non_empty(&[
        spec.region.as_str(),
        cred_entry.map(|c| c.region.as_str()).unwrap_or(""),
        &std::env::var("AWS_REGION").unwrap_or_default(),
        "us-east-1",
    ]);
    let ak = resolve_secret_with_creds(
        Some(spec.ak_env.as_str()),
        cred_entry.map(|c| c.access_key_id.as_str()),
        &["AWS_ACCESS_KEY_ID"],
    );
    let sk = resolve_secret_with_creds(
        Some(spec.sk_env.as_str()),
        cred_entry.map(|c| c.secret_access_key.as_str()),
        &["AWS_SECRET_ACCESS_KEY"],
    );
    if spec.bucket.trim().is_empty() || ak.is_empty() || sk.is_empty() {
        return Err(anyhow!(
            "S3/R2 credentials or bucket missing for mount '{}'",
            spec.mount_name
        ));
    }
    let eff_ep = non_empty(&[
        spec.endpoint.as_str(),
        cred_entry.map(|c| c.endpoint.as_str()).unwrap_or(""),
    ]);
    let op = build_s3_operator(&S3OperatorParams {
        bucket: &spec.bucket,
        region: &eff_region,
        endpoint: &eff_ep,
        access_key_id: &ak,
        secret_access_key: &sk,
        virtual_host_style: spec.virtual_host_style,
        disable_write_with_if_match: spec.disable_if_match,
    })?;
    Ok((op, normalize_key_prefix(&spec.root), eff_ep))
}

pub fn resolve_data_plane(cfg: &Config, creds: &CredentialsFile) -> DataPlaneResolveOutcome {
    if !cfg.data_plane.mode.eq_ignore_ascii_case("opendal") {
        return DataPlaneResolveOutcome::LocalOnly;
    }
    let spec = match extract_mount_spec(cfg) {
        Ok(s) => s,
        Err(outcome) => return *outcome,
    };
    let prov = spec.provider.trim().to_ascii_lowercase();
    let build_res: Result<(Operator, String, String, String)> = match prov.as_str() {
        "fs" => build_hardened_fs_operator(&spec.root, &spec.mount_sentinel)
            .map(|(op, canon_root)| (op, String::new(), String::new(), canon_root)),
        "s3" | "r2" => build_data_plane_s3(&spec, creds)
            .map(|(op, prefix, ep)| (op, prefix, ep, spec.root.clone())),
        other => Err(anyhow!("unsupported data_plane provider '{}'", other)),
    };

    match build_res {
        Ok((op, key_prefix, eff_endpoint, eff_root)) => {
            let legacy_root = (prov == "fs" && spec.root != eff_root).then_some(spec.root);
            DataPlaneResolveOutcome::Ready(DataPlaneObjectStore {
                provider: prov.clone(),
                mount_name: spec.mount_name,
                bucket: if prov == "fs" {
                    String::new()
                } else {
                    spec.bucket
                },
                endpoint: eff_endpoint,
                root: eff_root,
                key_prefix,
                legacy_root,
                op,
            })
        }
        Err(e) => DataPlaneResolveOutcome::Unavailable {
            provider: prov.clone(),
            mount_name: spec.mount_name,
            bucket: if prov == "fs" {
                String::new()
            } else {
                spec.bucket
            },
            root: if prov == "fs" {
                canonicalize_fs_root_str(&spec.root)
            } else {
                spec.root
            },
            detail: e.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kernel_core::config::{MountConfig, MountCredentials};

    #[test]
    fn share_sync_opendal_inherits_named_mount_bucket_endpoint_and_credentials() {
        let mut cfg = Config::default();
        cfg.mounts.insert(
            "alpha_r2".into(),
            MountConfig {
                backend: "r2".into(),
                bucket: "team-alpha-memory".into(),
                region: "auto".into(),
                endpoint: "https://r2.example.com".into(),
                virtual_host_style: true,
                ..Default::default()
            },
        );
        cfg.sync.opendal.mount_name = "alpha_r2".into();
        cfg.sync.opendal.root = "control-plane".into();
        cfg.data_plane.mode = "opendal".into();
        cfg.data_plane.share_sync_opendal = true;

        let mut creds = CredentialsFile::default();
        creds.mounts.insert(
            "alpha_r2".into(),
            MountCredentials {
                access_key_id: "ak-alpha".into(),
                secret_access_key: "sk-alpha".into(),
                ..Default::default()
            },
        );

        match resolve_data_plane(&cfg, &creds) {
            DataPlaneResolveOutcome::Ready(dp) => {
                assert_eq!(dp.provider, "r2");
                assert_eq!(dp.mount_name, "alpha_r2");
                assert_eq!(dp.bucket, "team-alpha-memory");
                assert_eq!(dp.endpoint, "https://r2.example.com");
                assert_eq!(dp.key_prefix, "control-plane/");
                assert_eq!(
                    dp.format_source_url("blobs/demo.parquet"),
                    "r2://team-alpha-memory/blobs/demo.parquet"
                );
            }
            DataPlaneResolveOutcome::Unavailable { detail, .. } => {
                panic!("expected Ready data plane via shared named mount, got Unavailable: {detail}")
            }
            DataPlaneResolveOutcome::LocalOnly => panic!("expected Ready, got LocalOnly"),
        }

        // Missing named mount referenced by sync.opendal reports Unavailable cleanly.
        cfg.sync.opendal.mount_name = "missing_mount".into();
        assert!(matches!(
            resolve_data_plane(&cfg, &creds),
            DataPlaneResolveOutcome::Unavailable { .. }
        ));
    }

    #[test]
    fn fs_destination_id_and_source_url_are_identical_across_tilde_and_trailing_slash() {
        let dir = tempfile::tempdir().unwrap();
        let abs_root = dir.path().join("dp-root");
        std::fs::create_dir_all(&abs_root).unwrap();

        let make_fs_dp = |root: String| {
            let mut cfg = Config::default();
            cfg.sync.opendal.provider = "fs".into();
            cfg.sync.opendal.bucket = "stale-leftover-bucket".into();
            cfg.sync.opendal.root = root;
            cfg.data_plane.mode = "opendal".into();
            cfg.data_plane.share_sync_opendal = true;
            match resolve_data_plane(&cfg, &CredentialsFile::default()) {
                DataPlaneResolveOutcome::Ready(dp) => dp,
                DataPlaneResolveOutcome::Unavailable { detail, .. } => {
                    panic!("expected Ready fs data plane, got Unavailable: {detail}")
                }
                DataPlaneResolveOutcome::LocalOnly => panic!("expected Ready, got LocalOnly"),
            }
        };

        let dp_plain = make_fs_dp(abs_root.to_string_lossy().to_string());
        let dp_slash = make_fs_dp(format!("{}/", abs_root.to_string_lossy()));
        assert!(dp_plain.bucket.is_empty());
        assert_eq!(dp_plain.root, dp_slash.root);
        assert_eq!(dp_plain.destination_id(), dp_slash.destination_id());
        let legacy_slash_id =
            hash_destination_id("fs", "", "", &format!("{}/", abs_root.to_string_lossy()));
        assert!(dp_plain.matches_destination_id(&dp_plain.destination_id()));
        assert!(dp_plain.matches_destination_id(&legacy_slash_id));
        assert!(dp_slash.matches_destination_id(&legacy_slash_id));
        assert!(!dp_plain.matches_destination_id(&hash_destination_id("fs", "", "", "/other/root")));
        assert!(!dp_plain.matches_destination_id(&hash_destination_id("fs", "", "", "~/dp-root")));
        assert!(!dp_slash.matches_destination_id(&hash_destination_id("fs", "", "", "~/dp-root/")));
        assert_eq!(
            dp_plain.format_source_url("blobs/demo.parquet"),
            format!("fs://{}/blobs/demo.parquet", dp_plain.root)
        );
        assert_eq!(
            dp_plain.format_source_url("blobs/demo.parquet"),
            dp_slash.format_source_url("blobs/demo.parquet")
        );
        assert!(!dp_plain.format_source_url("blobs/demo.parquet").contains("//blobs/"));

        // Environment-independent check: tilde-prefixed `legacy_root` (including leading
        // whitespace) MUST NEVER be accepted regardless of whether `$HOME` is set.
        let mut dp_tilde_static = dp_plain.clone();
        dp_tilde_static.root = "/Users/demo/demo-lab/dp".into();
        dp_tilde_static.legacy_root = Some(" ~/demo-lab/dp".into());
        assert!(dp_tilde_static.matches_destination_id(&hash_destination_id(
            "fs",
            "",
            "",
            "/Users/demo/demo-lab/dp"
        )));
        assert!(dp_tilde_static.matches_destination_id(&hash_destination_id(
            "fs",
            "",
            "",
            "/Users/demo/demo-lab/dp/"
        )));
        assert!(!dp_tilde_static.matches_destination_id(&hash_destination_id(
            "fs",
            "",
            "",
            " ~/demo-lab/dp"
        )));
        assert!(!dp_tilde_static.matches_destination_id(&hash_destination_id(
            "fs",
            "",
            "",
            "~/demo-lab/dp"
        )));

        // Verify canonicalize_fs_root_str expands leading '~' to match $HOME exactly.
        if let Ok(home_env) = std::env::var("HOME") {
            let home_trimmed = home_env.trim_end_matches('/');
            let expected = if home_trimmed.is_empty() {
                "/demo-lab/dp".to_string()
            } else {
                format!("{home_trimmed}/demo-lab/dp")
            };
            assert_eq!(canonicalize_fs_root_str("~/demo-lab/dp"), expected);
            assert_eq!(canonicalize_fs_root_str("~/demo-lab/dp/"), expected);
            assert_eq!(canonicalize_fs_root_str(&expected), expected);
            assert_eq!(canonicalize_fs_root_str("/"), "/");

            // Non-vacuous check: even when `root` lives under `$HOME` and `legacy_root` was
            // written with `~/...`, ambiguous home-relative tilde hashes MUST NEVER be accepted.
            let mut dp_tilde = dp_plain.clone();
            dp_tilde.root = expected.clone();
            dp_tilde.legacy_root = Some("~/demo-lab/dp".into());
            assert!(dp_tilde.matches_destination_id(&hash_destination_id("fs", "", "", &expected)));
            assert!(dp_tilde.matches_destination_id(&hash_destination_id(
                "fs",
                "",
                "",
                &format!("{expected}/")
            )));
            assert!(!dp_tilde.matches_destination_id(&hash_destination_id(
                "fs",
                "",
                "",
                "~/demo-lab/dp"
            )));
            assert!(!dp_tilde.matches_destination_id(&hash_destination_id(
                "fs",
                "",
                "",
                "~/demo-lab/dp/"
            )));
        }
    }
}
