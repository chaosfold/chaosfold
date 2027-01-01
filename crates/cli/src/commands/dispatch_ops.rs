use super::args::Commands;
use super::args_ops::{EvalAction, ScopeAction, SpaceAction};
use super::context::{
    cli_user_actor, mark_offline_session_persisted, print_pretty_json, resolve_cli_fs_path,
    resolve_offline_scope_filter, CliCtx,
};
use crate::agent_cmds;
use anyhow::Result;
use http::Method;
use kernel_core::branding::DEFAULT_SPACE_ID;
use kernel_core::config::{Config, ConfigPath};
use kernel_core::scope::resolve_project_scope;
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
    clear_source_memories: bool,
    tags: Vec<String>,
    clear_tags: bool,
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
    kernel_core::space::reject_reserved_default_space(&cfg).map_err(anyhow::Error::msg)?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let active_space = resolve_space(&ctx.home, &cfg, &cwd, ctx.space_ref())
        .map(|r| r.space)
        .unwrap_or_else(|_| DEFAULT_SPACE_ID.to_string());
    let client = ctx.uds_client(&active_space);
    if matches!(
        client.probe_daemon_for_dispatch().await?,
        kernel_uds::DaemonDispatchState::Compatible
    ) {
        return client
            .request_ok(Method::GET, "/api/v1/spaces", None, None, None)
            .await;
    }
    let listed = list_space_configs(&ctx.home, &cfg);
    let rows: Vec<serde_json::Value> = listed
        .into_iter()
        .map(|(id, p)| {
            let eff = cfg.effective_for_space(&id);
            let (git_remotes, paths) = if id == DEFAULT_SPACE_ID {
                (Vec::new(), Vec::new())
            } else {
                cfg.spaces
                    .get(&id)
                    .map(|n| (n.git_remotes.clone(), n.paths.clone()))
                    .unwrap_or_default()
            };
            let creds = kernel_core::config::CredentialsFile::load_for_space(
                &ctx.home,
                &id,
                p.credentials_file.as_deref(),
            );
            let pause = kernel_sync::active_upgrade_pause_for_config(&p.memory_dir, &eff, &creds);
            let (upgrade_required, sync_paused_for_upgrade, reprobe_pending) = match pause {
                Some(st) => (Some(st.info), true, st.reprobe_pending),
                None => (None, false, false),
            };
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
                "upgrade_required": upgrade_required,
                "sync_paused_for_upgrade": sync_paused_for_upgrade,
                "reprobe_pending": reprobe_pending,
            })
        })
        .collect();
    Ok(json!({
        "active_space": active_space,
        "spaces": rows,
    }))
}

fn normalize_space_init_dir(raw: String) -> Result<ConfigPath> {
    let cp = ConfigPath::from(raw);
    if cp.is_empty() || cp.starts_with_tilde() {
        return Ok(ConfigPath::from(cp.trimmed().to_string()));
    }
    let resolved = resolve_cli_fs_path(std::path::PathBuf::from(cp.trimmed()))?;
    Ok(ConfigPath::from(resolved.to_string_lossy().to_string()))
}

