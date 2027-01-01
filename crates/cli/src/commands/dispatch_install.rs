use super::args::Commands;
use super::context::CliCtx;
use crate::agent_cmds::{print_stderr_line, try_print_stdout_line};
use crate::{installer, updater};
use anyhow::Result;
use kernel_core::config::Config;
use serde_json::{json, Map, Value};
use std::path::PathBuf;

struct InstallArgs {
    claude: bool,
    codex: bool,
    antigravity: bool,
    cursor: bool,
    cursor_ssh_probe: Option<bool>,
    scope: Option<String>,
    bin: Option<String>,
    out_dir: Option<PathBuf>,
    json: bool,
}

struct UninstallArgs {
    claude: bool,
    codex: bool,
    antigravity: bool,
    cursor: bool,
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
            claude, codex, antigravity, cursor, cursor_ssh_probe, scope, bin, out_dir, json,
        } => {
            run_install(
                ctx,
                InstallArgs {
                    claude, codex, antigravity, cursor, cursor_ssh_probe, scope, bin, out_dir, json,
                },
            )?;
        }
        Commands::Uninstall {
            claude, codex, antigravity, cursor,
        } => {
            run_uninstall(
                ctx,
                UninstallArgs { claude, codex, antigravity, cursor },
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
    if args.out_dir.is_some() && args.cursor_ssh_probe.is_some() {
        anyhow::bail!(
            "--cursor-ssh-probe updates global Chaosfold config.toml (under {}) and cannot be combined with --out-dir",
            ctx.home.display()
        );
    }
    if let Some(probe_enabled) = args.cursor_ssh_probe {
        Config::update_locked(&ctx.home, |cfg| -> Result<()> {
            cfg.transcripts.cursor_ssh_probe = probe_enabled;
            Ok(())
        })?;
    }
    install_global_hosts(ctx, &args, all, &mut results, &mut summary_entries)?;
    print_install_output(args.json, &results, &summary_entries)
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
    let mut notices = Vec::new();
    let mut val = json!(res);
    if args.out_dir.is_none() {
        let eff_probe = Config::load_or_default(&ctx.home).transcripts.cursor_ssh_probe;
        val.as_object_mut()
            .expect("cursor install json object")
            .insert("cursor_ssh_probe".into(), json!(eff_probe));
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
    results.insert("cursor".into(), val);
    Ok(())
}

fn print_install_output(
    json_out: bool,
    results: &Map<String, Value>,
    summary: &[installer::InstallSummaryEntry],
) -> Result<()> {
    if json_out {
        try_print_stdout_line(&serde_json::to_string_pretty(results)?)?;
        for entry in summary {
            for notice in &entry.notices {
                print_stderr_line(&format!("[{}] {}", kernel_core::branding::APP_NAME, notice));
            }
        }
    } else {
        try_print_stdout_line(&installer::format_install_summary(
            summary,
            installer::stdout_supports_color(),
        ))?;
    }
    Ok(())
}

fn run_uninstall(ctx: &CliCtx, args: UninstallArgs) -> Result<()> {
    let mut results = Map::new();
    let all = !args.claude && !args.codex && !args.antigravity && !args.cursor;
    uninstall_global_hosts(ctx, &args, all, &mut results)?;
    try_print_stdout_line(&serde_json::to_string_pretty(&results)?)?;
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
        try_print_stdout_line(&serde_json::to_string_pretty(&report)?)?;
    } else {
        try_print_stdout_line(&updater::format_human_update_summary_with_color(
            &report,
            installer::stdout_supports_color(),
        ))?;
    }
    Ok(())
}
