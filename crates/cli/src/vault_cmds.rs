use crate::agent_cmds::{open_cli_store, try_print_stdout_line, uds_client_for_space};
use anyhow::{bail, Result};
use clap::Args;
use http::Method;
use kernel_core::space::ResolvedSpace;
use kernel_core::vault::{
    VaultConflictPolicy, VaultExportOptions, VaultExportReport, VaultFolderRouterMode,
    VaultImportFormat, VaultImportOptions, VaultImportReport, VaultLinkStyle,
};
use kernel_uds::UdsClient;
use serde_json::json;
use std::path::{Path, PathBuf};

#[derive(Args, Debug, Clone)]
pub struct ExportArgs {
    /// Target output directory (portable Markdown + INDEX.md Vault compatible with Obsidian & coding agents)
    pub out_dir: Option<PathBuf>,
    /// Legacy alias for `<out_dir>` (`chaosfold export --markdown <dir>`)
    #[arg(long, hide = true)]
    pub markdown: Option<PathBuf>,
    /// Scope filter (`all`, `personal`, or `project:...`)
    #[arg(long, default_value = "all")]
    pub scope: String,
    /// Link syntax for memory links (`markdown` or `wikilink`)
    #[arg(long, default_value = "markdown")]
    pub link_style: String,
    /// Export only INDEX.md and memories/ (omit workstreams, todos, learnings, timeline)
    #[arg(long)]
    pub memories_only: bool,
    /// Include archived/inactive memories in export
    #[arg(long)]
    pub include_archived: bool,
    /// Safely remove stale files previously written by Chaosfold (never touches `.obsidian/` or user notes)
    #[arg(long)]
    pub clean: bool,
    /// Print machine-readable JSON report
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug, Clone)]
pub struct ImportArgs {
    /// Source Obsidian vault, Chaosfold export, or Claude Code memory directory
    pub src_dir: PathBuf,
    /// Input format preset (`obsidian` or `claude-memory`)
    #[arg(long, default_value = "obsidian")]
    pub format: String,
    /// Target scope_id (`personal` or `project:...`; omit to keep `scope_id` from Chaosfold exports or fall back to the active workspace/project scope)
    #[arg(long)]
    pub scope_id: Option<String>,
    /// Existing `abstract` router key to attach imported notes under
    #[arg(long)]
    pub parent: Option<String>,
    /// Key prefix for newly generated memory keys (default: `obsidian` or `claude-memory`)
    #[arg(long)]
    pub key_prefix: Option<String>,
    /// How subdirectories map to routers (`auto` or `flat`)
    #[arg(long, default_value = "auto")]
    pub folder_routers: String,
    /// Default freshness profile (`conceptual`, `workflow`, or `code-env`)
    #[arg(long, default_value = "conceptual")]
    pub freshness: String,
    /// Behavior when a target memory key already exists (`skip` or `overwrite`)
    #[arg(long, default_value = "skip")]
    pub on_conflict: String,
    /// Preserve `is_init: true` from Chaosfold-exported frontmatter (default: false to protect token budgets)
    #[arg(long)]
    pub preserve_init: bool,
    /// Relative directory prefixes to skip (repeatable, e.g. `--exclude Templates --exclude Daily`)
    #[arg(long)]
    pub exclude: Vec<String>,
    /// Abort the entire batch if any note triggers secret redaction in Block mode
    #[arg(long)]
    pub fail_on_secret: bool,
    /// Preview the full import plan (routers, notes, links, conflicts, secrets) without writing
    #[arg(long)]
    pub dry_run: bool,
    /// Print machine-readable JSON report
    #[arg(long)]
    pub json: bool,
}

