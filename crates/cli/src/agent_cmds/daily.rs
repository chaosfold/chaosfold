use super::daemon_client::{
    insert_non_empty_vec, insert_opt_json, insert_opt_str, merge_json_reader, push_opt_qs_encoded,
    read_text_arg, DaemonCallCtx,
};
use anyhow::{Context, Result};
use clap::Subcommand;
use http::Method;
use serde_json::{json, Map, Value};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Subcommand)]
pub enum DailyAction {
    /// List recent days with headlines, event counts, active workstreams, and archived sessions
    List {
        #[arg(long, default_value_t = 14)]
        days: usize,
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        tz_offset: Option<i32>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Inspect a full Daily Dossier for a date or range (YYYY-MM-DD, today, yesterday, last-wednesday, 7d, FROM..TO)
    Get {
        #[arg(default_value = "today")]
        date: String,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        tz_offset: Option<i32>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Save or update a Daily Brief / personal journal note for a calendar date (synced via OpLog)
    Note {
        #[arg(default_value = "today")]
        date: String,
        #[arg(long)]
        headline: Option<String>,
        #[arg(long)]
        summary: Option<String>,
        #[arg(long)]
        summary_file: Option<PathBuf>,
        #[arg(long)]
        notes: Option<String>,
        #[arg(long)]
        notes_file: Option<PathBuf>,
        #[arg(long = "highlight")]
        highlights: Vec<String>,
        #[arg(long = "tag")]
        tags: Vec<String>,
        #[arg(long)]
        scope_id: Option<String>,
        #[arg(long)]
        tz_offset: Option<i32>,
        #[arg(long)]
        json_stdin: bool,
    },
    /// Incrementally archive local Antigravity, Codex, Claude Code, and Cursor transcripts into Layer 0 for Daily & Dream indexing
    SyncTranscripts {
        #[arg(long)]
        brain_dir: Option<String>,
        #[arg(long)]
        codex_sessions_dir: Option<String>,
        #[arg(long)]
        claude_projects_dir: Option<String>,
        #[arg(long)]
        cursor_projects_dir: Option<String>,
    },
}

struct DailyNoteInput {
    headline: Option<String>,
    summary: Option<String>,
    summary_file: Option<PathBuf>,
    notes: Option<String>,
    notes_file: Option<PathBuf>,
    highlights: Vec<String>,
    tags: Vec<String>,
    scope_id: Option<String>,
    tz_offset: Option<i32>,
    json_stdin: bool,
}

fn build_daily_list_path(
    days: usize,
    from: Option<&str>,
    to: Option<&str>,
    tz_offset: Option<i32>,
    scope: Option<&str>,
) -> String {
    let mut qs = vec![format!("days={}", days)];
    push_opt_qs_encoded(&mut qs, "from", from);
    push_opt_qs_encoded(&mut qs, "to", to);
    push_opt_qs_encoded(
        &mut qs,
        "tz_offset",
        tz_offset.map(|tz| tz.to_string()).as_deref(),
    );
    push_opt_qs_encoded(&mut qs, "scope", scope);
    format!("/api/v1/daily?{}", qs.join("&"))
}

fn build_daily_get_path(
    date: &str,
    to: Option<&str>,
    tz_offset: Option<i32>,
    scope: Option<&str>,
) -> String {
    let mut qs = Vec::new();
    push_opt_qs_encoded(&mut qs, "to", to);
    if let Some(tz) = tz_offset {
        qs.push(format!("tz_offset={}", tz));
    }
    push_opt_qs_encoded(&mut qs, "scope", scope);
    let encoded_date = super::encode_uri_path_segment(date);
    if qs.is_empty() {
        format!("/api/v1/daily/{}", encoded_date)
    } else {
        format!("/api/v1/daily/{}?{}", encoded_date, qs.join("&"))
    }
}

fn build_daily_note_path(date: &str) -> String {
    format!("/api/v1/daily/{}", super::encode_uri_path_segment(date))
}

fn build_daily_note_payload(input: DailyNoteInput, stdin: &mut dyn Read) -> Result<Value> {
    let mut m = Map::new();
    insert_opt_str(&mut m, "headline", input.headline);
    let sum_val = read_text_arg(input.summary, input.summary_file, stdin)?;
    insert_opt_str(&mut m, "summary", sum_val);
    let notes_val = read_text_arg(input.notes, input.notes_file, stdin)?;
    insert_opt_str(&mut m, "user_notes", notes_val);
    insert_non_empty_vec(&mut m, "highlights", input.highlights);
    insert_non_empty_vec(&mut m, "tags", input.tags);
    insert_opt_str(&mut m, "scope_id", input.scope_id);
    insert_opt_json(&mut m, "tz_offset", input.tz_offset.map(|tz| json!(tz)));
    merge_json_reader(Value::Object(m), input.json_stdin, stdin)
}

fn resolve_cli_transcript_dir_override(flag: &str, raw: Option<String>) -> Result<Option<String>> {
    let Some(raw_val) = raw else {
        return Ok(None);
    };
    let cp = kernel_core::config::ConfigPath::from(raw_val);
    if cp.is_empty() {
        anyhow::bail!("{} must not be empty", flag);
    }
    let expanded = cp.try_expand_tilde()?;
    let resolved = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir()
            .context("failed to resolve current directory for relative transcript dir override")?
            .join(expanded)
    };
    if !resolved.is_dir() {
        anyhow::bail!(
            "{} directory does not exist or is not a directory: {}",
            flag,
            resolved.display()
        );
    }
    let resolved_utf8 = resolved
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("{} path is not valid UTF-8: {}", flag, resolved.display()))?;
    Ok(Some(resolved_utf8.to_string()))
}

