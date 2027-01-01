use super::args::Commands;
use super::args_ops::SyncAction;
use super::context::{print_pretty_json, CliCtx};
use super::dispatch_sync_ops::{
    run_config, run_sync_compact, run_sync_disable, run_sync_keygen, run_sync_now,
    run_sync_status, target_sync_mut_existing,
};
use anyhow::Result;
use http::Method;
use kernel_core::branding::DEFAULT_SPACE_ID;
use kernel_core::config::{
    Config, ConfigPath, CredentialsFile, SyncConfig, SyncEncryptionMode,
};
use kernel_core::space::{resolve_space_paths, ResolvedSpace};
use kernel_sync::crypto::{
    env_key_fingerprint, key_fingerprint, load_key, load_key_from_file, resolve_key_path,
    SYNC_KEY_ENV,
};
use kernel_sync::SyncEngine;
use serde_json::json;
use std::path::Path;

struct SyncInitGitArgs {
    git: String,
    branch: String,
    interval: u64,
    no_initial_sync: bool,
}

struct SyncInitOpendalArgs {
    mount: String,
    provider: String,
    bucket: String,
    region: String,
    endpoint: String,
    root: String,
    interval: u64,
    key_file: Option<String>,
    no_initial_sync: bool,
}

pub(crate) async fn dispatch(ctx: &CliCtx, cmd: Commands) -> Result<i32> {
    match cmd {
        Commands::Sync { action } => run_sync(ctx, action).await?,
        Commands::Config { action } => run_config(ctx, action)?,
        _ => unreachable!("non-sync command routed to dispatch_sync"),
    }
    Ok(0)
}

async fn run_sync(ctx: &CliCtx, action: SyncAction) -> Result<()> {
    let resolved_ns = ctx.resolve_space()?;
    match action {
        SyncAction::Init { git, branch, interval, encrypt: _, no_initial_sync } => {
            let args = SyncInitGitArgs { git, branch, interval, no_initial_sync };
            run_sync_init_git(ctx, &resolved_ns, args).await
        }
        SyncAction::InitOpendal {
            mount, provider, bucket, region, endpoint, root, interval, encrypt: _, key_file,
            no_initial_sync,
        } => {
            let args = SyncInitOpendalArgs {
                mount, provider, bucket, region, endpoint, root, interval, key_file,
                no_initial_sync,
            };
            run_sync_init_opendal(ctx, &resolved_ns, args).await
        }
        SyncAction::Status => run_sync_status(ctx, &resolved_ns).await,
        SyncAction::Now { force } => {
            let expected_fp = env_key_fingerprint()?;
            let report =
                run_sync_now(&ctx.home, &resolved_ns, force, expected_fp.as_deref(), None).await?;
            print_pretty_json(&report)?;
            ensure_sync_outcome_complete(&report, "sync")
        }
        SyncAction::Compact { local_only, prune_now } => {
            let expected_fp = if local_only {
                None
            } else {
                env_key_fingerprint()?
            };
            let report = run_sync_compact(
                &ctx.home,
                &resolved_ns,
                local_only,
                prune_now,
                expected_fp.as_deref(),
            )
            .await?;
            print_pretty_json(&report)
        }
        SyncAction::Keygen { force } => run_sync_keygen(ctx, &resolved_ns, force),
        SyncAction::Disable => run_sync_disable(ctx, &resolved_ns),
    }
}

