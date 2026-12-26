use crate::transport::{
    validate_encrypted_manifest, validate_encrypted_segment_upload,
    validate_encrypted_snapshot_upload, validate_segment_component, CompactionPushOutcome,
    ControlPlaneRemote, PendingUpload, PushOutcome, RemoteSegmentEntry, SnapshotUpload,
    SyncManifest, SyncRemoteError,
};
use anyhow::{anyhow, Context, Result};
use kernel_core::config::GitSyncConfig;
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, UNIX_EPOCH};

fn sync_mirror_readme() -> String {
    format!(
        "# {0} Sync Mirror\n\n\
This private Git repository is managed automatically by {0} (`{1} sync`).\n\
It stores compacted Control Plane snapshots under `snapshots/`, incremental OpLog segments under `ops/<replica_id>/`, and protocol metadata under `meta/manifest.json`.\n\
Data Plane blobs and raw session transcripts are strictly excluded.\n",
        kernel_core::branding::APP_NAME,
        kernel_core::branding::CLI_BIN
    )
}

pub struct GitControlPlaneRemote {
    mirror_dir: PathBuf,
    cfg: GitSyncConfig,
    shutdown: Option<tokio::sync::watch::Receiver<bool>>,
}

impl GitControlPlaneRemote {
    pub fn new(home: &Path, cfg: GitSyncConfig) -> Result<Self> {
        if cfg.url.trim().is_empty() {
            return Err(anyhow!(
                "sync.git.url is empty (run `{} sync init --git <repo-url>`)",
                kernel_core::branding::CLI_BIN
            ));
        }
        let mirror_dir = home.join("sync").join("git-mirror");
        Ok(Self {
            mirror_dir,
            cfg,
            shutdown: None,
        })
    }

    pub fn with_shutdown(mut self, shutdown: Option<tokio::sync::watch::Receiver<bool>>) -> Self {
        self.shutdown = shutdown;
        self
    }

    pub fn mirror_dir(&self) -> &Path {
        &self.mirror_dir
    }

    /// Validates that a raw child PID maps to a strictly isolated positive PGID
    /// distinct from init (`1`) and the caller's own process group (`caller_pgrp`),
    /// making accidental `killpg(0, ..)` or `kill(-1, ..)` impossible by construction.
    #[cfg(unix)]
    fn validated_child_pgid(child_pid: u32, caller_pgrp: libc::pid_t) -> Option<libc::pid_t> {
        let pgid = libc::pid_t::try_from(child_pid).ok()?;
        if pgid <= 1 || pgid == caller_pgrp {
            return None;
        }
        Some(pgid)
    }

