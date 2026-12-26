use super::args::Commands;
use super::args_data::DataAction;
use super::args_ops::QueryAction;
use super::context::{
    build_data_put_batch_items, cli_user_actor, ensure_http_ok, print_pretty_json,
    read_data_put_input, CliCtx,
};
use crate::agent_cmds::{self, print_stdout_line};
use anyhow::Result;
use http::Method;
use kernel_core::space::ResolvedSpace;
use kernel_uds::UdsClient;
use serde_json::json;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;

struct DataPutFields {
    target: String,
    file: Option<PathBuf>,
    sql: Option<String>,
    format: Option<String>,
    pk: Vec<String>,
    title: Option<String>,
    description: Option<String>,
    note: Option<String>,
    derived_from: Vec<String>,
    workstream: Option<String>,
    encrypt: bool,
    scope: Option<String>,
    role: Option<String>,
    expected_revision: Option<String>,
    expected_version: Option<String>,
    resolve_conflicts: Vec<String>,
}

struct QuerySqlFields {
    sql: String,
    limit: usize,
    engine: Option<String>,
    assets: Vec<String>,
}

struct QueryMaterializeFields {
    sql: String,
    slug: Option<String>,
    title: Option<String>,
    virtual_path: Option<String>,
    min_rows: Option<usize>,
    expected_revision: Option<String>,
    resolve_conflicts: Vec<String>,
}

pub(crate) async fn dispatch(ctx: &CliCtx, cmd: Commands) -> Result<i32> {
    match cmd {
        Commands::Data { action } => run_data(ctx, action).await?,
        Commands::Query { action } => run_query(ctx, action).await?,
        _ => unreachable!("non-data command routed to dispatch_data"),
    }
    Ok(0)
}

async fn run_data(ctx: &CliCtx, action: DataAction) -> Result<()> {
    let mut stdin = std::io::stdin();
    let (body, scope_opt, raw_path_only) = build_data_request(action, &mut stdin)?;
    let val = agent_cmds::call_daemon_json(
        &ctx.home,
        agent_cmds::DaemonCallHeaders {
            space: ctx.space_ref(),
            scope: scope_opt.as_deref(),
            cwd: None,
            session_id: ctx.sid_ref(),
        },
        Method::POST,
        "/api/v1/data/manage",
        Some(body),
    )
    .await?;
    if raw_path_only {
        let lp = val.get("local_path").and_then(|v| v.as_str()).unwrap_or_default();
        print_stdout_line(lp);
    } else {
        print_pretty_json(&val)?;
    }
    Ok(())
}

fn build_data_put_body(
    fields: DataPutFields,
    stdin: &mut dyn Read,
) -> Result<(serde_json::Value, Option<String>, bool)> {
    let (path_str, content_str, content_b64) =
        read_data_put_input(fields.sql.is_some(), fields.file, stdin)?;
    let body = json!({
        "action": "put",
        "target": fields.target,
        "path": path_str,
        "content": content_str,
        "content_base64": content_b64,
        "sql": fields.sql,
        "format": fields.format,
        "pk": fields.pk,
        "title": fields.title,
        "description": fields.description,
        "note": fields.note,
        "derived_from": fields.derived_from,
        "workstream": fields.workstream,
        "encrypt": fields.encrypt,
        "scope": fields.scope,
        "role": fields.role,
        "expected_revision": fields.expected_revision,
        "expected_version": fields.expected_version,
        "resolve_conflicts": fields.resolve_conflicts,
    });
    Ok((body, fields.scope, false))
}

fn build_data_request(
    action: DataAction,
    stdin: &mut dyn Read,
) -> Result<(serde_json::Value, Option<String>, bool)> {
    match action {
        DataAction::Put { .. } | DataAction::PutBatch { .. } | DataAction::Resolve { .. } => {
            build_data_write_request(action, stdin)
        }
        _ => Ok(build_data_read_request(action)),
    }
}

fn build_data_write_request(
    action: DataAction,
    stdin: &mut dyn Read,
) -> Result<(serde_json::Value, Option<String>, bool)> {
    match action {
        DataAction::Put {
            target, file, sql, format, pk, title, description, note, derived_from, workstream,
            encrypt, scope, role, expected_revision, expected_version, resolve_conflicts,
        } => build_data_put_body(
            DataPutFields {
                target, file, sql, format, pk, title, description, note, derived_from, workstream,
                encrypt, scope, role, expected_revision, expected_version, resolve_conflicts,
            },
            stdin,
        ),
        DataAction::Resolve {
            target,
            keep,
            expected_revision,
            resolve_conflicts,
            note,
            workstream,
        } => Ok((
            json!({
                "action": "resolve",
                "target": target,
                "keep": keep,
                "expected_revision": expected_revision,
                "resolve_conflicts": resolve_conflicts,
                "note": note,
                "workstream": workstream,
            }),
            None,
            false,
        )),
        DataAction::PutBatch {
            manifest,
            items,
            workstream,
            scope,
        } => {
            let batch_items = build_data_put_batch_items(manifest, &items, stdin)?;
            Ok((
                json!({
                    "action": "put_batch",
                    "items": batch_items,
                    "workstream": workstream,
                    "scope": scope,
                }),
                scope,
                false,
            ))
        }
        _ => unreachable!("non-write data action routed to build_data_write_request"),
    }
}

