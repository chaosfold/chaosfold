use super::args::Commands;
use super::args_data::DataAction;
use super::args_ops::QueryAction;
use super::context::{
    build_data_put_batch_items, cli_user_actor, mark_offline_session_persisted, print_pretty_json,
    read_data_put_input, CliCtx,
};
use crate::agent_cmds::{self, try_print_stdout_line};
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
    clear_derived_from: bool,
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
        try_print_stdout_line(lp)?;
    } else {
        print_pretty_json(&val)?;
    }
    Ok(())
}

fn build_data_put_body(
    fields: DataPutFields,
    stdin: &mut dyn Read,
) -> Result<(serde_json::Value, Option<String>, bool)> {
    if fields.clear_derived_from && !fields.derived_from.is_empty() {
        anyhow::bail!("--clear-derived-from cannot be combined with --derived-from");
    }
    let derived_from_opt: Option<Vec<String>> = if fields.clear_derived_from {
        Some(Vec::new())
    } else if !fields.derived_from.is_empty() {
        Some(fields.derived_from)
    } else {
        None
    };
    let (path_str, content_str, content_b64) =
        read_data_put_input(fields.sql.is_some(), fields.file, stdin)?;
    let mut body = json!({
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
        "workstream": fields.workstream,
        "encrypt": fields.encrypt,
        "scope": fields.scope,
        "role": fields.role,
        "expected_revision": fields.expected_revision,
        "expected_version": fields.expected_version,
        "resolve_conflicts": fields.resolve_conflicts,
    });
    if let Some(derived) = derived_from_opt {
        body["derived_from"] = json!(derived);
    }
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
            target, file, sql, format, pk, title, description, note, derived_from,
            clear_derived_from, workstream, encrypt, scope, role, expected_revision,
            expected_version, resolve_conflicts,
        } => build_data_put_body(
            DataPutFields {
                target, file, sql, format, pk, title, description, note, derived_from,
                clear_derived_from, workstream, encrypt, scope, role, expected_revision,
                expected_version, resolve_conflicts,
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
    let online = matches!(
        client.probe_daemon_for_dispatch().await?,
        kernel_uds::DaemonDispatchState::Compatible
    );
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
        client
            .request_ok(Method::GET, "/api/v1/query/catalog", None, None, None)
            .await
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
        client
            .request_ok(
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
            .await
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
    _client: &UdsClient,
    online: bool,
    resolved_ns: &ResolvedSpace,
    args: QueryMaterializeFields,
) -> Result<serde_json::Value> {
    let assertions = match args.min_rows {
        Some(n) => json!([{ "type": "min_rows", "value": n }]),
        None => json!([]),
    };
    let (scoped_client, sid, active_scope, cwd) = ctx.context_client(&resolved_ns.space, None);
    if online {
        scoped_client
            .request_ok(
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
                sid.as_deref(),
                None,
            )
            .await
    } else {
        let store = Arc::new(agent_cmds::open_cli_store(&ctx.home, resolved_ns)?);
        let canonical_scope = store.resolve_canonical_scope(&active_scope);
        let state = kernel_daemon::state::AppState::new(store.clone(), 0)?;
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
            cli_user_actor(sid.clone()),
            &canonical_scope,
            &req,
        )
        .await?;
        mark_offline_session_persisted(&store, sid.as_deref(), &cwd);
        Ok(serde_json::to_value(rep)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_fields(derived_from: Vec<String>, clear_derived_from: bool) -> DataPutFields {
        DataPutFields {
            target: "@ws/metrics".into(),
            file: None,
            sql: Some("SELECT 1".into()),
            format: None,
            pk: vec![],
            title: None,
            description: None,
            note: None,
            derived_from,
            clear_derived_from,
            workstream: None,
            encrypt: false,
            scope: None,
            role: None,
            expected_revision: None,
            expected_version: None,
            resolve_conflicts: vec![],
        }
    }

    #[test]
    fn data_put_body_omits_derived_from_by_default_and_clears_explicitly() {
        let mut empty = std::io::empty();
        let (omit_body, _, _) = build_data_put_body(mk_fields(vec![], false), &mut empty).unwrap();
        assert!(omit_body.get("derived_from").is_none());

        let (set_body, _, _) =
            build_data_put_body(mk_fields(vec!["data://shared/a/b@v1".into()], false), &mut empty)
                .unwrap();
        assert_eq!(set_body["derived_from"], json!(["data://shared/a/b@v1"]));

        let (clear_body, _, _) = build_data_put_body(mk_fields(vec![], true), &mut empty).unwrap();
        assert_eq!(clear_body["derived_from"], json!([]));

        let err = build_data_put_body(
            mk_fields(vec!["data://shared/a/b@v1".into()], true),
            &mut empty,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("--clear-derived-from"));
    }
}