    fn kill_child_tree(child: &mut std::process::Child) {
        #[cfg(unix)]
        {
            // SAFETY: `getpgrp()` takes no pointers and cannot fail; `killpg(pgid, SIGKILL)`
            // targets only a verified positive child PGID (`pgid > 1 && pgid != caller_pgrp`)
            // created via `CommandExt::process_group(0)` while `child` is still unreaped
            // (kernel-pinned PID/PGID) — never invoking external `/bin/kill` (whose procps-ng
            // 3.3.17 getopt parser on Ubuntu 22.04 misparses `-KILL -<pid>` without `--`).
            let caller_pgrp = unsafe { libc::getpgrp() };
            if let Some(pgid) = Self::validated_child_pgid(child.id(), caller_pgrp) {
                unsafe {
                    let _ = libc::killpg(pgid, libc::SIGKILL);
                }
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    fn spawn_pipe_reader(mut pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe.take() {
                let _ = p.read_to_end(&mut buf);
            }
            let _ = tx.send(buf);
        });
        rx
    }

    fn try_collect_pipe(rx: &mpsc::Receiver<Vec<u8>>, slot: &mut Option<Vec<u8>>) {
        if slot.is_some() {
            return;
        }
        match rx.try_recv() {
            Ok(buf) => *slot = Some(buf),
            Err(mpsc::TryRecvError::Disconnected) => *slot = Some(Vec::new()),
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }

    fn drain_pipe_before_deadline(rx: &mpsc::Receiver<Vec<u8>>, deadline: Instant) -> bool {
        let remaining = deadline.saturating_duration_since(Instant::now());
        rx.recv_timeout(remaining).is_ok()
    }

    fn run_command_with_shutdown(
        mut cmd: Command,
        rx: &tokio::sync::watch::Receiver<bool>,
    ) -> Result<Output> {
        if *rx.borrow() {
            return Err(anyhow!("sync cancelled by daemon shutdown"));
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let mut child = cmd.spawn()?;
        let out_rx = Self::spawn_pipe_reader(child.stdout.take());
        let err_rx = Self::spawn_pipe_reader(child.stderr.take());
        let mut out_buf: Option<Vec<u8>> = None;
        let mut err_buf: Option<Vec<u8>> = None;
        loop {
            Self::try_collect_pipe(&out_rx, &mut out_buf);
            Self::try_collect_pipe(&err_rx, &mut err_buf);
            // Keep `child` unreaped until BOTH pipes reach EOF. Even if `child` exits while a
            // descendant still holds a pipe open, the unreaped zombie pins `child.id()` and its
            // PGID in the kernel so `kill_child_tree` can NEVER signal a recycled PGID.
            if out_buf.is_some() && err_buf.is_some() {
                if let Some(status) = child.try_wait()? {
                    return Ok(Output {
                        status,
                        stdout: out_buf.unwrap_or_default(),
                        stderr: err_buf.unwrap_or_default(),
                    });
                }
            }
            if *rx.borrow() {
                Self::kill_child_tree(&mut child);
                // Bounded drain: exits in <1ms when killpg terminates all pipe holders, yet never
                // hangs daemon shutdown if a detached `setsid()` helper keeps a pipe FD open.
                let deadline = Instant::now() + Duration::from_millis(500);
                if out_buf.is_none() {
                    let _ = Self::drain_pipe_before_deadline(&out_rx, deadline);
                }
                if err_buf.is_none() {
                    let _ = Self::drain_pipe_before_deadline(&err_rx, deadline);
                }
                return Err(anyhow!("sync cancelled by daemon shutdown"));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn run_git(&self, cwd: &Path, args: &[&str]) -> Result<Output> {
        let mut cmd = Command::new("git");
        cmd.current_dir(cwd)
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(args);
        let Some(ref rx) = self.shutdown else {
            return Ok(cmd.output()?);
        };
        Self::run_command_with_shutdown(cmd, rx)
    }

    fn run_git_checked(&self, cwd: &Path, args: &[&str]) -> Result<String> {
        let out = self.run_git(cwd, args)?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let detail = if stderr.is_empty() { stdout } else { stderr };
            return Err(anyhow!("git {:?} failed: {}", args, detail));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    fn is_mirror_healthy(&self) -> bool {
        if !self.mirror_dir.join(".git").exists() {
            return false;
        }
        let ok_wt = self
            .run_git_checked(&self.mirror_dir, &["rev-parse", "--is-inside-work-tree"])
            .map(|s| s == "true")
            .unwrap_or(false);
        if !ok_wt {
            return false;
        }
        self.run_git_checked(&self.mirror_dir, &["remote", "get-url", "origin"])
            .map(|u| u == self.cfg.url)
            .unwrap_or(false)
    }

    fn ensure_mirror(&self) -> Result<()> {
        if !self.is_mirror_healthy() {
            if self.mirror_dir.exists() {
                fs::remove_dir_all(&self.mirror_dir)?;
            }
            fs::create_dir_all(&self.mirror_dir)?;
            self.run_git_checked(&self.mirror_dir, &["init", "-q"])?;
            self.run_git_checked(
                &self.mirror_dir,
                &["remote", "add", "origin", "--", &self.cfg.url],
            )?;
        }
        self.run_git_checked(
            &self.mirror_dir,
            &["config", "user.name", &self.cfg.author_name],
        )?;
        self.run_git_checked(
            &self.mirror_dir,
            &["config", "user.email", &self.cfg.author_email],
        )?;
        Ok(())
    }

    fn clear_worktree_for_empty_remote(&self) -> Result<()> {
        for entry in fs::read_dir(&self.mirror_dir)? {
            let path = entry?.path();
            if path.file_name().map(|n| n == ".git").unwrap_or(false) {
                continue;
            }
            if path.is_dir() {
                fs::remove_dir_all(&path)?;
            } else {
                fs::remove_file(&path)?;
            }
        }
        let idx = self.mirror_dir.join(".git").join("index");
        if idx.exists() {
            fs::remove_file(&idx)?;
        }
        let head_ref = format!("refs/heads/{}", self.cfg.branch);
        self.run_git_checked(&self.mirror_dir, &["symbolic-ref", "HEAD", &head_ref])?;
        Ok(())
    }

    fn is_cas_conflict_stderr(stderr: &str) -> bool {
        let lower = stderr.to_lowercase();
        lower.contains("non-fast-forward")
            || lower.contains("stale info")
            || lower.contains("fetch first")
            || lower.contains("rejected")
            || lower.contains("failed to push some refs")
            || lower.contains("cannot lock ref")
    }
}

impl ControlPlaneRemote for GitControlPlaneRemote {
    fn remote_url(&self) -> &str {
        &self.cfg.url
    }

    fn branch(&self) -> &str {
        &self.cfg.branch
    }

    fn probe_remote_head(&self) -> Result<Option<String>> {
        let ref_spec = format!("refs/heads/{}", self.cfg.branch);
        let stdout = self.run_git_checked(
            &std::env::temp_dir(),
            &["ls-remote", "--heads", "--", &self.cfg.url, &ref_spec],
        )?;
        let sha = stdout
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().next())
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        Ok(sha)
    }

    fn fetch_and_reset(&self) -> Result<Option<String>> {
        self.ensure_mirror()?;
        let remote_head = self.probe_remote_head()?;
        if remote_head.is_none() {
            self.clear_worktree_for_empty_remote()?;
            return Ok(None);
        }
        let refspec = format!(
            "+refs/heads/{0}:refs/remotes/origin/{0}",
            self.cfg.branch
        );
        let remote_ref = format!("refs/remotes/origin/{}", self.cfg.branch);
        self.run_git_checked(
            &self.mirror_dir,
            &["fetch", "--depth", "1", "--prune", "origin", &refspec],
        )?;
        self.run_git_checked(
            &self.mirror_dir,
            &["checkout", "-B", &self.cfg.branch, &remote_ref],
        )?;
        self.run_git_checked(&self.mirror_dir, &["reset", "--hard", &remote_ref])?;
        self.run_git_checked(&self.mirror_dir, &["clean", "-fd"])?;
        let _ = self.run_git(&self.mirror_dir, &["gc", "--prune=now", "-q"]);
        let head = self.run_git_checked(&self.mirror_dir, &["rev-parse", "HEAD"])?;
        Ok(Some(head))
    }

    fn read_manifest(&self) -> Result<Option<SyncManifest>> {
        let path = self.mirror_dir.join("meta").join("manifest.json");
        if !path.exists() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&path).context("read remote meta/manifest.json")?;
        let manifest: SyncManifest =
            serde_json::from_str(&raw).context("parse remote meta/manifest.json")?;
        Ok(Some(manifest))
    }

    fn list_segments(&self) -> Result<Vec<RemoteSegmentEntry>> {
        let ops_dir = self.mirror_dir.join("ops");
        let mut out = Vec::new();
        if ops_dir.exists() {
            for entry in fs::read_dir(&ops_dir)? {
                let path = entry?.path();
                if !path.is_dir() {
                    continue;
                }
                let replica_id = path
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                for seg_entry in fs::read_dir(&path)? {
                    let sp = seg_entry?.path();
                    if !sp.is_file() {
                        continue;
                    }
                    let filename = sp
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default();
                    if filename.ends_with(".seg.zst") || filename.ends_with(".seg.zst.enc") {
                        let modified_ms = fs::metadata(&sp)
                            .and_then(|m| m.modified())
                            .ok()
                            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                            .map(|d| d.as_millis() as i64);
                        out.push(RemoteSegmentEntry {
                            rel_path: format!("ops/{}/{}", replica_id, filename),
                            replica_id: replica_id.clone(),
                            filename,
                            modified_ms,
                        });
                    }
                }
            }
        }
        out.sort_by(|a, b| {
            a.replica_id
                .cmp(&b.replica_id)
                .then_with(|| a.filename.cmp(&b.filename))
        });
        Ok(out)
    }

    fn read_segment(&self, rel_path: &str) -> Result<Vec<u8>> {
        let parts: Vec<&str> = rel_path.split('/').collect();
        if parts.len() != 3 || parts[0] != "ops" {
            return Err(anyhow!("forbidden remote segment path: {}", rel_path));
        }
        validate_segment_component(parts[1])?;
        validate_segment_component(parts[2])?;
        let full = self.mirror_dir.join("ops").join(parts[1]).join(parts[2]);
        fs::read(&full).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                anyhow::Error::new(SyncRemoteError::NotFound {
                    path: rel_path.to_string(),
                })
            } else {
                anyhow::Error::new(e).context(format!("read remote segment {}", rel_path))
            }
        })
    }

    fn list_snapshot_chunks(&self) -> Result<Vec<String>> {
        let dir = self.mirror_dir.join("snapshots").join("chunks");
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let p = entry?.path();
            if !p.is_file() {
                continue;
            }
            let fname = p
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            if fname.ends_with(".chunk.zst") || fname.ends_with(".chunk.zst.enc") {
                out.push(fname);
            }
        }
        out.sort();
        Ok(out)
    }

    fn read_snapshot_manifest(&self, remote_manifest_filename: &str) -> Result<Vec<u8>> {
        validate_segment_component(remote_manifest_filename)?;
        let p = self
            .mirror_dir
            .join("snapshots")
            .join("manifests")
            .join(remote_manifest_filename);
        fs::read(&p).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                anyhow::Error::new(SyncRemoteError::NotFound {
                    path: format!("snapshots/manifests/{}", remote_manifest_filename),
                })
            } else {
                anyhow::Error::new(e).context("read git snapshot manifest")
            }
        })
    }

    fn read_snapshot_chunks_batch(
        &self,
        remote_chunk_filenames: &[String],
        _concurrency: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let dir = self.mirror_dir.join("snapshots").join("chunks");
        let mut out = Vec::with_capacity(remote_chunk_filenames.len());
        for fname in remote_chunk_filenames {
            validate_segment_component(fname)?;
            let p = dir.join(fname);
            let bytes = fs::read(&p).map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    anyhow::Error::new(SyncRemoteError::NotFound {
                        path: format!("snapshots/chunks/{}", fname),
                    })
                } else {
                    anyhow::Error::new(e).context("read git snapshot chunk")
                }
            })?;
            out.push(bytes);
        }
        Ok(out)
    }

    fn push_segments(
        &self,
        manifest: &SyncManifest,
        uploads: &[PendingUpload],
        commit_message: &str,
    ) -> Result<PushOutcome> {
        validate_encrypted_manifest(manifest)?;
        let max_bytes = self.cfg.max_segment_mb.max(1) * 1024 * 1024;
        for upload in uploads {
            validate_encrypted_segment_upload(upload, max_bytes, self.cfg.max_segment_mb)?;
        }
        let manifest_path = self.mirror_dir.join("meta").join("manifest.json");
        let manifest_exists = manifest_path.exists();
        if manifest_exists && uploads.is_empty() {
            return Ok(PushOutcome::NothingToPush);
        }

        let mut rel_paths_to_add: Vec<String> = Vec::new();
        if !manifest_exists {
            let meta_dir = self.mirror_dir.join("meta");
            fs::create_dir_all(&meta_dir)?;
            fs::write(&manifest_path, serde_json::to_string_pretty(manifest)?)?;
            fs::write(self.mirror_dir.join("README.md"), sync_mirror_readme())?;
            rel_paths_to_add.push("meta/manifest.json".to_string());
            rel_paths_to_add.push("README.md".to_string());
        }

        for upload in uploads {
            let target_dir = self.mirror_dir.join("ops").join(&upload.replica_id);
            let target_path = target_dir.join(&upload.remote_filename);
            kernel_core::atomic_fs::atomic_write_bytes(&target_path, &upload.bytes)?;
            rel_paths_to_add.push(format!("ops/{}/{}", upload.replica_id, upload.remote_filename));
        }

        let mut add_args: Vec<&str> = vec!["add", "--"];
        for p in &rel_paths_to_add {
            add_args.push(p.as_str());
        }
        self.run_git_checked(&self.mirror_dir, &add_args)?;

        let diff_cached = self.run_git_checked(&self.mirror_dir, &["diff", "--cached", "--name-only"])?;
        if diff_cached.is_empty() {
            return Ok(PushOutcome::NothingToPush);
        }

        self.run_git_checked(&self.mirror_dir, &["commit", "-q", "-m", commit_message])?;

        let push_ref = format!("HEAD:refs/heads/{}", self.cfg.branch);
        let push_out = self.run_git(&self.mirror_dir, &["push", "-q", "origin", &push_ref])?;
        if push_out.status.success() {
            let head = self.run_git_checked(&self.mirror_dir, &["rev-parse", "HEAD"])?;
            return Ok(PushOutcome::Pushed {
                count: uploads.len(),
                head: Some(head),
            });
        }
        let stderr = String::from_utf8_lossy(&push_out.stderr).trim().to_string();
        if Self::is_cas_conflict_stderr(&stderr) {
            return Ok(PushOutcome::NonFastForward);
        }
        Err(anyhow!("git push failed: {}", stderr))
    }

    fn push_compaction(
        &self,
        expected_head: Option<&str>,
        manifest: &SyncManifest,
        snapshot: &SnapshotUpload,
        delete_segment_rel_paths: &[String],
        commit_message: &str,
    ) -> Result<CompactionPushOutcome> {
        self.ensure_mirror()?;
        self.write_compaction_snapshot_files(manifest, snapshot)?;
        let deleted_segments = self.prune_compacted_segments(delete_segment_rel_paths)?;

        self.run_git_checked(&self.mirror_dir, &["add", "-A"])?;
        let tree_sha = self.run_git_checked(&self.mirror_dir, &["write-tree"])?;
        let commit_sha =
            self.run_git_checked(&self.mirror_dir, &["commit-tree", &tree_sha, "-m", commit_message])?;

        let push_target = format!("{}:refs/heads/{}", commit_sha, self.cfg.branch);
        let lease = format!(
            "--force-with-lease=refs/heads/{}:{}",
            self.cfg.branch,
            expected_head.unwrap_or("")
        );
        let push_out = self.run_git(
            &self.mirror_dir,
            &["push", "-q", &lease, "origin", &push_target],
        )?;

        if !push_out.status.success() {
            let stderr = String::from_utf8_lossy(&push_out.stderr).trim().to_string();
            if Self::is_cas_conflict_stderr(&stderr) {
                return Ok(CompactionPushOutcome::NonFastForward);
            }
            return Err(anyhow!("git compaction push failed: {}", stderr));
        }

        self.run_git_checked(
            &self.mirror_dir,
            &["checkout", "-B", &self.cfg.branch, &commit_sha],
        )?;
        self.run_git_checked(&self.mirror_dir, &["reset", "--hard", &commit_sha])?;
        let _ = self.run_git(&self.mirror_dir, &["gc", "--prune=now", "-q"]);

        Ok(CompactionPushOutcome::Pushed {
            count: 1 + snapshot.chunks.len(),
            deleted_segments,
            head: Some(commit_sha),
        })
    }
}