fn build_data_read_request(action: DataAction) -> (serde_json::Value, Option<String>, bool) {
    match action {
        DataAction::Ls { target, workstream, scope } => (
            json!({ "action": "ls", "target": target, "workstream": workstream, "scope": scope }),
            scope,
            false,
        ),
        DataAction::Stat { target, workstream } => (
            json!({ "action": "stat", "target": target, "workstream": workstream }),
            None,
            false,
        ),
        DataAction::Head { target, version, limit, workstream } => (
            json!({
                "action": "head",
                "target": target,
                "version": version,
                "limit": limit,
                "workstream": workstream,
            }),
            None,
            false,
        ),
        DataAction::Get { target, version, materialize_path, workstream } => (
            json!({
                "action": "get",
                "target": target,
                "version": version,
                "workstream": workstream,
            }),
            None,
            materialize_path,
        ),
        DataAction::Diff { left, right, on, workstream } => (
            json!({
                "action": "diff",
                "target": left,
                "right_target": right,
                "on": on,
                "workstream": workstream,
            }),
            None,
            false,
        ),
        _ => unreachable!("non-read data action routed to build_data_read_request"),
    }
}

async fn run_query(ctx: &CliCtx, action: QueryAction) -> Result<()> {
    let resolved_ns = ctx.resolve_space()?;
    let client = ctx.uds_client(&resolved_ns.space);
    let online = client.healthz().await;
    let out = match action {
        QueryAction::Catalog => run_query_catalog(ctx, &client, online, &resolved_ns).await?,
        QueryAction::Sql {
            sql,
            limit,
            engine,
            assets,
        } => {
            run_query_sql(
                ctx,
                &client,
                online,
                &resolved_ns,
                QuerySqlFields {
                    sql,
                    limit,
                    engine,
                    assets,
                },
            )
            .await?
        }
        QueryAction::Materialize {
            sql,
            slug,
            title,
            virtual_path,
            min_rows,
            expected_revision,
            resolve_conflicts,
        } => {
            run_query_materialize(
                ctx,
                &client,
                online,
                &resolved_ns,
                QueryMaterializeFields {
                    sql,
                    slug,
                    title,
                    virtual_path,
                    min_rows,
                    expected_revision,
                    resolve_conflicts,
                },
            )
            .await?
        }
    };
    print_pretty_json(&out)
}

async fn run_query_catalog(
    ctx: &CliCtx,
    client: &UdsClient,
    online: bool,
    resolved_ns: &ResolvedSpace,
) -> Result<serde_json::Value> {
    if online {
        let (status, v) = client
            .request(Method::GET, "/api/v1/query/catalog", None, None, None)
            .await?;
        ensure_http_ok(status, &v, "query catalog failed")?;
        Ok(v)
    } else {
        let store = agent_cmds::open_cli_store(&ctx.home, resolved_ns)?;
        let cat = kernel_daemon::analytical::list_analytical_catalog(&store)?;
        Ok(json!({ "catalog": cat }))
    }
}

async fn run_query_sql(
    ctx: &CliCtx,
    client: &UdsClient,
    online: bool,
    resolved_ns: &ResolvedSpace,
    args: QuerySqlFields,
) -> Result<serde_json::Value> {
    if online {
        let (status, v) = client
            .request(
                Method::POST,
                "/api/v1/query",
                Some(json!({
                    "action": "query_sql",
                    "sql": args.sql,
                    "limit": args.limit,
                    "engine": args.engine,
                    "assets": args.assets,
                })),
                None,
                None,
            )
            .await?;
        ensure_http_ok(status, &v, "query failed")?;
        Ok(v)
    } else {
        let store = Arc::new(agent_cmds::open_cli_store(&ctx.home, resolved_ns)?);
        let state = kernel_daemon::state::AppState::new(store, 0)?;
        let req = kernel_daemon::analytical::UnifiedSqlRequest {
            sql: args.sql,
            limit: Some(args.limit),
            engine: args.engine,
            assets: args.assets,
            max_cloud_files: None,
        };
        let res = kernel_daemon::analytical::run_unified_sql(&state, &req).await?;
        Ok(serde_json::to_value(res)?)
    }
}

async fn run_query_materialize(
    ctx: &CliCtx,
    client: &UdsClient,
    online: bool,
    resolved_ns: &ResolvedSpace,
    args: QueryMaterializeFields,
) -> Result<serde_json::Value> {
    let assertions = match args.min_rows {
        Some(n) => json!([{ "type": "min_rows", "value": n }]),
        None => json!([]),
    };
    if online {
        let (status, v) = client
            .request(
                Method::POST,
                "/api/v1/query",
                Some(json!({
                    "action": "materialize",
                    "sql": args.sql,
                    "slug": args.slug,
                    "title": args.title,
                    "virtual_path": args.virtual_path,
                    "assertions": assertions,
                    "expected_revision": args.expected_revision,
                    "resolve_conflicts": args.resolve_conflicts,
                })),
                None,
                None,
            )
            .await?;
        ensure_http_ok(status, &v, "materialize failed")?;
        Ok(v)
    } else {
        let store = Arc::new(agent_cmds::open_cli_store(&ctx.home, resolved_ns)?);
        let state = kernel_daemon::state::AppState::new(store, 0)?;
        let req = kernel_daemon::analytical::MaterializeRequest {
            sql: args.sql,
            slug: args.slug,
            title: args.title,
            virtual_path: args.virtual_path,
            assertions,
            expected_revision: args.expected_revision,
            resolve_conflicts: args.resolve_conflicts,
            ..Default::default()
        };
        let rep = kernel_daemon::analytical::materialize_and_verify(
            &state,
            cli_user_actor(None),
            kernel_core::branding::DEFAULT_SCOPE_ID,
            &req,
        )
        .await?;
        Ok(serde_json::to_value(rep)?)
    }
}
