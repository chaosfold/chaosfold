use super::args::Commands;
use super::args_data::{SkillAction, ViewAction};
use super::context::{
    build_view_classify_body, print_pretty_json, read_data_put_input, resolve_cli_fs_path, CliCtx,
};
use crate::agent_cmds;
use anyhow::Result;
use http::Method;
use serde_json::json;
use std::io::Read;
use std::path::PathBuf;

struct ViewPutFields {
    target: String,
    file: Option<PathBuf>,
    title: Option<String>,
    description: Option<String>,
    category: Option<String>,
    mount: Option<String>,
    workstream: Option<String>,
    scope: Option<String>,
}

struct SkillSaveFields {
    path: PathBuf,
    slug: Option<String>,
    uri: Option<String>,
    title: Option<String>,
    description: Option<String>,
    when_to_use: Option<String>,
    link_memories: Vec<String>,
    detach_host: bool,
    scope: Option<String>,
}

pub(crate) async fn dispatch(ctx: &CliCtx, cmd: Commands) -> Result<i32> {
    match cmd {
        Commands::View { action } => run_view(ctx, action).await,
        Commands::Skill { action } => {
            run_skill(ctx, action).await?;
            Ok(0)
        }
        _ => unreachable!("non-view/skill command routed to dispatch_views"),
    }
}

async fn run_view(ctx: &CliCtx, action: ViewAction) -> Result<i32> {
    let is_check = matches!(action, ViewAction::Check { .. });
    let mut stdin = std::io::stdin();
    let (body, scope_opt, raw_spec_only) = build_view_request(action, &mut stdin)?;
    let val = agent_cmds::call_daemon_json(
        &ctx.home,
        agent_cmds::DaemonCallHeaders {
            space: ctx.space_ref(),
            scope: scope_opt.as_deref(),
            cwd: None,
            session_id: ctx.sid_ref(),
        },
        Method::POST,
        "/api/v1/views/manage",
        Some(body),
    )
    .await?;
    if raw_spec_only {
        let spec_val = val.get("spec").unwrap_or(&val);
        print_pretty_json(spec_val)?;
    } else {
        print_pretty_json(&val)?;
    }
    if is_check {
        return match val.get("ok").and_then(serde_json::Value::as_bool) {
            Some(true) => Ok(0),
            Some(false) => Ok(1),
            None => anyhow::bail!("unexpected view check response: missing boolean `ok` field"),
        };
    }
    Ok(0)
}

fn build_view_put_request(
    fields: ViewPutFields,
    stdin: &mut dyn Read,
) -> Result<(serde_json::Value, Option<String>, bool)> {
    let (path_str, content_str, _) = read_data_put_input(false, fields.file, stdin)?;
    Ok((
        json!({
            "action": "put",
            "target": fields.target,
            "path": path_str,
            "content": content_str,
            "title": fields.title,
            "description": fields.description,
            "category": fields.category,
            "mount": fields.mount,
            "workstream": fields.workstream,
            "scope": fields.scope,
        }),
        fields.scope,
        false,
    ))
}

fn build_view_check_request(
    target: Option<String>,
    file: Option<PathBuf>,
    workstream: Option<String>,
    scope: Option<String>,
    stdin: &mut dyn Read,
) -> Result<(serde_json::Value, Option<String>, bool)> {
    let (path_str, content_str) = match file {
        Some(f) => {
            let (p, c, _) = read_data_put_input(false, Some(f), stdin)?;
            (p, c)
        }
        None => (None, None),
    };
    Ok((
        json!({
            "action": "check",
            "target": target,
            "path": path_str,
            "content": content_str,
            "workstream": workstream,
            "scope": scope,
        }),
        scope,
        false,
    ))
}

fn build_view_request(
    action: ViewAction,
    stdin: &mut dyn Read,
) -> Result<(serde_json::Value, Option<String>, bool)> {
    match action {
        ViewAction::Get { .. }
        | ViewAction::Disable { .. }
        | ViewAction::Enable { .. }
        | ViewAction::Deprecate { .. } => Ok(build_view_lifecycle_request(action)),
        ViewAction::Schema { example } => {
            Ok((json!({ "action": "schema", "example": example }), None, false))
        }
        ViewAction::Scaffold { targets, mount, category, title, description, workstream, scope } => Ok((
            json!({
                "action": "scaffold",
                "targets": targets,
                "mount": mount,
                "category": category,
                "title": title,
                "description": description,
                "workstream": workstream,
                "scope": scope,
            }),
            scope,
            true,
        )),
        ViewAction::Ls { target, mount, workstream, scope, include_inactive } => Ok((
            json!({
                "action": "ls",
                "target": target,
                "mount": mount,
                "workstream": workstream,
                "scope": scope,
                "include_inactive": include_inactive,
            }),
            scope,
            false,
        )),
        ViewAction::Put { target, file, title, description, category, mount, workstream, scope } => {
            build_view_put_request(
                ViewPutFields { target, file, title, description, category, mount, workstream, scope },
                stdin,
            )
        }
        ViewAction::Classify { target, category, plan_stdin, rename_from, rename_to, workstream } => {
            let body = build_view_classify_body(target, category, plan_stdin, rename_from, rename_to, workstream, stdin)?;
            Ok((body, None, false))
        }
        ViewAction::Check { target, file, workstream, scope } => {
            build_view_check_request(target, file, workstream, scope, stdin)
        }
    }
}

