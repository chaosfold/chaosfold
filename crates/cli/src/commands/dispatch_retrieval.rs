use super::args::Commands;
use super::args_ops::DreamAction;
use super::context::{
    cli_user_actor, current_cwd_string, encode_uri_path_segment, ensure_http_ok, print_pretty_json,
    resolve_cli_fs_path, CliCtx,
};
use crate::agent_cmds::{self, print_stdout_line};
use anyhow::Result;
use http::Method;
use kernel_core::scope::build_scope_filter;
use kernel_core::space::ResolvedSpace;
use kernel_daemon::dream::{abort_dream, dream_status, prepare_dream};
use kernel_daemon::state::AppState;
use kernel_search::{LocateRequest, LocateResponse, NavigateRequest, Retriever, WhiteBoxRetriever};
use kernel_uds::UdsClient;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

struct NavigateArgs {
    start_ids: Vec<String>,
    depth: Option<u8>,
    include_inactive: bool,
    include_all_children: bool,
    scope: Option<String>,
    full: bool,
}

struct LocateArgs {
    query: Option<String>,
    file: Option<String>,
    symbol: Option<String>,
    pattern_key: Option<String>,
    asset_uri: Option<String>,
    scopes: Vec<String>,
    project_scope: Option<String>,
    from: Option<String>,
    to: Option<String>,
    tz_offset: Option<i32>,
    limit: usize,
    full: bool,
}

pub(crate) async fn dispatch(ctx: &CliCtx, cmd: Commands) -> Result<i32> {
    match cmd {
        Commands::Navigate {
            start_ids,
            depth,
            include_inactive,
            include_all_children,
            scope,
            full,
        } => {
            run_navigate(
                ctx,
                NavigateArgs {
                    start_ids,
                    depth,
                    include_inactive,
                    include_all_children,
                    scope,
                    full,
                },
            )
            .await?;
        }
        Commands::Locate {
            query,
            file,
            symbol,
            pattern_key,
            asset_uri,
            scopes,
            project_scope,
            from,
            to,
            tz_offset,
            limit,
            full,
        } => {
            run_locate(
                ctx,
                LocateArgs {
                    query,
                    file,
                    symbol,
                    pattern_key,
                    asset_uri,
                    scopes,
                    project_scope,
                    from,
                    to,
                    tz_offset,
                    limit,
                    full,
                },
            )
            .await?;
        }
        Commands::IngestTranscript {
            path,
            host,
            workstream_id,
            cwd,
        } => run_ingest_transcript(ctx, path, host, workstream_id, cwd).await?,
        Commands::PurgeTranscript { session_id } => run_purge_transcript(ctx, session_id).await?,
        Commands::Dream { action } => run_dream(ctx, action).await?,
        _ => unreachable!("non-retrieval command routed to dispatch_retrieval"),
    }
    Ok(0)
}

async fn run_navigate(ctx: &CliCtx, args: NavigateArgs) -> Result<()> {
    let resolved_ns = ctx.resolve_space()?;
    let client = ctx.uds_client(&resolved_ns.space);
    let out = if client.healthz().await {
        let sid = agent_cmds::resolve_cli_session_id(ctx.sid_ref());
        let cwd = current_cwd_string();
        let body = json!({
            "start_ids": args.start_ids,
            "depth": args.depth,
            "include_inactive": args.include_inactive,
            "include_all_children": args.include_all_children,
            "scope": args.scope.as_deref().unwrap_or("all"),
            "session_id": sid,
        });
        let req_client = client.with_cwd(&cwd);
        let (status, val) = req_client
            .request(Method::POST, "/api/v1/memories/navigate", Some(body), sid.as_deref(), None)
            .await?;
        ensure_http_ok(status, &val, "navigate failed")?;
        val
    } else {
        let store = agent_cmds::open_cli_store(&ctx.home, &resolved_ns)?;
        let scope_filter = args.scope.as_deref().map(|s| {
            store.resolve_scope_filter(build_scope_filter(
                s,
                store.config().scope_mode,
                Some(s),
            ))
        });
        let ret = WhiteBoxRetriever::new(&store);
        let nav_req = NavigateRequest {
            start_ids: args.start_ids,
            depth: args.depth,
            include_inactive: args.include_inactive,
            include_all_children: args.include_all_children,
            scope: scope_filter,
            ..Default::default()
        };
        serde_json::to_value(ret.navigate(nav_req)?)?
    };
    if args.full {
        print_pretty_json(&out)?;
    } else {
        let active_scope = std::env::current_dir()
            .ok()
            .map(|cwd| kernel_core::scope::resolve_project_scope(&cwd, None).scope_id);
        let compact = agent_cmds::compact_navigate_value(out, active_scope.as_deref());
        print_stdout_line(&serde_json::to_string(&compact)?);
    }
    Ok(())
}

async fn run_locate(ctx: &CliCtx, args: LocateArgs) -> Result<()> {
    let resolved_ns = ctx.resolve_space()?;
    let client = ctx.uds_client(&resolved_ns.space);
    let full = args.full;
    let out = if client.healthz().await {
        locate_via_daemon(ctx, &client, &args).await?
    } else {
        locate_offline(ctx, &resolved_ns, args)?
    };
    if full {
        print_pretty_json(&out)?;
    } else {
        print_stdout_line(&serde_json::to_string(&agent_cmds::compact_locate_value(out))?);
    }
    Ok(())
}

