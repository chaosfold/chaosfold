use anyhow::Result;
use kernel_core::config::{GitSyncConfig, SyncConfig, SyncEncryptionMode};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::Store;
use kernel_sync::transport::{
    CompactionPushOutcome, ControlPlaneRemote, PendingUpload, PushOutcome, RemoteSegmentEntry,
    SnapshotUpload, SyncManifest,
};
use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::process::Command;


pub(crate) fn init_bare_repo(path: &Path) {
    fs::create_dir_all(path).unwrap();
    let out = Command::new("git")
        .current_dir(path)
        .args(["init", "--bare", "-q"])
        .output()
        .unwrap();
    assert!(out.status.success(), "git init --bare failed");
}

pub(crate) fn git_ls_tree(bare_repo: &Path, branch: &str) -> Vec<String> {
    let out = Command::new("git")
        .current_dir(bare_repo)
        .args(["ls-tree", "-r", "--name-only", branch])
        .output()
        .unwrap();
    assert!(out.status.success(), "git ls-tree failed");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(ToString::to_string)
        .collect()
}

pub(crate) fn test_sync_cipher() -> kernel_sync::crypto::SyncCipher {
    kernel_sync::crypto::SyncCipher::XChaCha20Poly1305([0x42u8; 32])
}

pub(crate) fn ensure_test_sync_key(home: &Path) -> [u8; 32] {
    let key = [0x42u8; 32];
    let p = home.join("sync.key");
    if !p.exists() {
        kernel_sync::crypto::write_key_file(&p, &key, true).unwrap();
    }
    key
}

pub(crate) fn shared_test_key_path(anchor: &Path) -> String {
    let p = anchor.with_file_name(format!(
        "{}.test-sync.key",
        anchor
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("shared")
    ));
    if !p.exists() {
        kernel_sync::crypto::write_key_file(&p, &[0x42u8; 32], true).unwrap();
    }
    p.to_string_lossy().to_string()
}

pub(crate) fn git_sync_cfg(bare_repo: &Path) -> SyncConfig {
    SyncConfig {
        enabled: true,
        backend: "git".into(),
        interval_secs: 60,
        encryption: SyncEncryptionMode::XChaCha20Poly1305,
        key_file: shared_test_key_path(bare_repo).into(),
        git: GitSyncConfig {
            url: bare_repo.to_string_lossy().to_string(),
            branch: "main".into(),
            author_name: "Chaosfold Test".into(),
            author_email: "test@chaosfold.local".into(),
            max_segment_mb: 10,
        },
        ..SyncConfig::default()
    }
}

pub(crate) fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if src_path.is_dir() {
            copy_dir_recursive(&src_path, &dst_path);
        } else {
            fs::copy(&src_path, &dst_path).unwrap();
        }
    }
}

pub(crate) fn test_actor() -> ActorRef {
    ActorRef {
        kind: "user".into(),
        client: "test".into(),
        session_id: None,
    }
}