fn target_sync_ref_existing<'a>(cfg: &'a Config, space: &str) -> Result<&'a SyncConfig> {
    if space == DEFAULT_SPACE_ID {
        Ok(&cfg.sync)
    } else {
        cfg.spaces
            .get(space)
            .map(|ns| &ns.sync)
            .ok_or_else(|| anyhow::anyhow!("unknown space '{}'", space))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RollbackOutcome {
    Restored,
    DisabledOnPriorConflict,
    SkippedConcurrent,
}

fn rollback_sync_config_if_unchanged(
    home: &Path,
    space: &str,
    expected_saved: &SyncConfig,
    expected_paths: &kernel_core::space::SpacePaths,
    prior_sync: &SyncConfig,
    prior_target: Option<&str>,
) -> Result<RollbackOutcome> {
    let outcome = Config::try_update_locked(home, |cfg| -> Result<Option<RollbackOutcome>> {
        if *target_sync_ref_existing(cfg, space)? != *expected_saved {
            return Ok(None);
        }
        if prior_sync.enabled {
            let cur_paths = resolve_space_paths(home, cfg, space).map_err(anyhow::Error::msg)?;
            let paths_unchanged = cur_paths.memory_dir == expected_paths.memory_dir
                && cur_paths.credentials_file == expected_paths.credentials_file;
            let target_unchanged = if paths_unchanged {
                let mut probe = cfg.clone();
                *target_sync_mut_existing(&mut probe, space)? = prior_sync.clone();
                let restored_eff = probe.effective_for_space(space);
                let restored_target = expected_space_sync_target(
                    home,
                    space,
                    cur_paths.credentials_file.as_deref(),
                    &restored_eff,
                );
                prior_target == Some(restored_target.as_str())
            } else {
                false
            };
            if !target_unchanged {
                // Restoring the prior enabled config would point sync at a concurrently mutated
                // mount, credential file, or space directory. If the failed replacement was left
                // enabled, disable it safely under the same lock so neither target runs unattended.
                if expected_saved.enabled {
                    target_sync_mut_existing(cfg, space)?.enabled = false;
                    return Ok(Some(RollbackOutcome::DisabledOnPriorConflict));
                }
                return Ok(None);
            }
        }
        *target_sync_mut_existing(cfg, space)? = prior_sync.clone();
        Ok(Some(RollbackOutcome::Restored))
    })?;
    Ok(outcome.unwrap_or(RollbackOutcome::SkippedConcurrent))
}

fn attach_rollback_outcome(
    err: anyhow::Error,
    home: &Path,
    space: &str,
    expected_saved: &SyncConfig,
    expected_paths: &kernel_core::space::SpacePaths,
    prior_sync: &SyncConfig,
    prior_target: Option<&str>,
) -> anyhow::Error {
    match rollback_sync_config_if_unchanged(
        home,
        space,
        expected_saved,
        expected_paths,
        prior_sync,
        prior_target,
    ) {
        Ok(RollbackOutcome::Restored) => err,
        Ok(RollbackOutcome::DisabledOnPriorConflict) => err.context(format!(
            "sync init disabled failed replacement for space '{}' instead of re-enabling prior sync because mount/space paths changed concurrently; inspect `chaosfold sync status`",
            space
        )),
        Ok(RollbackOutcome::SkippedConcurrent) => err.context(format!(
            "sync init rollback skipped for space '{}' because config.toml changed concurrently; inspect `chaosfold sync status`",
            space
        )),
        Err(rb_err) => err.context(format!(
            "INCOMPLETE ROLLBACK for space '{}' (failed to restore prior sync config: {rb_err:#}); inspect config.toml",
            space
        )),
    }
}

fn require_sync_encryption_key_with_loader(
    target_sync: &mut SyncConfig,
    memory_dir: &Path,
    key_file_override: bool,
    load: impl FnOnce(&Path, &SyncConfig) -> Result<[u8; 32]>,
) -> Result<String> {
    target_sync.encryption = SyncEncryptionMode::XChaCha20Poly1305;
    let key = load(memory_dir, target_sync).map_err(|err| {
        let key_display = resolve_key_path(memory_dir, &target_sync.key_file)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| target_sync.key_file.to_string());
        if key_file_override {
            anyhow::anyhow!(
                "Control Plane remote sync requires a valid XChaCha20-Poly1305 encryption key at {} (or in {}).\n\
                 Cause: {err:#}\n\
                 If {env} is set, verify it contains a Base64-encoded 32-byte key (or unset it to use the key file).\n\
                 Otherwise, because --key-file points to a custom path not yet saved in config.toml (`chaosfold sync keygen` writes the currently configured key path), restore or create a Base64-encoded 32-byte key at {} (chmod 0600) — or omit --key-file and run `chaosfold sync keygen` — then re-run `chaosfold sync init-opendal`.",
                key_display,
                SYNC_KEY_ENV,
                key_display,
                env = SYNC_KEY_ENV,
            )
        } else {
            anyhow::anyhow!(
                "Control Plane remote sync requires a valid XChaCha20-Poly1305 encryption key at {} (or in {}).\n\
                 Cause: {err:#}\n\
                 If {env} is set, verify it contains a Base64-encoded 32-byte key (or unset it to use the key file).\n\
                 Otherwise, ask the user to create and back up a random 256-bit sync key first:\n  \
                    chaosfold sync keygen\n  \
                 (Back up {} or export an Argon2id-encrypted bundle via `chaosfold config export --passphrase \"<strong-passphrase>\"`.)\n\
                 Then re-run `chaosfold sync init` / `chaosfold sync init-opendal`.",
                key_display,
                SYNC_KEY_ENV,
                key_display,
                env = SYNC_KEY_ENV,
            )
        }
    })?;
    Ok(key_fingerprint(&key))
}

fn require_sync_encryption_key(
    target_sync: &mut SyncConfig,
    memory_dir: &Path,
    key_file_override: bool,
) -> Result<String> {
    require_sync_encryption_key_with_loader(target_sync, memory_dir, key_file_override, load_key)
}

