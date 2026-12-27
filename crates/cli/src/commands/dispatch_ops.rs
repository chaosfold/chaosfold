use super::args::Commands;
use super::args_ops::{EvalAction, ScopeAction, SpaceAction};
use super::context::{cli_user_actor, ensure_http_ok, print_pretty_json, resolve_cli_fs_path, CliCtx};
use crate::agent_cmds;
use anyhow::Result;
use http::Method;
use kernel_core::branding::DEFAULT_SPACE_ID;
use kernel_core::config::Config;
use kernel_core::scope::{build_scope_filter, resolve_project_scope, ScopeFilter};
use kernel_core::space::{
    list_space_configs, resolve_space, resolve_space_paths, validate_space_id,
    validate_space_layouts, ResolvedSpace,
};
use kernel_uds::UdsClient;
use serde_json::json;

struct SpaceInitArgs {
    name: String,
    label: Option<String>,
    root_dir: Option<String>,
    memory_dir: Option<String>,
    data_dir: Option<String>,
    credentials_file: Option<String>,
    git_remotes: Vec<String>,
    paths: Vec<String>,
    priority: Option<i32>,
}

struct EvalListArgs {
    query: Option<String>,
    status: Option<String>,
    tag: Option<String>,
    source_memory: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
    scope: Option<String>,
}

struct EvalUpdateArgs {
    case_id: String,
    question: Option<String>,
    answer: Option<String>,
    required_facts: Vec<String>,
    forbidden_facts: Vec<String>,
    retire_claims: Vec<String>,
    source_memory_ids: Vec<String>,
    tags: Vec<String>,
    status: Option<String>,
    json_stdin: bool,
}

struct EvalRecordArgs {
    case_id: String,
    question: String,
    answer: String,
    required_facts: Vec<String>,
    forbidden_facts: Vec<String>,
    source_memory_ids: Vec<String>,
    tags: Vec<String>,
    status: Option<String>,
    scope: Option<String>,
}

pub(crate) async fn dispatch(ctx: &CliCtx, cmd: Commands) -> Result<i32> {
    match cmd {
        Commands::Space { action } => run_space(ctx, action).await?,
        Commands::Scope { action } => return run_scope(ctx, action).await,
        Commands::Eval { action } => run_eval(ctx, action).await?,
        _ => unreachable!("non-ops command routed to dispatch_ops"),
    }
    Ok(0)
}

async fn run_space(ctx: &CliCtx, action: SpaceAction) -> Result<()> {
    let out = match action {
        SpaceAction::List => run_space_list(ctx).await?,
        SpaceAction::Resolve { path } => {
            let cfg = Config::load_strict(&ctx.home)?;
            let resolved = resolve_space(&ctx.home, &cfg, &path, ctx.space_ref())
                .map_err(|e| anyhow::anyhow!(e))?;
            serde_json::to_value(resolved)?
        }
        SpaceAction::Init {
            name,
            label,
            root_dir,
            memory_dir,
            data_dir,
            credentials_file,
            git_remotes,
            paths,
            priority,
        } => run_space_init(
            ctx,
            SpaceInitArgs {
                name,
                label,
                root_dir,
                memory_dir,
                data_dir,
                credentials_file,
                git_remotes,
                paths,
                priority,
            },
        )?,
    };
    print_pretty_json(&out)
}

async fn run_space_list(ctx: &CliCtx) -> Result<serde_json::Value> {
    let cfg = Config::load_strict(&ctx.home)?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let active_space = resolve_space(&ctx.home, &cfg, &cwd, ctx.space_ref())
        .map(|r| r.space)
        .unwrap_or_else(|_| DEFAULT_SPACE_ID.to_string());
    let client = ctx.uds_client(&active_space);
    if client.healthz().await {
        let (status, v) = client
            .request(Method::GET, "/api/v1/spaces", None, None, None)
            .await?;
        ensure_http_ok(status, &v, "space list failed")?;
        return Ok(v);
    }
    let listed = list_space_configs(&ctx.home, &cfg);
    let rows: Vec<serde_json::Value> = listed
        .into_iter()
        .map(|(id, p)| {
            let eff = cfg.effective_for_space(&id);
            let (git_remotes, paths) = cfg
                .spaces
                .get(&id)
                .map(|n| (n.git_remotes.clone(), n.paths.clone()))
                .unwrap_or_default();
            json!({
                "id": id,
                "label": p.label,
                "memory_dir": p.memory_dir,
                "data_dir": p.data_dir,
                "git_remotes": git_remotes,
                "paths": paths,
                "sync_enabled": eff.sync.enabled && eff.sync.backend != "none",
                "data_plane_mode": eff.data_plane.mode,
                "loaded": false,
            })
        })
        .collect();
    Ok(json!({
        "active_space": active_space,
        "spaces": rows,
    }))
}

fn normalize_space_init_dir(raw: String) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "~"
        || trimmed.starts_with("~/")
        || trimmed.starts_with("~\\")
    {
        return Ok(trimmed.to_string());
    }
    let resolved = resolve_cli_fs_path(std::path::PathBuf::from(trimmed))?;
    Ok(resolved.to_string_lossy().to_string())
}