async fn locate_via_daemon(
    ctx: &CliCtx,
    client: &UdsClient,
    args: &LocateArgs,
) -> Result<serde_json::Value> {
    let sid = agent_cmds::resolve_cli_session_id(ctx.sid_ref());
    let cwd = current_cwd_string();
    let body = json!({
        "query": args.query,
        "file": args.file,
        "symbol": args.symbol,
        "pattern_key": args.pattern_key,
        "asset_uri": args.asset_uri,
        "scopes": args.scopes,
        "limit": args.limit,
        "scope": args.project_scope.as_deref().unwrap_or("all"),
        "from": args.from,
        "to": args.to,
        "tz_offset": args.tz_offset,
        "session_id": sid,
    });
    let req_client = client.clone().with_cwd(&cwd);
    let (status, val) = req_client
        .request(Method::POST, "/api/v1/memories/locate", Some(body), sid.as_deref(), None)
        .await?;
    ensure_http_ok(status, &val, "locate failed")?;
    Ok(val)
}

fn parse_locate_date_bounds(
    from: Option<&str>,
    to: Option<&str>,
    tz_offset: Option<i32>,
) -> Result<(Option<String>, Option<String>)> {
    if from.is_none() && to.is_none() {
        return Ok((None, None));
    }
    let tz = tz_offset.unwrap_or_else(kernel_store::daily::default_local_tz_offset_minutes);
    let f_raw = from.map(str::trim).unwrap_or("");
    let t_raw = to.map(str::trim).unwrap_or("");
    let spec = match (f_raw.is_empty(), t_raw.is_empty()) {
        (false, false) => format!("{}..{}", f_raw, t_raw),
        (false, true) => format!("{}..today", f_raw),
        (true, false) => format!("2000-01-01..{}", t_raw),
        (true, true) => String::new(),
    };
    if spec.is_empty() {
        return Ok((None, None));
    }
    let (fd, td) = kernel_store::daily::resolve_date_spec(&spec, tz, chrono::Utc::now())?;
    let (u_start, u_end) = kernel_store::daily::local_date_bounds_utc(&fd, &td, tz)?;
    Ok((
        (!f_raw.is_empty()).then_some(u_start),
        (!t_raw.is_empty()).then_some(u_end),
    ))
}

fn record_recalled_conceptual_hits(
    store: &kernel_store::Store,
    explicit_sid: Option<&str>,
    resp: &LocateResponse,
) {
    let g = store.graph();
    let conceptual_keys: Vec<String> = resp
        .hits
        .iter()
        .filter(|h| {
            g.nodes_by_key
                .get(&h.key)
                .map(|n| n.freshness_profile == "conceptual")
                .unwrap_or(false)
        })
        .map(|h| h.key.clone())
        .collect();
    if !conceptual_keys.is_empty() {
        let cwd = current_cwd_string();
        let sid_owned = agent_cmds::resolve_cli_session_id(explicit_sid);
        let _ = store.record_session_recalled_conceptual(
            sid_owned.as_deref(),
            (!cwd.is_empty()).then_some(cwd.as_str()),
            &conceptual_keys,
        );
    }
}

fn locate_offline(
    ctx: &CliCtx,
    resolved_ns: &ResolvedSpace,
    args: LocateArgs,
) -> Result<serde_json::Value> {
    let store = agent_cmds::open_cli_store(&ctx.home, resolved_ns)?;
    let scope_filter = args.project_scope.as_deref().map(|s| {
        store.resolve_scope_filter(build_scope_filter(
            s,
            store.config().scope_mode,
            Some(s),
        ))
    });
    let (from_ts, to_ts) =
        parse_locate_date_bounds(args.from.as_deref(), args.to.as_deref(), args.tz_offset)?;
    let ret = WhiteBoxRetriever::new(&store);
    let loc_req = LocateRequest {
        query: args.query,
        file: args.file,
        symbol: args.symbol,
        pattern_key: args.pattern_key,
        asset_uri: args.asset_uri,
        scopes: args.scopes,
        limit: Some(args.limit),
        scope: scope_filter,
        from_ts,
        to_ts,
        session_id: ctx.session_id.clone(),
        ..Default::default()
    };
    let resp = ret.locate(loc_req)?;
    record_recalled_conceptual_hits(&store, ctx.sid_ref(), &resp);
    Ok(serde_json::to_value(resp)?)
}