fn sync_outcome_incomplete_reason(v: &serde_json::Value, label: &str) -> Option<String> {
    if !v.is_object() {
        return Some(format!(
            "{label} incomplete (unexpected empty or non-JSON-object daemon response)"
        ));
    }
    if let Some(dp_err) = v
        .get("data_plane_error")
        .and_then(|s| s.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        return Some(format!("{label} incomplete (Data Plane error: {dp_err})"));
    }
    let partial = v.get("partial_success").and_then(|b| b.as_bool()) == Some(true);
    let dp_incomplete = v
        .pointer("/data_plane/incomplete")
        .and_then(|b| b.as_bool())
        == Some(true)
        || v.pointer("/report/incomplete").and_then(|b| b.as_bool()) == Some(true);
    let missing = v
        .pointer("/data_plane/skipped_missing_blobs")
        .or_else(|| v.pointer("/report/skipped_missing_blobs"))
        .and_then(|n| n.as_u64())
        .unwrap_or(0);
    let ok_val = v.get("ok").and_then(|b| b.as_bool());
    if partial || dp_incomplete || missing > 0 || ok_val == Some(false) {
        return Some(format!(
            "{label} incomplete (partial_success={partial}, skipped_missing_blobs={missing})"
        ));
    }
    if ok_val != Some(true) {
        return Some(format!(
            "{label} incomplete (missing or non-boolean 'ok' field in daemon response)"
        ));
    }
    None
}

fn ensure_sync_outcome_complete(v: &serde_json::Value, label: &str) -> Result<()> {
    if let Some(reason) = sync_outcome_incomplete_reason(v, label) {
        anyhow::bail!(reason);
    }
    Ok(())
}

