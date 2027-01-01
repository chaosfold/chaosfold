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
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, UNIX_EPOCH};

static TEMP_INDEX_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempIndexGuard(PathBuf);

impl Drop for TempIndexGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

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

    fn spawn_stdin_writer(stdin: Option<ChildStdin>, data: Vec<u8>) {
        std::thread::spawn(move || {
            if let Some(mut pipe) = stdin {
                let _ = pipe.write_all(&data);
            }
        });
    }

    fn run_command_with_shutdown(
        mut cmd: Command,
        rx: &tokio::sync::watch::Receiver<bool>,
        stdin_bytes: Option<&[u8]>,
    ) -> Result<Output> {
        if *rx.borrow() {
            return Err(anyhow!("sync cancelled by daemon shutdown"));
        }
        if stdin_bytes.is_some() {
            cmd.stdin(Stdio::piped());
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let mut child = cmd.spawn()?;
        if let Some(bytes) = stdin_bytes {
            Self::spawn_stdin_writer(child.stdin.take(), bytes.to_vec());
        }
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

    fn run_git_with_options(
        &self,
        cwd: &Path,
        args: &[&str],
        extra_env: &[(&str, &str)],
        stdin_bytes: Option<&[u8]>,
    ) -> Result<Output> {
        const REPO_CONTEXT_ENV_VARS: &[&str] = &[
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_NAMESPACE",
            "GIT_SUPER_PREFIX",
            "GIT_PREFIX",
            "GIT_SHALLOW_FILE",
            "GIT_QUARANTINE_PATH",
            "GIT_CONFIG",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_COUNT",
            "GIT_AUTHOR_NAME",
            "GIT_AUTHOR_EMAIL",
            "GIT_AUTHOR_DATE",
            "GIT_COMMITTER_NAME",
            "GIT_COMMITTER_EMAIL",
            "GIT_COMMITTER_DATE",
        ];
        let mut cmd = Command::new("git");
        cmd.current_dir(cwd).env("GIT_TERMINAL_PROMPT", "0");
        for var in REPO_CONTEXT_ENV_VARS {
            cmd.env_remove(var);
        }
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        cmd.args(args);
        if let Some(ref rx) = self.shutdown {
            return Self::run_command_with_shutdown(cmd, rx, stdin_bytes);
        }
        let Some(bytes) = stdin_bytes else {
            return Ok(cmd.output()?);
        };
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn()?;
        Self::spawn_stdin_writer(child.stdin.take(), bytes.to_vec());
        Ok(child.wait_with_output()?)
    }

    fn run_git(&self, cwd: &Path, args: &[&str]) -> Result<Output> {
        self.run_git_with_options(cwd, args, &[], None)
    }

    fn run_git_checked_with_options(
        &self,
        cwd: &Path,
        args: &[&str],
        extra_env: &[(&str, &str)],
        stdin_bytes: Option<&[u8]>,
    ) -> Result<String> {
        let out = self.run_git_with_options(cwd, args, extra_env, stdin_bytes)?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let detail = if stderr.is_empty() { stdout } else { stderr };
            return Err(anyhow!("git {:?} failed: {}", args, detail));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    fn run_git_checked(&self, cwd: &Path, args: &[&str]) -> Result<String> {
        self.run_git_checked_with_options(cwd, args, &[], None)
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
        // Read raw local config rather than `git remote get-url` so global `url.<base>.insteadOf`
        // rewrites never cause spurious mirror wipes mid-compaction (`S1_02`).
        self.run_git_checked(
            &self.mirror_dir,
            &["config", "--local", "--get", "remote.origin.url"],
        )
        .map(|u| u == self.cfg.url)
        .unwrap_or(false)
    }

    /// Unconditionally aligns `refs/heads/<branch>`, `HEAD`, index, and working tree to
    /// `target_rev` even when `HEAD` is unborn or the index/worktree was dirtied by a rejected push (`S1_09`).
    fn reset_mirror_to_commit(&self, target_rev: &str) -> Result<()> {
        let local_ref = format!("refs/heads/{}", self.cfg.branch);
        self.run_git_checked(&self.mirror_dir, &["update-ref", &local_ref, target_rev])?;
        self.run_git_checked(&self.mirror_dir, &["symbolic-ref", "HEAD", &local_ref])?;
        self.run_git_checked(&self.mirror_dir, &["reset", "--hard", target_rev])?;
        self.run_git_checked(&self.mirror_dir, &["clean", "-fdx"])?;
        Ok(())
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
            &["config", "--local", "user.name", &self.cfg.author_name],
        )?;
        self.run_git_checked(
            &self.mirror_dir,
            &["config", "--local", "user.email", &self.cfg.author_email],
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
        self.reset_mirror_to_commit(&remote_ref)?;
        let _ = self.run_git(&self.mirror_dir, &["gc", "--prune=now", "-q"]);
        let head = self.run_git_checked(&self.mirror_dir, &["rev-parse", "HEAD"])?;
        Ok(Some(head))
    }

    fn read_manifest(&self) -> Result<Option<SyncManifest>> {
        let path = self.mirror_dir.join("meta").join("manifest.json");
        if !path.exists() {
            return Ok(None);
        }
        let raw = fs::read(&path).context("read remote meta/manifest.json")?;
        let manifest = crate::transport::parse_sync_manifest_checked(&raw)?;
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

        let mut add_args: Vec<&str> = vec!["add", "-f", "--"];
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
        self.validate_compaction_inputs(manifest, snapshot, delete_segment_rel_paths)?;
        self.ensure_mirror()?;

        let seq = TEMP_INDEX_SEQ.fetch_add(1, Ordering::Relaxed);
        let temp_index_name = format!("index.compact-{}-{}", std::process::id(), seq);
        let temp_index_path = self.mirror_dir.join(".git").join(&temp_index_name);
        let _ = fs::remove_file(&temp_index_path);
        let index_guard = TempIndexGuard(temp_index_path);
        // Pass a mirror-relative ASCII path to `GIT_INDEX_FILE` so relative `home` paths and
        // non-UTF-8 parent paths resolve identically inside `cwd = mirror_dir`.
        let index_rel = format!(".git/{temp_index_name}");
        let index_env = [("GIT_INDEX_FILE", index_rel.as_str())];

        if !self.seed_disposable_compaction_index(&index_env, expected_head)? {
            return Ok(CompactionPushOutcome::NonFastForward);
        }
        let (tree_sha, deleted_segments) = self.stage_compaction_tree_in_index(
            &index_env,
            manifest,
            snapshot,
            delete_segment_rel_paths,
        )?;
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

        drop(index_guard);
        self.reset_mirror_to_commit(&commit_sha)?;
        let _ = self.run_git(&self.mirror_dir, &["gc", "--prune=now", "-q"]);

        Ok(CompactionPushOutcome::Pushed {
            count: 1 + snapshot.chunks.len(),
            deleted_segments,
            head: Some(commit_sha),
        })
    }
}

impl GitControlPlaneRemote {
    fn validate_compaction_inputs(
        &self,
        manifest: &SyncManifest,
        snapshot: &SnapshotUpload,
        delete_segment_rel_paths: &[String],
    ) -> Result<()> {
        validate_encrypted_manifest(manifest)?;
        let max_bytes = self.cfg.max_segment_mb.max(1) * 1024 * 1024;
        validate_encrypted_snapshot_upload(snapshot, max_bytes, self.cfg.max_segment_mb)?;
        for fname in &snapshot.active_remote_chunk_filenames {
            validate_segment_component(fname)?;
        }
        for rel in delete_segment_rel_paths {
            let parts: Vec<&str> = rel.split('/').collect();
            if parts.len() != 3 || parts[0] != "ops" {
                return Err(anyhow!("forbidden remote segment path: {}", rel));
            }
            validate_segment_component(parts[1])?;
            validate_segment_component(parts[2])?;
        }
        Ok(())
    }

    fn hash_blob(&self, bytes: &[u8]) -> Result<String> {
        self.run_git_checked_with_options(
            &self.mirror_dir,
            &["hash-object", "-w", "--stdin"],
            &[],
            Some(bytes),
        )
    }

    fn seed_disposable_compaction_index(
        &self,
        index_env: &[(&str, &str)],
        expected_head: Option<&str>,
    ) -> Result<bool> {
        let Some(head_sha) = expected_head else {
            return Ok(true);
        };
        let tree_spec = format!("{head_sha}^{{tree}}");
        let verify = self.run_git(
            &self.mirror_dir,
            &["rev-parse", "--verify", "--quiet", &tree_spec],
        )?;
        if !verify.status.success() {
            return Ok(false);
        }
        self.run_git_checked_with_options(
            &self.mirror_dir,
            &["read-tree", &tree_spec],
            index_env,
            None,
        )?;
        Ok(true)
    }

    fn verify_compaction_tree_complete(
        &self,
        tree_sha: &str,
        snapshot: &SnapshotUpload,
    ) -> Result<()> {
        let listed =
            self.run_git_checked(&self.mirror_dir, &["ls-tree", "-r", "--name-only", tree_sha])?;
        let entries: HashSet<&str> = listed.lines().collect();
        let manifest_rel = format!("snapshots/manifests/{}", snapshot.remote_manifest_filename);
        if !entries.contains("meta/manifest.json") || !entries.contains(manifest_rel.as_str()) {
            return Err(anyhow!(
                "refusing to publish incomplete Git compaction tree '{}': missing manifest metadata",
                tree_sha
            ));
        }
        for fname in &snapshot.active_remote_chunk_filenames {
            let chunk_rel = format!("snapshots/chunks/{fname}");
            if !entries.contains(chunk_rel.as_str()) {
                return Err(anyhow!(
                    "refusing to publish incomplete Git compaction tree '{}': missing active snapshot chunk '{}'",
                    tree_sha,
                    chunk_rel
                ));
            }
        }
        Ok(())
    }

    fn stage_compaction_tree_in_index(
        &self,
        index_env: &[(&str, &str)],
        manifest: &SyncManifest,
        snapshot: &SnapshotUpload,
        delete_segment_rel_paths: &[String],
    ) -> Result<(String, usize)> {
        let listed =
            self.run_git_checked_with_options(&self.mirror_dir, &["ls-files"], index_env, None)?;
        let indexed: HashSet<&str> = listed.lines().filter(|l| !l.is_empty()).collect();
        let active_chunks: HashSet<&str> = snapshot
            .active_remote_chunk_filenames
            .iter()
            .map(String::as_str)
            .collect();
        let mut to_remove: Vec<String> = Vec::new();
        for path in &indexed {
            if let Some(fname) = path.strip_prefix("snapshots/manifests/") {
                if fname != snapshot.remote_manifest_filename {
                    to_remove.push((*path).to_string());
                }
            } else if let Some(fname) = path.strip_prefix("snapshots/chunks/") {
                if !active_chunks.contains(fname) {
                    to_remove.push((*path).to_string());
                }
            }
        }
        let mut deleted_segments = 0usize;
        for rel in delete_segment_rel_paths {
            if indexed.contains(rel.as_str()) {
                to_remove.push(rel.clone());
                deleted_segments += 1;
            }
        }
        if !to_remove.is_empty() {
            let remove_stdin = format!("{}\n", to_remove.join("\n"));
            self.run_git_checked_with_options(
                &self.mirror_dir,
                &["update-index", "--force-remove", "--stdin"],
                index_env,
                Some(remove_stdin.as_bytes()),
            )?;
        }

        let mut index_info = String::new();
        let readme_sha = self.hash_blob(sync_mirror_readme().as_bytes())?;
        index_info.push_str(&format!("100644 blob {readme_sha}\tREADME.md\n"));
        let manifest_sha = self.hash_blob(&serde_json::to_vec_pretty(manifest)?)?;
        index_info.push_str(&format!("100644 blob {manifest_sha}\tmeta/manifest.json\n"));
        let snap_manifest_sha = self.hash_blob(&snapshot.manifest_bytes)?;
        index_info.push_str(&format!(
            "100644 blob {snap_manifest_sha}\tsnapshots/manifests/{}\n",
            snapshot.remote_manifest_filename
        ));
        for (fname, bytes) in &snapshot.chunks {
            let chunk_sha = self.hash_blob(bytes)?;
            index_info.push_str(&format!("100644 blob {chunk_sha}\tsnapshots/chunks/{fname}\n"));
        }
        self.run_git_checked_with_options(
            &self.mirror_dir,
            &["update-index", "--index-info"],
            index_env,
            Some(index_info.as_bytes()),
        )?;

        let tree_sha =
            self.run_git_checked_with_options(&self.mirror_dir, &["write-tree"], index_env, None)?;
        self.verify_compaction_tree_complete(&tree_sha, snapshot)?;
        Ok((tree_sha, deleted_segments))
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
        let err = GitControlPlaneRemote::run_command_with_shutdown(cmd, &rx, None)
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

    #[cfg(unix)]
    #[test]
    fn shutdown_runner_pipes_stdin_and_tree_completeness_rejects_empty_tree() {
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let cmd = std::process::Command::new("/bin/cat");
        let out = GitControlPlaneRemote::run_command_with_shutdown(cmd, &rx, Some(b"blob-payload"))
            .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"blob-payload");

        let tmp = tempfile::tempdir().unwrap();
        let cfg = kernel_core::config::GitSyncConfig {
            url: tmp.path().join("bare.git").to_string_lossy().into_owned(),
            ..Default::default()
        };
        let remote = GitControlPlaneRemote::new(tmp.path(), cfg).unwrap();
        remote.ensure_mirror().unwrap();
        let empty_tree = remote
            .run_git_checked_with_options(remote.mirror_dir(), &["mktree"], &[], Some(b""))
            .unwrap();
        let snap = crate::transport::SnapshotUpload {
            snapshot_id: "snap-empty".into(),
            remote_manifest_filename: "e1-snap-empty.json.enc".into(),
            manifest_bytes: vec![],
            chunks: vec![],
            active_remote_chunk_filenames: vec![],
            gc_grace_secs: 0,
            gc_max_epoch: None,
        };
        let err = remote
            .verify_compaction_tree_complete(&empty_tree, &snap)
            .unwrap_err();
        assert!(err.to_string().contains("missing manifest metadata"));
    }
}
