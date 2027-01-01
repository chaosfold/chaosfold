use super::args::Commands;
use super::args_ops::{CacheAction, DataPlaneAction};
use super::context::{print_pretty_json, CliCtx};
use crate::agent_cmds;
use anyhow::Result;
use http::Method;
use kernel_core::config::{Config, TranscriptEncryptionMode};
use kernel_core::space::ResolvedSpace;
use kernel_uds::{DaemonDispatchState, UdsClient};
use serde_json::json;
use std::path::Path;

pub(crate) async fn dispatch(ctx: &CliCtx, cmd: Commands) -> Result<i32> {
    match cmd {
        Commands::Cache { action } => run_cache(ctx, action).await?,
        Commands::DataPlane { action } => run_data_plane(ctx, action).await?,
        _ => unreachable!("non-storage command routed to dispatch_storage"),
    }
    Ok(0)
}

async fn run_cache(ctx: &CliCtx, action: CacheAction) -> Result<()> {
    let resolved_ns = ctx.resolve_space()?;
    let client = ctx.uds_client(&resolved_ns.space);
    let online = matches!(
        client.probe_daemon_for_dispatch().await?,
        DaemonDispatchState::Compatible
    );
    let out = match action {
        CacheAction::Status => {
            if online {
                client
                    .request_ok(Method::GET, "/api/v1/cache/status", None, None, None)
                    .await?
            } else {
                let store = agent_cmds::open_cli_store(&ctx.home, &resolved_ns)?;
                let max_bytes = store.live_config().effective_max_cache_bytes();
                let mgr = kernel_daemon::hydrated_cache::HydratedCacheManager::new();
                serde_json::to_value(mgr.status(&store, max_bytes)?)?
            }
        }
        CacheAction::Pin { target } => {
            run_cache_pin(&client, online, &ctx.home, &resolved_ns, &target, true).await?
        }
        CacheAction::Unpin { target } => {
            run_cache_pin(&client, online, &ctx.home, &resolved_ns, &target, false).await?
        }
        CacheAction::Prune { force_unpinned } => {
            if online {
                client
                    .request_ok(
                        Method::POST,
                        "/api/v1/cache/prune",
                        Some(json!({ "force_unpinned": force_unpinned })),
                        None,
                        None,
                    )
                    .await?
            } else {
                let store = agent_cmds::open_cli_store(&ctx.home, &resolved_ns)?;
                let max_bytes = store.live_config().effective_max_cache_bytes();
                let mgr = kernel_daemon::hydrated_cache::HydratedCacheManager::new();
                serde_json::to_value(mgr.prune(&store, max_bytes, force_unpinned)?)?
            }
        }
    };
    print_pretty_json(&out)
}

async fn run_cache_pin(
    client: &UdsClient,
    online: bool,
    home: &Path,
    resolved_ns: &ResolvedSpace,
    target: &str,
    pinned: bool,
) -> Result<serde_json::Value> {
    if online {
        client
            .request_ok(
                Method::POST,
                "/api/v1/cache/pin",
                Some(json!({ "target": target, "pinned": pinned })),
                None,
                None,
            )
            .await
    } else {
        let store = agent_cmds::open_cli_store(home, resolved_ns)?;
        let updated = kernel_daemon::hydrated_cache::HydratedCacheManager::new()
            .set_pin(&store, target, pinned)?;
        Ok(json!({
            "ok": true,
            "target": target,
            "pinned": pinned,
            "updated": updated,
        }))
    }
}

