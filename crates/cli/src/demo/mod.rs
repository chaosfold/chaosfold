mod assets;
mod clock;
#[cfg(test)]
mod demo_tests;
mod fixtures;
mod graph;
mod quality;
mod workstreams;

use anyhow::Result;
use chrono::{DateTime, Local, Utc};
use kernel_core::branding::{APP_NAME, DEFAULT_SPACE_ID};
use kernel_core::ops::ActorRef;
use kernel_store::Store;
use kernel_uds::UdsClient;
use serde::Serialize;
use std::net::TcpListener;
use std::path::Path;
use std::time::Duration;

use clock::{init_demo_home, DemoClock, DEMO_PROJECT_SCOPE};

#[derive(Serialize)]
pub struct DemoSummary {
    pub home_dir: String,
    pub workstreams: usize,
    pub memories: usize,
    pub edges: usize,
    pub todos: usize,
    pub datasets: usize,
    pub views: usize,
    pub learnings: usize,
    pub reflections: usize,
    pub evals: usize,
    pub skills: usize,
}

/// Resolve the localhost TCP port to bind for the disposable demo server.
pub fn resolve_demo_port(requested: u16) -> Result<u16> {
    if requested != 0 {
        return Ok(requested);
    }
    let probe = TcpListener::bind(("127.0.0.1", 0))?;
    Ok(probe.local_addr()?.port())
}

/// Seed a disposable temporary Chaosfold home with completely synthetic sample data
/// (project `acme-checkout`: 134-node 4-galaxy Memory Graph with 200+ typed edges, 3 top-level
/// Workstreams with >= 2 Todos each, a 5-substream 3-wave Execution DAG, 3 Parquet
/// datasets, 3 multi-chart Dynamic Views, 4-day Daily Notes & Timeline, Learnings,
/// Dreaming Reflection Proposals, Eval Cases & Runs, and Portable Skills).
pub async fn seed_demo_workspace(home: &Path) -> Result<DemoSummary> {
    seed_demo_workspace_with_clock(
        home,
        DemoClock::from_utc_and_date(Utc::now(), Local::now().date_naive()),
    )
    .await
}

/// Seed a disposable temporary Chaosfold home anchored at a deterministic UTC clock.
pub async fn seed_demo_workspace_at(home: &Path, now: DateTime<Utc>) -> Result<DemoSummary> {
    seed_demo_workspace_with_clock(home, DemoClock::from_utc_and_date(now, now.date_naive())).await
}

async fn seed_demo_workspace_with_clock(home: &Path, clock: DemoClock) -> Result<DemoSummary> {
    init_demo_home(home, &clock)?;
    let store = Store::open(home)?;
    let actor = ActorRef {
        kind: "system".into(),
        client: "demo".into(),
        session_id: None,
    };

    let (personal_ops, personal_memories, personal_edges) = graph::build_personal_ops(&clock)?;
    store.commit_ops(actor.clone(), Some("personal"), personal_ops)?;

    let (mut project_ops, project_memories, project_edges) =
        graph::build_project_graph_ops(&clock)?;
    let (workstreams, todos) = workstreams::push_workstream_ops(&mut project_ops, &clock)?;
    let (learnings, reflections, evals) = quality::push_quality_ops(&mut project_ops, &clock)?;
    let (datasets, views, skills) =
        assets::push_asset_and_view_ops(&store, &mut project_ops, &clock).await?;
    store.commit_ops(actor, Some(DEMO_PROJECT_SCOPE), project_ops)?;
    workstreams::seed_demo_sessions(&store, &clock)?;

    Ok(DemoSummary {
        home_dir: home.display().to_string(),
        workstreams,
        memories: personal_memories + project_memories,
        edges: personal_edges + project_edges,
        todos,
        datasets,
        views,
        learnings,
        reflections,
        evals,
        skills,
    })
}