async fn run_ingest_transcript(
    ctx: &CliCtx,
    path: PathBuf,
    host: String,
    workstream_id: Option<String>,
    cwd: String,
) -> Result<()> {
    let session_id = ctx.session_id.clone();
    let resolved_path = resolve_cli_fs_path(path)?;
    let resolved_ns = ctx.resolve_space()?;
    let client = ctx.uds_client(&resolved_ns.space);
    let out = if client.healthz().await {
        let (status, val) = client
            .request(
                Method::POST,
                "/api/v1/transcripts/ingest",
                Some(json!({
                    "path": resolved_path,
                    "host": host,
                    "session_id": session_id,
                    "workstream_id": workstream_id,
                    "cwd": cwd,
                    "repo_root": cwd,
                })),
                None,
                None,
            )
            .await?;
        ensure_http_ok(status, &val, "ingest-transcript failed")?;
        val
    } else {
        let store = agent_cmds::open_cli_store(&ctx.home, &resolved_ns)?;
        let actor = cli_user_actor(session_id.clone());
        let report = store.ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &resolved_path, host_hint: &host, session_id_override: session_id.as_deref(), workstream_id: workstream_id.as_deref(), cwd: &cwd, repo_root: &cwd, actor })?;
        serde_json::to_value(report)?
    };
    print_pretty_json(&out)
}

async fn run_purge_transcript(ctx: &CliCtx, session_id: String) -> Result<()> {
    let resolved_ns = ctx.resolve_space()?;
    let client = ctx.uds_client(&resolved_ns.space);
    let out = if client.healthz().await {
        let encoded_sid = encode_uri_path_segment(&session_id);
        let (status, val) = client
            .request(
                Method::DELETE,
                &format!("/api/v1/transcripts/{}", encoded_sid),
                None,
                None,
                None,
            )
            .await?;
        ensure_http_ok(status, &val, "purge-transcript failed")?;
        val
    } else {
        let store = agent_cmds::open_cli_store(&ctx.home, &resolved_ns)?;
        let report = kernel_daemon::data_plane::purge_transcript_session_with_remote(
            &store,
            &session_id,
            cli_user_actor(None),
        )
        .await?;
        serde_json::to_value(report)?
    };
    print_pretty_json(&out)
}

async fn run_dream(ctx: &CliCtx, action: DreamAction) -> Result<()> {
    let resolved_ns = ctx.resolve_space()?;
    let client = ctx.uds_client(&resolved_ns.space);
    let out = if client.healthz().await {
        let body = build_dream_daemon_body(ctx, action)?;
        let (status, val) = client
            .request(Method::POST, "/api/v1/dream/manage", Some(body), None, None)
            .await?;
        ensure_http_ok(status, &val, "dream operation failed")?;
        val
    } else {
        run_dream_offline(ctx, &resolved_ns, action)?
    };
    print_pretty_json(&out)
}

fn build_dream_daemon_body(ctx: &CliCtx, action: DreamAction) -> Result<serde_json::Value> {
    let body = match action {
        DreamAction::Status => json!({ "action": "status" }),
        DreamAction::Probe => json!({ "action": "probe" }),
        DreamAction::Prepare {
            executor,
            force,
            max_chars,
        } => json!({
            "action": "prepare",
            "executor": executor,
            "force": force,
            "max_chars": max_chars,
        }),
        DreamAction::Complete {
            run_id,
            notes,
            json_stdin,
        } => {
            let mut stdin = std::io::stdin();
            let mut map = serde_json::Map::new();
            map.insert("action".into(), json!("complete"));
            if let Some(id) = run_id {
                map.insert("run_id".into(), json!(id));
            }
            if let Some(note) = notes {
                map.insert("notes".into(), json!(note));
            }
            agent_cmds::merge_json_reader(serde_json::Value::Object(map), json_stdin, &mut stdin)?
        }
        DreamAction::Abort { run_id, notes } => json!({
            "action": "abort",
            "run_id": run_id,
            "notes": notes,
        }),
        DreamAction::ReadTranscript {
            session_id,
            from_turn,
            limit,
        } => json!({
            "action": "read_transcript",
            "session_id": session_id,
            "from_turn": from_turn,
            "limit": limit,
        }),
        DreamAction::SearchTranscripts { query, limit } => json!({
            "action": "search_transcripts",
            "query": query,
            "session_id": ctx.session_id,
            "limit": limit,
        }),
    };
    Ok(body)
}

fn run_dream_offline(
    ctx: &CliCtx,
    resolved_ns: &ResolvedSpace,
    action: DreamAction,
) -> Result<serde_json::Value> {
    let store = Arc::new(agent_cmds::open_cli_store(&ctx.home, resolved_ns)?);
    let state = AppState::new(store, 0)?;
    let actor = cli_user_actor(None);
    match action {
        DreamAction::Status => Ok(serde_json::to_value(dream_status(&state)?)?),
        DreamAction::Probe => Ok(json!({
            "runners": kernel_daemon::auto_dream::probe_system_headless_runners(),
        })),
        DreamAction::Prepare {
            executor,
            force,
            max_chars,
        } => prepare_dream(&state, actor, &executor, force, max_chars),
        DreamAction::Abort { run_id, notes } => abort_dream(&state, actor, &run_id, &notes),
        DreamAction::Complete { .. }
        | DreamAction::ReadTranscript { .. }
        | DreamAction::SearchTranscripts { .. } => Err(anyhow::anyhow!(
            "daemon is not running; start `{} serve` to run dream complete/read-transcript/search-transcripts",
            kernel_core::branding::CLI_BIN
        )),
    }
}
