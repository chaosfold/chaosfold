pub mod analytical;
pub mod asset_store;
pub mod auto_dream;
pub mod candidates;
pub mod compression;
pub mod daily_handlers;
pub mod data_handlers;
pub mod data_plane;
pub(crate) mod dataset_errors;
pub mod dream;
pub mod external_assets;
pub mod fs_probe;
pub mod handlers;
pub mod hydrated_cache;
pub mod reflection;
pub mod router;
pub mod security;
pub mod skill_handlers;
pub(crate) mod skill_push;
pub mod state;
pub mod ui;
pub mod view_handlers;
pub use kernel_app::dataset::catalog as asset_catalog_app;
pub use kernel_app::eval as eval_app;
pub use kernel_app::workstream::dag as workstream_dag;

use anyhow::{Context, Result};
use fs2::FileExt;
use kernel_store::Store;
use std::fs::{self, OpenOptions};
use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use tokio::net::{TcpListener, UnixListener};

/// Typed error returned when `run/daemon.instance.lock` is held by another daemon or offline CLI
/// writer, allowing `serve` to exit with `DAEMON_LOCK_CONTENTION_EXIT_CODE` (`75`) (`S6_08`).
#[derive(Debug)]
pub struct DaemonInstanceLockContendedError(pub String);

impl std::fmt::Display for DaemonInstanceLockContendedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DaemonInstanceLockContendedError {}

pub async fn run_daemon(home: &Path, http_port_override: Option<u16>) -> Result<()> {
    run_daemon_with_ui(home, http_port_override, None).await
}

pub async fn run_daemon_with_ui(
    home: &Path,
    http_port_override: Option<u16>,
    ui_dir_override: Option<&Path>,
) -> Result<()> {
    run_daemon_inner(
        home,
        http_port_override,
        ui_dir_override,
        false,
        Box::pin(shutdown_signal()),
    )
    .await
}

/// Run an isolated disposable demo daemon (`demo_mode = true`) whose in-memory session pair
/// code remains reusable across local browsers strictly until the demo process exits.
pub async fn run_demo_daemon(home: &Path, bind_port: u16) -> Result<()> {
    run_daemon_inner(
        home,
        Some(bind_port),
        None,
        true,
        Box::pin(shutdown_signal()),
    )
    .await
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    {
        let terminate = async {
            let mut sig = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("install SIGTERM signal handler");
            sig.recv().await;
        };
        tokio::select! {
            _ = ctrl_c => {}
            _ = terminate => {}
        }
    }
    #[cfg(not(unix))]
    {
        ctrl_c.await;
    }
}

pub async fn run_daemon_with_shutdown<F>(
    home: &Path,
    http_port_override: Option<u16>,
    ui_dir_override: Option<&Path>,
    shutdown: F,
) -> Result<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    run_daemon_inner(
        home,
        http_port_override,
        ui_dir_override,
        false,
        Box::pin(shutdown),
    )
    .await
}

async fn bind_tcp_with_retry(addr: SocketAddr) -> std::io::Result<TcpListener> {
    let mut last_err = match TcpListener::bind(addr).await {
        Ok(listener) => return Ok(listener),
        Err(e) => e,
    };
    for _ in 0..5 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        match TcpListener::bind(addr).await {
            Ok(listener) => return Ok(listener),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

fn acquire_daemon_instance_lock(home: &Path) -> Result<Arc<kernel_store::InstanceLockGuard>> {
    let boot_run_dir = home.join("run");
    fs::create_dir_all(&boot_run_dir)?;
    let instance_lock_path = boot_run_dir.join("daemon.instance.lock");
    let instance_lock = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&instance_lock_path)?;
    let mut locked = instance_lock.try_lock_exclusive().is_ok();
    if !locked {
        // Brief bounded retry absorbs a transient shared flock held for microseconds by a
        // concurrent `is_daemon_running()` / `healthz()` probe without masking a live daemon.
        for _ in 0..15 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            if instance_lock.try_lock_exclusive().is_ok() {
                locked = true;
                break;
            }
        }
    }
    if !locked {
        return Err(anyhow::Error::new(DaemonInstanceLockContendedError(format!(
            "{} daemon is already running for {}",
            kernel_core::branding::APP_NAME,
            home.display()
        ))));
    }
    Ok(Arc::new(kernel_store::InstanceLockGuard::new(instance_lock)))
}

