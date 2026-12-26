use kernel_cli::run_cli;
use std::fs;
use std::process::{Command, Stdio};
use crate::cli_harness::{cli_bin, short_tempdir};

#[tokio::test]
async fn high_roi_online_scope_merge_error_exit_code_and_updater_delayed_lock_restart() {
    use kernel_cli::updater::restart_updated_daemon;
    use kernel_cli::{Cli, Commands, ScopeAction};

    // 1. Online `chaosfold scope merge` with invalid same from==to returns exit code 1 (not 0!)
    let home = short_tempdir();
    let bin = cli_bin();
    let mut daemon_child = Command::new(bin)
        .args([
            "--home",
            &home.path().to_string_lossy(),
            "serve",
            "--http-port",
            "0",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let uds = kernel_uds::UdsClient::new(home.path());
    for _ in 0..200 {
        if uds.healthz().await {
            break;
        }
        if let Ok(Some(st)) = daemon_child.try_wait() {
            let out = daemon_child.wait_with_output().unwrap();
            panic!(
                "daemon exited early ({}): {}",
                st,
                String::from_utf8_lossy(&out.stderr)
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(uds.healthz().await);

    let exit_code = run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
        session_id: None,
        command: Commands::Scope {
            action: ScopeAction::Merge {
                from: "personal".into(),
                to: "personal".into(),
            },
        },
    })
    .await
    .unwrap();
    assert_eq!(exit_code, 1, "failed online scope merge must return exit code 1");

    let _ = daemon_child.kill();
    let _ = daemon_child.wait();

    // 2. `restart_updated_daemon` waits for a departing old daemon to release `daemon.instance.lock`
    //    and then spawns the new binary instead of permanently giving up!
    let upd_home = short_tempdir();
    fs::write(upd_home.path().join("config.toml"), "http_port = 0\n").unwrap();
    let held_lock = kernel_uds::try_acquire_instance_lock(upd_home.path()).unwrap();
    let release_thread = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        let _ = fs2::FileExt::unlock(&held_lock);
        drop(held_lock);
    });
    let restarted = restart_updated_daemon(upd_home.path(), std::path::Path::new(bin), 120, 25);
    release_thread.join().unwrap();
    assert!(
        restarted,
        "restart_updated_daemon must spawn new daemon once old lock is released"
    );
    let pid_txt = fs::read_to_string(upd_home.path().join("run/daemon.pid")).unwrap();
    let new_pid: u32 = pid_txt.trim().parse().unwrap();
    let _ = Command::new("kill")
        .args(["-TERM", &new_pid.to_string()])
        .status();
    for _ in 0..40 {
        if !kernel_uds::is_daemon_running(upd_home.path()) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}
