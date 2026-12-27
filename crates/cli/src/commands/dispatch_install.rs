use super::args::Commands;
use super::context::CliCtx;
use crate::agent_cmds::{print_stderr_line, print_stdout_line};
use crate::{installer, updater};
use anyhow::Result;
use kernel_core::config::Config;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

struct InstallArgs {
    claude: bool,
    codex: bool,
    antigravity: bool,
    cursor: bool,
    cursor_ssh_probe: Option<bool>,
    project: Option<PathBuf>,
    scope: Option<String>,
    bin: Option<String>,
    write_agents_md: bool,
    out_dir: Option<PathBuf>,
    json: bool,
}

struct UninstallArgs {
    claude: bool,
    codex: bool,
    antigravity: bool,
    cursor: bool,
    project: Option<PathBuf>,
}

struct UpdateArgs {
    check: bool,
    tag: Option<String>,
    force: bool,
    install_dir: Option<PathBuf>,
    repo: Option<String>,
    token: Option<String>,
    json: bool,
}

pub(crate) async fn dispatch(ctx: &CliCtx, cmd: Commands) -> Result<i32> {
    match cmd {
        Commands::Install {
            claude, codex, antigravity, cursor, cursor_ssh_probe, project, scope, bin,
            write_agents_md, out_dir, json,
        } => {
            run_install(
                ctx,
                InstallArgs {
                    claude, codex, antigravity, cursor, cursor_ssh_probe, project, scope, bin,
                    write_agents_md, out_dir, json,
                },
            )?;
        }
        Commands::Uninstall {
            claude, codex, antigravity, cursor, project,
        } => {
            run_uninstall(
                ctx,
                UninstallArgs { claude, codex, antigravity, cursor, project },
            )?;
        }
        Commands::Update {
            check, tag, force, install_dir, repo, token, json,
        } => {
            run_update(
                ctx,
                UpdateArgs { check, tag, force, install_dir, repo, token, json },
            )?;
        }
        _ => unreachable!("non-install command routed to dispatch_install"),
    }
    Ok(0)
}

fn run_install(ctx: &CliCtx, args: InstallArgs) -> Result<()> {
    let mut results = Map::new();
    let mut summary_entries = Vec::new();
    let all = !args.claude && !args.codex && !args.antigravity && !args.cursor;
    if args.project.is_some() && args.cursor_ssh_probe.is_some() {
        anyhow::bail!(
            "--cursor-ssh-probe updates global Chaosfold config.toml (under {}) and cannot be combined with --project",
            ctx.home.display()
        );
    }
    if let Some(probe_enabled) = args.cursor_ssh_probe {
        let mut cfg = Config::load_strict(&ctx.home)?;
        cfg.transcripts.cursor_ssh_probe = probe_enabled;
        cfg.save(&ctx.home)?;
    }
    if let Some(project_dir) = args.project.as_deref() {
        install_project_hosts(project_dir, &args, all, &mut results, &mut summary_entries)?;
    } else {
        install_global_hosts(ctx, &args, all, &mut results, &mut summary_entries)?;
    }
    print_install_output(args.json, &results, &summary_entries)
}

fn install_project_hosts(
    project_dir: &Path,
    args: &InstallArgs,
    all: bool,
    results: &mut Map<String, Value>,
    summary: &mut Vec<installer::InstallSummaryEntry>,
) -> Result<()> {
    std::fs::create_dir_all(project_dir)?;
    let target_display = project_dir.display().to_string();
    let opts = installer::ProjectInstallOptions {
        scope_override: args.scope.clone(),
        bin_override: args.bin.clone(),
        write_agents_md: args.write_agents_md,
    };
    if args.claude || all {
        let res = installer::install_claude_project(project_dir, &opts)?;
        push_project_summary(summary, "Claude Code (project)", &target_display, &res);
        results.insert("claude_project".into(), json!(res));
    }
    if args.antigravity || all {
        let res = installer::install_antigravity_project(project_dir, &opts)?;
        push_project_summary(summary, "Antigravity (project)", &target_display, &res);
        results.insert("antigravity_project".into(), json!(res));
    }
    if args.codex || all {
        let res = installer::install_codex_project(project_dir, &opts)?;
        push_project_summary(summary, "Codex (project)", &target_display, &res);
        results.insert("codex_project".into(), json!(res));
    }
    if args.cursor || all {
        let res = installer::install_cursor_project(project_dir, &opts)?;
        push_project_summary(summary, "Cursor (project)", &target_display, &res);
        results.insert("cursor_project".into(), json!(res));
    }
    Ok(())
}

