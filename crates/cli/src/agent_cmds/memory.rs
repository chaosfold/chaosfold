use super::daemon_client::{
    insert_non_empty_vec, insert_opt_json, insert_opt_str, merge_json_reader, push_opt_qs_encoded,
    read_text_arg, DaemonCallCtx,
};
use anyhow::Result;
use clap::{Args, Subcommand};
use http::Method;
use serde_json::{Map, Value};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Args)]
pub struct MemoryUpsertArgs {
    pub key: String,
    #[arg(long)]
    pub title: Option<String>,
    #[arg(long)]
    pub description: Option<String>,
    #[arg(long)]
    pub body: Option<String>,
    #[arg(long)]
    pub body_file: Option<PathBuf>,
    #[arg(long)]
    pub scope_id: Option<String>,
    #[arg(long)]
    pub layer: Option<String>,
    #[arg(long)]
    pub status: Option<String>,
    #[arg(long)]
    pub freshness: Option<String>,
    #[arg(long)]
    pub init: Option<bool>,
    #[arg(long)]
    pub pattern_key: Option<String>,
    #[arg(long = "tag")]
    pub tags: Vec<String>,
    #[arg(long = "alias")]
    pub aliases: Vec<String>,
    #[arg(long = "file")]
    pub related_files: Vec<String>,
    #[arg(long = "symbol")]
    pub related_symbols: Vec<String>,
    /// Attach this memory under one or more existing parent router keys via `load_next` edges (validated)
    #[arg(long = "parent")]
    pub parents: Vec<String>,
    /// Add outgoing `load_next` edge(s) from this memory to child keys
    #[arg(long = "load-next")]
    pub load_next: Vec<String>,
    /// Add outgoing `related` edge(s) from this memory to related keys
    #[arg(long = "related")]
    pub related: Vec<String>,
    #[arg(long = "promote-learning")]
    pub promote_learnings: Vec<String>,
    #[arg(long)]
    pub expected_revision: Option<String>,
    #[arg(long)]
    pub json_stdin: bool,
}

#[derive(Subcommand)]
pub enum MemoryAction {
    /// Fetch full Memory details, reverse linked_evals, and OCC revision (also accepts `lrn_*` / `DL-*` IDs)
    Get {
        id_or_key: String,
    },
    /// Create or update a curated Memory node (supports `--body-file <path|->` and `--json-stdin`)
    Upsert(Box<MemoryUpsertArgs>),
    /// List active memories unreachable from `init_set` (graph islands)
    Orphans {
        #[arg(long)]
        scope: Option<String>,
    },
    /// Record explicit recall quality feedback (helpful | missed | stale) for a trace_id
    Feedback {
        trace_id: String,
        outcome: String,
        #[arg(long)]
        notes: Option<String>,
        /// Optional memory key(s) to target specifically instead of every memory in the trace
        #[arg(long = "key")]
        keys: Vec<String>,
    },
    /// Flatten deep leaf chains (`<= 2` tiers) or apply an LLM semantic topic grouping plan (`--plan-stdin`)
    Rebalance {
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        plan_stdin: bool,
    },
}

fn build_memory_upsert_payload(input: MemoryUpsertArgs, stdin: &mut dyn Read) -> Result<(String, Value)> {
    let key = input.key;
    let mut map = Map::new();
    insert_opt_str(&mut map, "title", input.title);
    insert_opt_str(&mut map, "description", input.description);
    insert_opt_str(
        &mut map,
        "body",
        read_text_arg(input.body, input.body_file, stdin)?,
    );
    insert_opt_str(&mut map, "scope_id", input.scope_id);
    insert_opt_str(&mut map, "layer", input.layer);
    insert_opt_str(&mut map, "status", input.status);
    insert_opt_str(&mut map, "freshness_profile", input.freshness);
    insert_opt_json(&mut map, "is_init", input.init.map(Value::Bool));
    insert_opt_str(&mut map, "pattern_key", input.pattern_key);
    insert_non_empty_vec(&mut map, "add_tags", input.tags);
    insert_non_empty_vec(&mut map, "add_aliases", input.aliases);
    insert_non_empty_vec(&mut map, "add_related_files", input.related_files);
    insert_non_empty_vec(&mut map, "add_related_symbols", input.related_symbols);
    insert_non_empty_vec(&mut map, "add_parents", input.parents);
    insert_non_empty_vec(&mut map, "add_load_next", input.load_next);
    insert_non_empty_vec(&mut map, "add_related", input.related);
    insert_non_empty_vec(&mut map, "promote_learning_ids", input.promote_learnings);
    insert_opt_str(&mut map, "expected_revision", input.expected_revision);
    Ok((key, merge_json_reader(Value::Object(map), input.json_stdin, stdin)?))
}

