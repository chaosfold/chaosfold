use crate::cli_harness::cli_bin;
use kernel_cli::{run_cli, Cli, Commands, SpaceAction, SyncAction};
use serde_json::{json, Value};
use std::process::Command;

#[tokio::test]
async fn wave_a_cli_offline_upgrade_required_sync_status_space_list_dp_and_local_sqlite() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let bucket = tmp.path().join("bucket");
    std::fs::create_dir_all(&bucket).unwrap();

    // Bootstrap encrypted OpenDAL FS sync space
    run_cli(Cli {
        home: Some(home.clone()),
        space: None,
        session_id: None,
        command: Commands::Sync {
            action: SyncAction::Keygen { force: false },
        },
    })
    .await
    .unwrap();
    run_cli(Cli {
        home: Some(home.clone()),
        space: None,
        session_id: None,
        command: Commands::Sync {
            action: SyncAction::InitOpendal {
                mount: String::new(),
                provider: "fs".into(),
                bucket: String::new(),
                region: String::new(),
                endpoint: String::new(),
                root: bucket.to_string_lossy().to_string(),
                interval: 45,
                encrypt: false,
                key_file: None,
                no_initial_sync: false,
            },
        },
    })
    .await
    .unwrap();

    // Configure data_plane pointing at the same OpenDAL FS remote so `data-plane sync` is active
    let mut cfg = kernel_core::config::Config::load_strict(&home).unwrap();
    cfg.data_plane.mode = "opendal".into();
    cfg.save(&home).unwrap();

    // Upgrade remote manifest to future protocol_v = 6 with breaking schema shape + min_cli_version
    std::fs::write(
        bucket.join("meta/manifest.json"),
        serde_json::to_vec(&json!({
            "protocol_v": 6,
            "min_cli_version": "0.3.0",
            "future_breaking_field": [1, 2, 3]
        }))
        .unwrap(),
    )
    .unwrap();

    // 1. Offline `chaosfold sync now` fails closed and prints structured `upgrade_required` JSON
    let out_sync = Command::new(cli_bin())
        .args(["--home", home.to_str().unwrap(), "sync", "now"])
        .output()
        .unwrap();
    assert!(!out_sync.status.success(), "sync now must fail on future v6 remote");
    let sync_json: Value = serde_json::from_slice(&out_sync.stdout).unwrap_or_else(|e| {
        panic!(
            "expected structured JSON on stdout, got {:?} ({e}); stderr={:?}",
            String::from_utf8_lossy(&out_sync.stdout),
            String::from_utf8_lossy(&out_sync.stderr)
        )
    });
    assert_eq!(sync_json["ok"], false);
    assert_eq!(sync_json["code"], "upgrade_required");
    assert_eq!(sync_json["upgrade_required"]["layer"], "sync_protocol");
    assert_eq!(sync_json["upgrade_required"]["source"], "remote");
    assert_eq!(sync_json["upgrade_required"]["observed_v"], 6);
    assert_eq!(sync_json["upgrade_required"]["min_cli_version"], "0.3.0");

    // 2. Offline `chaosfold sync status` reflects the persisted target-bound pause
    let out_status = Command::new(cli_bin())
        .args(["--home", home.to_str().unwrap(), "sync", "status"])
        .output()
        .unwrap();
    assert!(out_status.status.success(), "stderr={:?}", String::from_utf8_lossy(&out_status.stderr));
    let status_json: Value = serde_json::from_slice(&out_status.stdout).unwrap();
    assert_eq!(status_json["sync_paused_for_upgrade"], true);
    assert_eq!(status_json["reprobe_pending"], false);
    assert_eq!(status_json["upgrade_required"]["observed_v"], 6);

    // 3. Offline `chaosfold space list` surfaces the paused space status
    let out_spaces = Command::new(cli_bin())
        .args(["--home", home.to_str().unwrap(), "space", "list"])
        .output()
        .unwrap();
    assert!(out_spaces.status.success(), "stderr={:?}", String::from_utf8_lossy(&out_spaces.stderr));
    let spaces_json: Value = serde_json::from_slice(&out_spaces.stdout).unwrap();
    let default_space = spaces_json["spaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "default")
        .expect("default space listed");
    assert_eq!(default_space["sync_paused_for_upgrade"], true);
    assert_eq!(default_space["upgrade_required"]["observed_v"], 6);

    // 4. Offline `chaosfold data-plane sync` fails closed while space is paused for upgrade
    let out_dp = Command::new(cli_bin())
        .args(["--home", home.to_str().unwrap(), "data-plane", "sync"])
        .output()
        .unwrap();
    assert!(!out_dp.status.success(), "data-plane sync must refuse while remote is paused");
    let dp_json: Value = serde_json::from_slice(&out_dp.stdout).unwrap();
    assert_eq!(dp_json["code"], "upgrade_required");
    assert_eq!(dp_json["upgrade_required"]["observed_v"], 6);

    // Also exercise in-process run_cli coverage for offline sync status + space list
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Status,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Space {
                action: SpaceAction::List,
            },
        })
        .await
        .unwrap(),
        0
    );

    // 5. Local incompatible snapshot manifest fails closed across general CLI commands via run_cli
    let local_home = tmp.path().join("local_newer_home");
    std::fs::create_dir_all(local_home.join("store/snapshots/manifests")).unwrap();
    std::fs::write(
        local_home.join("store/snapshots/latest.json"),
        r#"{"snapshot_id":"snap-future-cli-v5"}"#,
    )
    .unwrap();
    std::fs::write(
        local_home.join("store/snapshots/manifests/snap-future-cli-v5.json"),
        r#"{"snapshot_id":"snap-future-cli-v5","format_v":5,"min_cli_version":"0.4.0","chunks":"future"}"#,
    )
    .unwrap();
    let out_local = Command::new(cli_bin())
        .args(["--home", local_home.to_str().unwrap(), "doctor"])
        .output()
        .unwrap();
    assert!(!out_local.status.success(), "doctor must fail on newer local v5 snapshot");
    let local_json: Value = serde_json::from_slice(&out_local.stdout).unwrap();
    assert_eq!(local_json["code"], "upgrade_required");
    assert_eq!(local_json["upgrade_required"]["layer"], "snapshot");
    assert_eq!(local_json["upgrade_required"]["source"], "local");
    assert_eq!(local_json["upgrade_required"]["observed_v"], 5);
    assert_eq!(local_json["upgrade_required"]["min_cli_version"], "0.4.0");
}
