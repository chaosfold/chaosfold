use super::args::Commands;
use super::args_ops::{CacheAction, DataPlaneAction};
use super::context::{ensure_http_ok, print_pretty_json, CliCtx};
use crate::agent_cmds;
use anyhow::Result;
use http::Method;
use kernel_core::space::ResolvedSpace;
use kernel_uds::UdsClient;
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
    let online = client.healthz().await;
    let out = match action {
        CacheAction::Status => {
            if online {
                let (status, v) = client
                    .request(Method::GET, "/api/v1/cache/status", None, None, None)
                    .await?;
                ensure_http_ok(status, &v, "cache status failed")?;
                v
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
                let (status, v) = client
                    .request(
                        Method::POST,
                        "/api/v1/cache/prune",
                        Some(json!({ "force_unpinned": force_unpinned })),
                        None,
                        None,
                    )
                    .await?;
                ensure_http_ok(status, &v, "cache prune failed")?;
                v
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
        let (status, v) = client
            .request(
                Method::POST,
                "/api/v1/cache/pin",
                Some(json!({ "target": target, "pinned": pinned })),
                None,
                None,
            )
            .await?;
        ensure_http_ok(status, &v, "cache pin failed")?;
        Ok(v)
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
    let online = client.healthz().await;
    let out = match action {
        DataPlaneAction::Status => {
            if online {
                let (status, v) = client
                    .request(Method::GET, "/api/v1/data-plane/status", None, None, None)
                    .await?;
                ensure_http_ok(status, &v, "data-plane status failed")?;
                v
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
            let req = build_data_plane_sync_req(transcripts_only, tables_only, rekey);
            run_data_plane_sync(ctx, &client, online, &resolved_ns, req).await?
        }
    };
    print_pretty_json(&out)
}

fn build_data_plane_sync_req(
    transcripts_only: bool,
    tables_only: bool,
    rekey: bool,
) -> kernel_daemon::data_plane::DataPlaneSyncRequest {
    kernel_daemon::data_plane::DataPlaneSyncRequest {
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
    }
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
        let (status, v) = client
            .request(
                Method::POST,
                "/api/v1/data-plane/sync",
                Some(serde_json::to_value(&req)?),
                None,
                None,
            )
            .await?;
        ensure_http_ok(status, &v, "data-plane sync failed")?;
        v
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
