use super::daemon_client::{
    insert_non_empty_vec, insert_opt_json, insert_opt_str, parse_todo_priority, read_text_arg,
    DaemonCallCtx,
};
use anyhow::Result;
use clap::Subcommand;
use http::Method;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

#[derive(Subcommand)]
pub enum TodoAction {
    /// List open/blocked/done todos
    List {
        #[arg(long)]
        workstream: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long, alias = "scope-id")]
        scope: Option<String>,
    },
    /// Fetch a single todo by exact ID (`tod_*`)
    Get {
        id: String,
    },
    /// Create a first-class todo or blocker (accepts workstream ID or slug)
    Create {
        title: String,
        #[arg(long)]
        description: Option<String>,
        #[arg(long, help = "Workstream ID (ws_*) or slug")]
        workstream: Option<String>,
        #[arg(
            long,
            value_parser = parse_todo_priority,
            help = "Priority: 0/p0/urgent, 1/p1/high, 2/p2/normal, 3/p3/low"
        )]
        priority: Option<u8>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        blocker_reason: Option<String>,
        #[arg(long)]
        due_at: Option<String>,
        #[arg(long = "tag")]
        tags: Vec<String>,
        #[arg(long, alias = "scope-id")]
        scope: Option<String>,
    },
    /// Update an existing todo's status, priority, workstream, scope, title, or blocker reason
    Update {
        id: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(
            long,
            value_parser = parse_todo_priority,
            help = "Priority: 0/p0/urgent, 1/p1/high, 2/p2/normal, 3/p3/low"
        )]
        priority: Option<u8>,
        #[arg(long, help = "Rebind todo to a workstream ID (ws_*) or slug")]
        workstream: Option<String>,
        #[arg(long, help = "Detach todo from its current workstream")]
        clear_workstream: bool,
        #[arg(long)]
        blocker_reason: Option<String>,
        #[arg(long)]
        due_at: Option<String>,
        #[arg(long = "tag")]
        tags: Vec<String>,
        #[arg(long, alias = "scope-id")]
        scope: Option<String>,
        #[arg(long)]
        expected_revision: Option<String>,
    },
    /// Soft-delete a todo by ID (`tod_*`)
    Delete {
        id: String,
    },
}

#[derive(Subcommand)]
pub enum TimelineAction {
    /// Append a milestone, decision, or commit to the chronological Timeline
    Log {
        summary: String,
        #[arg(long)]
        details: Option<String>,
        #[arg(long)]
        details_file: Option<PathBuf>,
        #[arg(long, default_value = "milestone")]
        kind: String,
        #[arg(long)]
        commit_sha: Option<String>,
        #[arg(long, help = "Workstream ID (ws_*) or slug")]
        workstream: Option<String>,
        #[arg(long)]
        todo_id: Option<String>,
        #[arg(long, help = "Explicit scope_id (e.g. personal for cross-topic/ops logs)")]
        scope_id: Option<String>,
        #[arg(long, help = "Optional stage label for the Workstream Timeline Swimlane")]
        stage: Option<String>,
        #[arg(long, help = "Log without attaching to the active bound workstream")]
        no_workstream: bool,
        #[arg(long = "file")]
        files: Vec<String>,
    },
}

#[derive(Subcommand)]
pub enum SessionAction {
    /// Acknowledge a casual/off-topic turn without writing fake project entries (clears Stop-hook counters + sets cooldown)
    Ack {
        #[arg(long)]
        reason: Option<String>,
    },
}

struct TodoCreateInput {
    title: String,
    description: Option<String>,
    workstream: Option<String>,
    priority: Option<u8>,
    status: Option<String>,
    blocker_reason: Option<String>,
    due_at: Option<String>,
    tags: Vec<String>,
    scope: Option<String>,
}

struct TodoUpdateInput {
    id: String,
    title: Option<String>,
    description: Option<String>,
    status: Option<String>,
    priority: Option<u8>,
    workstream: Option<String>,
    clear_workstream: bool,
    blocker_reason: Option<String>,
    due_at: Option<String>,
    tags: Vec<String>,
    scope: Option<String>,
    expected_revision: Option<String>,
}

fn build_todo_create_payload(input: TodoCreateInput) -> (Option<String>, Value) {
    let mut m = Map::new();
    m.insert("action".into(), "create".into());
    m.insert("title".into(), input.title.into());
    insert_opt_str(&mut m, "description", input.description);
    insert_opt_str(&mut m, "workstream_id", input.workstream);
    insert_opt_json(&mut m, "priority", input.priority.map(|p| json!(p)));
    insert_opt_str(&mut m, "status", input.status);
    insert_opt_str(&mut m, "blocker_reason", input.blocker_reason);
    insert_opt_str(&mut m, "due_at", input.due_at);
    insert_non_empty_vec(&mut m, "tags", input.tags);
    insert_opt_str(&mut m, "scope", input.scope.clone());
    (input.scope, Value::Object(m))
}