async fn bind_required_demo_tcp_listener(requested_port: u16) -> Result<(Option<TcpListener>, u16)> {
    let addr = SocketAddr::from(([127, 0, 0, 1], requested_port));
    let listener = bind_tcp_with_retry(addr).await.with_context(|| {
        format!(
            "demo mode requires localhost HTTP port {} to be available",
            requested_port
        )
    })?;
    let actual_port = listener.local_addr()?.port();
    Ok((Some(listener), actual_port))
}

async fn bind_optional_tcp_listener(requested_port: u16) -> (Option<TcpListener>, u16) {
    if requested_port == 0 {
        return (None, 0);
    }
    let addr = SocketAddr::from(([127, 0, 0, 1], requested_port));
    match bind_tcp_with_retry(addr).await {
        Ok(listener) => (Some(listener), requested_port),
        Err(e) => {
            let warn_msg = format!(
                "Failed to bind localhost HTTP port {requested_port} ({e}); UDS listener still active"
            );
            tracing::warn!("{warn_msg}");
            (None, 0)
        }
    }
}

fn spawn_background_daemon_tasks(
    state: &state::AppState,
    store: &Store,
    tcp_listener_opt: Option<TcpListener>,
    tcp_app: axum::Router,
    shutdown: Pin<Box<dyn Future<Output = ()> + Send>>,
) -> (
    Option<tokio::task::JoinHandle<()>>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
) {
    let tcp_task = tcp_listener_opt.map(|listener| {
        let mut rx = state.registry.subscribe_shutdown();
        tokio::spawn(async move {
            let _ = axum::serve(listener, tcp_app)
                .with_graceful_shutdown(async move {
                    let _ = rx.changed().await;
                })
                .await;
        })
    });

    let seal_registry = state.registry.clone();
    let mut seal_rx = state.registry.subscribe_shutdown();
    let seal_secs = store.config().wal_seal_idle_secs.max(10);
    let seal_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(seal_secs));
        loop {
            tokio::select! {
                _ = interval.tick() => { seal_registry.seal_all_wals(); }
                _ = seal_rx.changed() => break,
            }
        }
    });

    let sync_registry = state.registry.clone();
    let mut sync_rx = state.registry.subscribe_shutdown();
    let sync_task = tokio::spawn(async move {
        loop {
            let delay = sync_registry.next_scheduled_sync_sleep();
            if !delay.is_zero() {
                tokio::select! {
                    biased;
                    _ = sync_rx.changed() => break,
                    _ = tokio::time::sleep(delay) => {}
                }
            }
            if sync_registry.is_shutting_down() {
                break;
            }
            tokio::select! {
                biased;
                _ = sync_rx.changed() => break,
                _ = sync_registry.run_due_scheduled_syncs() => {}
            }
        }
    });

    let sig_registry = state.registry.clone();
    let shutdown_task = tokio::spawn(async move {
        shutdown.await;
        sig_registry.notify_shutdown();
    });
    (tcp_task, seal_task, sync_task, shutdown_task)
}

fn bind_uds_listener(home: &Path) -> Result<(UnixListener, std::path::PathBuf)> {
    let sock_path = kernel_core::config::resolve_socket_path(home);
    if sock_path.exists() {
        let _ = fs::remove_file(&sock_path);
    }
    let uds_listener = UnixListener::bind(&sock_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) = fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600))
            .with_context(|| {
                format!(
                    "failed to enforce 0600 permissions on UDS socket {}",
                    sock_path.display()
                )
            })
        {
            drop(uds_listener);
            let _ = fs::remove_file(&sock_path);
            return Err(err);
        }
    }
    Ok((uds_listener, sock_path))
}

struct DaemonCancelGuard {
    registry: Arc<state::SpaceRegistry>,
    abort_handles: Vec<tokio::task::AbortHandle>,
    disarmed: bool,
}

impl DaemonCancelGuard {
    fn new(
        registry: Arc<state::SpaceRegistry>,
        tcp_task: Option<&tokio::task::JoinHandle<()>>,
        seal_task: &tokio::task::JoinHandle<()>,
        sync_task: &tokio::task::JoinHandle<()>,
        shutdown_task: &tokio::task::JoinHandle<()>,
    ) -> Self {
        let mut abort_handles = vec![
            seal_task.abort_handle(),
            sync_task.abort_handle(),
            shutdown_task.abort_handle(),
        ];
        if let Some(t) = tcp_task {
            abort_handles.push(t.abort_handle());
        }
        Self {
            registry,
            abort_handles,
            disarmed: false,
        }
    }
}

