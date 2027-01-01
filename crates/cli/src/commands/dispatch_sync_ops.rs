use super::args_ops::ConfigAction;
use super::context::{print_pretty_json, CliCtx};
use crate::agent_cmds;
use anyhow::Result;
use http::Method;
use kernel_core::branding::DEFAULT_SPACE_ID;
use kernel_core::config::{lock_config_mutation, Config, CredentialsFile, SyncConfig};
use kernel_core::space::{resolve_space_paths, ResolvedSpace};
use kernel_core::upgrade::{
    find_upgrade_required_error, UpgradeRequiredError, UpgradeRequiredInfo,
    UPGRADE_REQUIRED_ERROR_CODE,
};
use kernel_sync::crypto::{
    generate_key_bytes, key_fingerprint, resolve_key_path, write_key_file,
};
use kernel_sync::{SyncEngine, SyncStatus};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

pub(super) fn extract_upgrade_required_from_err(err: &anyhow::Error) -> Option<UpgradeRequiredInfo> {
    kernel_uds::find_uds_upgrade_required(err)
        .or_else(|| find_upgrade_required_error(err.as_ref()).map(|u| u.info.clone()))
}

pub(super) fn format_cli_upgrade_required_json(info: &UpgradeRequiredInfo) -> serde_json::Value {
    json!({
        "ok": false,
        "code": UPGRADE_REQUIRED_ERROR_CODE,
        "error": info.human_message(),
        "upgrade_required": info,
    })
}

pub(super) fn surface_cli_upgrade_required(err: anyhow::Error) -> anyhow::Error {
    if let Some(info) = extract_upgrade_required_from_err(&err) {
        let _ = print_pretty_json(&format_cli_upgrade_required_json(&info));
        return anyhow::anyhow!("{}", info.human_message());
    }
    err
}

pub(super) fn target_sync_mut_existing<'a>(
    cfg: &'a mut Config,
    space: &str,
) -> Result<&'a mut SyncConfig> {
    if space == DEFAULT_SPACE_ID {
        Ok(&mut cfg.sync)
    } else {
        cfg.spaces
            .get_mut(space)
            .map(|ns| &mut ns.sync)
            .ok_or_else(|| anyhow::anyhow!("unknown space '{}'", space))
    }
}

pub(super) async fn run_sync_status(ctx: &CliCtx, resolved_ns: &ResolvedSpace) -> Result<()> {
    let client = ctx.uds_client(&resolved_ns.space);
    let out = if matches!(
        client.probe_daemon_for_dispatch().await?,
        kernel_uds::DaemonDispatchState::Compatible
    ) {
        client
            .request_ok(Method::GET, "/api/v1/sync/status", None, None, None)
            .await?
    } else {
        let eff = Config::load_or_default(&ctx.home).effective_for_space(&resolved_ns.space);
        let creds = CredentialsFile::load_for_space(
            &ctx.home,
            &resolved_ns.space,
            resolved_ns.credentials_file.as_deref(),
        );
        json!(SyncStatus::from_full_config_with_creds(
            &resolved_ns.memory_dir,
            &eff,
            &creds
        ))
    };
    print_pretty_json(&out)
}

pub(super) fn run_sync_keygen(
    ctx: &CliCtx,
    resolved_ns: &ResolvedSpace,
    force: bool,
) -> Result<()> {
    let key = generate_key_bytes();
    let key_path = {
        let _cfg_lock = lock_config_mutation(&ctx.home)?;
        let full_cfg = Config::load_strict(&ctx.home)?;
        let locked_paths = resolve_space_paths(&ctx.home, &full_cfg, &resolved_ns.space)
            .map_err(anyhow::Error::msg)?;
        let sync_cfg = full_cfg.effective_for_space(&resolved_ns.space).sync;
        let key_path = resolve_key_path(&locked_paths.memory_dir, &sync_cfg.key_file)?;
        write_key_file(&key_path, &key, force)?;
        key_path
    };
    let env_override_fp = kernel_sync::crypto::env_key_fingerprint_status();
    let new_fp = key_fingerprint(&key);
    let mut backup_warning = format!(
        "Back up {} to a password manager now (or export an Argon2id-encrypted bundle via `chaosfold config export --passphrase \"<strong-passphrase>\"`) — losing it prevents decrypting remote sync backups.",
        key_path.display()
    );
    if let Some(ref env_fp) = env_override_fp {
        if env_fp == "<invalid>" {
            backup_warning.push_str(&format!(
                " WARNING: CHAOSFOLD_SYNC_KEY is currently set in your environment to an invalid value and will cause sync commands to fail before reading {}; unset or fix CHAOSFOLD_SYNC_KEY.",
                key_path.display()
            ));
        } else if env_fp != &new_fp {
            backup_warning.push_str(&format!(
                " WARNING: CHAOSFOLD_SYNC_KEY is currently set in your environment (fingerprint {env_fp}) and overrides {} for active sync operations; `config export` packages key files on disk, not environment variables.",
                key_path.display()
            ));
        }
    }
    print_pretty_json(&json!({
        "ok": true,
        "space": resolved_ns.space,
        "key_file": key_path.to_string_lossy(),
        "fingerprint": new_fp,
        "env_override_active": env_override_fp.is_some(),
        "env_key_fingerprint": env_override_fp,
        "backup_warning": backup_warning,
    }))
}