impl GitControlPlaneRemote {
    fn write_compaction_snapshot_files(
        &self,
        manifest: &SyncManifest,
        snapshot: &SnapshotUpload,
    ) -> Result<()> {
        validate_encrypted_manifest(manifest)?;
        let max_bytes = self.cfg.max_segment_mb.max(1) * 1024 * 1024;
        validate_encrypted_snapshot_upload(snapshot, max_bytes, self.cfg.max_segment_mb)?;

        let meta_dir = self.mirror_dir.join("meta");
        let manifests_dir = self.mirror_dir.join("snapshots").join("manifests");
        let chunks_dir = self.mirror_dir.join("snapshots").join("chunks");
        fs::create_dir_all(&meta_dir)?;
        fs::create_dir_all(&manifests_dir)?;
        fs::create_dir_all(&chunks_dir)?;

        fs::write(self.mirror_dir.join("README.md"), sync_mirror_readme())?;
        let manifest_json = serde_json::to_string_pretty(manifest)?;
        fs::write(meta_dir.join("manifest.json"), manifest_json)?;
        fs::write(
            manifests_dir.join(&snapshot.remote_manifest_filename),
            &snapshot.manifest_bytes,
        )?;
        for (fname, bytes) in &snapshot.chunks {
            fs::write(chunks_dir.join(fname), bytes)?;
        }

        // Remove superseded snapshot manifests and unreferenced chunk files
        for entry in fs::read_dir(&manifests_dir)? {
            let p = entry?.path();
            let fname = p
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            if p.is_file() && fname != snapshot.remote_manifest_filename {
                let _ = fs::remove_file(&p);
            }
        }
        let active_set: HashSet<&str> = snapshot
            .active_remote_chunk_filenames
            .iter()
            .map(String::as_str)
            .collect();
        for entry in fs::read_dir(&chunks_dir)? {
            let p = entry?.path();
            let fname = p
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            if p.is_file() && !active_set.contains(fname.as_str()) {
                let _ = fs::remove_file(&p);
            }
        }
        Ok(())
    }

