use super::args::Commands;
use super::args_data::AssetAction;
use super::context::{
    print_pretty_json, resolve_cli_fs_path, resolve_offline_scope_filter, CliCtx,
};
use crate::agent_cmds;
use anyhow::Result;
use http::Method;
use kernel_core::space::ResolvedSpace;
use serde_json::json;

struct AssetRegisterArgs {
    source_url: String,
    uri: Option<String>,
    title: Option<String>,
    description: Option<String>,
    virtual_path: Option<String>,
    link_memories: Vec<String>,
}

pub(crate) async fn dispatch(ctx: &CliCtx, cmd: Commands) -> Result<i32> {
    match cmd {
        Commands::AssetRegister {
            source_url,
            uri,
            title,
            description,
            virtual_path,
            link_memories,
        } => {
            run_asset_register(
                ctx,
                AssetRegisterArgs {
                    source_url,
                    uri,
                    title,
                    description,
                    virtual_path,
                    link_memories,
                },
            )
            .await?;
        }
        Commands::Asset { action } => run_asset(ctx, action).await?,
        _ => unreachable!("non-asset command routed to dispatch_assets"),
    }
    Ok(0)
}

fn resolve_asset_source_url(raw: String) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains("://") || trimmed.starts_with('~') {
        return Ok(raw);
    }
    let resolved = resolve_cli_fs_path(std::path::PathBuf::from(trimmed))?;
    Ok(resolved.to_string_lossy().to_string())
}

async fn run_asset_register(ctx: &CliCtx, args: AssetRegisterArgs) -> Result<()> {
    let resolved_ns = ctx.resolve_space()?;
    let (client, sid, _, _) = ctx.context_client(&resolved_ns.space, None);
    let source_url = resolve_asset_source_url(args.source_url)?;
    client.ensure_daemon_running().await?;
    let val = client
        .request_ok(
            Method::POST,
            "/api/v1/assets/register",
            Some(json!({
                "source_url": source_url,
                "uri": args.uri,
                "title": args.title,
                "description": args.description,
                "virtual_path": args.virtual_path,
                "link_memory_ids": args.link_memories,
            })),
            sid.as_deref(),
            None,
        )
        .await?;
    print_pretty_json(&val)
}

async fn run_asset(ctx: &CliCtx, action: AssetAction) -> Result<()> {
    let resolved_ns = ctx.resolve_space()?;
    let (client, sid, _, _) = ctx.context_client(&resolved_ns.space, None);
    let out = if matches!(
        client.probe_daemon_for_dispatch().await?,
        kernel_uds::DaemonDispatchState::Compatible
    ) {
        let body = build_asset_daemon_body(action)?;
        client
            .request_ok(
                Method::POST,
                "/api/v1/assets/manage",
                Some(body),
                sid.as_deref(),
                None,
            )
            .await?
    } else {
        run_asset_offline(ctx, &resolved_ns, action)?
    };
    print_pretty_json(&out)
}

fn build_asset_daemon_body(action: AssetAction) -> Result<serde_json::Value> {
    match action {
        AssetAction::Register { .. } | AssetAction::Describe { .. } => {
            build_asset_card_body(action)
        }
        AssetAction::Tree { .. }
        | AssetAction::Discover { .. }
        | AssetAction::Candidates { .. }
        | AssetAction::Objects { .. }
        | AssetAction::Access { .. } => Ok(build_asset_read_body(action)),
        AssetAction::Classify { .. }
        | AssetAction::RenameFolder { .. }
        | AssetAction::DismissCandidate { .. }
        | AssetAction::Refresh { .. }
        | AssetAction::Disable { .. }
        | AssetAction::Enable { .. }
        | AssetAction::Deprecate { .. } => Ok(build_asset_lifecycle_body(action)),
    }
}

fn build_asset_card_body(action: AssetAction) -> Result<serde_json::Value> {
    let mut stdin = std::io::stdin();
    match action {
        AssetAction::Register {
            source_url,
            uri,
            title,
            description,
            virtual_path,
            when_to_use,
            link_memories,
            inline_bundle,
            scope,
            json_stdin,
        } => {
            let base = json!({
                "action": "register",
                "source_url": source_url,
                "uri": uri,
                "title": title,
                "description": description,
                "virtual_path": virtual_path,
                "when_to_use": when_to_use,
                "link_memory_ids": link_memories,
                "inline_bundle": inline_bundle,
                "scope_id": scope,
            });
            let mut merged = agent_cmds::merge_json_reader(base, json_stdin, &mut stdin)?;
            if let Some(raw_src) = merged
                .get("source_url")
                .and_then(|v| v.as_str())
                .map(ToString::to_string)
            {
                let resolved_src = resolve_asset_source_url(raw_src)?;
                if let Some(obj) = merged.as_object_mut() {
                    obj.insert("source_url".into(), json!(resolved_src));
                }
            }
            Ok(merged)
        }
        AssetAction::Describe {
            asset_id,
            title,
            description,
            virtual_path,
            when_to_use,
            access_recipe,
            link_memories,
            json_stdin,
        } => {
            let base = json!({
                "action": "describe",
                "asset_id": asset_id,
                "title": title,
                "description": description,
                "virtual_path": virtual_path,
                "when_to_use": when_to_use,
                "access_recipe": access_recipe,
                "link_memory_ids": link_memories,
            });
            agent_cmds::merge_json_reader(base, json_stdin, &mut stdin)
        }
        _ => unreachable!("non-card asset action routed to build_asset_card_body"),
    }
}