pub(super) fn run_sync_disable(ctx: &CliCtx, resolved_ns: &ResolvedSpace) -> Result<()> {
    Config::update_locked(&ctx.home, |cfg| -> Result<()> {
        let target_sync = target_sync_mut_existing(cfg, &resolved_ns.space)?;
        target_sync.enabled = false;
        Ok(())
    })?;
    print_pretty_json(&json!({
        "ok": true,
        "space": resolved_ns.space,
        "enabled": false,
    }))
}

pub(super) async fn run_sync_now(
    home: &Path,
    resolved_ns: &ResolvedSpace,
    force: bool,
    expected_key_fingerprint: Option<&str>,
    expected_sync_target: Option<&str>,
) -> Result<serde_json::Value> {
    let client = agent_cmds::uds_client_for_space(home, &resolved_ns.space);
    if client.running_daemon_matches_cli().await? {
        let mut body = json!({ "force": force });
        if let Some(fp) = expected_key_fingerprint {
            body["expected_key_fingerprint"] = json!(fp);
        }
        if let Some(target) = expected_sync_target {
            body["expected_sync_target"] = json!(target);
        }
        client
            .request_ok(Method::POST, "/api/v1/sync/now", Some(body), None, None)
            .await
    } else {
        let _ = Config::load_strict(home)?;
        let store = Arc::new(agent_cmds::open_cli_store(home, resolved_ns)?);
        let report = SyncEngine::from_live_snapshot(store.clone())?
            .with_expected_key_fingerprint(expected_key_fingerprint.map(ToString::to_string))
            .with_expected_sync_target(expected_sync_target.map(ToString::to_string))
            .sync_once(force)?;
        let cfg = store.live_config();
        let dp_req =
            kernel_daemon::data_plane::explicit_sync_now_data_plane_request(&store, &cfg);
        let cp_enabled = kernel_daemon::data_plane::cp_sync_is_enabled(&cfg);
        let store_cp = store.clone();
        let exp_fp_owned = expected_key_fingerprint.map(ToString::to_string);
        let exp_target_owned = expected_sync_target.map(ToString::to_string);
        let dp_out = kernel_daemon::data_plane::orchestrate_post_cp_data_plane(
            store,
            None,
            dp_req,
            report.publication_receipt.as_ref(),
            exp_fp_owned.clone(),
            cp_enabled,
            move || async move {
                let post_rep = SyncEngine::from_live_snapshot(store_cp)?
                    .with_expected_key_fingerprint(exp_fp_owned)
                    .with_expected_sync_target(exp_target_owned)
                    .sync_once(false)?;
                Ok(post_rep.publication_receipt)
            },
        )
        .await;
        if let Some(info) = dp_out.upgrade_required {
            let detail = info.human_message();
            return Err(UpgradeRequiredError::new(info, detail).into());
        }
        let dp_incomplete = dp_out
            .data_plane_report
            .as_ref()
            .is_some_and(|r| r.incomplete);
        let combined_error = dp_out.combined_error();
        let partial = combined_error.is_some() || dp_incomplete;
        Ok(json!({
            "ok": !partial,
            "partial_success": partial,
            "report": report,
            "data_plane": dp_out.data_plane_report,
            "data_plane_error": combined_error,
        }))
    }
}

pub(super) async fn run_sync_compact(
    home: &Path,
    resolved_ns: &ResolvedSpace,
    local_only: bool,
    prune_now: bool,
    expected_key_fingerprint: Option<&str>,
) -> Result<serde_json::Value> {
    let client = agent_cmds::uds_client_for_space(home, &resolved_ns.space);
    if client.running_daemon_matches_cli().await? {
        let mut body = json!({
            "local_only": local_only,
            "prune_now": prune_now,
        });
        if let Some(fp) = expected_key_fingerprint {
            body["expected_key_fingerprint"] = json!(fp);
        }
        client
            .request_ok(
                Method::POST,
                "/api/v1/sync/compact",
                Some(body),
                None,
                None,
            )
            .await
    } else {
        let _ = Config::load_strict(home)?;
        let store = Arc::new(agent_cmds::open_cli_store(home, resolved_ns)?);
        let report = SyncEngine::from_live_snapshot(store)?
            .with_expected_key_fingerprint(expected_key_fingerprint.map(ToString::to_string))
            .compact_once(local_only, prune_now)?;
        Ok(json!({ "ok": true, "report": report }))
    }
}

pub(super) fn run_config(ctx: &CliCtx, action: ConfigAction) -> Result<()> {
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
            allow_external_paths,
        } => {
            let raw = agent_cmds::read_text_arg(bundle, file, &mut std::io::stdin().lock())?
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "missing config bundle string (pass `chaosfold config import <cfg1_...|cfge2_...>` or `--file -`)"
                    )
                })?;
            let summary = kernel_sync::bundle::import_config_bundle_with_options(
                &ctx.home,
                &raw,
                passphrase.as_deref(),
                force,
                device_label.as_deref(),
                allow_external_paths,
            )?;
            agent_cmds::try_print_stdout_line(&serde_json::to_string_pretty(&summary)?)?;
        }
    }
    Ok(())
}