async fn run_data_plane(ctx: &CliCtx, action: DataPlaneAction) -> Result<()> {
    let resolved_ns = ctx.resolve_space()?;
    let client = ctx.uds_client(&resolved_ns.space);
    let out = match action {
        DataPlaneAction::Status => {
            if matches!(
                client.probe_daemon_for_dispatch().await?,
                DaemonDispatchState::Compatible
            ) {
                client
                    .request_ok(Method::GET, "/api/v1/data-plane/status", None, None, None)
                    .await?
            } else {
                let store = agent_cmds::open_cli_store(&ctx.home, &resolved_ns)?;
                serde_json::to_value(kernel_daemon::data_plane::data_plane_status(&store)?)?
            }
        }
        DataPlaneAction::Sync {
            transcripts_only,
            tables_only,
            rekey,
        } => {
            // Verify the running daemon matches this CLI build before sending
            // `expected_key_fingerprint` so an older daemon cannot silently ignore key pinning.
            let online = matches!(
                client.probe_daemon_for_dispatch().await?,
                DaemonDispatchState::Compatible
            );
            let req =
                build_data_plane_sync_req(ctx, &resolved_ns, transcripts_only, tables_only, rekey)?;
            run_data_plane_sync(ctx, &client, online, &resolved_ns, req).await?
        }
    };
    print_pretty_json(&out)
}

fn resolve_caller_dp_key_fingerprint(
    ctx: &CliCtx,
    resolved_ns: &ResolvedSpace,
    rekey: bool,
) -> Result<Option<String>> {
    let env_val = std::env::var(kernel_sync::crypto::SYNC_KEY_ENV).ok();
    resolve_caller_dp_key_fingerprint_with_env(ctx, resolved_ns, rekey, env_val.as_deref())
}

fn resolve_caller_dp_key_fingerprint_with_env(
    ctx: &CliCtx,
    resolved_ns: &ResolvedSpace,
    rekey: bool,
    env_val: Option<&str>,
) -> Result<Option<String>> {
    if let Some(raw_env) = env_val.map(str::trim).filter(|s| !s.is_empty()) {
        let key = kernel_sync::crypto::decode_key_base64(raw_env)?;
        return Ok(Some(kernel_sync::crypto::key_fingerprint(&key)));
    }
    let cfg = Config::load_strict(&ctx.home)?.effective_for_space(&resolved_ns.space);
    let encryption_active = cfg.data_plane.encrypt_tables
        || cfg.data_plane.transcript_encryption == TranscriptEncryptionMode::XChaCha20Poly1305
        || cfg.data_plane.todo_image_encryption == TranscriptEncryptionMode::XChaCha20Poly1305
        || kernel_daemon::data_plane::cp_sync_is_enabled(&cfg);
    if !encryption_active && !rekey {
        return Ok(None);
    }
    let key_path =
        kernel_sync::crypto::resolve_key_path(&resolved_ns.memory_dir, &cfg.sync.key_file)?;
    match std::fs::read_to_string(&key_path) {
        Ok(raw) => {
            let key = kernel_sync::crypto::decode_key_base64(&raw)?;
            Ok(Some(kernel_sync::crypto::key_fingerprint(&key)))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if rekey && encryption_active {
                Err(anyhow::anyhow!(
                    "read sync key file {} (run `chaosfold sync keygen` or set {}): {}",
                    key_path.display(),
                    kernel_sync::crypto::SYNC_KEY_ENV,
                    err
                ))
            } else {
                Ok(None)
            }
        }
        Err(err) => Err(anyhow::anyhow!(
            "read sync key file {}: {}",
            key_path.display(),
            err
        )),
    }
}

fn build_data_plane_sync_req(
    ctx: &CliCtx,
    resolved_ns: &ResolvedSpace,
    transcripts_only: bool,
    tables_only: bool,
    rekey: bool,
) -> Result<kernel_daemon::data_plane::DataPlaneSyncRequest> {
    let expected_key_fingerprint = resolve_caller_dp_key_fingerprint(ctx, resolved_ns, rekey)?;
    Ok(kernel_daemon::data_plane::DataPlaneSyncRequest {
        sync_transcripts: if tables_only {
            Some(false)
        } else if transcripts_only {
            Some(true)
        } else {
            None
        },
        sync_tables: if transcripts_only {
            Some(false)
        } else if tables_only {
            Some(true)
        } else {
            None
        },
        sync_todo_images: if transcripts_only || tables_only {
            Some(false)
        } else {
            None
        },
        rekey,
        verify_remote_budget: None,
        expected_key_fingerprint,
    })
}