impl Drop for DaemonCancelGuard {
    fn drop(&mut self) {
        if !self.disarmed {
            self.registry.notify_shutdown();
            for handle in &self.abort_handles {
                handle.abort();
            }
        }
    }
}

async fn finish_daemon_shutdown(
    state: &state::AppState,
    tcp_task: Option<tokio::task::JoinHandle<()>>,
    seal_task: tokio::task::JoinHandle<()>,
    sync_task: tokio::task::JoinHandle<()>,
    shutdown_task: tokio::task::JoinHandle<()>,
    sock_path: &Path,
    pid_path: &Path,
) {
    state.registry.notify_shutdown();
    shutdown_task.abort();
    let _ = shutdown_task.await;
    if let Some(t) = tcp_task {
        let _ = t.await;
    }
    let _ = seal_task.await;
    let _ = sync_task.await;
    state.registry.drain_all_syncs().await;
    state.registry.drain_background_tasks().await;
    state.registry.flush_and_seal_all_wals();
    let _ = fs::remove_file(sock_path);
    let _ = fs::remove_file(pid_path);
}

async fn run_daemon_inner(
    home: &Path,
    http_port_override: Option<u16>,
    ui_dir_override: Option<&Path>,
    demo_mode: bool,
    shutdown: Pin<Box<dyn Future<Output = ()> + Send>>,
) -> Result<()> {
    let instance_lock = acquire_daemon_instance_lock(home)?;
    let store = Arc::new(Store::open(home)?.with_shared_instance_lock(Arc::clone(&instance_lock)));
    let requested_port = http_port_override.unwrap_or(store.config().http_port);
    let ui_dir = ui::resolve_ui_dir(ui_dir_override);
    let (tcp_listener_opt, effective_port) = if demo_mode {
        bind_required_demo_tcp_listener(requested_port).await?
    } else {
        bind_optional_tcp_listener(requested_port).await
    };

    let state = if demo_mode {
        state::AppState::new_demo(store.clone(), effective_port, ui_dir)?
    } else {
        state::AppState::new_with_ui(store.clone(), effective_port, ui_dir)?
    };
    let (uds_listener, sock_path) = bind_uds_listener(home)?;
    let pid_path = store.run_dir().join("daemon.pid");
    if let Err(err) = fs::write(&pid_path, format!("{}\n", std::process::id())) {
        drop(uds_listener);
        let _ = fs::remove_file(&sock_path);
        return Err(err.into());
    }

    let uds_app = router::build_router(state.clone(), false);
    let tcp_app = router::build_router(state.clone(), true);
    let startup_msg = format!(
        "{} daemon listening (home={}, sock={}, http_port={}, replica_id={})",
        kernel_core::branding::APP_NAME,
        home.display(),
        sock_path.display(),
        effective_port,
        store.replica().replica_id,
    );
    tracing::info!("{startup_msg}");

    let mut shutdown_rx = state.registry.subscribe_shutdown();
    let (tcp_task, seal_task, sync_task, shutdown_task) =
        spawn_background_daemon_tasks(&state, &store, tcp_listener_opt, tcp_app, shutdown);
    let mut cancel_guard = DaemonCancelGuard::new(
        Arc::clone(&state.registry),
        tcp_task.as_ref(),
        &seal_task,
        &sync_task,
        &shutdown_task,
    );

    let serve_res = axum::serve(uds_listener, uds_app)
        .with_graceful_shutdown(async move {
            let _ = shutdown_rx.changed().await;
        })
        .await;

    finish_daemon_shutdown(
        &state,
        tcp_task,
        seal_task,
        sync_task,
        shutdown_task,
        &sock_path,
        &pid_path,
    )
    .await;
    cancel_guard.disarmed = true;
    drop(cancel_guard);
    // Release every `store.writer.lock` strictly before unlocking `daemon.instance.lock`.
    // Because every daemon-owned `Store` also holds a clone of `instance_lock` as its final drop
    // field (strictly after `_storage_lock`), even an in-flight connection task dropping `AppState`
    // after `axum::serve` returns cannot unlock `daemon.instance.lock` before its `store.writer.lock`.
    drop(state);
    drop(store);
    drop(instance_lock);
    serve_res?;
    Ok(())
}