    fn prune_compacted_segments(&self, delete_segment_rel_paths: &[String]) -> Result<usize> {
        let mut deleted = 0usize;
        for rel in delete_segment_rel_paths {
            let parts: Vec<&str> = rel.split('/').collect();
            if parts.len() != 3 || parts[0] != "ops" {
                return Err(anyhow!("forbidden remote segment path: {}", rel));
            }
            validate_segment_component(parts[1])?;
            validate_segment_component(parts[2])?;
            let seg_file = self.mirror_dir.join("ops").join(parts[1]).join(parts[2]);
            if fs::remove_file(&seg_file).is_ok() {
                deleted += 1;
            }
            let rep_dir = self.mirror_dir.join("ops").join(parts[1]);
            if rep_dir
                .read_dir()
                .map(|mut it| it.next().is_none())
                .unwrap_or(false)
            {
                let _ = fs::remove_dir(&rep_dir);
            }
        }
        Ok(deleted)
    }
}

#[cfg(test)]
mod tests {
    use super::GitControlPlaneRemote;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    #[cfg(unix)]
    #[test]
    fn validated_child_pgid_rejects_unsafe_and_caller_groups() {
        assert_eq!(GitControlPlaneRemote::validated_child_pgid(0, 500), None);
        assert_eq!(GitControlPlaneRemote::validated_child_pgid(1, 500), None);
        assert_eq!(GitControlPlaneRemote::validated_child_pgid(500, 500), None);
        assert_eq!(
            GitControlPlaneRemote::validated_child_pgid(u32::MAX, 500),
            None
        );
        assert_eq!(
            GitControlPlaneRemote::validated_child_pgid(10_234, 500),
            Some(10_234)
        );
    }