/// Verify that an already-running daemon resolves the same sync encryption key fingerprint
/// as the invoking CLI process, catching both `CHAOSFOLD_SYNC_KEY` env mismatches and divergent
/// `$HOME` / file-backed key resolution. Returns `Ok(true)` when verified against a live daemon,
/// `Ok(false)` when no daemon is running, and fails closed if the instance lock is held but
/// `healthz` cannot be reached.
async fn verify_running_daemon_sync_key_matches(
    ctx: &CliCtx,
    space: &str,
    memory_dir: &Path,
    target_sync: &SyncConfig,
    cli_fp: &str,
    check_resolved_key_fp: bool,
) -> Result<bool> {
    let client = ctx.uds_client(space);
    if !client.running_daemon_matches_cli().await? {
        if kernel_uds::is_daemon_running(&ctx.home) {
            anyhow::bail!(
                "daemon instance lock is held for {} but healthz failed; refusing to enable sync without verifying the running daemon's encryption key fingerprint",
                ctx.home.display()
            );
        }
        return Ok(false);
    }
    let v = client
        .request_ok(Method::GET, "/api/v1/sync/status", None, None, None)
        .await?;
    let daemon_env_fp = v
        .get("env_key_fingerprint")
        .and_then(|s| s.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(d_fp) = daemon_env_fp {
        if d_fp != cli_fp {
            anyhow::bail!(
                "running daemon resolved a different {} key fingerprint ('{}') than CLI ('{}'); restart the daemon with the intended {} or unset it to use {}",
                SYNC_KEY_ENV,
                d_fp,
                cli_fp,
                SYNC_KEY_ENV,
                target_sync.key_file
            );
        }
        return Ok(true);
    }
    if check_resolved_key_fp {
        let daemon_key_fp = v
            .get("key_fingerprint")
            .and_then(|s| s.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if daemon_key_fp != Some(cli_fp) {
            anyhow::bail!(
                "running daemon resolved sync key fingerprint {:?} for space '{}' instead of CLI fingerprint '{}' (check {} or daemon HOME / key_file '{}')",
                daemon_key_fp,
                space,
                cli_fp,
                SYNC_KEY_ENV,
                target_sync.key_file
            );
        }
        return Ok(true);
    }
    if env_key_fingerprint()?.is_some() {
        let file_fp = load_key_from_file(memory_dir, target_sync)
            .ok()
            .map(|k| key_fingerprint(&k));
        if file_fp.as_deref() != Some(cli_fp) {
            anyhow::bail!(
                "CLI is using {} (fingerprint '{}'), but the running daemon has no {} override and key file '{}' resolves {:?}; write the matching Base64 key to '{}' (0600) or import the matching `cfge2_` bundle, unset {}, or restart the daemon with {}",
                SYNC_KEY_ENV,
                cli_fp,
                SYNC_KEY_ENV,
                target_sync.key_file,
                file_fp,
                target_sync.key_file,
                SYNC_KEY_ENV,
                SYNC_KEY_ENV
            );
        }
    }
    Ok(true)
}

struct LockedSyncInit {
    paths: kernel_core::space::SpacePaths,
    prior_sync: SyncConfig,
    prior_target: Option<String>,
    saved_sync: SyncConfig,
    summary_cfg: Config,
    expected_target: String,
    fp: String,
}

fn expected_space_sync_target(
    home: &Path,
    space: &str,
    credentials_file: Option<&Path>,
    summary_cfg: &Config,
) -> String {
    let creds = CredentialsFile::load_for_space(home, space, credentials_file);
    SyncEngine::sync_target_digest(summary_cfg, &creds)
}

async fn run_initial_sync_or_rollback(
    ctx: &CliCtx,
    locked_ns: &ResolvedSpace,
    init: &LockedSyncInit,
    no_initial_sync: bool,
) -> Result<Option<serde_json::Value>> {
    if no_initial_sync {
        return Ok(None);
    }
    match run_sync_now(
        &ctx.home,
        locked_ns,
        true,
        Some(&init.fp),
        Some(&init.expected_target),
    )
    .await
    {
        Ok(report) => Ok(Some(report)),
        Err(err) => Err(attach_rollback_outcome(
            err,
            &ctx.home,
            &locked_ns.space,
            &init.saved_sync,
            &init.paths,
            &init.prior_sync,
            init.prior_target.as_deref(),
        )),
    }
}

fn activate_staged_sync_locked(
    cfg: &mut Config,
    home: &Path,
    locked_ns: &ResolvedSpace,
    init: &LockedSyncInit,
) -> Result<(SyncConfig, Config)> {
    let cur_paths = resolve_space_paths(home, cfg, &locked_ns.space).map_err(anyhow::Error::msg)?;
    let cur_sync = target_sync_mut_existing(cfg, &locked_ns.space)?;
    if cur_paths.memory_dir != locked_ns.memory_dir
        || cur_paths.credentials_file != locked_ns.credentials_file
        || *cur_sync != init.saved_sync
    {
        anyhow::bail!(
            "sync configuration changed concurrently while verifying key_file for space '{}'; retry sync init",
            locked_ns.space
        );
    }
    let cur_fp = require_sync_encryption_key(cur_sync, &cur_paths.memory_dir, false)?;
    if cur_fp != init.fp {
        anyhow::bail!(
            "sync encryption key changed concurrently during activation (verified '{}', locked '{}'); retry sync init",
            init.fp,
            cur_fp
        );
    }
    cur_sync.enabled = true;
    let active_sync = cur_sync.clone();
    let eff = cfg.effective_for_space(&locked_ns.space);
    eff.sync
        .opendal
        .resolve_with_mounts(&eff.mounts)?
        .validate_control_plane()?;
    let cur_target = expected_space_sync_target(
        home,
        &locked_ns.space,
        cur_paths.credentials_file.as_deref(),
        &eff,
    );
    if cur_target != init.expected_target {
        anyhow::bail!(
            "sync destination changed concurrently during staged activation (expected '{}', live '{}'); retry sync init",
            init.expected_target,
            cur_target
        );
    }
    Ok((active_sync, eff))
}

/// Verify a staged (`enabled = false`) candidate `key_file` against a running daemon before
/// enabling scheduled sync via CAS, preventing any window where background sync could observe
/// an unverified key file or a concurrently modified mount/credential destination.
async fn verify_and_activate_staged_sync(
    ctx: &CliCtx,
    locked_ns: &ResolvedSpace,
    init: &LockedSyncInit,
) -> Result<(SyncConfig, Config)> {
    if let Err(err) = verify_running_daemon_sync_key_matches(
        ctx,
        &locked_ns.space,
        &locked_ns.memory_dir,
        &init.saved_sync,
        &init.fp,
        true,
    )
    .await
    {
        return Err(attach_rollback_outcome(
            err,
            &ctx.home,
            &locked_ns.space,
            &init.saved_sync,
            &init.paths,
            &init.prior_sync,
            init.prior_target.as_deref(),
        ));
    }
    match Config::update_locked(&ctx.home, |cfg| {
        activate_staged_sync_locked(cfg, &ctx.home, locked_ns, init)
    }) {
        Ok(res) => Ok(res),
        Err(err) => Err(attach_rollback_outcome(
            err,
            &ctx.home,
            &locked_ns.space,
            &init.saved_sync,
            &init.paths,
            &init.prior_sync,
            init.prior_target.as_deref(),
        )),
    }
}

fn build_locked_resolved_space(
    base: &ResolvedSpace,
    paths: kernel_core::space::SpacePaths,
) -> ResolvedSpace {
    ResolvedSpace {
        space: paths.id,
        label: paths.label,
        memory_dir: paths.memory_dir,
        data_dir: paths.data_dir,
        credentials_file: paths.credentials_file,
        ..base.clone()
    }
}

fn apply_git_sync_update(
    cfg: &mut Config,
    home: &Path,
    space: &str,
    args: SyncInitGitArgs,
    expected_memory_dir: &Path,
    expected_key_file: &ConfigPath,
    preview_fp: &str,
) -> Result<LockedSyncInit> {
    let locked_paths = resolve_space_paths(home, cfg, space).map_err(anyhow::Error::msg)?;
    let prior_sync = target_sync_ref_existing(cfg, space)?.clone();
    if locked_paths.memory_dir != expected_memory_dir || prior_sync.key_file != *expected_key_file {
        anyhow::bail!("sync key source changed concurrently during sync init; retry sync init");
    }
    let prior_target = prior_sync.enabled.then(|| {
        let prior_eff = cfg.effective_for_space(space);
        expected_space_sync_target(
            home,
            space,
            locked_paths.credentials_file.as_deref(),
            &prior_eff,
        )
    });
    let target_sync = target_sync_mut_existing(cfg, space)?;
    target_sync.enabled = true;
    target_sync.backend = "git".into();
    target_sync.interval_secs = args.interval;
    target_sync.git.url = args.git;
    target_sync.git.branch = args.branch;
    let fp = require_sync_encryption_key(target_sync, &locked_paths.memory_dir, false)?;
    if fp != preview_fp {
        anyhow::bail!(
            "sync encryption key changed concurrently during sync init (verified '{}', locked '{}'); retry sync init",
            preview_fp,
            fp
        );
    }
    let saved_sync = target_sync.clone();
    let eff = cfg.effective_for_space(space);
    let expected_target = expected_space_sync_target(
        home,
        space,
        locked_paths.credentials_file.as_deref(),
        &eff,
    );
    Ok(LockedSyncInit {
        paths: locked_paths,
        prior_sync,
        prior_target,
        saved_sync,
        summary_cfg: eff,
        expected_target,
        fp,
    })
}

async fn run_sync_init_git(
    ctx: &CliCtx,
    resolved_ns: &ResolvedSpace,
    args: SyncInitGitArgs,
) -> Result<()> {
    let preview_full = Config::load_strict(&ctx.home)?;
    let preview_paths = resolve_space_paths(&ctx.home, &preview_full, &resolved_ns.space)
        .map_err(anyhow::Error::msg)?;
    let mut preview_sync = preview_full.effective_for_space(&resolved_ns.space).sync;
    let preview_fp = require_sync_encryption_key(&mut preview_sync, &preview_paths.memory_dir, false)?;
    verify_running_daemon_sync_key_matches(
        ctx,
        &resolved_ns.space,
        &preview_paths.memory_dir,
        &preview_sync,
        &preview_fp,
        true,
    )
    .await?;

    let no_initial_sync = args.no_initial_sync;
    let init = Config::update_locked(&ctx.home, |cfg| {
        apply_git_sync_update(
            cfg,
            &ctx.home,
            &resolved_ns.space,
            args,
            &preview_paths.memory_dir,
            &preview_sync.key_file,
            &preview_fp,
        )
    })?;

    let locked_ns = build_locked_resolved_space(resolved_ns, init.paths.clone());
    let report = run_initial_sync_or_rollback(ctx, &locked_ns, &init, no_initial_sync).await?;
    let incomplete_reason = report
        .as_ref()
        .and_then(|v| sync_outcome_incomplete_reason(v, "initial sync"));
    print_pretty_json(&json!({
        "ok": incomplete_reason.is_none(),
        "partial_success": incomplete_reason.is_some(),
        "space": locked_ns.space,
        "enabled": init.saved_sync.enabled,
        "backend": init.saved_sync.backend,
        "remote_url": init.saved_sync.git.url,
        "branch": init.saved_sync.git.branch,
        "interval_secs": init.saved_sync.interval_secs,
        "encryption": init.saved_sync.encryption.as_str(),
        "key_fingerprint": init.fp,
        "sync": report,
    }))?;
    if let Some(reason) = incomplete_reason {
        anyhow::bail!(reason);
    }
    Ok(())
}

fn resolve_opendal_fs_root(
    cfg: &Config,
    space_id: &str,
    mount_name: &str,
    provider: &str,
    raw_root: String,
) -> Result<ConfigPath> {
    let raw_cp = ConfigPath::from(raw_root);
    if raw_cp.is_empty() {
        return Ok(raw_cp);
    }
    let eff = cfg.effective_for_space(space_id);
    let mount_cfg = (!mount_name.trim().is_empty())
        .then(|| eff.mounts.get(mount_name.trim()))
        .flatten();
    let effective_provider = if !provider.trim().is_empty() {
        provider.trim()
    } else {
        mount_cfg.map(|m| m.backend.trim()).unwrap_or("")
    };
    let mount_has_root = mount_cfg.is_some_and(|m| !m.root.is_empty());
    if !effective_provider.eq_ignore_ascii_case("fs") || mount_has_root {
        return Ok(raw_cp);
    }
    let expanded = raw_cp.try_expand_tilde()?;
    let abs = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir()?.join(expanded)
    };
    let utf8 = abs.to_str().ok_or_else(|| {
        anyhow::anyhow!("resolved filesystem --root path is not valid UTF-8: {}", abs.display())
    })?;
    Ok(ConfigPath::from(utf8.to_string()))
}

struct OpendalSyncUpdateGuard<'a> {
    expected_memory_dir: &'a Path,
    orig_key_file: &'a ConfigPath,
    preview_fp: &'a str,
    stage_disabled: bool,
}