fn run_space_init(ctx: &CliCtx, args: SpaceInitArgs) -> Result<serde_json::Value> {
    validate_space_id(&args.name).map_err(|e| anyhow::anyhow!(e))?;
    let norm_root = args.root_dir.map(normalize_space_init_dir).transpose()?;
    let norm_mem = args.memory_dir.map(normalize_space_init_dir).transpose()?;
    let norm_data = args.data_dir.map(normalize_space_init_dir).transpose()?;
    let sp_paths = Config::update_locked(&ctx.home, |cfg| -> Result<_> {
        let mut entry = cfg.spaces.get(&args.name).cloned().unwrap_or_default();
        if let Some(l) = args.label {
            entry.label = l;
        }
        if let Some(r) = norm_root {
            entry.root_dir = r;
        }
        if let Some(m) = norm_mem {
            entry.memory_dir = m;
        }
        if let Some(d) = norm_data {
            entry.data_dir = d;
        }
        if let Some(c) = args.credentials_file {
            entry.credentials_file = ConfigPath::from(c);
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
        validate_space_layouts(&ctx.home, cfg).map_err(|e| anyhow::anyhow!(e))?;
        let sp_paths =
            resolve_space_paths(&ctx.home, cfg, &args.name).expect("inserted space must resolve");
        std::fs::create_dir_all(&sp_paths.memory_dir)?;
        std::fs::create_dir_all(&sp_paths.data_dir)?;
        Ok(sp_paths)
    })?;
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
            if matches!(
                client.probe_daemon_for_dispatch().await?,
                kernel_uds::DaemonDispatchState::Compatible
            ) {
                client
                    .request_ok(Method::GET, "/api/v1/scopes", None, None, None)
                    .await?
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
    if matches!(
        client.probe_daemon_for_dispatch().await?,
        kernel_uds::DaemonDispatchState::Compatible
    ) {
        let (status, v) = client
            .request_raw(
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
    let out = match action {
        EvalAction::List {
            query, status, tag, source_memory, limit, offset, scope,
        } => {
            run_eval_list(
                ctx,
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
            source_memory_ids, clear_source_memories, tags, clear_tags, status, json_stdin,
        } => {
            run_eval_update(
                ctx,
                EvalUpdateArgs {
                    case_id, question, answer, required_facts, forbidden_facts, retire_claims,
                    source_memory_ids, clear_source_memories, tags, clear_tags, status, json_stdin,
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
    resolved_ns: &ResolvedSpace,
    args: EvalListArgs,
) -> Result<serde_json::Value> {
    let (client, sid, _, _) = ctx.context_client(&resolved_ns.space, args.scope.as_deref());
    if matches!(
        client.probe_daemon_for_dispatch().await?,
        kernel_uds::DaemonDispatchState::Compatible
    ) {
        return client
            .request_ok(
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
                sid.as_deref(),
                None,
            )
            .await;
    }
    let store = agent_cmds::open_cli_store(&ctx.home, resolved_ns)?;
    let filter = resolve_offline_scope_filter(&store, args.scope.as_deref(), true);
    let src_targets = store.resolve_memory_ref_targets(args.source_memory.as_deref());
    let lim = args.limit.unwrap_or(50).clamp(1, 500);
    let off = args.offset.unwrap_or(0);
    let (cases, total) = store.search_eval_cases_filtered(
        &kernel_store::EvalSearchFilter {
            query: args.query.as_deref(),
            status: args.status.as_deref(),
            tag: args.tag.as_deref(),
            source_memory_keys: &src_targets,
            limit: lim,
            offset: off,
        },
        &filter,
    )?;
    let case_ids: Vec<String> = cases.iter().map(|c| c.case_id.clone()).collect();
    let latest_runs = store.latest_eval_runs_for_cases(&case_ids)?;
    Ok(json!({
        "eval_cases": cases,
        "total": total,
        "limit": lim,
        "offset": off,
        "truncated": off + cases.len() < total,
        "latest_runs": latest_runs,
    }))
}

async fn run_eval_update(ctx: &CliCtx, args: EvalUpdateArgs) -> Result<serde_json::Value> {
    let mut stdin = std::io::stdin();
    let mut base = json!({
        "action": "update",
        "case_id": args.case_id,
    });
    if let Some(q) = args.question {
        base["question"] = json!(q);
    }
    if let Some(a) = args.answer {
        base["answer"] = json!(a);
    }
    if let Some(st) = args.status {
        base["status"] = json!(st);
    }
    if !args.required_facts.is_empty() {
        base["required_facts"] = json!(args.required_facts);
    }
    if !args.forbidden_facts.is_empty() {
        base["forbidden_facts"] = json!(args.forbidden_facts);
    }
    if !args.retire_claims.is_empty() {
        base["retire_claims"] = json!(args.retire_claims);
    }
    if !args.source_memory_ids.is_empty() {
        base["source_memory_ids"] = json!(args.source_memory_ids);
    }
    if args.clear_source_memories {
        base["clear_source_memory_ids"] = json!(true);
    }
    if !args.tags.is_empty() {
        base["tags"] = json!(args.tags);
    }
    if args.clear_tags {
        base["clear_tags"] = json!(true);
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
    resolved_ns: &ResolvedSpace,
    args: EvalRecordArgs,
) -> Result<serde_json::Value> {
    let (client, sid, active_scope, cwd) =
        ctx.context_client(&resolved_ns.space, args.scope.as_deref());
    if matches!(
        client.probe_daemon_for_dispatch().await?,
        kernel_uds::DaemonDispatchState::Compatible
    ) {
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
        return client
            .request_ok(
                Method::POST,
                "/api/v1/evals/manage",
                Some(body),
                sid.as_deref(),
                None,
            )
            .await;
    }
    let store = agent_cmds::open_cli_store(&ctx.home, resolved_ns)?;
    let canonical_scope = store.resolve_canonical_scope(&active_scope);
    let input = kernel_daemon::eval_app::RecordOrUpdateEvalInput {
        mode: kernel_daemon::eval_app::EvalUpsertMode::Record,
        case_id: args.case_id,
        question: Some(args.question),
        description: None,
        answer: Some(args.answer),
        required_facts: Some(args.required_facts),
        forbidden_facts: Some(args.forbidden_facts),
        source_memory_ids: args.source_memory_ids,
        clear_source_memory_ids: false,
        tags: args.tags,
        clear_tags: false,
        status: args.status,
        retire_status: None,
        retire_claims: Vec::new(),
        diagnostics: None,
        scope: args.scope,
        expected_revision: None,
    };
    let saved = kernel_daemon::eval_app::record_or_update_eval_case(
        &store,
        cli_user_actor(sid.clone()),
        &canonical_scope,
        input,
    )
    .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    mark_offline_session_persisted(&store, sid.as_deref(), &cwd);
    Ok(json!({ "ok": true, "eval_case": saved }))
}