fn build_asset_read_body(action: AssetAction) -> serde_json::Value {
    match action {
        AssetAction::Tree {
            query,
            kind,
            include_skills,
            include_inactive,
        } => json!({
            "action": "tree",
            "exclude_skills": !include_skills && kind.is_none(),
            "include_inactive": include_inactive,
            "query": query,
            "kind": kind,
        }),
        AssetAction::Discover {
            query,
            kind,
            include_skills,
            include_inactive,
        } => json!({
            "action": "discover",
            "exclude_skills": !include_skills && kind.is_none(),
            "include_inactive": include_inactive,
            "query": query,
            "kind": kind,
        }),
        AssetAction::Candidates { status, limit } => json!({
            "action": "candidates",
            "status": status,
            "limit": limit,
        }),
        AssetAction::Objects {
            asset_id,
            prefix,
            limit,
        } => json!({
            "action": "list_objects",
            "asset_id": asset_id,
            "prefix": prefix,
            "limit": limit,
        }),
        AssetAction::Access {
            asset_id,
            subpath,
            materialize,
        } => json!({
            "action": "access",
            "asset_id": asset_id,
            "subpath": subpath,
            "materialize": materialize,
        }),
        _ => unreachable!("non-read asset action routed to build_asset_read_body"),
    }
}

fn build_asset_lifecycle_body(action: AssetAction) -> serde_json::Value {
    match action {
        AssetAction::Classify {
            asset_id,
            virtual_path,
        } => json!({
            "action": "classify",
            "asset_id": asset_id,
            "virtual_path": virtual_path,
        }),
        AssetAction::RenameFolder { from, to } => json!({
            "action": "classify",
            "rename_folder": { "from": from, "to": to },
        }),
        AssetAction::DismissCandidate { path } => json!({
            "action": "dismiss_candidate",
            "path": path,
        }),
        AssetAction::Refresh { asset_id } => json!({
            "action": "refresh",
            "asset_id": asset_id,
        }),
        AssetAction::Disable { asset_id, reason } => json!({
            "action": "disable",
            "asset_id": asset_id,
            "reason": reason,
        }),
        AssetAction::Enable { asset_id } => json!({
            "action": "enable",
            "asset_id": asset_id,
        }),
        AssetAction::Deprecate {
            asset_id,
            reason,
            replaced_by,
        } => json!({
            "action": "deprecate",
            "asset_id": asset_id,
            "reason": reason,
            "replaced_by": replaced_by,
        }),
        _ => unreachable!("non-lifecycle asset action routed to build_asset_lifecycle_body"),
    }
}

fn run_asset_offline(
    ctx: &CliCtx,
    resolved_ns: &ResolvedSpace,
    action: AssetAction,
) -> Result<serde_json::Value> {
    let store = agent_cmds::open_cli_store(&ctx.home, resolved_ns)?;
    match action {
        AssetAction::Tree {
            query,
            kind,
            include_skills,
            include_inactive,
        } => {
            let scope_filter = resolve_offline_scope_filter(&store, None, false);
            let tree = kernel_daemon::asset_catalog_app::build_asset_tree_core(
                &store,
                query.as_deref(),
                kind.as_deref(),
                !include_skills && kind.is_none(),
                include_inactive,
                &scope_filter,
            )
            .map_err(|e| anyhow::anyhow!(e.to_string()))?;
            Ok(json!({
                "root": tree.root,
                "folders": tree.folders,
                "total_assets": tree.total_assets,
                "unclassified_count": tree.unclassified_count,
            }))
        }
        AssetAction::Candidates { status, limit } => {
            let scope_filter = resolve_offline_scope_filter(&store, None, false);
            let res = kernel_daemon::asset_catalog_app::list_asset_candidates_with_folders(
                &store,
                Some(&status),
                limit,
                &scope_filter,
            )
            .map_err(|e| anyhow::anyhow!(e.to_string()))?;
            Ok(json!({
                "candidates": res.candidates,
                "total": res.total,
                "existing_folders": res.existing_folders,
            }))
        }
        AssetAction::DismissCandidate { path } => {
            let dismissed =
                kernel_daemon::asset_catalog_app::dismiss_asset_candidate(&store, &path)
                    .map_err(|e| anyhow::anyhow!(e.to_string()))?;
            Ok(json!({ "status": "ok", "dismissed": dismissed }))
        }
        AssetAction::Classify { .. }
        | AssetAction::RenameFolder { .. }
        | AssetAction::Objects { .. }
        | AssetAction::Register { .. }
        | AssetAction::Describe { .. }
        | AssetAction::Discover { .. }
        | AssetAction::Access { .. }
        | AssetAction::Refresh { .. }
        | AssetAction::Disable { .. }
        | AssetAction::Enable { .. }
        | AssetAction::Deprecate { .. } => Err(anyhow::anyhow!(
            "daemon is not running; start `{} serve` to run this asset subcommand",
            kernel_core::branding::CLI_BIN
        )),
    }
}