fn build_todo_update_payload(input: TodoUpdateInput) -> (Option<String>, Value) {
    let mut m = Map::new();
    m.insert("action".into(), "update".into());
    m.insert("id".into(), input.id.into());
    insert_opt_str(&mut m, "title", input.title);
    insert_opt_str(&mut m, "description", input.description);
    insert_opt_str(&mut m, "status", input.status);
    if let Some(p) = input.priority {
        m.insert("priority".into(), json!(p));
    }
    insert_opt_str(&mut m, "workstream_id", input.workstream);
    if input.clear_workstream {
        m.insert("clear_workstream".into(), Value::Bool(true));
    }
    insert_opt_str(&mut m, "blocker_reason", input.blocker_reason);
    insert_opt_str(&mut m, "due_at", input.due_at);
    insert_non_empty_vec(&mut m, "tags", input.tags);
    insert_opt_str(&mut m, "scope", input.scope.clone());
    insert_opt_str(&mut m, "expected_revision", input.expected_revision);
    (input.scope, Value::Object(m))
}

pub async fn run_todo_action(
    home: &Path,
    ns: Option<&str>,
    session_id: Option<&str>,
    action: TodoAction,
) -> Result<Value> {
    let ctx = DaemonCallCtx::new(home, ns, session_id);
    let (scope_opt, payload) = match action {
        TodoAction::List {
            workstream,
            status,
            scope,
        } => {
            let mut m = Map::new();
            m.insert("action".into(), "list".into());
            insert_opt_str(&mut m, "workstream_id", workstream);
            insert_opt_str(&mut m, "status", status);
            insert_opt_str(&mut m, "scope", scope.clone());
            (scope, Value::Object(m))
        }
        TodoAction::Get { id } => (None, json!({ "action": "get", "id": id })),
        TodoAction::Create {
            title, description, workstream, priority, status, blocker_reason, due_at, tags, scope,
        } => build_todo_create_payload(TodoCreateInput {
            title, description, workstream, priority, status, blocker_reason, due_at, tags, scope,
        }),
        TodoAction::Update {
            id, title, description, status, priority, workstream, clear_workstream,
            blocker_reason, due_at, tags, scope, expected_revision,
        } => build_todo_update_payload(TodoUpdateInput {
            id, title, description, status, priority, workstream, clear_workstream,
            blocker_reason, due_at, tags, scope, expected_revision,
        }),
        TodoAction::Delete { id } => (None, json!({ "action": "delete", "id": id })),
    };
    ctx.call(
        scope_opt.as_deref(),
        None,
        Method::POST,
        "/api/v1/todos/manage",
        Some(payload),
    )
    .await
}

pub async fn run_timeline_action(
    home: &Path,
    ns: Option<&str>,
    session_id: Option<&str>,
    action: TimelineAction,
) -> Result<Value> {
    let ctx = DaemonCallCtx::new(home, ns, session_id);
    let mut stdin = std::io::stdin();
    let TimelineAction::Log {
        summary,
        details,
        details_file,
        kind,
        commit_sha,
        workstream,
        todo_id,
        scope_id,
        stage,
        no_workstream,
        files,
    } = action;
    let mut m = Map::new();
    m.insert("summary".into(), summary.into());
    m.insert("kind".into(), kind.into());
    insert_opt_str(
        &mut m,
        "details",
        read_text_arg(details, details_file, &mut stdin)?,
    );
    insert_opt_str(&mut m, "commit_sha", commit_sha);
    insert_opt_str(&mut m, "workstream_id", workstream);
    insert_opt_str(&mut m, "todo_id", todo_id);
    insert_opt_str(&mut m, "scope_id", scope_id);
    insert_opt_str(&mut m, "stage", stage);
    insert_opt_json(&mut m, "no_workstream", no_workstream.then_some(Value::Bool(true)));
    insert_non_empty_vec(&mut m, "files", files);
    ctx.call(
        None,
        None,
        Method::POST,
        "/api/v1/timeline",
        Some(Value::Object(m)),
    )
    .await
}

pub async fn run_session_action(
    home: &Path,
    ns: Option<&str>,
    session_id: Option<&str>,
    action: SessionAction,
) -> Result<Value> {
    let ctx = DaemonCallCtx::new(home, ns, session_id);
    let SessionAction::Ack { reason } = action;
    let mut m = Map::new();
    insert_opt_str(&mut m, "reason", reason);
    insert_opt_str(&mut m, "session_id", session_id.map(ToString::to_string));
    ctx.call(
        None,
        None,
        Method::POST,
        "/api/v1/sessions/ack",
        Some(Value::Object(m)),
    )
    .await
}