pub fn resolve_cli_path(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn format_export_summary(rep: &VaultExportReport) -> String {
    format!(
        "Export complete ({} · space={})\n  Out dir    : {}\n  Memories   : {} ({} edges)\n  Extra      : {} skills, {} workstreams, {} todos, {} learnings, {} timeline\n  Files      : {} written, {} cleaned",
        rep.link_style,
        rep.space,
        rep.out_dir,
        rep.memories_exported,
        rep.edges_exported,
        rep.skills_exported,
        rep.workstreams_exported,
        rep.todos_exported,
        rep.learnings_exported,
        rep.timeline_exported,
        rep.files_written,
        rep.files_removed,
    )
}

fn format_import_summary(rep: &VaultImportReport) -> String {
    let header = if rep.dry_run {
        format!("Import DRY-RUN ({})", rep.format)
    } else {
        format!("Import complete ({})", rep.format)
    };
    let mut lines = vec![
        header,
        format!("  Source     : {}", rep.src_dir),
        format!(
            "  Scanned    : {} notes (+{} synthesized routers)",
            rep.notes_scanned, rep.routers_planned
        ),
        format!(
            "  Changes    : {} created, {} updated, {} skipped, {} edges",
            rep.memories_created, rep.memories_updated, rep.skipped_existing, rep.edges_created
        ),
    ];
    if rep.skills_created + rep.skills_updated + rep.skills_skipped > 0 {
        lines.push(format!(
            "  Skills     : {} created, {} updated, {} skipped",
            rep.skills_created, rep.skills_updated, rep.skills_skipped
        ));
    }
    if !rep.unresolved_links.is_empty() {
        lines.push(format!("  Unresolved : {} link(s)", rep.unresolved_links.len()));
    }
    if !rep.ambiguous_links.is_empty() {
        lines.push(format!("  Ambiguous  : {} link(s)", rep.ambiguous_links.len()));
    }
    if !rep.attachments_found.is_empty() {
        lines.push(format!(
            "  Attachments: {} non-markdown file(s) discovered",
            rep.attachments_found.len()
        ));
    }
    if !rep.blocked_secrets.is_empty() {
        lines.push(format!(
            "  Blocked    : {} note(s) contained secrets and were skipped",
            rep.blocked_secrets.len()
        ));
    }
    if rep.masked_secrets > 0 {
        lines.push(format!("  Masked     : {} field(s) redacted", rep.masked_secrets));
    }
    if !rep.warnings.is_empty() {
        lines.push(format!("  Warnings   : {}", rep.warnings.len()));
    }
    lines.join("\n")
}

pub async fn run_export_command(
    home: &Path,
    resolved_ns: &ResolvedSpace,
    args: ExportArgs,
) -> Result<()> {
    let Some(target_dir) = args.out_dir.or(args.markdown) else {
        bail!("output directory is required (usage: `chaosfold export <out_dir>`)");
    };
    let Some(style) = VaultLinkStyle::parse(&args.link_style) else {
        bail!(
            "invalid --link-style '{}'; expected markdown or wikilink",
            args.link_style
        );
    };
    let abs_out = resolve_cli_path(&target_dir)?;
    let opts = VaultExportOptions {
        scope: args.scope,
        link_style: style,
        memories_only: args.memories_only,
        include_archived: args.include_archived,
        clean: args.clean,
        space: resolved_ns.space.clone(),
    };
    let client = uds_client_for_space(home, &resolved_ns.space);
    let report: VaultExportReport = if matches!(
        client.probe_daemon_for_dispatch().await?,
        kernel_uds::DaemonDispatchState::Compatible
    ) {
        let body = json!({
            "out_dir": abs_out,
            "options": opts,
        });
        let val = client
            .request_ok(Method::POST, "/api/v1/vault/export", Some(body), None, None)
            .await?;
        serde_json::from_value(val)?
    } else {
        let store = open_cli_store(home, resolved_ns)?;
        kernel_store::export_vault(&store, &abs_out, &opts)?
    };

    if args.json {
        let rendered = serde_json::to_string_pretty(&report)?;
        try_print_stdout_line(&rendered)?;
    } else {
        try_print_stdout_line(&format_export_summary(&report))?;
    }
    Ok(())
}

pub async fn run_import_command(
    home: &Path,
    resolved_ns: &ResolvedSpace,
    args: ImportArgs,
) -> Result<()> {
    let client = uds_client_for_space(home, &resolved_ns.space);
    run_import_command_with_client(client, None, args).await
}

pub async fn run_import_command_with_client(
    client: UdsClient,
    session_id: Option<&str>,
    args: ImportArgs,
) -> Result<()> {
    let Some(fmt) = VaultImportFormat::parse(&args.format) else {
        bail!(
            "invalid --format '{}'; expected obsidian or claude-memory",
            args.format
        );
    };
    let Some(fr_mode) = VaultFolderRouterMode::parse(&args.folder_routers) else {
        bail!(
            "invalid --folder-routers '{}'; expected auto or flat",
            args.folder_routers
        );
    };
    let Some(conflict) = VaultConflictPolicy::parse(&args.on_conflict) else {
        bail!(
            "invalid --on-conflict '{}'; expected skip or overwrite",
            args.on_conflict
        );
    };
    let abs_src = resolve_cli_path(&args.src_dir)?;
    let opts = VaultImportOptions {
        format: fmt,
        scope_id: args.scope_id,
        parent: args.parent,
        key_prefix: args.key_prefix,
        folder_routers: fr_mode,
        freshness: args.freshness,
        on_conflict: conflict,
        preserve_init: args.preserve_init,
        exclude: args.exclude,
        fail_on_secret: args.fail_on_secret,
        dry_run: args.dry_run,
    };
    client.ensure_daemon_running().await?;
    let body = json!({
        "src_dir": abs_src,
        "options": opts,
    });
    let val = client
        .request_ok(
            Method::POST,
            "/api/v1/vault/import",
            Some(body),
            session_id,
            None,
        )
        .await?;
    let report: VaultImportReport = serde_json::from_value(val)?;
    if args.json {
        let rendered = serde_json::to_string_pretty(&report)?;
        try_print_stdout_line(&rendered)?;
    } else {
        try_print_stdout_line(&format_import_summary(&report))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kernel_core::vault::VaultSecretFinding;

    #[test]
    fn path_and_summary_formatters_cover_all_branches() {
        let abs = resolve_cli_path(Path::new("/tmp/demo")).unwrap();
        assert_eq!(abs, PathBuf::from("/tmp/demo"));
        let rel = resolve_cli_path(Path::new("sub/vault")).unwrap();
        assert!(rel.is_absolute());

        let exp = VaultExportReport {
            ok: true,
            out_dir: "/tmp/out".into(),
            space: "default".into(),
            link_style: "markdown".into(),
            memories_exported: 5,
            edges_exported: 8,
            skills_exported: 2,
            workstreams_exported: 1,
            todos_exported: 2,
            learnings_exported: 1,
            timeline_exported: 3,
            files_written: 10,
            files_removed: 1,
        };
        let exp_text = format_export_summary(&exp);
        assert!(exp_text.contains("5 (8 edges)"));
        assert!(exp_text.contains("2 skills"));
        assert!(exp_text.contains("1 cleaned"));

        let imp_full = VaultImportReport {
            ok: true,
            dry_run: true,
            src_dir: "/tmp/src".into(),
            format: "obsidian".into(),
            notes_scanned: 4,
            routers_planned: 2,
            memories_created: 5,
            memories_updated: 1,
            skipped_existing: 0,
            skills_created: 2,
            skills_updated: 1,
            skills_skipped: 0,
            edges_created: 7,
            unresolved_links: vec!["a -> [[b]]".into()],
            ambiguous_links: vec!["a -> [[dup]]".into()],
            attachments_found: vec!["pic.png".into()],
            blocked_secrets: vec![VaultSecretFinding {
                path: "sec.md".into(),
                key: "obsidian.sec".into(),
                findings: vec!["aws_access_key".into()],
            }],
            masked_secrets: 2,
            warnings: vec!["warn".into()],
            items: vec![],
        };
        let txt_dry = format_import_summary(&imp_full);
        assert!(txt_dry.contains("DRY-RUN"));
        assert!(txt_dry.contains("Skills     : 2 created, 1 updated, 0 skipped"));
        assert!(txt_dry.contains("Unresolved"));
        assert!(txt_dry.contains("Ambiguous"));
        assert!(txt_dry.contains("Attachments"));
        assert!(txt_dry.contains("Blocked"));
        assert!(txt_dry.contains("Masked"));
        assert!(txt_dry.contains("Warnings"));

        let imp_min = VaultImportReport {
            ok: true,
            dry_run: false,
            src_dir: "/tmp/src".into(),
            format: "claude-memory".into(),
            ..VaultImportReport::default()
        };
        let txt_live = format_import_summary(&imp_min);
        assert!(txt_live.contains("Import complete"));
        assert!(!txt_live.contains("Warnings"));
    }
}