fn run_space_init(ctx: &CliCtx, args: SpaceInitArgs) -> Result<serde_json::Value> {
    validate_space_id(&args.name).map_err(|e| anyhow::anyhow!(e))?;
    let mut cfg = Config::load_strict(&ctx.home)?;
    let mut entry = cfg.spaces.get(&args.name).cloned().unwrap_or_default();
    if let Some(l) = args.label {
        entry.label = l;
    }
    if let Some(r) = args.root_dir {
        entry.root_dir = normalize_space_init_dir(r)?;
    }
    if let Some(m) = args.memory_dir {
        entry.memory_dir = normalize_space_init_dir(m)?;
    }
    if let Some(d) = args.data_dir {
        entry.data_dir = normalize_space_init_dir(d)?;
    }
    if let Some(c) = args.credentials_file {
        entry.credentials_file = c;
    }
    if !args.git_remotes.is_empty() {
        entry.git_remotes = args.git_remotes;
    }
    if !args.paths.is_empty() {
        entry.paths = args.paths;
    }
    if let Some(p) = args.priority {
        entry.priority = p;
    }
    cfg.spaces.insert(args.name.clone(), entry);
    validate_space_layouts(&ctx.home, &cfg).map_err(|e| anyhow::anyhow!(e))?;
    let sp_paths =
        resolve_space_paths(&ctx.home, &cfg, &args.name).expect("inserted space must resolve");
    std::fs::create_dir_all(&sp_paths.memory_dir)?;
    std::fs::create_dir_all(&sp_paths.data_dir)?;
    cfg.save(&ctx.home)?;
    Ok(json!({ "ok": true, "space": sp_paths }))
}

async fn run_scope(ctx: &CliCtx, action: ScopeAction) -> Result<i32> {
    let resolved_ns = ctx.resolve_space()?;
    let client = ctx.uds_client(&resolved_ns.space);
    let out = match action {
        ScopeAction::Resolve { path, scope } => {
            serde_json::to_value(resolve_project_scope(&path, scope.as_deref()))?
        }
        ScopeAction::List => {
            if client.healthz().await {
                let (status, v) = client
                    .request(Method::GET, "/api/v1/scopes", None, None, None)
                    .await?;
                ensure_http_ok(status, &v, "scope list failed")?;
                v
            } else {
                let store = agent_cmds::open_cli_store(&ctx.home, &resolved_ns)?;
                json!({
                    "scopes": store.list_scopes()?,
                    "scope_mode": store.config().scope_mode,
                })
            }
        }
        ScopeAction::Merge { from, to } => {
            return run_scope_merge(ctx, &client, &resolved_ns, from, to).await;
        }
    };
    print_pretty_json(&out)?;
    Ok(0)
}

async fn run_scope_merge(
    ctx: &CliCtx,
    client: &UdsClient,
    resolved_ns: &ResolvedSpace,
    from: String,
    to: String,
) -> Result<i32> {
    if client.healthz().await {
        let (status, v) = client
            .request(
                Method::POST,
                "/api/v1/scopes/merge",
                Some(json!({ "from_scope": from, "to_scope": to })),
                None,
                None,
            )
            .await?;
        print_pretty_json(&v)?;
        return Ok(if status.is_success() { 0 } else { 1 });
    }
    let store = agent_cmds::open_cli_store(&ctx.home, resolved_ns)?;
    let merged = store.merge_scope(&from, &to, cli_user_actor(None))?;
    print_pretty_json(&merged)?;
    Ok(0)
}

async fn run_eval(ctx: &CliCtx, action: EvalAction) -> Result<()> {
    let resolved_ns = ctx.resolve_space()?;
    let client = ctx.uds_client(&resolved_ns.space);
    let out = match action {
        EvalAction::List {
            query, status, tag, source_memory, limit, offset, scope,
        } => {
            run_eval_list(
                ctx,
                &client,
                &resolved_ns,
                EvalListArgs { query, status, tag, source_memory, limit, offset, scope },
            )
            .await?
        }
        EvalAction::Get { case_id } => {
            agent_cmds::call_daemon_json(
                &ctx.home,
                agent_cmds::DaemonCallHeaders {
                    space: ctx.space_ref(),
                    scope: None,
                    cwd: None,
                    session_id: ctx.sid_ref(),
                },
                Method::POST,
                "/api/v1/evals/manage",
                Some(json!({ "action": "get", "case_id": case_id })),
            )
            .await?
        }
        EvalAction::Update {
            case_id, question, answer, required_facts, forbidden_facts, retire_claims,
            source_memory_ids, tags, status, json_stdin,
        } => {
            run_eval_update(
                ctx,
                EvalUpdateArgs {
                    case_id, question, answer, required_facts, forbidden_facts, retire_claims,
                    source_memory_ids, tags, status, json_stdin,
                },
            )
            .await?
        }
        EvalAction::Record {
            case_id, question, answer, required_facts, forbidden_facts, source_memory_ids,
            tags, status, scope,
        } => {
            run_eval_record(
                ctx,
                &client,
                &resolved_ns,
                EvalRecordArgs {
                    case_id, question, answer, required_facts, forbidden_facts, source_memory_ids,
                    tags, status, scope,
                },
            )
            .await?
        }
    };
    print_pretty_json(&out)
}