fn build_memory_orphans_path(scope: Option<&str>) -> String {
    let mut qs = Vec::new();
    push_opt_qs_encoded(&mut qs, "scope", scope);
    if qs.is_empty() {
        "/api/v1/memories/orphans".to_string()
    } else {
        format!("/api/v1/memories/orphans?{}", qs.join("&"))
    }
}

pub async fn run_memory_action(
    home: &Path,
    ns: Option<&str>,
    session_id: Option<&str>,
    action: MemoryAction,
) -> Result<Value> {
    let ctx = DaemonCallCtx::new(home, ns, session_id);
    let mut stdin = std::io::stdin();
    match action {
        MemoryAction::Get { id_or_key } => {
            let encoded = super::encode_uri_path_segment(&id_or_key);
            let path = format!("/api/v1/memories/{}", encoded);
            ctx.call(None, None, Method::GET, &path, None).await
        }
        MemoryAction::Upsert(args) => {
            let (key, payload) = build_memory_upsert_payload(*args, &mut stdin)?;
            let encoded = super::encode_uri_path_segment(&key);
            let path = format!("/api/v1/memories/{}", encoded);
            ctx.call(None, None, Method::PUT, &path, Some(payload)).await
        }
        MemoryAction::Orphans { scope } => {
            let path = build_memory_orphans_path(scope.as_deref());
            ctx.call(scope.as_deref(), None, Method::GET, &path, None)
                .await
        }
        MemoryAction::Feedback {
            trace_id,
            outcome,
            notes,
            keys,
        } => {
            let mut m = Map::new();
            m.insert("trace_id".into(), trace_id.into());
            m.insert("outcome".into(), outcome.into());
            m.insert("notes".into(), notes.unwrap_or_default().into());
            insert_non_empty_vec(&mut m, "keys", keys);
            ctx.call(
                None,
                None,
                Method::POST,
                "/api/v1/memories/feedback",
                Some(Value::Object(m)),
            )
            .await
        }
        MemoryAction::Rebalance {
            dry_run,
            scope,
            plan_stdin,
        } => {
            let payload = build_rebalance_payload(dry_run, scope.clone(), plan_stdin, &mut stdin)?;
            ctx.call(
                scope.as_deref(),
                None,
                Method::POST,
                "/api/v1/memories/rebalance",
                Some(payload),
            )
            .await
        }
    }
}

fn build_rebalance_payload(
    dry_run: bool,
    scope: Option<String>,
    plan_stdin: bool,
    stdin: &mut dyn Read,
) -> Result<Value> {
    let mut m = Map::new();
    m.insert("dry_run".into(), Value::Bool(dry_run));
    insert_opt_str(&mut m, "scope", scope);
    let mut payload = merge_json_reader(Value::Object(m), plan_stdin, stdin)?;
    if plan_stdin {
        let has_groups = payload
            .get("groups")
            .and_then(Value::as_array)
            .is_some_and(|g| !g.is_empty());
        if !has_groups {
            anyhow::bail!(
                "--plan-stdin requires a non-empty \"groups\" array (omit --plan-stdin to run automatic flatten)"
            );
        }
    }
    // Explicit CLI `--dry-run` MUST take precedence over `"dry_run": false` in stdin (`S6_10`).
    if dry_run {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("dry_run".into(), Value::Bool(true));
        }
    }
    Ok(payload)
}
