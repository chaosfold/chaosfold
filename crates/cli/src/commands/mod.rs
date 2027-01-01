mod args;
mod args_data;
mod args_ops;
mod dispatch_agent;
mod dispatch_assets;
mod dispatch_core;
mod dispatch_data;
mod dispatch_install;
mod dispatch_ops;
mod dispatch_retrieval;
mod dispatch_storage;
mod dispatch_sync;
mod dispatch_sync_ops;
mod dispatch_views;
mod context;

pub use args::{Cli, Commands};
pub use args_data::{AssetAction, DataAction, SkillAction, ViewAction};
pub use args_ops::{
    CacheAction, ConfigAction, DataPlaneAction, DreamAction, EvalAction, QueryAction, ScopeAction,
    SpaceAction, SyncAction,
};
pub(crate) use context::open_browser_url;
pub use context::{
    build_data_put_batch_items, build_view_classify_body, format_ui_pair_url, format_ui_url,
    read_data_put_input,
};

use anyhow::Result;
use context::CliCtx;

/// Execute a parsed CLI invocation and return the desired process exit code.
pub async fn run_cli(cli: Cli) -> Result<i32> {
    run_cli_inner(cli)
        .await
        .map_err(dispatch_sync_ops::surface_cli_upgrade_required)
}

async fn run_cli_inner(cli: Cli) -> Result<i32> {
    let ctx = CliCtx::new(cli.home.as_deref(), cli.space, cli.session_id);
    match cli.command {
        cmd @ (Commands::Serve { .. }
        | Commands::Demo { .. }
        | Commands::Ui { .. }
        | Commands::Remote { .. }
        | Commands::Status
        | Commands::Hook { .. }
        | Commands::Doctor
        | Commands::History { .. }
        | Commands::Export(_)
        | Commands::Import(_)) => dispatch_core::dispatch(&ctx, cmd).await,

        cmd @ (Commands::Daily { .. }
        | Commands::Session { .. }
        | Commands::Memory { .. }
        | Commands::Ws { .. }
        | Commands::Todo { .. }
        | Commands::Timeline { .. }
        | Commands::Learning { .. }
        | Commands::Reflect { .. }) => dispatch_agent::dispatch(&ctx, cmd).await,

        cmd @ (Commands::Navigate { .. }
        | Commands::Locate { .. }
        | Commands::IngestTranscript { .. }
        | Commands::PurgeTranscript { .. }
        | Commands::Dream { .. }) => dispatch_retrieval::dispatch(&ctx, cmd).await,

        cmd @ (Commands::Data { .. } | Commands::Query { .. }) => {
            dispatch_data::dispatch(&ctx, cmd).await
        }

        cmd @ (Commands::View { .. } | Commands::Skill { .. }) => {
            dispatch_views::dispatch(&ctx, cmd).await
        }

        cmd @ (Commands::AssetRegister { .. } | Commands::Asset { .. }) => {
            dispatch_assets::dispatch(&ctx, cmd).await
        }

        cmd @ (Commands::Sync { .. } | Commands::Config { .. }) => {
            dispatch_sync::dispatch(&ctx, cmd).await
        }

        cmd @ (Commands::Cache { .. } | Commands::DataPlane { .. }) => {
            dispatch_storage::dispatch(&ctx, cmd).await
        }

        cmd @ (Commands::Space { .. }
        | Commands::Scope { .. }
        | Commands::Eval { .. }) => dispatch_ops::dispatch(&ctx, cmd).await,

        cmd @ (Commands::Install { .. }
        | Commands::Uninstall { .. }
        | Commands::Update { .. }) => dispatch_install::dispatch(&ctx, cmd).await,
    }
}