fn apply_opendal_sync_update(
    cfg: &mut Config,
    home: &Path,
    space: &str,
    args: SyncInitOpendalArgs,
    guard: &OpendalSyncUpdateGuard<'_>,
) -> Result<LockedSyncInit> {
    let locked_paths = resolve_space_paths(home, cfg, space).map_err(anyhow::Error::msg)?;
    let resolved_root =
        resolve_opendal_fs_root(cfg, space, &args.mount, &args.provider, args.root)?;
    let prior_sync = target_sync_ref_existing(cfg, space)?.clone();
    if locked_paths.memory_dir != guard.expected_memory_dir
        || prior_sync.key_file != *guard.orig_key_file
    {
        anyhow::bail!("sync key source changed concurrently during sync init; retry sync init");
    }
    let prior_target = prior_sync.enabled.then(|| {
        let prior_eff = cfg.effective_for_space(space);
        expected_space_sync_target(
            home,
            space,
            locked_paths.credentials_file.as_deref(),
            &prior_eff,
        )
    });
    let target_sync = target_sync_mut_existing(cfg, space)?;
    target_sync.enabled = !guard.stage_disabled;
    target_sync.backend = "opendal".into();
    target_sync.interval_secs = args.interval;
    target_sync.opendal.mount_name = args.mount;
    target_sync.opendal.provider = args.provider;
    target_sync.opendal.bucket = args.bucket;
    target_sync.opendal.region = args.region;
    target_sync.opendal.endpoint = args.endpoint;
    target_sync.opendal.root = resolved_root;
    let key_file_override = args.key_file.as_deref().is_some_and(|s| !s.trim().is_empty());
    if let Some(kf) = args.key_file.filter(|s| !s.trim().is_empty()) {
        target_sync.key_file = ConfigPath::from(kf);
    }
    let fp = require_sync_encryption_key(
        target_sync,
        &locked_paths.memory_dir,
        key_file_override && target_sync.key_file != *guard.orig_key_file,
    )?;
    if fp != guard.preview_fp {
        anyhow::bail!(
            "sync encryption key changed concurrently during sync init (verified '{}', locked '{}'); retry sync init",
            guard.preview_fp,
            fp
        );
    }
    let saved_sync = target_sync.clone();
    let eff = cfg.effective_for_space(space);
    let resolved_mount = eff.sync.opendal.resolve_with_mounts(&eff.mounts)?;
    resolved_mount.validate_control_plane()?;
    let expected_target = expected_space_sync_target(
        home,
        space,
        locked_paths.credentials_file.as_deref(),
        &eff,
    );
    Ok(LockedSyncInit {
        paths: locked_paths,
        prior_sync,
        prior_target,
        saved_sync,
        summary_cfg: eff,
        expected_target,
        fp,
    })
}

