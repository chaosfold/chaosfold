use super::daemon_client::{
    insert_non_empty_vec, insert_opt_str, merge_json_reader, read_text_arg, DaemonCallCtx,
};
use anyhow::Result;
use clap::{Args, Subcommand};
use http::Method;
use serde_json::{json, Map, Value};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Args)]
pub struct WsCreateArgs {
    pub slug: String,
    #[arg(long)]
    pub title: Option<String>,
    #[arg(long)]
    pub goal: Option<String>,
    #[arg(long)]
    pub state: Option<String>,
    #[arg(long)]
    pub state_file: Option<PathBuf>,
    /// Initial status (`active` by default; `planned` is only supported on child workstreams with `--parent <master>`)
    #[arg(long)]
    pub status: Option<String>,
    /// Optional explicit execution stage label for the Timeline Swimlane (e.g. "Design", "Implementation", "Verification")
    #[arg(long)]
    pub stage: Option<String>,
    /// Optional parent master workstream slug or ID (strict max depth 1)
    #[arg(long = "parent", alias = "parent-workstream")]
    pub parent: Option<String>,
    /// Optional parent todo ID (`tod_*`) to auto-complete when this child workstream closes
    #[arg(long = "parent-todo")]
    pub parent_todo: Option<String>,
    /// Prerequisite workstream slug(s)/ID(s) (comma-separated or repeated; acyclic)
    #[arg(long = "depends-on", value_delimiter = ',')]
    pub depends_on: Vec<String>,
    #[arg(long = "add-caution", alias = "caution")]
    pub add_cautions: Vec<String>,
    /// Link existing data asset ID(s) or URI(s) to this workstream
    #[arg(long = "add-asset", value_delimiter = ',')]
    pub add_assets: Vec<String>,
    /// Pin this top-level workstream as a standing active stream (cannot be marked done until unpinned)
    #[arg(long)]
    pub pin: bool,
    #[arg(long)]
    pub scope: Option<String>,
    #[arg(long)]
    pub json_stdin: bool,
}

#[derive(Args)]
pub struct WsUpdateArgs {
    pub slug: Option<String>,
    #[arg(long)]
    pub title: Option<String>,
    #[arg(long)]
    pub goal: Option<String>,
    #[arg(long)]
    pub state: Option<String>,
    #[arg(long)]
    pub state_file: Option<PathBuf>,
    #[arg(long)]
    pub status: Option<String>,
    /// Optional explicit execution stage label for the Timeline Swimlane (emits an immutable stage_transition event)
    #[arg(long)]
    pub stage: Option<String>,
    /// Pin this top-level workstream as a standing active stream (auto-reopens if done)
    #[arg(long, conflicts_with = "unpin")]
    pub pin: bool,
    /// Unpin this top-level workstream so it can be marked done
    #[arg(long, conflicts_with = "pin")]
    pub unpin: bool,
    /// Attach/change parent master workstream slug or ID (pass empty `""` to detach)
    #[arg(long = "parent", alias = "parent-workstream")]
    pub parent: Option<String>,
    /// Attach/change parent todo ID (`tod_*`; pass empty `""` to detach)
    #[arg(long = "parent-todo")]
    pub parent_todo: Option<String>,
    /// Replace prerequisite workstream slug(s)/ID(s) (comma-separated or repeated)
    #[arg(long = "depends-on", value_delimiter = ',')]
    pub depends_on: Vec<String>,
    /// Add prerequisite workstream slug(s)/ID(s)
    #[arg(long = "add-depends-on", value_delimiter = ',')]
    pub add_depends_on: Vec<String>,
    /// Remove prerequisite workstream slug(s)/ID(s)
    #[arg(long = "remove-depends-on", value_delimiter = ',')]
    pub remove_depends_on: Vec<String>,
    /// Also mark any remaining open todos in this workstream as `cancelled`
    #[arg(long)]
    pub cancel_open_todos: bool,
    /// Also mark any remaining open todos in this workstream as `done`
    #[arg(long)]
    pub complete_open_todos: bool,
    #[arg(long = "add-caution", alias = "caution")]
    pub add_cautions: Vec<String>,
    #[arg(long = "remove-caution")]
    pub remove_cautions: Vec<String>,
    /// Link existing data asset ID(s) or URI(s) to this workstream
    #[arg(long = "add-asset", value_delimiter = ',')]
    pub add_assets: Vec<String>,
    /// Unlink data asset ID(s) or URI(s) from this workstream
    #[arg(long = "remove-asset", value_delimiter = ',')]
    pub remove_assets: Vec<String>,
    #[arg(long = "decision")]
    pub decisions: Vec<String>,
    #[arg(long = "blocker")]
    pub blockers: Vec<String>,
    #[arg(long = "next-step")]
    pub next_steps: Vec<String>,
    #[arg(long = "open-question")]
    pub open_questions: Vec<String>,
    #[arg(long = "touched-file")]
    pub touched_files: Vec<String>,
    #[arg(long)]
    pub expected_revision: Option<String>,
    #[arg(long)]
    pub json_stdin: bool,
}