pub(crate) fn upsert_memory(
    store: &Store,
    id: &str,
    key: &str,
    desc: &str,
    body: &str,
    base_op_id: Option<String>,
) {
    store
        .commit_ops(
            test_actor(),
            None,
            vec![OpPayload::MemoryUpsert {
                id: id.into(),
                key: key.into(),
                name: key.into(),
                title: desc.into(),
                layer: "domain".into(),
                status: "active".into(),
                is_init: true,
                freshness_profile: "evergreen".into(),
                description: desc.into(),
                body: body.into(),
                base_op_id: base_op_id.unwrap_or_default(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: "knowledge".into(),
                stage: String::new(),
                actionability: "reference".into(),
                recurrence_count: 1,
                last_updated_at: now_utc_rfc3339(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: serde_json::json!({}),
            }],
        )
        .unwrap();
}

pub(crate) struct MockRemote {
    pub(crate) url: String,
    pub(crate) branch: String,
    pub(crate) head: RefCell<Option<String>>,
    pub(crate) manifest: RefCell<Option<SyncManifest>>,
    pub(crate) segments: RefCell<Vec<(RemoteSegmentEntry, Vec<u8>)>>,
    pub(crate) fail_nff_times: RefCell<usize>,
    pub(crate) inject_on_nff: RefCell<Option<(RemoteSegmentEntry, Vec<u8>)>>,
}

impl ControlPlaneRemote for MockRemote {
    fn remote_url(&self) -> &str {
        &self.url
    }
    fn branch(&self) -> &str {
        &self.branch
    }
    fn probe_remote_head(&self) -> Result<Option<String>> {
        Ok(self.head.borrow().clone())
    }
    fn fetch_and_reset(&self) -> Result<Option<String>> {
        Ok(self.head.borrow().clone())
    }
    fn read_manifest(&self) -> Result<Option<SyncManifest>> {
        Ok(self.manifest.borrow().clone())
    }
    fn list_segments(&self) -> Result<Vec<RemoteSegmentEntry>> {
        Ok(self
            .segments
            .borrow()
            .iter()
            .map(|(e, _)| e.clone())
            .collect())
    }
    fn read_segment(&self, rel_path: &str) -> Result<Vec<u8>> {
        self.segments
            .borrow()
            .iter()
            .find(|(e, _)| e.rel_path == rel_path)
            .map(|(_, b)| b.clone())
            .ok_or_else(|| anyhow::anyhow!("missing {}", rel_path))
    }
    fn list_snapshot_chunks(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    fn read_snapshot_manifest(&self, name: &str) -> Result<Vec<u8>> {
        Err(anyhow::anyhow!("not found: {}", name))
    }
    fn read_snapshot_chunks_batch(
        &self,
        _names: &[String],
        _concurrency: usize,
    ) -> Result<Vec<Vec<u8>>> {
        Ok(Vec::new())
    }
    fn push_segments(
        &self,
        manifest: &SyncManifest,
        uploads: &[PendingUpload],
        _commit_message: &str,
    ) -> Result<PushOutcome> {
        let mut nff = self.fail_nff_times.borrow_mut();
        if *nff > 0 {
            *nff -= 1;
            if let Some(extra) = self.inject_on_nff.borrow_mut().take() {
                self.segments.borrow_mut().push(extra);
                *self.head.borrow_mut() = Some("head_concurrent".into());
            }
            return Ok(PushOutcome::NonFastForward);
        }
        if self.manifest.borrow().is_none() {
            *self.manifest.borrow_mut() = Some(manifest.clone());
        }
        for u in uploads {
            self.segments.borrow_mut().push((
                RemoteSegmentEntry {
                    replica_id: u.replica_id.clone(),
                    filename: u.remote_filename.clone(),
                    rel_path: format!("ops/{}/{}", u.replica_id, u.remote_filename),
                    modified_ms: None,
                },
                u.bytes.clone(),
            ));
        }
        *self.head.borrow_mut() = Some("head_after_push".into());
        Ok(PushOutcome::Pushed {
            count: uploads.len(),
            head: Some("head_after_push".into()),
        })
    }
    fn push_compaction(
        &self,
        _expected_head: Option<&str>,
        manifest: &SyncManifest,
        _snapshot: &SnapshotUpload,
        delete_segment_rel_paths: &[String],
        _commit_message: &str,
    ) -> Result<CompactionPushOutcome> {
        let mut nff = self.fail_nff_times.borrow_mut();
        if *nff > 0 {
            *nff -= 1;
            return Ok(CompactionPushOutcome::NonFastForward);
        }
        *self.manifest.borrow_mut() = Some(manifest.clone());
        Ok(CompactionPushOutcome::Pushed {
            count: 1,
            deleted_segments: delete_segment_rel_paths.len(),
            head: Some("head_after_compact".into()),
        })
    }
}