    #[test]
    fn drain_pipe_before_deadline_returns_promptly_and_bounds_stuck_pipes() {
        let (tx_ready, rx_ready) = mpsc::sync_channel(1);
        tx_ready.send(b"done".to_vec()).unwrap();
        assert!(GitControlPlaneRemote::drain_pipe_before_deadline(
            &rx_ready,
            Instant::now() + Duration::from_millis(200)
        ));

        let (_tx_stuck, rx_stuck) = mpsc::sync_channel::<Vec<u8>>(1);
        let t0 = Instant::now();
        assert!(!GitControlPlaneRemote::drain_pipe_before_deadline(
            &rx_stuck,
            Instant::now() + Duration::from_millis(30)
        ));
        assert!(t0.elapsed() < Duration::from_secs(1));

        // Disconnected pipe channel settles cleanly to empty buffer
        let (tx_drop, rx_drop) = mpsc::sync_channel::<Vec<u8>>(1);
        drop(tx_drop);
        let mut slot = None;
        GitControlPlaneRemote::try_collect_pipe(&rx_drop, &mut slot);
        assert_eq!(slot, Some(Vec::new()));
        // Already-collected slot is a no-op
        GitControlPlaneRemote::try_collect_pipe(&rx_drop, &mut slot);
        assert_eq!(slot, Some(Vec::new()));
    }