fn build_daily_sync_payload(
    brain_dir: Option<String>,
    codex_sessions_dir: Option<String>,
    claude_projects_dir: Option<String>,
    cursor_projects_dir: Option<String>,
) -> Result<Value> {
    let mut m = Map::new();
    insert_opt_str(&mut m, "brain_dir", resolve_cli_transcript_dir_override("--brain-dir", brain_dir)?);
    insert_opt_str(
        &mut m,
        "codex_sessions_dir",
        resolve_cli_transcript_dir_override("--codex-sessions-dir", codex_sessions_dir)?,
    );
    insert_opt_str(
        &mut m,
        "claude_projects_dir",
        resolve_cli_transcript_dir_override("--claude-projects-dir", claude_projects_dir)?,
    );
    insert_opt_str(
        &mut m,
        "cursor_projects_dir",
        resolve_cli_transcript_dir_override("--cursor-projects-dir", cursor_projects_dir)?,
    );
    Ok(Value::Object(m))
}

pub async fn run_daily_action(
    home: &Path,
    ns: Option<&str>,
    session_id: Option<&str>,
    action: DailyAction,
) -> Result<Value> {
    let ctx = DaemonCallCtx::new(home, ns, session_id);
    let mut stdin = std::io::stdin();
    match action {
        DailyAction::List { days, from, to, tz_offset, scope } => {
            let path = build_daily_list_path(
                days,
                from.as_deref(),
                to.as_deref(),
                tz_offset,
                scope.as_deref(),
            );
            ctx.call(scope.as_deref(), None, Method::GET, &path, None)
                .await
        }
        DailyAction::Get { date, to, tz_offset, scope } => {
            let path = build_daily_get_path(&date, to.as_deref(), tz_offset, scope.as_deref());
            ctx.call(scope.as_deref(), None, Method::GET, &path, None)
                .await
        }
        DailyAction::Note {
            date, headline, summary, summary_file, notes, notes_file,
            highlights, tags, scope_id, tz_offset, json_stdin,
        } => {
            let scope_ref = scope_id.clone();
            let payload = build_daily_note_payload(
                DailyNoteInput {
                    headline, summary, summary_file, notes, notes_file,
                    highlights, tags, scope_id, tz_offset, json_stdin,
                },
                &mut stdin,
            )?;
            let path = build_daily_note_path(&date);
            ctx.call(scope_ref.as_deref(), None, Method::PUT, &path, Some(payload))
                .await
        }
        DailyAction::SyncTranscripts {
            brain_dir, codex_sessions_dir, claude_projects_dir, cursor_projects_dir,
        } => {
            let payload = build_daily_sync_payload(
                brain_dir,
                codex_sessions_dir,
                claude_projects_dir,
                cursor_projects_dir,
            )?;
            ctx.call(
                None,
                None,
                Method::POST,
                "/api/v1/transcripts/sync-local",
                Some(payload),
            )
            .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daily_get_and_note_paths_percent_encode_spaces_and_slashes_in_segment() {
        let get_path = build_daily_get_path("2026 01/15", None, Some(0), Some("project:demo-lab"));
        assert!(
            get_path.starts_with("/api/v1/daily/2026%2001%2F15?"),
            "expected RFC 3986 percent-encoded path segment, got: {get_path}"
        );
        assert!(!get_path.contains("2026+01"));
        let note_path = build_daily_note_path("2026 01/15");
        assert_eq!(note_path, "/api/v1/daily/2026%2001%2F15");
    }
}