fn print_opendal_init_summary(
    locked_ns: &ResolvedSpace,
    summary_cfg: &Config,
    fp: &str,
    report: Option<serde_json::Value>,
    incomplete_reason: Option<&str>,
) -> Result<()> {
    let (remote_url, branch) = summary_cfg.sync_display_target();
    let summary_sync = &summary_cfg.sync;
    print_pretty_json(&json!({
        "ok": incomplete_reason.is_none(),
        "partial_success": incomplete_reason.is_some(),
        "space": locked_ns.space,
        "enabled": summary_sync.enabled,
        "backend": summary_sync.backend,
        "remote_url": remote_url,
        "branch": branch,
        "interval_secs": summary_sync.interval_secs,
        "encryption": summary_sync.encryption.as_str(),
        "key_file": summary_sync.key_file,
        "key_fingerprint": fp,
        "sync": report,
    }))
}

async fn run_sync_init_opendal(
    ctx: &CliCtx,
    resolved_ns: &ResolvedSpace,
    args: SyncInitOpendalArgs,
) -> Result<()> {
    let preview_full = Config::load_strict(&ctx.home)?;
    let preview_paths = resolve_space_paths(&ctx.home, &preview_full, &resolved_ns.space)
        .map_err(anyhow::Error::msg)?;
    let mut preview_sync = preview_full.effective_for_space(&resolved_ns.space).sync;
    let orig_key_file = preview_sync.key_file.clone();
    if let Some(kf) = args.key_file.as_ref().filter(|s| !s.trim().is_empty()) {
        preview_sync.key_file = ConfigPath::from(kf.as_str());
    }
    let key_file_changed = preview_sync.key_file != orig_key_file;
    let preview_fp =
        require_sync_encryption_key(&mut preview_sync, &preview_paths.memory_dir, key_file_changed)?;
    let daemon_running = verify_running_daemon_sync_key_matches(
        ctx,
        &resolved_ns.space,
        &preview_paths.memory_dir,
        &preview_sync,
        &preview_fp,
        !key_file_changed,
    )
    .await?;

    let no_initial_sync = args.no_initial_sync;
    let stage_disabled = key_file_changed && daemon_running;
    let guard = OpendalSyncUpdateGuard {
        expected_memory_dir: &preview_paths.memory_dir,
        orig_key_file: &orig_key_file,
        preview_fp: &preview_fp,
        stage_disabled,
    };
    let mut init = Config::update_locked(&ctx.home, |cfg| {
        apply_opendal_sync_update(cfg, &ctx.home, &resolved_ns.space, args, &guard)
    })?;

    let locked_ns = build_locked_resolved_space(resolved_ns, init.paths.clone());
    if stage_disabled {
        (init.saved_sync, init.summary_cfg) =
            verify_and_activate_staged_sync(ctx, &locked_ns, &init).await?;
    }
    let report = run_initial_sync_or_rollback(ctx, &locked_ns, &init, no_initial_sync).await?;
    let incomplete_reason = report
        .as_ref()
        .and_then(|v| sync_outcome_incomplete_reason(v, "initial sync"));
    print_opendal_init_summary(
        &locked_ns,
        &init.summary_cfg,
        &init.fp,
        report,
        incomplete_reason.as_deref(),
    )?;
    if let Some(reason) = incomplete_reason {
        anyhow::bail!(reason);
    }
    Ok(())
}