async fn run_data_plane_sync(
    ctx: &CliCtx,
    client: &UdsClient,
    online: bool,
    resolved_ns: &ResolvedSpace,
    req: kernel_daemon::data_plane::DataPlaneSyncRequest,
) -> Result<serde_json::Value> {
    let rekey = req.rekey;
    let res = if online {
        client
            .request_ok(
                Method::POST,
                "/api/v1/data-plane/sync",
                Some(serde_json::to_value(&req)?),
                None,
                None,
            )
            .await?
    } else {
        let store = agent_cmds::open_cli_store(&ctx.home, resolved_ns)?;
        let report = kernel_daemon::data_plane::sync_data_plane(&store, req).await?;
        json!({
            "ok": !report.incomplete,
            "report": report,
            "status": kernel_daemon::data_plane::data_plane_status(&store)?,
        })
    };
    let skipped = res
        .pointer("/report/skipped_missing_blobs")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let incomplete = res
        .pointer("/report/incomplete")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || res.pointer("/ok").and_then(|v| v.as_bool()) == Some(false);
    if skipped > 0 || incomplete {
        print_pretty_json(&res)?;
        let action_label = if rekey { "rekey" } else { "sync" };
        anyhow::bail!(
            "data-plane {} incomplete (skipped_missing_blobs={}, incomplete={}); resolve conflicts or hydrate missing objects before relying on remote backup",
            action_label,
            skipped,
            incomplete
        );
    }
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kernel_core::space::resolve_space_paths;

    fn test_space_ctx(dir: &Path, config_toml: &str) -> (CliCtx, ResolvedSpace) {
        std::fs::write(dir.join("config.toml"), config_toml).unwrap();
        let cfg = Config::load_strict(dir).unwrap();
        let paths = resolve_space_paths(dir, &cfg, "default").unwrap();
        let resolved_ns = ResolvedSpace {
            space: "default".into(),
            label: paths.label,
            source: "default".into(),
            matched_rule: None,
            memory_dir: paths.memory_dir,
            data_dir: paths.data_dir,
            credentials_file: paths.credentials_file,
            git_remote: None,
            repo_root: None,
        };
        let ctx = CliCtx::new(Some(dir), Some("default".into()), None);
        (ctx, resolved_ns)
    }

    #[test]
    fn resolve_caller_dp_key_fingerprint_pins_file_backed_sync_key_for_rekey() {
        let dir = tempfile::tempdir().unwrap();
        let key = kernel_sync::crypto::generate_key_bytes();
        let expected_fp = kernel_sync::crypto::key_fingerprint(&key);
        kernel_sync::crypto::write_key_file(&dir.path().join("sync.key"), &key, true).unwrap();
        let (ctx, resolved_ns) = test_space_ctx(
            dir.path(),
            "[data_plane]\nmode = \"opendal\"\nencrypt_tables = true\n",
        );
        let fp = resolve_caller_dp_key_fingerprint_with_env(&ctx, &resolved_ns, true, None)
            .unwrap();
        assert_eq!(fp.as_deref(), Some(expected_fp.as_str()));

        // Rekey with encryption flags inactive MUST still pin an existing file-backed sync.key.
        let (ctx_plain, ns_plain) = test_space_ctx(
            dir.path(),
            "[data_plane]\nmode = \"opendal\"\nencrypt_tables = false\ntranscript_encryption = \"none\"\n",
        );
        let fp_rekey_plain =
            resolve_caller_dp_key_fingerprint_with_env(&ctx_plain, &ns_plain, true, None).unwrap();
        assert_eq!(fp_rekey_plain.as_deref(), Some(expected_fp.as_str()));

        // Malformed sync.key on disk MUST fail closed during ordinary encrypted sync.
        let (ctx_enc, ns_enc) = test_space_ctx(
            dir.path(),
            "[data_plane]\nmode = \"opendal\"\nencrypt_tables = true\n",
        );
        std::fs::write(dir.path().join("sync.key"), "not-valid-base64!!!\n").unwrap();
        let err = resolve_caller_dp_key_fingerprint_with_env(&ctx_enc, &ns_enc, false, None)
            .unwrap_err();
        assert!(
            err.to_string().contains("base64") || err.to_string().contains("sync key"),
            "unexpected malformed key error: {err}"
        );
    }
}
