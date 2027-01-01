use super::args::Commands;
use super::context::{
    empty_hook_decision, format_ui_base_url, format_ui_pair_url_with_explicit, open_browser_url,
    print_pretty_json, CliCtx,
};
use crate::agent_cmds::{self, try_print_stdout_line};
use crate::{demo, remote_cmds, vault_cmds};
use anyhow::Result;
use http::Method;
use kernel_core::scope::resolve_project_scope;
use kernel_hooks::{format_host_hook_stdout, parse_host_hook_stdin, HookDaemonDecision, HookEventKind, HostKind};
use kernel_uds::UdsClient;
use serde_json::json;
use std::io::Read;
use std::path::Path;

pub(crate) async fn dispatch(ctx: &CliCtx, cmd: Commands) -> Result<i32> {
    match cmd {
        Commands::Serve {
            http_port,
            ui_dir,
            restart_if_running,
        } => {
            if restart_if_running {
                run_restart_if_running(&ctx.home).await?;
            } else if let Err(err) =
                kernel_daemon::run_daemon_with_ui(&ctx.home, http_port, ui_dir.as_deref()).await
            {
                if err
                    .chain()
                    .any(|e| e.downcast_ref::<kernel_daemon::DaemonInstanceLockContendedError>().is_some())
                {
                    eprintln!("Error: {err}");
                    return Ok(kernel_core::protocol::DAEMON_LOCK_CONTENTION_EXIT_CODE);
                }
                return Err(err);
            }
        }
        Commands::Demo {
            port,
            no_open,
            seed_only,
        } => {
            demo::run_demo_command(port, no_open, seed_only).await?;
        }
        Commands::Ui { open, host } => run_ui(ctx, open, host).await?,
        Commands::Remote { action } => {
            remote_cmds::run_remote_action(&ctx.home, ctx.space_ref(), action).await?;
        }
        Commands::Status => run_status(ctx).await?,
        Commands::Hook { host, event, scope } => run_hook(ctx, host, event, scope).await?,
        Commands::Doctor => return run_doctor(ctx).await,
        Commands::History { entity_id, limit } => run_history(ctx, entity_id, limit).await?,
        Commands::Export(args) => {
            let resolved_ns = ctx.resolve_space()?;
            vault_cmds::run_export_command(&ctx.home, &resolved_ns, args).await?;
        }
        Commands::Import(args) => {
            let resolved_ns = ctx.resolve_space()?;
            let (client, sid, _, _) =
                ctx.context_client(&resolved_ns.space, args.scope_id.as_deref());
            vault_cmds::run_import_command_with_client(client, sid.as_deref(), args).await?;
        }
        _ => unreachable!("non-core command routed to dispatch_core"),
    }
    Ok(0)
}

async fn run_restart_if_running(home: &Path) -> Result<()> {
    let home_buf = home.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let startup_lock = kernel_uds::lock_daemon_startup(&home_buf)?;
        match kernel_uds::stop_running_daemon_for_upgrade_with_timeout(
            &home_buf,
            std::time::Duration::from_secs(10),
        )? {
            kernel_uds::StopDaemonOutcome::NotRunning => return Ok(()),
            kernel_uds::StopDaemonOutcome::Stopped
            | kernel_uds::StopDaemonOutcome::ShutdownAcknowledgedLockHeld => {}
        }
        let exe = std::env::current_exe()?;
        let expected = (
            kernel_core::branding::APP_VERSION,
            kernel_core::branding::BUILD_GIT_SHA,
        );
        if !crate::updater::restart_updated_daemon_with_deadline_locked(
            &home_buf,
            &exe,
            Some(expected),
            kernel_uds::daemon_start_timeout(),
            25,
            &startup_lock,
        ) {
            anyhow::bail!(
                "stopped previous daemon, but replacement daemon did not become healthy with expected release {} ({})",
                expected.0,
                expected.1
            );
        }
        Ok(())
    })
    .await?
}

async fn request_ui_pair_info(client: &kernel_uds::UdsClient) -> Result<(u64, String)> {
    let pair_resp = client
        .request_ok(
            Method::POST,
            "/api/v1/auth/pair",
            Some(json!({ "ttl_secs": 60 })),
            None,
            None,
        )
        .await?;
    let port = pair_resp
        .get("http_port")
        .and_then(|v| v.as_u64())
        .unwrap_or(kernel_core::branding::DEFAULT_HTTP_PORT as u64);
    if port == 0 {
        anyhow::bail!(
            "daemon HTTP listener is disabled (http_port = 0); set a non-zero http_port in config.toml"
        );
    }
    let code = pair_resp
        .get("code")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if code.is_empty() {
        anyhow::bail!("daemon returned empty pairing code");
    }
    Ok((port, code))
}

async fn run_ui(ctx: &CliCtx, open: bool, host: Option<String>) -> Result<()> {
    let resolved_ns = ctx.resolve_space()?;
    let explicit_space = ctx.space_ref().is_some();
    let client = ctx.uds_client(&resolved_ns.space);
    client.ensure_daemon_running().await?;
    let (port, code) = request_ui_pair_info(&client).await?;
    let pair_url = format_ui_pair_url_with_explicit(
        port,
        &code,
        &resolved_ns.space,
        explicit_space,
        host.as_deref(),
    );
    if open {
        if open_browser_url(&pair_url) {
            let base_url = format_ui_base_url(
                port,
                &resolved_ns.space,
                explicit_space,
                host.as_deref(),
            );
            try_print_stdout_line(&base_url)?;
            try_print_stdout_line(&format!(
                "Opened in your default browser. Need another browser? Run: {} ui",
                kernel_core::branding::CLI_BIN
            ))?;
        } else {
            try_print_stdout_line(&pair_url)?;
            try_print_stdout_line(
                "Could not launch a browser automatically; open the one-time link above manually.",
            )?;
        }
    } else {
        try_print_stdout_line(&pair_url)?;
    }
    Ok(())
}

