use super::args::Commands;
use super::context::{print_pretty_json, CliCtx};
use crate::agent_cmds::{self, try_print_stdout_line};
use anyhow::Result;

pub(crate) async fn dispatch(ctx: &CliCtx, cmd: Commands) -> Result<i32> {
    let (home, ns, sid) = (&ctx.home, ctx.space_ref(), ctx.sid_ref());
    match cmd {
        Commands::Daily { action } => {
            let is_sync = matches!(&action, agent_cmds::DailyAction::SyncTranscripts { .. });
            let out = agent_cmds::run_daily_action(home, ns, sid, action).await?;
            print_pretty_json(&out)?;
            if is_sync && out.get("ok").and_then(|v| v.as_bool()) == Some(false) {
                return Ok(1);
            }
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
                try_print_stdout_line(&serde_json::to_string(&agent_cmds::compact_ws_status_value(
                    out,
                ))?)?;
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