#[cfg(test)]
mod compact_cli_tests {
    use super::*;

    #[test]
    fn sync_outcome_incomplete_reason_detects_partial_and_error_states() {
        let err_null = ensure_sync_outcome_complete(&serde_json::Value::Null, "sync")
            .unwrap_err()
            .to_string();
        assert!(err_null.contains("unexpected empty or non-JSON-object daemon response"));
        let err_empty_obj = ensure_sync_outcome_complete(&json!({}), "sync")
            .unwrap_err()
            .to_string();
        assert!(err_empty_obj.contains("missing or non-boolean 'ok'"));
        let err_bad_ok = ensure_sync_outcome_complete(&json!({ "ok": "true" }), "sync")
            .unwrap_err()
            .to_string();
        assert!(err_bad_ok.contains("missing or non-boolean 'ok'"));
        assert!(ensure_sync_outcome_complete(&json!({ "ok": true }), "sync").is_ok());

        let err_str = ensure_sync_outcome_complete(
            &json!({
                "ok": false,
                "partial_success": true,
                "data_plane_error": "bucket 403"
            }),
            "sync",
        )
        .unwrap_err()
        .to_string();
        assert!(err_str.contains("Data Plane error: bucket 403"));

        let err_missing = ensure_sync_outcome_complete(
            &json!({
                "ok": false,
                "partial_success": true,
                "data_plane": { "incomplete": true, "skipped_missing_blobs": 2 },
                "data_plane_error": null
            }),
            "initial sync",
        )
        .unwrap_err()
        .to_string();
        assert!(err_missing.contains("initial sync incomplete"));
        assert!(err_missing.contains("skipped_missing_blobs=2"));

        let err_report_only = ensure_sync_outcome_complete(
            &json!({
                "report": { "incomplete": true, "skipped_missing_blobs": 1 }
            }),
            "sync",
        )
        .unwrap_err()
        .to_string();
        assert!(err_report_only.contains("skipped_missing_blobs=1"));

        let err_standalone_missing = ensure_sync_outcome_complete(
            &json!({
                "ok": true,
                "data_plane": { "skipped_missing_blobs": 2 }
            }),
            "sync",
        )
        .unwrap_err()
        .to_string();
        assert!(err_standalone_missing.contains("skipped_missing_blobs=2"));

        let err_standalone_dp_err = ensure_sync_outcome_complete(
            &json!({
                "ok": true,
                "data_plane_error": "timeout"
            }),
            "sync",
        )
        .unwrap_err()
        .to_string();
        assert!(err_standalone_dp_err.contains("Data Plane error: timeout"));
    }