async fn run_status(ctx: &CliCtx) -> Result<()> {
    let resolved_ns = ctx.resolve_space()?;
    let client = ctx.uds_client(&resolved_ns.space);
    let val = if matches!(
        client.probe_daemon_for_dispatch().await?,
        kernel_uds::DaemonDispatchState::Compatible
    ) {
        client
            .request_ok(Method::GET, "/api/v1/status", None, None, None)
            .await?
    } else {
        let store = agent_cmds::open_cli_store(&ctx.home, &resolved_ns)?;
        let counts = store.table_counts()?;
        json!({
            "daemon_running": false,
            "version": kernel_core::branding::APP_VERSION,
            "git_sha": kernel_core::branding::BUILD_GIT_SHA,
            "space": resolved_ns.space,
            "home": store.home(),
            "memory_dir": store.home(),
            "data_dir": store.data_dir(),
            "replica": store.replica(),
            "counts": counts,
            "init_memory_count": store.graph().init_keys.len(),
        })
    };
    print_pretty_json(&val)
}

async fn run_hook(ctx: &CliCtx, host: String, event: String, scope: Option<String>) -> Result<()> {
    let host_kind = HostKind::parse(&host)?;
    let event_kind = HookEventKind::parse(&event)?;
    let mut raw = String::new();
    let _ = std::io::stdin().read_to_string(&mut raw);
    let mut normalized = parse_host_hook_stdin(host_kind, event_kind, &raw);
    let resolved_scope = scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| resolve_project_scope(Path::new(&normalized.cwd), None).scope_id);
    normalized.scope_id = Some(resolved_scope.clone());
    // R12-P1-11: Never silently fall back to `default` when space resolution fails (unknown
    // explicit `--space`/`CHAOSFOLD_SPACE` or broken space routing config); fail closed by
    // emitting an empty hook decision without writing to the wrong space.
    let resolved_sp_id = match agent_cmds::resolve_cli_space(
        &ctx.home,
        ctx.space_ref(),
        Path::new(&normalized.cwd),
    ) {
        Ok(r) => r.space,
        Err(err) => {
            eprintln!("chaosfold hook: skipping hook because space resolution failed: {err}");
            let out = format_host_hook_stdout(host_kind, event_kind, &empty_hook_decision());
            try_print_stdout_line(&serde_json::to_string(&out)?)?;
            return Ok(());
        }
    };

    let client = UdsClient::new(&ctx.home)
        .with_space(&resolved_sp_id)
        .with_scope(&resolved_scope)
        .with_cwd(&normalized.cwd);
    let decision: HookDaemonDecision = if client.ensure_daemon_running().await.is_ok() {
        match client
            .request_ok(
                Method::POST,
                "/api/v1/hooks",
                Some(serde_json::to_value(&normalized)?),
                Some(&normalized.session_id),
                None,
            )
            .await
        {
            Ok(v) => serde_json::from_value(v).unwrap_or_else(|_| empty_hook_decision()),
            Err(_) => empty_hook_decision(),
        }
    } else {
        empty_hook_decision()
    };

    let out = format_host_hook_stdout(host_kind, event_kind, &decision);
    try_print_stdout_line(&serde_json::to_string(&out)?)?;
    Ok(())
}

async fn run_doctor(ctx: &CliCtx) -> Result<i32> {
    let resolved_ns = ctx.resolve_space()?;
    let client = ctx.uds_client(&resolved_ns.space);
    let (ok, val) = if matches!(
        client.probe_daemon_for_dispatch().await?,
        kernel_uds::DaemonDispatchState::Compatible
    ) {
        let v = client
            .request_ok(Method::POST, "/api/v1/doctor", None, None, None)
            .await?;
        let is_ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
        (is_ok, v)
    } else {
        let store = agent_cmds::open_cli_store(&ctx.home, &resolved_ns)?;
        let report = store.doctor_verify()?;
        (report.ok, serde_json::to_value(&report)?)
    };
    print_pretty_json(&val)?;
    Ok(if ok { 0 } else { 1 })
}

async fn run_history(ctx: &CliCtx, entity_id: String, limit: usize) -> Result<()> {
    let resolved_ns = ctx.resolve_space()?;
    let client = ctx.uds_client(&resolved_ns.space);
    let out = if matches!(
        client.probe_daemon_for_dispatch().await?,
        kernel_uds::DaemonDispatchState::Compatible
    ) {
        let encoded_id = super::context::encode_uri_path_segment(&entity_id);
        client
            .request_ok(
                Method::GET,
                &format!("/api/v1/history/{}?limit={}", encoded_id, limit),
                None,
                None,
                None,
            )
            .await?
    } else {
        let store = agent_cmds::open_cli_store(&ctx.home, &resolved_ns)?;
        json!({
            "entity_id": entity_id,
            "history": store.entity_history(&entity_id, limit)?,
        })
    };
    print_pretty_json(&out)
}