async fn fetch_verified_demo_http_port(client: &UdsClient) -> Option<u16> {
    let (status, val) = client
        .request(http::Method::GET, "/api/v1/status", None, None, None)
        .await
        .ok()?;
    if !status.is_success() {
        return None;
    }
    let port = val.get("http_port").and_then(|v| v.as_u64())?;
    u16::try_from(port).ok().filter(|&p| p > 0)
}

async fn mint_demo_pair_code(client: &UdsClient) -> Option<String> {
    client
        .request(
            http::Method::POST,
            "/api/v1/auth/pair",
            Some(serde_json::json!({ "reusable": true })),
            None,
            None,
        )
        .await
        .ok()
        .filter(|(st, _)| st.is_success())
        .and_then(|(_, v)| v.get("code").and_then(|c| c.as_str()).map(String::from))
}

/// Poll the disposable daemon UDS health endpoint, verify the daemon's bound HTTP listener port,
/// and announce the URL once ready.
pub async fn wait_and_announce_demo(
    home: std::path::PathBuf,
    _requested_port: u16,
    no_open: bool,
    attempts: usize,
    poll_interval: Duration,
) -> bool {
    let client = UdsClient::new(&home);
    for _ in 0..attempts {
        if client.healthz().await {
            if let Some(effective_port) = fetch_verified_demo_http_port(&client).await {
                let pair_code = mint_demo_pair_code(&client).await;
                announce_demo_ready_with_pair_code(
                    &home,
                    effective_port,
                    pair_code.as_deref(),
                    no_open,
                );
                return true;
            }
        }
        tokio::time::sleep(poll_interval).await;
    }
    false
}

/// Print the pairing URL for the disposable demo and optionally open the browser.
pub fn announce_demo_ready(home: &Path, bind_port: u16, no_open: bool) {
    announce_demo_ready_with_pair_code(home, bind_port, None, no_open);
}

pub(crate) fn resolve_demo_url(
    home: &Path,
    bind_port: u16,
    pair_code: Option<&str>,
) -> String {
    pair_code
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(|code| crate::format_ui_pair_url(bind_port as u64, code, DEFAULT_SPACE_ID, None))
        .unwrap_or_else(|| {
            let token = std::fs::read_to_string(home.join("run/auth.token"))
                .unwrap_or_default()
                .trim()
                .to_string();
            crate::format_ui_url(bind_port as u64, &token, DEFAULT_SPACE_ID, None)
        })
}

fn announce_demo_ready_with_pair_code(
    home: &Path,
    bind_port: u16,
    pair_code: Option<&str>,
    no_open: bool,
) {
    let url = resolve_demo_url(home, bind_port, pair_code);
    crate::agent_cmds::print_stdout_line(&format!(
        "{} demo ready (disposable workspace, zero changes to your system):",
        APP_NAME
    ));
    crate::agent_cmds::print_stdout_line(&url);
    crate::agent_cmds::print_stdout_line("Press Ctrl-C to stop and clean up.");
    if !no_open {
        crate::open_browser_url(&url);
    }
}

/// Run an isolated disposable Chaosfold demo instance (cleaned up automatically on exit).
pub async fn run_demo_command(port: u16, no_open: bool, seed_only: bool) -> Result<()> {
    let tmp = tempfile::Builder::new().prefix("chaosfold-demo-").tempdir()?;
    let summary = seed_demo_workspace(tmp.path()).await?;

    if seed_only {
        crate::agent_cmds::print_stdout_line(&serde_json::to_string_pretty(&summary)?);
        return Ok(());
    }

    let announce_home = tmp.path().to_path_buf();
    let announce = tokio::spawn(async move {
        if !wait_and_announce_demo(announce_home, port, no_open, 80, Duration::from_millis(50))
            .await
        {
            eprintln!("Warning: demo daemon did not report a ready HTTP port in time; press Ctrl-C to stop.");
        }
    });

    let serve_res = kernel_daemon::run_demo_daemon(tmp.path(), port).await;
    announce.abort();
    serve_res
}