async fn run_eval_list(
    ctx: &CliCtx,
    client: &UdsClient,
    resolved_ns: &ResolvedSpace,
    args: EvalListArgs,
) -> Result<serde_json::Value> {
    if client.healthz().await {
        let (status, v) = client
            .request(
                Method::POST,
                "/api/v1/evals/manage",
                Some(json!({
                    "action": "list",
                    "query": args.query,
                    "status": args.status,
                    "tag": args.tag,
                    "source_memory_id": args.source_memory,
                    "limit": args.limit,
                    "offset": args.offset,
                    "scope": args.scope.unwrap_or_else(|| "all".into()),
                })),
                None,
                None,
            )
            .await?;
        ensure_http_ok(status, &v, "eval list failed")?;
        return Ok(v);
    }
    let store = agent_cmds::open_cli_store(&ctx.home, resolved_ns)?;
    let filter = args
        .scope
        .as_deref()
        .map(|s| {
            store.resolve_scope_filter(build_scope_filter(
                s,
                store.config().scope_mode,
                Some(s),
            ))
        })
        .unwrap_or(ScopeFilter::All);
    let src_targets = store.resolve_memory_ref_targets(args.source_memory.as_deref());
    let lim = args.limit.unwrap_or(200);
    let off = args.offset.unwrap_or(0);
    let (cases, total) = store.search_eval_cases_filtered(&kernel_store::EvalSearchFilter { query: args.query.as_deref(), status: args.status.as_deref(), tag: args.tag.as_deref(), source_memory_keys: &src_targets, limit: lim, offset: off }, &filter)?;
    Ok(json!({
        "eval_cases": cases,
        "total": total,
        "truncated": off + cases.len() < total,
        "latest_runs": store.latest_eval_runs(200)?,
    }))
}

async fn run_eval_update(ctx: &CliCtx, args: EvalUpdateArgs) -> Result<serde_json::Value> {
    let mut stdin = std::io::stdin();
    let mut base = json!({
        "action": "update",
        "case_id": args.case_id,
        "question": args.question,
        "answer": args.answer,
        "retire_claims": args.retire_claims,
        "source_memory_ids": args.source_memory_ids,
        "tags": args.tags,
        "status": args.status,
    });
    if !args.required_facts.is_empty() {
        base["required_facts"] = json!(args.required_facts);
    }
    if !args.forbidden_facts.is_empty() {
        base["forbidden_facts"] = json!(args.forbidden_facts);
    }
    let payload = agent_cmds::merge_json_reader(base, args.json_stdin, &mut stdin)?;
    agent_cmds::call_daemon_json(
        &ctx.home,
        agent_cmds::DaemonCallHeaders {
            space: ctx.space_ref(),
            scope: None,
            cwd: None,
            session_id: ctx.sid_ref(),
        },
        Method::POST,
        "/api/v1/evals/manage",
        Some(payload),
    )
    .await
}

async fn run_eval_record(
    ctx: &CliCtx,
    client: &UdsClient,
    resolved_ns: &ResolvedSpace,
    args: EvalRecordArgs,
) -> Result<serde_json::Value> {
    if client.healthz().await {
        let body = json!({
            "action": "record",
            "case_id": args.case_id,
            "question": args.question,
            "answer": args.answer,
            "required_facts": args.required_facts,
            "forbidden_facts": args.forbidden_facts,
            "source_memory_ids": args.source_memory_ids,
            "tags": args.tags,
            "status": args.status,
            "scope": args.scope,
        });
        let (status, v) = client
            .request(Method::POST, "/api/v1/evals/manage", Some(body), None, None)
            .await?;
        ensure_http_ok(status, &v, "eval record failed")?;
        return Ok(v);
    }
    let store = agent_cmds::open_cli_store(&ctx.home, resolved_ns)?;
    let input = kernel_daemon::eval_app::RecordOrUpdateEvalInput {
        mode: kernel_daemon::eval_app::EvalUpsertMode::Record,
        case_id: args.case_id,
        question: Some(args.question),
        description: None,
        answer: Some(args.answer),
        required_facts: Some(args.required_facts),
        forbidden_facts: Some(args.forbidden_facts),
        source_memory_ids: args.source_memory_ids,
        tags: args.tags,
        status: args.status,
        retire_status: None,
        retire_claims: Vec::new(),
        diagnostics: None,
        scope: args.scope,
    };
    let saved = kernel_daemon::eval_app::record_or_update_eval_case(
        &store,
        cli_user_actor(None),
        kernel_core::branding::DEFAULT_SCOPE_ID,
        input,
    )
    .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    Ok(json!({ "ok": true, "eval_case": saved }))
}