fn build_view_lifecycle_request(action: ViewAction) -> (serde_json::Value, Option<String>, bool) {
    match action {
        ViewAction::Get { target, workstream } => {
            (json!({ "action": "get", "target": target, "workstream": workstream }), None, false)
        }
        ViewAction::Disable { target, reason, workstream } => (
            json!({ "action": "disable", "target": target, "reason": reason, "workstream": workstream }),
            None,
            false,
        ),
        ViewAction::Enable { target, reason, workstream } => (
            json!({ "action": "enable", "target": target, "reason": reason, "workstream": workstream }),
            None,
            false,
        ),
        ViewAction::Deprecate { target, reason, replaced_by, workstream } => (
            json!({
                "action": "deprecate",
                "target": target,
                "reason": reason,
                "replaced_by": replaced_by,
                "workstream": workstream,
            }),
            None,
            false,
        ),
        _ => unreachable!("non-lifecycle view action routed to build_view_lifecycle_request"),
    }
}

async fn run_skill(ctx: &CliCtx, action: SkillAction) -> Result<()> {
    let (body, scope_opt, path_only, has_subpath) = build_skill_request(action)?;
    let val = agent_cmds::call_daemon_json(
        &ctx.home,
        agent_cmds::DaemonCallHeaders {
            space: ctx.space_ref(),
            scope: scope_opt.as_deref(),
            cwd: None,
            session_id: ctx.sid_ref(),
        },
        Method::POST,
        "/api/v1/skills/manage",
        Some(body),
    )
    .await?;
    if path_only {
        let key = if has_subpath { "local_path" } else { "local_dir" };
        let out_path = val.get(key).and_then(|v| v.as_str()).unwrap_or_default();
        agent_cmds::try_print_stdout_line(out_path)?;
    } else {
        print_pretty_json(&val)?;
    }
    Ok(())
}

fn build_skill_save_request(
    fields: SkillSaveFields,
) -> Result<(serde_json::Value, Option<String>, bool, bool)> {
    let abs_path = resolve_cli_fs_path(fields.path)?;
    Ok((
        json!({
            "action": "save",
            "path": abs_path.to_string_lossy(),
            "slug": fields.slug,
            "uri": fields.uri,
            "title": fields.title,
            "description": fields.description,
            "when_to_use": fields.when_to_use,
            "link_memory_ids": fields.link_memories,
            "detach_host": fields.detach_host,
            "scope": fields.scope,
        }),
        fields.scope,
        false,
        false,
    ))
}

fn build_skill_lifecycle_request(
    action: SkillAction,
) -> (serde_json::Value, Option<String>, bool, bool) {
    match action {
        SkillAction::Inspect { target, file, scope } => (
            json!({ "action": "inspect", "target": target, "file": file, "scope": scope }),
            scope,
            false,
            false,
        ),
        SkillAction::Disable { target, reason, scope } => (
            json!({ "action": "disable", "target": target, "reason": reason, "scope": scope }),
            scope,
            false,
            false,
        ),
        SkillAction::Enable { target, scope } => (
            json!({ "action": "enable", "target": target, "scope": scope }),
            scope,
            false,
            false,
        ),
        SkillAction::Deprecate { target, reason, replaced_by, scope } => (
            json!({
                "action": "deprecate",
                "target": target,
                "reason": reason,
                "replaced_by": replaced_by,
                "scope": scope,
            }),
            scope,
            false,
            false,
        ),
        _ => unreachable!("non-lifecycle skill action routed to build_skill_lifecycle_request"),
    }
}

fn build_skill_request(
    action: SkillAction,
) -> Result<(serde_json::Value, Option<String>, bool, bool)> {
    match action {
        SkillAction::Ls { query, scope, limit, include_inactive } => Ok((
            json!({
                "action": "list",
                "query": query,
                "scope": scope,
                "limit": limit,
                "include_inactive": include_inactive,
            }),
            scope,
            false,
            false,
        )),
        SkillAction::Save {
            path, slug, uri, title, description, when_to_use, link_memories, detach_host, scope,
        } => build_skill_save_request(SkillSaveFields {
            path, slug, uri, title, description, when_to_use, link_memories, detach_host, scope,
        }),
        SkillAction::Use { target, subpath, path_only, scope } => {
            let has_sub = subpath.as_deref().is_some_and(|s| !s.trim().is_empty());
            Ok((
                json!({ "action": "use", "target": target, "subpath": subpath, "scope": scope }),
                scope,
                path_only,
                has_sub,
            ))
        }
        SkillAction::Push { target, path, scope } => {
            let resolved_path = path
                .map(resolve_cli_fs_path)
                .transpose()?
                .map(|p| p.to_string_lossy().to_string());
            Ok((
                json!({
                    "action": "push",
                    "target": target,
                    "path": resolved_path,
                    "scope": scope,
                }),
                scope,
                false,
                false,
            ))
        }
        other => Ok(build_skill_lifecycle_request(other)),
    }
}
