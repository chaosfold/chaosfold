use super::daemon_client::{
    insert_non_empty_vec, insert_opt_str, merge_json_reader, read_text_arg, DaemonCallCtx,
};
use anyhow::Result;
use clap::Subcommand;
use http::Method;
use serde_json::{json, Map, Value};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Subcommand)]
pub enum LearningAction {
    /// Append a non-trivial lesson, user correction, or pitfall to the Learning Inbox
    Capture {
        summary: String,
        #[arg(long)]
        details: Option<String>,
        #[arg(long)]
        details_file: Option<PathBuf>,
        #[arg(long = "type", default_value = "observation")]
        learning_type: String,
        #[arg(long)]
        why: Option<String>,
        #[arg(long)]
        pattern_key: Option<String>,
        #[arg(long)]
        workstream: Option<String>,
        #[arg(long)]
        scope_id: Option<String>,
        #[arg(long = "file")]
        related_files: Vec<String>,
        #[arg(long = "target")]
        suggested_targets: Vec<String>,
    },
    /// Fetch full untruncated body of a `lrn_*` or `DL-*` learning record
    Get {
        id: String,
    },
    /// List learnings with optional status, type, query, and workstream filters
    #[command(visible_alias = "ls")]
    List {
        #[arg(long, default_value = "inbox")]
        status: String,
        #[arg(long = "type")]
        learning_type: Option<String>,
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        workstream: Option<String>,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    /// Archive learnings by explicit IDs (`lrn_*` / `DL-*`) or batch filters (`--type`, `--before`, `--dl-prefix`)
    Archive {
        ids: Vec<String>,
        #[arg(long = "type")]
        learning_type: Option<String>,
        /// Archive items older than YYYY-MM-DD, RFC3339, or relative days like 30d
        #[arg(long)]
        before: Option<String>,
        /// Archive items whose external_dl_id starts with this prefix (e.g. DL-)
        #[arg(long)]
        dl_prefix: Option<String>,
        /// Source status filter when archiving by filter (default: inbox)
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        scope: Option<String>,
        /// Preview matched count and sample items without committing changes
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
pub enum ReflectAction {
    /// List reflection proposals
    List {
        #[arg(long)]
        status: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Run deterministic offline reflection scan over traces, learnings, and stale roots
    Scan,
    /// Apply a pending reflection proposal into the Memory Graph
    Apply {
        id: String,
    },
    /// Reject a pending reflection proposal (optionally archiving its source learnings)
    Reject {
        id: String,
        #[arg(long)]
        archive_sources: bool,
    },
    /// Create a custom reflection proposal via `--json-stdin`
    #[command(visible_alias = "create")]
    Propose {
        #[arg(long)]
        json_stdin: bool,
    },
}

struct LearningCaptureInput {
    summary: String,
    details: Option<String>,
    details_file: Option<PathBuf>,
    learning_type: String,
    why: Option<String>,
    pattern_key: Option<String>,
    workstream: Option<String>,
    scope_id: Option<String>,
    related_files: Vec<String>,
    suggested_targets: Vec<String>,
}

struct LearningArchiveInput {
    ids: Vec<String>,
    learning_type: Option<String>,
    before: Option<String>,
    dl_prefix: Option<String>,
    status: Option<String>,
    scope: Option<String>,
    dry_run: bool,
}

fn build_learning_capture_payload(
    input: LearningCaptureInput,
    stdin: &mut dyn Read,
) -> Result<Value> {
    let mut m = Map::new();
    m.insert("summary".into(), input.summary.into());
    m.insert("learning_type".into(), input.learning_type.into());
    insert_opt_str(
        &mut m,
        "details",
        read_text_arg(input.details, input.details_file, stdin)?,
    );
    insert_opt_str(&mut m, "why_reusable", input.why);
    insert_opt_str(&mut m, "pattern_key", input.pattern_key);
    insert_opt_str(&mut m, "workstream_id", input.workstream);
    insert_opt_str(&mut m, "scope_id", input.scope_id);
    insert_non_empty_vec(&mut m, "related_files", input.related_files);
    insert_non_empty_vec(&mut m, "suggested_targets", input.suggested_targets);
    Ok(Value::Object(m))
}

fn build_learning_list_path(
    status: &str,
    learning_type: Option<&str>,
    query: Option<&str>,
    workstream: Option<&str>,
    scope: Option<&str>,
    limit: usize,
    offset: usize,
) -> String {
    let mut qs = url::form_urlencoded::Serializer::new(String::new());
    qs.append_pair("status", status);
    qs.append_pair("limit", &limit.to_string());
    qs.append_pair("offset", &offset.to_string());
    if let Some(lt) = learning_type {
        qs.append_pair("type", lt);
    }
    if let Some(q) = query {
        qs.append_pair("q", q);
    }
    if let Some(ws) = workstream {
        qs.append_pair("source_slug", ws);
    }
    if let Some(sc) = scope {
        qs.append_pair("scope", sc);
    }
    format!("/api/v1/learnings?{}", qs.finish())
}

fn build_learning_archive_payload(input: LearningArchiveInput) -> (Option<String>, Value) {
    let mut m = Map::new();
    insert_non_empty_vec(&mut m, "ids", input.ids);
    insert_opt_str(&mut m, "learning_type", input.learning_type);
    insert_opt_str(&mut m, "before", input.before);
    insert_opt_str(&mut m, "dl_prefix", input.dl_prefix);
    insert_opt_str(&mut m, "status", input.status);
    insert_opt_str(&mut m, "scope", input.scope.clone());
    m.insert("dry_run".into(), Value::Bool(input.dry_run));
    (input.scope, Value::Object(m))
}

pub async fn run_learning_action(
    home: &Path,
    ns: Option<&str>,
    session_id: Option<&str>,
    action: LearningAction,
) -> Result<Value> {
    let ctx = DaemonCallCtx::new(home, ns, session_id);
    let mut stdin = std::io::stdin();
    match action {
        LearningAction::Capture {
            summary, details, details_file, learning_type, why, pattern_key,
            workstream, scope_id, related_files, suggested_targets,
        } => {
            let payload = build_learning_capture_payload(
                LearningCaptureInput {
                    summary, details, details_file, learning_type, why, pattern_key,
                    workstream, scope_id, related_files, suggested_targets,
                },
                &mut stdin,
            )?;
            ctx.call(None, None, Method::POST, "/api/v1/learnings", Some(payload))
                .await
        }
        LearningAction::Get { id } => {
            let path = format!("/api/v1/learnings/{}", super::encode_uri_path_segment(&id));
            ctx.call(None, None, Method::GET, &path, None).await
        }
        LearningAction::List {
            status, learning_type, query, workstream, scope, limit, offset,
        } => {
            let path = build_learning_list_path(
                &status,
                learning_type.as_deref(),
                query.as_deref(),
                workstream.as_deref(),
                scope.as_deref(),
                limit,
                offset,
            );
            ctx.call(scope.as_deref(), None, Method::GET, &path, None)
                .await
        }
        LearningAction::Archive {
            ids, learning_type, before, dl_prefix, status, scope, dry_run,
        } => {
            let (scope_opt, payload) = build_learning_archive_payload(LearningArchiveInput {
                ids, learning_type, before, dl_prefix, status, scope, dry_run,
            });
            ctx.call(
                scope_opt.as_deref(),
                None,
                Method::POST,
                "/api/v1/learnings/archive-batch",
                Some(payload),
            )
            .await
        }
    }
}

pub async fn run_reflect_action(
    home: &Path,
    ns: Option<&str>,
    session_id: Option<&str>,
    action: ReflectAction,
) -> Result<Value> {
    let ctx = DaemonCallCtx::new(home, ns, session_id);
    let mut stdin = std::io::stdin();
    let payload = match action {
        ReflectAction::List { status, limit } => {
            let mut m = Map::new();
            m.insert("action".into(), "list".into());
            insert_opt_str(&mut m, "status", status);
            m.insert("limit".into(), json!(limit));
            Value::Object(m)
        }
        ReflectAction::Scan => json!({ "action": "scan" }),
        ReflectAction::Apply { id } => json!({ "action": "apply", "id": id }),
        ReflectAction::Reject {
            id,
            archive_sources,
        } => json!({ "action": "reject", "id": id, "archive_sources": archive_sources }),
        ReflectAction::Propose { json_stdin } => {
            merge_json_reader(json!({ "action": "propose" }), json_stdin, &mut stdin)?
        }
    };
    ctx.call(
        None,
        None,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(payload),
    )
    .await
}