fn push_project_summary(
    summary: &mut Vec<installer::InstallSummaryEntry>,
    host: &'static str,
    target_display: &str,
    res: &installer::ProjectInstallOutcome,
) {
    summary.push(installer::InstallSummaryEntry {
        host,
        target: target_display.to_string(),
        file_count: Some(res.written.len()),
        bin: Some(res.bin.clone()),
        notices: res.notice.iter().cloned().collect(),
    });
}

fn install_global_hosts(
    ctx: &CliCtx,
    args: &InstallArgs,
    all: bool,
    results: &mut Map<String, Value>,
    summary: &mut Vec<installer::InstallSummaryEntry>,
) -> Result<()> {
    if args.claude || all {
        install_global_claude(args, results, summary)?;
    }
    if args.antigravity || all {
        install_global_antigravity(args, results, summary)?;
    }
    if args.codex || all {
        install_global_codex(args, results, summary)?;
    }
    if args.cursor || all {
        install_global_cursor(ctx, args, results, summary)?;
    }
    Ok(())
}

fn install_global_claude(
    args: &InstallArgs,
    results: &mut Map<String, Value>,
    summary: &mut Vec<installer::InstallSummaryEntry>,
) -> Result<()> {
    let out_claude = args.out_dir.as_ref().map(|d| d.join("claude"));
    let res = installer::install_claude_global_with(
        out_claude.as_deref(),
        args.scope.as_deref(),
        args.bin.as_deref(),
    )?;
    let mut notices = Vec::new();
    if args.out_dir.is_none() {
        if let Some(n) = installer::custom_global_host_gui_notice(
            "Claude Code",
            "CLAUDE_CONFIG_DIR",
            "--claude",
            ".claude",
            &res.claude_dir,
        ) {
            notices.push(n);
        }
    }
    summary.push(installer::InstallSummaryEntry {
        host: "Claude Code",
        target: res.claude_dir.display().to_string(),
        file_count: Some(res.written.len()),
        bin: Some(res.bin.clone()),
        notices,
    });
    results.insert("claude".into(), json!(res));
    Ok(())
}

fn install_global_antigravity(
    args: &InstallArgs,
    results: &mut Map<String, Value>,
    summary: &mut Vec<installer::InstallSummaryEntry>,
) -> Result<()> {
    let out_ag = args.out_dir.as_ref().map(|d| d.join("antigravity-plugin"));
    let res = installer::install_antigravity_global_with(
        out_ag.as_deref(),
        args.scope.as_deref(),
        args.bin.as_deref(),
    )?;
    summary.push(installer::InstallSummaryEntry {
        host: "Antigravity",
        target: res.plugin_dir.display().to_string(),
        file_count: None,
        bin: Some(res.bin.clone()),
        notices: vec![res.notice.clone()],
    });
    results.insert("antigravity".into(), json!(res));
    Ok(())
}

fn install_global_codex(
    args: &InstallArgs,
    results: &mut Map<String, Value>,
    summary: &mut Vec<installer::InstallSummaryEntry>,
) -> Result<()> {
    if let Some(d) = args.out_dir.as_ref() {
        let out_codex = d.join("codex");
        let p = installer::write_codex_bundle_with(
            &out_codex,
            args.scope.as_deref(),
            args.bin.as_deref(),
        )?;
        summary.push(installer::InstallSummaryEntry {
            host: "Codex",
            target: p.display().to_string(),
            file_count: None,
            bin: None,
            notices: vec![installer::CODEX_DESKTOP_HOOKS_NOTICE.to_string()],
        });
        results.insert(
            "codex".into(),
            json!({
                "bundle_dir": p,
                "notice": installer::CODEX_DESKTOP_HOOKS_NOTICE,
            }),
        );
    } else {
        let res = installer::install_codex_global_with(
            None,
            args.scope.as_deref(),
            args.bin.as_deref(),
        )?;
        let mut notices = vec![res.notice.clone()];
        if let Some(n) = installer::custom_global_host_gui_notice(
            "Codex",
            "CODEX_HOME",
            "--codex",
            ".codex",
            &res.codex_dir,
        ) {
            notices.push(n);
        }
        summary.push(installer::InstallSummaryEntry {
            host: "Codex",
            target: res.codex_dir.display().to_string(),
            file_count: Some(res.written.len()),
            bin: Some(res.bin.clone()),
            notices,
        });
        results.insert("codex".into(), json!(res));
    }
    Ok(())
}

