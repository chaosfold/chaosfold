pub mod analytical;
pub mod asset_store;
pub mod auto_dream;
pub mod candidates;
pub mod compression;
pub mod daily_handlers;
pub mod data_handlers;
pub mod data_plane;
pub mod dream;
pub mod external_assets;
pub mod fs_probe;
pub mod handlers;
pub mod hydrated_cache;
pub mod reflection;
pub mod router;
pub mod security;
pub mod skill_handlers;
pub mod state;
pub mod ui;
pub mod view_handlers;
pub mod workstream_dag;

use anyhow::Result;
use fs2::FileExt;
use kernel_store::Store;
use std::fs::{self, OpenOptions};
use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use tokio::net::{TcpListener, UnixListener};

pub async fn run_daemon(home: &Path, http_port_override: Option<u16>) -> Result<()> {
    run_daemon_with_ui(home, http_port_override, None).await
}

pub async fn run_daemon_with_ui(
    home: &Path,
    http_port_override: Option<u16>,
    ui_dir_override: Option<&Path>,
) -> Result<()> {
    run_daemon_with_shutdown(home, http_port_override, ui_dir_override, shutdown_signal()).await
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
    run_daemon_inner(home, http_port_override, ui_dir_override, Box::pin(shutdown)).await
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

async fn run_daemon_inner(
    home: &Path,
    http_port_override: Option<u16>,
    ui_dir_override: Option<&Path>,
    shutdown: Pin<Box<dyn Future<Output = ()> + Send>>,
) -> Result<()> {
    let boot_run_dir = home.join("run");
    fs::create_dir_all(&boot_run_dir)?;
    let instance_lock_path = boot_run_dir.join("daemon.instance.lock");
    let open_lock_res = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&instance_lock_path);
    let instance_lock = open_lock_res?;
    if instance_lock.try_lock_exclusive().is_err() {
        anyhow::bail!(
            "{} daemon is already running for {}",
            kernel_core::branding::APP_NAME,
            home.display()
        );
    }
    struct InstanceLockGuard(fs::File);
    impl Drop for InstanceLockGuard {
        fn drop(&mut self) {
            let _ = self.0.unlock();
        }
    }
    let _instance_lock = InstanceLockGuard(instance_lock);

    let store = Arc::new(Store::open(home)?);
    let requested_port = http_port_override.unwrap_or(store.config().http_port);
    let ui_dir = ui::resolve_ui_dir(ui_dir_override);

    let (tcp_listener_opt, effective_port) = if requested_port > 0 {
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
    } else {
        (None, 0)
    };

    let state = state::AppState::new_with_ui(store.clone(), effective_port, ui_dir)?;

    let run_dir = store.run_dir();
    let sock_path = kernel_core::config::resolve_socket_path(home);
    if sock_path.exists() {
        let _ = fs::remove_file(&sock_path);
    }
    let pid_path = run_dir.join("daemon.pid");
    fs::write(&pid_path, format!("{}\n", std::process::id()))?;

    let uds_listener = UnixListener::bind(&sock_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600));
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

    // Optional TCP localhost listener (0 disables TCP)
    let tcp_task = match tcp_listener_opt {
        Some(listener) => {
            let mut rx = state.registry.subscribe_shutdown();
            Some(tokio::spawn(async move {
                let _ = axum::serve(listener, tcp_app)
                    .with_graceful_shutdown(async move {
                        let _ = rx.changed().await;
                    })
                    .await;
            }))
        }
        None => None,
    };

    // Idle WAL sealer background task (seals all loaded namespaces)
    let seal_registry = state.registry.clone();
    let mut seal_rx = state.registry.subscribe_shutdown();
    let seal_secs = store.config().wal_seal_idle_secs.max(10);
    let seal_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(seal_secs));
        loop {
            tokio::select! {
                _ = interval.tick() => {
                    seal_registry.seal_all_wals();
                }
                _ = seal_rx.changed() => break,
            }
        }
    });

    // Background Control Plane sync & local-only auto-compaction task across all spaces
    let sync_registry = state.registry.clone();
    let mut sync_rx = state.registry.subscribe_shutdown();
    let sync_secs = store.config().sync.interval_secs.max(1);
    let sync_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(sync_secs));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = interval.tick() => {
                    sync_registry.run_scheduled_syncs().await;
                }
                _ = sync_rx.changed() => break,
            }
        }
    });

    // Shutdown trigger task
    let sig_registry = state.registry.clone();
    let shutdown_task = tokio::spawn(async move {
        shutdown.await;
        sig_registry.notify_shutdown();
    });

    axum::serve(uds_listener, uds_app)
        .with_graceful_shutdown(async move {
            let _ = shutdown_rx.changed().await;
        })
        .await?;

    state.registry.notify_shutdown();
    shutdown_task.abort();
    if let Some(t) = tcp_task {
        let _ = t.await;
    }
    let _ = seal_task.await;
    let _ = sync_task.await;
    state.registry.flush_and_seal_all_wals();
    let _ = fs::remove_file(&sock_path);
    let _ = fs::remove_file(&pid_path);
    drop(_instance_lock);
    Ok(())
}