#[derive(Subcommand)]
pub enum WsAction {
    /// Show current workspace workstream status (or inspect a specific `--slug` read-only without rebinding)
    Status {
        #[arg(long)]
        slug: Option<String>,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        cwd: Option<String>,
        /// Print full verbose pretty-printed JSON instead of compact CLI output
        #[arg(long)]
        full: bool,
    },
    /// Read-only inspection of any workstream's full state, refs, todos, learnings, and timeline
    Get {
        slug: Option<String>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Inspect the execution DAG (waves, edges, readiness, ready_to_launch) and roadmap context of a workstream
    Dag {
        slug: Option<String>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Inspect stage-duration Timeline Swimlane (wall, active, and blocked time across stages, child workstreams, and todos)
    Swimlane {
        slug: Option<String>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// List workstreams in the active (or explicit `--scope`) scope
    List {
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        scope: Option<String>,
    },
    /// Create a new workstream and bind the current folder to it (unless `--status planned`)
    Create(Box<WsCreateArgs>),
    /// Bind the current workspace directory to an existing workstream slug
    Bind {
        slug: String,
    },
    /// Pin a top-level workstream as a standing active stream (auto-reopens if done; blocks marking done until unpinned)
    Pin {
        slug: Option<String>,
    },
    /// Unpin a top-level workstream so it can be marked done
    Unpin {
        slug: Option<String>,
    },
    /// Update workstream progress, structured decisions/blockers/next-steps, cautions, DAG links, or full state Markdown
    Update(Box<WsUpdateArgs>),
    /// Attach a raw reference Markdown/text document (supports `--file <path|->` to avoid LLM copy tokens)
    AddRef {
        slug: String,
        ref_name: String,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        content: Option<String>,
        #[arg(long)]
        file: Option<PathBuf>,
    },
    /// Search reference documents attached to a workstream
    SearchRefs {
        slug: Option<String>,
        #[arg(long)]
        query: Option<String>,
    },
    /// Read a reference document by direct `ref_*` ID (cross-workstream) or by filename with `--slug`
    GetRef {
        ref_name: String,
        #[arg(long)]
        slug: Option<String>,
    },
    /// Compact a workstream and return structured summary
    Compact {
        slug: Option<String>,
    },
}

type WsPrepared = (Option<String>, Option<String>, Value);

fn ws_slug_payload(action: &str, slug: Option<String>) -> WsPrepared {
    let mut m = Map::new();
    m.insert("action".into(), action.into());
    insert_opt_str(&mut m, "slug", slug);
    (None, None, Value::Object(m))
}

fn ws_scoped_slug_payload(action: &str, slug: Option<String>, scope: Option<String>) -> WsPrepared {
    let mut m = Map::new();
    m.insert("action".into(), action.into());
    insert_opt_str(&mut m, "slug", slug);
    insert_opt_str(&mut m, "scope", scope.clone());
    (scope, None, Value::Object(m))
}

fn build_ws_create_payload(input: WsCreateArgs, stdin: &mut dyn Read) -> Result<WsPrepared> {
    let mut m = Map::new();
    m.insert("action".into(), "create".into());
    m.insert("slug".into(), input.slug.into());
    insert_opt_str(&mut m, "title", input.title);
    insert_opt_str(&mut m, "goal", input.goal);
    insert_opt_str(
        &mut m,
        "current_state",
        read_text_arg(input.state, input.state_file, stdin)?,
    );
    insert_opt_str(&mut m, "status", input.status);
    insert_opt_str(&mut m, "stage", input.stage);
    insert_opt_str(&mut m, "parent_workstream", input.parent);
    insert_opt_str(&mut m, "parent_todo_id", input.parent_todo);
    insert_non_empty_vec(&mut m, "depends_on", input.depends_on);
    insert_non_empty_vec(&mut m, "add_cautions", input.add_cautions);
    insert_non_empty_vec(&mut m, "add_assets", input.add_assets);
    if input.pin {
        m.insert("pinned".into(), Value::Bool(true));
    }
    insert_opt_str(&mut m, "scope", input.scope.clone());
    let payload = merge_json_reader(Value::Object(m), input.json_stdin, stdin)?;
    Ok((input.scope, None, payload))
}

fn build_ws_update_payload(input: WsUpdateArgs, stdin: &mut dyn Read) -> Result<WsPrepared> {
    let mut m = Map::new();
    m.insert("action".into(), "update".into());
    insert_opt_str(&mut m, "slug", input.slug);
    insert_opt_str(&mut m, "title", input.title);
    insert_opt_str(&mut m, "goal", input.goal);
    insert_opt_str(
        &mut m,
        "current_state",
        read_text_arg(input.state, input.state_file, stdin)?,
    );
    insert_opt_str(&mut m, "status", input.status);
    insert_opt_str(&mut m, "stage", input.stage);
    if input.pin {
        m.insert("pinned".into(), Value::Bool(true));
    } else if input.unpin {
        m.insert("pinned".into(), Value::Bool(false));
    }
    insert_opt_str(&mut m, "parent_workstream", input.parent);
    insert_opt_str(&mut m, "parent_todo_id", input.parent_todo);
    insert_non_empty_vec(&mut m, "depends_on", input.depends_on);
    insert_non_empty_vec(&mut m, "add_depends_on", input.add_depends_on);
    insert_non_empty_vec(&mut m, "remove_depends_on", input.remove_depends_on);
    if input.cancel_open_todos {
        m.insert("cancel_open_todos".into(), Value::Bool(true));
    }
    if input.complete_open_todos {
        m.insert("complete_open_todos".into(), Value::Bool(true));
    }
    insert_non_empty_vec(&mut m, "add_cautions", input.add_cautions);
    insert_non_empty_vec(&mut m, "remove_cautions", input.remove_cautions);
    insert_non_empty_vec(&mut m, "add_assets", input.add_assets);
    insert_non_empty_vec(&mut m, "remove_assets", input.remove_assets);
    insert_non_empty_vec(&mut m, "decisions", input.decisions);
    insert_non_empty_vec(&mut m, "blockers", input.blockers);
    insert_non_empty_vec(&mut m, "next_steps", input.next_steps);
    insert_non_empty_vec(&mut m, "open_questions", input.open_questions);
    insert_non_empty_vec(&mut m, "touched_files", input.touched_files);
    insert_opt_str(&mut m, "expected_revision", input.expected_revision);
    let payload = merge_json_reader(Value::Object(m), input.json_stdin, stdin)?;
    Ok((None, None, payload))
}

fn build_ws_add_ref_payload(
    slug: String,
    ref_name: String,
    description: Option<String>,
    content: Option<String>,
    file: Option<PathBuf>,
    stdin: &mut dyn Read,
) -> Result<WsPrepared> {
    let mut m = Map::new();
    m.insert("action".into(), "add_ref".into());
    m.insert("slug".into(), slug.into());
    m.insert("ref_name".into(), ref_name.into());
    insert_opt_str(&mut m, "ref_description", description);
    insert_opt_str(&mut m, "ref_content", read_text_arg(content, file, stdin)?);
    Ok((None, None, Value::Object(m)))
}

fn build_ws_status_payload(
    slug: Option<String>,
    scope: Option<String>,
    cwd: Option<String>,
) -> WsPrepared {
    let mut m = Map::new();
    m.insert("action".into(), "status".into());
    insert_opt_str(&mut m, "slug", slug);
    insert_opt_str(&mut m, "scope", scope.clone());
    insert_opt_str(&mut m, "cwd", cwd.clone());
    (scope, cwd, Value::Object(m))
}

fn build_ws_list_payload(status: Option<String>, scope: Option<String>) -> WsPrepared {
    let mut m = Map::new();
    m.insert("action".into(), "list".into());
    insert_opt_str(&mut m, "status", status);
    insert_opt_str(&mut m, "scope", scope.clone());
    (scope, None, Value::Object(m))
}

fn build_ws_search_refs_payload(slug: Option<String>, query: Option<String>) -> WsPrepared {
    let mut m = Map::new();
    m.insert("action".into(), "search_refs".into());
    insert_opt_str(&mut m, "slug", slug);
    insert_opt_str(&mut m, "query", query);
    (None, None, Value::Object(m))
}

fn build_ws_get_ref_payload(ref_name: String, slug: Option<String>) -> WsPrepared {
    let mut m = Map::new();
    m.insert("action".into(), "get_ref".into());
    m.insert("ref_name".into(), ref_name.into());
    insert_opt_str(&mut m, "slug", slug);
    (None, None, Value::Object(m))
}

pub async fn run_ws_action(
    home: &Path,
    ns: Option<&str>,
    session_id: Option<&str>,
    action: WsAction,
) -> Result<Value> {
    let ctx = DaemonCallCtx::new(home, ns, session_id);
    let mut stdin = std::io::stdin();
    let (scope_opt, cwd_opt, payload) = match action {
        WsAction::Status { slug, scope, cwd, full: _ } => build_ws_status_payload(slug, scope, cwd),
        WsAction::Get { slug, scope } => ws_scoped_slug_payload("get", slug, scope),
        WsAction::Dag { slug, scope } => ws_scoped_slug_payload("dag", slug, scope),
        WsAction::Swimlane { slug, scope } => ws_scoped_slug_payload("swimlane", slug, scope),
        WsAction::List { status, scope } => build_ws_list_payload(status, scope),
        WsAction::Create(args) => build_ws_create_payload(*args, &mut stdin)?,
        WsAction::Bind { slug } => (None, None, json!({ "action": "bind", "slug": slug })),
        WsAction::Pin { slug } => ws_slug_payload("pin", slug),
        WsAction::Unpin { slug } => ws_slug_payload("unpin", slug),
        WsAction::Update(args) => build_ws_update_payload(*args, &mut stdin)?,
        WsAction::AddRef { slug, ref_name, description, content, file } => {
            build_ws_add_ref_payload(slug, ref_name, description, content, file, &mut stdin)?
        }
        WsAction::SearchRefs { slug, query } => build_ws_search_refs_payload(slug, query),
        WsAction::GetRef { ref_name, slug } => build_ws_get_ref_payload(ref_name, slug),
        WsAction::Compact { slug } => ws_slug_payload("compact", slug),
    };
    ctx.call(
        scope_opt.as_deref(),
        cwd_opt.as_deref(),
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(payload),
    )
    .await
}
