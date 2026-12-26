use super::args::Commands;
use super::context::{print_pretty_json, CliCtx};
use crate::agent_cmds::{self, print_stdout_line};
use anyhow::Result;

pub(crate) async fn dispatch(ctx: &CliCtx, cmd: Commands) -> Result<i32> {
    let (home, ns, sid) = (&ctx.home, ctx.space_ref(), ctx.sid_ref());
    match cmd {
        Commands::Daily { action } => {
            let out = agent_cmds::run_daily_action(home, ns, sid, action).await?;
            print_pretty_json(&out)?;
        }
        Commands::Session { action } => {
            let out = agent_cmds::run_session_action(home, ns, sid, action).await?;
            print_pretty_json(&out)?;
        }
        Commands::Memory { action } => {
            let out = agent_cmds::run_memory_action(home, ns, sid, action).await?;
            print_pretty_json(&out)?;
        }
        Commands::Ws { action } => {
            let compact = matches!(&action, agent_cmds::WsAction::Status { full: false, .. });
            let out = agent_cmds::run_ws_action(home, ns, sid, action).await?;
            if compact {
                print_stdout_line(&serde_json::to_string(&agent_cmds::compact_ws_status_value(
                    out,
                ))?);
            } else {
                print_pretty_json(&out)?;
            }
        }
        Commands::Todo { action } => {
            let out = agent_cmds::run_todo_action(home, ns, sid, action).await?;
            print_pretty_json(&out)?;
        }
        Commands::Timeline { action } => {
            let out = agent_cmds::run_timeline_action(home, ns, sid, action).await?;
            print_pretty_json(&out)?;
        }
        Commands::Learning { action } => {
            let out = agent_cmds::run_learning_action(home, ns, sid, action).await?;
            print_pretty_json(&out)?;
        }
        Commands::Reflect { action } => {
            let out = agent_cmds::run_reflect_action(home, ns, sid, action).await?;
            print_pretty_json(&out)?;
        }
        _ => unreachable!("non-agent command routed to dispatch_agent"),
    }
    Ok(0)
}
