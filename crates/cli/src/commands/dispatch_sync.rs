use super::args::Commands;
use super::args_ops::{ConfigAction, SyncAction};
use super::context::{ensure_http_ok, print_pretty_json, CliCtx};
use crate::agent_cmds;
use anyhow::Result;
use http::Method;
use kernel_core::branding::DEFAULT_SPACE_ID;
use kernel_core::config::{Config, SyncConfig, SyncEncryptionMode};
use kernel_core::space::ResolvedSpace;
use kernel_sync::crypto::{
    derive_key_from_passphrase, generate_key_bytes, key_fingerprint, load_key, resolve_key_path,
    write_key_file, SYNC_KEY_ENV,
};
use kernel_sync::{SyncEngine, SyncStatus};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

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
            let report = run_sync_now(&ctx.home, &resolved_ns, force).await?;
            print_pretty_json(&report)?;
            ensure_sync_outcome_complete(&report, "sync")
        }
        SyncAction::Compact { local_only, prune_now } => {
            print_pretty_json(&run_sync_compact(&ctx.home, &resolved_ns, local_only, prune_now).await?)
        }
        SyncAction::Keygen { force, passphrase } => {
            run_sync_keygen(ctx, &resolved_ns, force, passphrase)
        }
        SyncAction::Disable => run_sync_disable(ctx, &resolved_ns),
    }
}

fn target_sync_mut<'a>(cfg: &'a mut Config, space: &str) -> &'a mut SyncConfig {
    if space == DEFAULT_SPACE_ID {
        &mut cfg.sync
    } else {
        &mut cfg.spaces.entry(space.to_string()).or_default().sync
    }
}

fn require_sync_encryption_key(target_sync: &mut SyncConfig, memory_dir: &Path) -> Result<String> {
    target_sync.encryption = SyncEncryptionMode::XChaCha20Poly1305;
    let key = load_key(memory_dir, target_sync).map_err(|err| {
        let key_path = resolve_key_path(memory_dir, &target_sync.key_file);
        anyhow::anyhow!(
            "Control Plane remote sync requires a valid XChaCha20-Poly1305 encryption key at {} (or in {}).\n\
             Cause: {err:#}\n\
             If {env} is set, verify it contains a Base64-encoded 32-byte key (or unset it to use the key file).\n\
             Otherwise, ask the user to create and back up a sync key first:\n  \
             1) Passphrase-derived key (recommended for multi-device recovery):\n     \
                chaosfold sync keygen --passphrase \"<strong-passphrase>\"\n  \
             2) Random 32-byte key file (must back up sync.key to a password manager):\n     \
                chaosfold sync keygen\n\
             Then re-run `chaosfold sync init` / `chaosfold sync init-opendal`.",
            key_path.display(),
            SYNC_KEY_ENV,
            env = SYNC_KEY_ENV,
        )
    })?;
    Ok(key_fingerprint(&key))
}

fn sync_outcome_incomplete_reason(v: &serde_json::Value, label: &str) -> Option<String> {
    if v.is_null() {
        return None;
    }
    if let Some(dp_err) = v
        .get("data_plane_error")
        .and_then(|s| s.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        return Some(format!("{label} incomplete (Data Plane error: {dp_err})"));
    }
    let ok_false = v.get("ok").and_then(|b| b.as_bool()) == Some(false);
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
    if !(ok_false || partial || dp_incomplete || missing > 0) {
        return None;
    }
    Some(format!(
        "{label} incomplete (partial_success={partial}, skipped_missing_blobs={missing})"
    ))
}

fn ensure_sync_outcome_complete(v: &serde_json::Value, label: &str) -> Result<()> {
    if let Some(reason) = sync_outcome_incomplete_reason(v, label) {
        anyhow::bail!(reason);
    }
    Ok(())
}