    #[test]
    fn rollback_refuses_to_reenable_when_referenced_mount_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.mounts.insert(
            "shared".into(),
            kernel_core::config::MountConfig {
                backend: "fs".into(),
                root: tmp.path().join("mount-a").to_string_lossy().to_string().into(),
                ..Default::default()
            },
        );
        cfg.sync.enabled = true;
        cfg.sync.backend = "opendal".into();
        cfg.sync.opendal.mount_name = "shared".into();
        let prior_sync = cfg.sync.clone();
        let prior_target = expected_space_sync_target(tmp.path(), DEFAULT_SPACE_ID, None, &cfg);

        let prior_paths = resolve_space_paths(tmp.path(), &cfg, DEFAULT_SPACE_ID).unwrap();

        // 1) Disabled staged candidate + mutated mount -> skip rollback, remain disabled.
        cfg.sync.enabled = false;
        let staged_sync = cfg.sync.clone();
        cfg.mounts.get_mut("shared").unwrap().root =
            tmp.path().join("mount-b").to_string_lossy().to_string().into();
        cfg.save(tmp.path()).unwrap();

        let staged_outcome = rollback_sync_config_if_unchanged(
            tmp.path(),
            DEFAULT_SPACE_ID,
            &staged_sync,
            &prior_paths,
            &prior_sync,
            Some(&prior_target),
        )
        .unwrap();
        assert_eq!(staged_outcome, RollbackOutcome::SkippedConcurrent);
        assert!(!Config::load_strict(tmp.path()).unwrap().sync.enabled);

        // 2) Enabled replacement (e.g., failed Git initial sync) + mutated prior mount ->
        //    disable failed replacement under the same lock instead of leaving it enabled.
        let mut enabled_git = SyncConfig::default();
        enabled_git.enabled = true;
        enabled_git.backend = "git".into();
        enabled_git.git.url = "https://example.com/team-alpha/sync.git".into();
        cfg.sync = enabled_git.clone();
        cfg.save(tmp.path()).unwrap();

        let git_outcome = rollback_sync_config_if_unchanged(
            tmp.path(),
            DEFAULT_SPACE_ID,
            &enabled_git,
            &prior_paths,
            &prior_sync,
            Some(&prior_target),
        )
        .unwrap();
        assert_eq!(git_outcome, RollbackOutcome::DisabledOnPriorConflict);
        let after = Config::load_strict(tmp.path()).unwrap();
        assert!(!after.sync.enabled);
        assert_eq!(after.sync.backend, "git");

        // 3) Named-space `memory_dir` / `credentials_file` changed concurrently -> do not re-enable.
        let mut sp_cfg = Config::default();
        sp_cfg.spaces.insert(
            "corp".into(),
            kernel_core::config::SpaceConfig {
                root_dir: tmp.path().join("vault-a").to_string_lossy().to_string().into(),
                sync: SyncConfig {
                    enabled: true,
                    backend: "git".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        let sp_paths = resolve_space_paths(tmp.path(), &sp_cfg, "corp").unwrap();
        let sp_prior = sp_cfg.spaces["corp"].sync.clone();
        let sp_prior_target = expected_space_sync_target(
            tmp.path(),
            "corp",
            sp_paths.credentials_file.as_deref(),
            &sp_cfg.effective_for_space("corp"),
        );
        sp_cfg.spaces.get_mut("corp").unwrap().root_dir =
            tmp.path().join("vault-b").to_string_lossy().to_string().into();
        sp_cfg.spaces.get_mut("corp").unwrap().sync.enabled = false;
        let sp_staged = sp_cfg.spaces["corp"].sync.clone();
        sp_cfg.save(tmp.path()).unwrap();

        let sp_outcome = rollback_sync_config_if_unchanged(
            tmp.path(),
            "corp",
            &sp_staged,
            &sp_paths,
            &sp_prior,
            Some(&sp_prior_target),
        )
        .unwrap();
        assert_eq!(sp_outcome, RollbackOutcome::SkippedConcurrent);
        assert!(!Config::load_strict(tmp.path()).unwrap().spaces["corp"].sync.enabled);
    }

    #[test]
    fn require_sync_encryption_key_distinguishes_custom_key_file_override() {
        let tmp = tempfile::tempdir().unwrap();
        let mut sync_cfg = SyncConfig::default();
        sync_cfg.key_file = ConfigPath::from("custom/backup.key");
        let default_err = require_sync_encryption_key_with_loader(
            &mut sync_cfg,
            tmp.path(),
            false,
            load_key_from_file,
        )
        .unwrap_err()
        .to_string();
        assert!(default_err.contains("chaosfold sync keygen"));
        assert!(!default_err.contains("not yet saved in config.toml"));

        let override_err = require_sync_encryption_key_with_loader(
            &mut sync_cfg,
            tmp.path(),
            true,
            load_key_from_file,
        )
        .unwrap_err()
        .to_string();
        assert!(override_err.contains("not yet saved in config.toml"));
        assert!(override_err.contains("custom/backup.key"));
    }
}
