use super::args::Commands;
use super::args_data::AssetAction;
use super::context::{current_cwd_string, print_pretty_json, CliCtx};
use crate::agent_cmds;
use anyhow::Result;
use http::Method;
use kernel_core::scope::ScopeFilter;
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

async fn run_asset_register(ctx: &CliCtx, args: AssetRegisterArgs) -> Result<()> {
    let resolved_ns = ctx.resolve_space()?;
    let client = ctx.uds_client(&resolved_ns.space);
    client.ensure_daemon_running().await?;
    let (_, val) = client
        .request(
            Method::POST,
            "/api/v1/assets/register",
            Some(json!({
                "source_url": args.source_url,
                "uri": args.uri,
                "title": args.title,
                "description": args.description,
                "virtual_path": args.virtual_path,
                "link_memory_ids": args.link_memories,
            })),
            None,
            None,
        )
        .await?;
    print_pretty_json(&val)
}

async fn run_asset(ctx: &CliCtx, action: AssetAction) -> Result<()> {
    let resolved_ns = ctx.resolve_space()?;
    let client = ctx.uds_client(&resolved_ns.space);
    let out = if client.healthz().await {
        let body = build_asset_daemon_body(action)?;
        let cwd = current_cwd_string();
        let (status, val) = client
            .with_cwd(&cwd)
            .request(Method::POST, "/api/v1/assets/manage", Some(body), None, None)
            .await?;
        if !status.is_success() {
            let msg = val
                .get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("asset operation failed");
            anyhow::bail!("{}", msg);
        }
        val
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
            agent_cmds::merge_json_reader(base, json_stdin, &mut stdin)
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
            let mut assets = store.list_assets_filtered(
                query.as_deref(),
                kind.as_deref(),
                500,
                &ScopeFilter::All,
                include_inactive,
            )?;
            assets.retain(|a| include_skills || kind.is_some() || a.kind != "skill");
            let (root, folders, unclassified) = kernel_core::models::build_virtual_tree(&assets);
            Ok(json!({
                "root": root,
                "folders": folders,
                "total_assets": assets.len(),
                "unclassified_count": unclassified,
            }))
        }
        AssetAction::Candidates { status, limit } => {
            let cands = store.list_asset_candidates(Some(&status), limit)?;
            Ok(json!({ "candidates": cands, "total": cands.len() }))
        }
        AssetAction::DismissCandidate { path } => {
            let dismissed = store.set_asset_candidate_status(&path, "dismissed")?;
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