fn install_global_cursor(
    ctx: &CliCtx,
    args: &InstallArgs,
    results: &mut Map<String, Value>,
    summary: &mut Vec<installer::InstallSummaryEntry>,
) -> Result<()> {
    let out_cursor = args.out_dir.as_ref().map(|d| d.join("cursor"));
    let res = installer::install_cursor_global_with(
        out_cursor.as_deref(),
        args.scope.as_deref(),
        args.bin.as_deref(),
    )?;
    let eff_probe = Config::load_or_default(&ctx.home).transcripts.cursor_ssh_probe;
    let mut notices = Vec::new();
    if args.out_dir.is_none() {
        if let Some(n) = installer::custom_global_host_gui_notice(
            "Cursor",
            "CURSOR_CONFIG_DIR",
            "--cursor",
            ".cursor",
            &res.cursor_dir,
        ) {
            notices.push(n);
        }
    }
    summary.push(installer::InstallSummaryEntry {
        host: "Cursor",
        target: res.cursor_dir.display().to_string(),
        file_count: Some(res.written.len()),
        bin: Some(res.bin.clone()),
        notices,
    });
    let mut val = json!(res);
    val.as_object_mut()
        .expect("cursor install json object")
        .insert("cursor_ssh_probe".into(), json!(eff_probe));
    results.insert("cursor".into(), val);
    Ok(())
}

fn print_install_output(
    json_out: bool,
    results: &Map<String, Value>,
    summary: &[installer::InstallSummaryEntry],
) -> Result<()> {
    if json_out {
        print_stdout_line(&serde_json::to_string_pretty(results)?);
        for entry in summary {
            for notice in &entry.notices {
                print_stderr_line(&format!("[{}] {}", kernel_core::branding::APP_NAME, notice));
            }
        }
    } else {
        print_stdout_line(&installer::format_install_summary(
            summary,
            installer::stdout_supports_color(),
        ));
    }
    Ok(())
}

fn run_uninstall(ctx: &CliCtx, args: UninstallArgs) -> Result<()> {
    let mut results = Map::new();
    let all = !args.claude && !args.codex && !args.antigravity && !args.cursor;
    if let Some(project_dir) = args.project.as_deref() {
        uninstall_project_hosts(project_dir, &args, all, &mut results)?;
    } else {
        uninstall_global_hosts(ctx, &args, all, &mut results)?;
    }
    print_stdout_line(&serde_json::to_string_pretty(&results)?);
    Ok(())
}

fn uninstall_project_hosts(
    project_dir: &Path,
    args: &UninstallArgs,
    all: bool,
    results: &mut Map<String, Value>,
) -> Result<()> {
    if args.claude || all {
        results.insert(
            "claude_project".into(),
            json!(installer::uninstall_claude_project(project_dir)?),
        );
    }
    if args.antigravity || all {
        results.insert(
            "antigravity_project".into(),
            json!(installer::uninstall_antigravity_project(project_dir)?),
        );
    }
    if args.codex || all {
        results.insert(
            "codex_project".into(),
            json!(installer::uninstall_codex_project(project_dir)?),
        );
    }
    if args.cursor || all {
        results.insert(
            "cursor_project".into(),
            json!(installer::uninstall_cursor_project(project_dir)?),
        );
    }
    Ok(())
}

fn uninstall_global_hosts(
    ctx: &CliCtx,
    args: &UninstallArgs,
    all: bool,
    results: &mut Map<String, Value>,
) -> Result<()> {
    if args.claude || all {
        results.insert("claude".into(), json!(installer::uninstall_claude_global(None)?));
    }
    if args.antigravity || all {
        results.insert(
            "antigravity".into(),
            json!(installer::uninstall_antigravity_global(None)?),
        );
    }
    if args.codex || all {
        let mut res = installer::uninstall_codex_global(None)?;
        let legacy_bundle = ctx.home.join("integrations/codex");
        if legacy_bundle.exists() {
            std::fs::remove_dir_all(&legacy_bundle)?;
            res.removed.push(legacy_bundle);
        }
        results.insert("codex".into(), json!(res));
    }
    if args.cursor || all {
        results.insert("cursor".into(), json!(installer::uninstall_cursor_global(None)?));
    }
    Ok(())
}

fn run_update(ctx: &CliCtx, args: UpdateArgs) -> Result<()> {
    let opts = updater::SelfUpdateOptions::from_cli(
        ctx.home.clone(),
        args.install_dir,
        args.check,
        args.tag,
        args.force,
        args.repo,
        args.token,
    );
    let report = updater::run_self_update(&opts)?;
    if args.json {
        print_stdout_line(&serde_json::to_string_pretty(&report)?);
    } else {
        print_stdout_line(&updater::format_human_update_summary_with_color(
            &report,
            installer::stdout_supports_color(),
        ));
    }
    Ok(())
}