    #[cfg(unix)]
    #[test]
    fn shutdown_kills_lingering_pipe_holder_while_exited_child_pgid_is_pinned() {
        let (tx, rx) = tokio::sync::watch::channel(false);
        let marker = tempfile::NamedTempFile::new().unwrap();
        let marker_path = marker.path().to_path_buf();
        std::fs::remove_file(&marker_path).unwrap();

        // Direct child exits immediately (`exit 0`) after spawning a background descendant
        // that keeps stdout open (stderr closed). While stdout remains open, `child` stays
        // unreaped so its PGID is kernel-pinned until shutdown kills the entire group!
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args([
            "-c",
            &format!(
                "(sleep 15) 2>/dev/null & echo ready > \"{}\"; exit 0",
                marker_path.display()
            ),
        ]);
        let wait_marker = marker_path.clone();
        let signaler = std::thread::spawn(move || {
            for _ in 0..100 {
                if wait_marker.exists() {
                    // Let direct `sh` exit into zombie state before triggering shutdown
                    std::thread::sleep(Duration::from_millis(40));
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = tx.send(true);
        });
        let t0 = Instant::now();
        let err = GitControlPlaneRemote::run_command_with_shutdown(cmd, &rx)
            .expect_err("shutdown must cancel even after direct child exited with pipe holder alive");
        let elapsed = t0.elapsed();
        let _ = signaler.join();
        let _ = std::fs::remove_file(&marker_path);
        assert!(err.to_string().contains("cancelled by daemon shutdown"));
        assert!(
            elapsed < Duration::from_secs(3),
            "post-exit pipe holder shutdown took too long: {elapsed:?}"
        );
    }
}