async fn run_sync_init_git(
    ctx: &CliCtx,
    resolved_ns: &ResolvedSpace,
    args: SyncInitGitArgs,
) -> Result<()> {
    let mut cfg = Config::load_strict(&ctx.home)?;
    let target_sync = target_sync_mut(&mut cfg, &resolved_ns.space);
    target_sync.enabled = true;
    target_sync.backend = "git".into();
    target_sync.interval_secs = args.interval;
    target_sync.git.url = args.git;
    target_sync.git.branch = args.branch;
    let fp = require_sync_encryption_key(target_sync, &resolved_ns.memory_dir)?;
    let summary_sync = target_sync.clone();
    cfg.save(&ctx.home)?;

    let report = if args.no_initial_sync {
        serde_json::Value::Null
    } else {
        run_sync_now(&ctx.home, resolved_ns, true).await?
    };
    let incomplete_reason = sync_outcome_incomplete_reason(&report, "initial sync");
    print_pretty_json(&json!({
        "ok": incomplete_reason.is_none(),
        "partial_success": incomplete_reason.is_some(),
        "space": resolved_ns.space,
        "enabled": summary_sync.enabled,
        "backend": summary_sync.backend,
        "remote_url": summary_sync.git.url,
        "branch": summary_sync.git.branch,
        "interval_secs": summary_sync.interval_secs,
        "encryption": summary_sync.encryption.as_str(),
        "key_fingerprint": fp,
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
) -> Result<String> {
    if raw_root.trim().is_empty() {
        return Ok(raw_root);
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
    let mount_has_root = mount_cfg.is_some_and(|m| !m.root.trim().is_empty());
    if !effective_provider.eq_ignore_ascii_case("fs") || mount_has_root {
        return Ok(raw_root);
    }
    let is_tilde = raw_root == "~" || raw_root.starts_with("~/") || raw_root.starts_with("~\\");
    let expanded = kernel_core::space::expand_tilde(&raw_root);
    if is_tilde && !expanded.is_absolute() {
        anyhow::bail!(
            "cannot expand leading '~' in --root '{}' because HOME is not set",
            raw_root
        );
    }
    let abs = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir()?.join(expanded)
    };
    let utf8 = abs.to_str().ok_or_else(|| {
        anyhow::anyhow!("resolved filesystem --root path is not valid UTF-8: {}", abs.display())
    })?;
    Ok(utf8.to_string())
}

async fn run_sync_init_opendal(
    ctx: &CliCtx,
    resolved_ns: &ResolvedSpace,
    args: SyncInitOpendalArgs,
) -> Result<()> {
    let mut cfg = Config::load_strict(&ctx.home)?;
    let resolved_root = resolve_opendal_fs_root(
        &cfg,
        &resolved_ns.space,
        &args.mount,
        &args.provider,
        args.root,
    )?;
    let target_sync = target_sync_mut(&mut cfg, &resolved_ns.space);
    target_sync.enabled = true;
    target_sync.backend = "opendal".into();
    target_sync.interval_secs = args.interval;
    target_sync.opendal.mount_name = args.mount;
    target_sync.opendal.provider = args.provider;
    target_sync.opendal.bucket = args.bucket;
    target_sync.opendal.region = args.region;
    target_sync.opendal.endpoint = args.endpoint;
    target_sync.opendal.root = resolved_root;
    if let Some(kf) = args.key_file.filter(|s| !s.trim().is_empty()) {
        target_sync.key_file = kf;
    }
    let fp = require_sync_encryption_key(target_sync, &resolved_ns.memory_dir)?;
    let summary_sync = target_sync.clone();
    cfg.save(&ctx.home)?;

    let report = if args.no_initial_sync {
        serde_json::Value::Null
    } else {
        run_sync_now(&ctx.home, resolved_ns, true).await?
    };
    let incomplete_reason = sync_outcome_incomplete_reason(&report, "initial sync");
    let (remote_url, branch) = summary_sync.display_target();
    print_pretty_json(&json!({
        "ok": incomplete_reason.is_none(),
        "partial_success": incomplete_reason.is_some(),
        "space": resolved_ns.space,
        "enabled": summary_sync.enabled,
        "backend": summary_sync.backend,
        "remote_url": remote_url,
        "branch": branch,
        "interval_secs": summary_sync.interval_secs,
        "encryption": summary_sync.encryption.as_str(),
        "key_file": summary_sync.key_file,
        "key_fingerprint": fp,
        "sync": report,
    }))?;
    if let Some(reason) = incomplete_reason {
        anyhow::bail!(reason);
    }
    Ok(())
}

async fn run_sync_status(ctx: &CliCtx, resolved_ns: &ResolvedSpace) -> Result<()> {
    let client = ctx.uds_client(&resolved_ns.space);
    let out = if client.healthz().await {
        let (status, v) = client
            .request(Method::GET, "/api/v1/sync/status", None, None, None)
            .await?;
        ensure_http_ok(status, &v, "sync status failed")?;
        v
    } else {
        let cfg = Config::load_or_default(&ctx.home)
            .effective_for_space(&resolved_ns.space)
            .sync;
        json!(SyncStatus::from_config(&resolved_ns.memory_dir, &cfg))
    };
    print_pretty_json(&out)
}

fn run_sync_keygen(
    ctx: &CliCtx,
    resolved_ns: &ResolvedSpace,
    force: bool,
    passphrase: Option<String>,
) -> Result<()> {
    let cfg = Config::load_or_default(&ctx.home)
        .effective_for_space(&resolved_ns.space)
        .sync;
    let key_path = resolve_key_path(&resolved_ns.memory_dir, &cfg.key_file);
    let derived_from_passphrase = passphrase.is_some();
    let key = match passphrase {
        Some(p) => derive_key_from_passphrase(&p)?,
        None => generate_key_bytes(),
    };
    write_key_file(&key_path, &key, force)?;
    let backup_warning = if derived_from_passphrase {
        "Remember or store your passphrase safely — losing it prevents decrypting remote sync backups on a new machine."
    } else {
        "Back up sync.key to a password manager now (or use `chaosfold config export --passphrase \"<passphrase>\"`) — losing it prevents decrypting remote sync backups."
    };
    print_pretty_json(&json!({
        "ok": true,
        "space": resolved_ns.space,
        "key_file": key_path.to_string_lossy(),
        "fingerprint": key_fingerprint(&key),
        "derived_from_passphrase": derived_from_passphrase,
        "backup_warning": backup_warning,
    }))
}

fn run_sync_disable(ctx: &CliCtx, resolved_ns: &ResolvedSpace) -> Result<()> {
    let mut cfg = Config::load_strict(&ctx.home)?;
    match cfg.spaces.get_mut(&resolved_ns.space) {
        Some(ns_cfg) => ns_cfg.sync.enabled = false,
        None => cfg.sync.enabled = false,
    }
    cfg.save(&ctx.home)?;
    print_pretty_json(&json!({
        "ok": true,
        "space": resolved_ns.space,
        "enabled": false,
    }))
}

async fn run_sync_now(
    home: &Path,
    resolved_ns: &ResolvedSpace,
    force: bool,
) -> Result<serde_json::Value> {
    let client = agent_cmds::uds_client_for_space(home, &resolved_ns.space);
    if client.healthz().await {
        let (status, v) = client
            .request(
                Method::POST,
                "/api/v1/sync/now",
                Some(json!({ "force": force })),
                None,
                None,
            )
            .await?;
        ensure_http_ok(status, &v, "sync failed")?;
        Ok(v)
    } else {
        let cfg = Config::load_or_default(home)
            .effective_for_space(&resolved_ns.space)
            .sync;
        let store = Arc::new(agent_cmds::open_cli_store(home, resolved_ns)?);
        let report = SyncEngine::new(store, cfg).sync_once(force)?;
        Ok(json!({ "ok": true, "report": report }))
    }
}

fn format_sync_compact_http_error(status: u16, body: &serde_json::Value) -> String {
    body.get("error")
        .and_then(|e| e.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("sync compact failed (HTTP {}): {}", status, body))
}

async fn run_sync_compact(
    home: &Path,
    resolved_ns: &ResolvedSpace,
    local_only: bool,
    prune_now: bool,
) -> Result<serde_json::Value> {
    let client = agent_cmds::uds_client_for_space(home, &resolved_ns.space);
    if client.healthz().await {
        let (status, v) = client
            .request(
                Method::POST,
                "/api/v1/sync/compact",
                Some(json!({
                    "local_only": local_only,
                    "prune_now": prune_now,
                })),
                None,
                None,
            )
            .await?;
        if status.as_u16() >= 400 {
            anyhow::bail!("{}", format_sync_compact_http_error(status.as_u16(), &v));
        }
        Ok(v)
    } else {
        let cfg = Config::load_or_default(home)
            .effective_for_space(&resolved_ns.space)
            .sync;
        let store = Arc::new(agent_cmds::open_cli_store(home, resolved_ns)?);
        let report = SyncEngine::new(store, cfg).compact_once(local_only, prune_now)?;
        Ok(json!({ "ok": true, "report": report }))
    }
}

fn run_config(ctx: &CliCtx, action: ConfigAction) -> Result<()> {
    match action {
        ConfigAction::Export { passphrase, json } => {
            let summary =
                kernel_sync::bundle::export_config_bundle(&ctx.home, passphrase.as_deref())?;
            if json {
                agent_cmds::try_print_stdout_line(&serde_json::to_string_pretty(&summary)?)?;
            } else {
                agent_cmds::try_print_stdout_line(&summary.bundle)?;
            }
        }
        ConfigAction::Import {
            bundle,
            file,
            passphrase,
            force,
            device_label,
        } => {
            let raw = agent_cmds::read_text_arg(bundle, file, &mut std::io::stdin().lock())?
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "missing config bundle string (pass `chaosfold config import <cfg1_...>` or `--file -`)"
                    )
                })?;
            let summary = kernel_sync::bundle::import_config_bundle(
                &ctx.home,
                &raw,
                passphrase.as_deref(),
                force,
                device_label.as_deref(),
            )?;
            agent_cmds::try_print_stdout_line(&serde_json::to_string_pretty(&summary)?)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod compact_cli_tests {
    use super::*;

    #[test]
    fn format_sync_compact_http_error_preserves_message_or_status() {
        assert_eq!(
            format_sync_compact_http_error(400, &json!({ "error": "invalid backend" })),
            "invalid backend"
        );
        assert_eq!(
            format_sync_compact_http_error(500, &json!({ "_raw": "disk full" })),
            r#"sync compact failed (HTTP 500): {"_raw":"disk full"}"#
        );
    }

    #[test]
    fn sync_outcome_incomplete_reason_detects_partial_and_error_states() {
        assert!(ensure_sync_outcome_complete(&serde_json::Value::Null, "sync").is_ok());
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
}
