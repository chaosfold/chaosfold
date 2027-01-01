use axum::body::{to_bytes, Body};
use http::{Method, Request, StatusCode};
use kernel_core::config::{Config, SpaceConfig, SyncConfig, SyncEncryptionMode};
use kernel_core::protocol::HEADER_SPACE;
use kernel_core::upgrade::{find_upgrade_required_error, UpgradeLayer, UpgradeSource};
use kernel_daemon::data_plane::{sync_data_plane, DataPlaneSyncRequest};
use kernel_daemon::router::build_router;
use kernel_daemon::state::{AppState, GLOBAL_STATUS_EVENT_TYPE};
use kernel_store::Store;
use kernel_sync::crypto::write_key_file;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;

async fn call_uds_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    space: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("Host", "localhost")
        .header("Content-Type", "application/json");
    if let Some(sp) = space {
        builder = builder.header(HEADER_SPACE, sp);
    }
    let payload = match body {
        Some(v) => Body::from(serde_json::to_vec(&v).unwrap()),
        None => Body::empty(),
    };
    let resp = app
        .clone()
        .oneshot(builder.body(payload).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val)
}

fn configure_space_opendal(
    global_home: &Path,
    space_dir: &Path,
    remote_dir: &Path,
    dp_dir: &Path,
) -> SpaceConfig {
    fs::create_dir_all(space_dir).unwrap();
    fs::create_dir_all(remote_dir).unwrap();
    fs::create_dir_all(dp_dir).unwrap();
    write_key_file(&space_dir.join("sync.key"), &[0x55u8; 32], true).unwrap();
    let mut sp = SpaceConfig {
        label: "Team Space".into(),
        memory_dir: space_dir.to_string_lossy().to_string().into(),
        data_dir: space_dir.to_string_lossy().to_string().into(),
        ..SpaceConfig::default()
    };
    sp.sync = SyncConfig {
        enabled: true,
        backend: "opendal".into(),
        interval_secs: 60,
        encryption: SyncEncryptionMode::XChaCha20Poly1305,
        key_file: "sync.key".into(),
        ..SyncConfig::default()
    };
    sp.sync.opendal.provider = "fs".into();
    sp.sync.opendal.root = remote_dir.to_string_lossy().to_string().into();
    sp.data_plane.mode = "opendal".into();
    sp.data_plane.share_sync_opendal = false;
    sp.data_plane.root = dp_dir.to_string_lossy().to_string().into();
    sp.data_plane.sync_tables = true;
    let _ = global_home;
    sp
}

#[tokio::test]
async fn wave_a_daemon_pause_blocks_http_and_offline_dp_emits_global_sse_and_preserves_local_409() {
    let tmp = tempdir().unwrap();
    let global_home = tmp.path().join("home");
    let team_dir = tmp.path().join("team_space");
    let team_remote = tmp.path().join("team_remote");
    let team_dp = tmp.path().join("team_dp");
    let local_newer_dir = tmp.path().join("newer_local_space");
    fs::create_dir_all(&global_home).unwrap();
    fs::create_dir_all(&local_newer_dir).unwrap();

    // Seed future protocol_v=6 on team_remote
    fs::create_dir_all(team_remote.join("meta")).unwrap();
    fs::write(
        team_remote.join("meta/manifest.json"),
        r#"{"protocol_v":6,"min_cli_version":"0.4.0","cipher":"xchacha20poly1305"}"#,
    )
    .unwrap();

    // Seed newer SQLite schema (32) in `newer_local_space`
    {
        let _s = Store::open(&local_newer_dir).unwrap();
    }
    {
        let conn = rusqlite::Connection::open(local_newer_dir.join("cache/index.db")).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('schema_version', ?1)",
            [(kernel_core::branding::SQLITE_SCHEMA_VERSION + 1).to_string()],
        )
        .unwrap();
    }

    let mut cfg = Config::default();
    cfg.spaces.insert(
        "team".into(),
        configure_space_opendal(&global_home, &team_dir, &team_remote, &team_dp),
    );
    cfg.spaces.insert(
        "newer-local".into(),
        SpaceConfig {
            label: "Newer Local".into(),
            memory_dir: local_newer_dir.to_string_lossy().to_string().into(),
            data_dir: local_newer_dir.to_string_lossy().to_string().into(),
            ..SpaceConfig::default()
        },
    );
    cfg.save(&global_home).unwrap();

    let default_store = Arc::new(Store::open(&global_home).unwrap());
    let state = AppState::new(default_store, 0).unwrap();
    let app = build_router(state.clone(), false);

    // Subscribe to global status bus BEFORE inactive space `team` detects incompatibility
    let mut global_rx = state.registry.subscribe_global_status();
    let rev_before = state.registry.status_revision();

    // 1. Trigger sync on `team` -> HTTP 409 upgrade_required + global SSE event fired!
    let (st_sync, body_sync) = call_uds_json(
        &app,
        Method::POST,
        "/api/v1/sync/now",
        Some("team"),
        Some(json!({"force": true})),
    )
    .await;
    assert_eq!(st_sync, StatusCode::CONFLICT, "sync/now body={body_sync}");
    assert_eq!(body_sync["code"], "upgrade_required");
    assert_eq!(body_sync["upgrade_required"]["layer"], "sync_protocol");
    assert_eq!(body_sync["upgrade_required"]["observed_v"], 6);
    assert_eq!(body_sync["upgrade_required"]["space_id"], "team");

    let ev = global_rx.try_recv().expect("global system_status_changed event");
    assert_eq!(ev.event_type, GLOBAL_STATUS_EVENT_TYPE);
    assert_eq!(ev.entity_id, "team");
    assert!(state.registry.status_revision() > rev_before);

    // 2. Active `default` space `/api/v1/status` reports `team` in `upgrade_required_spaces`
    let (st_status, body_status) =
        call_uds_json(&app, Method::GET, "/api/v1/status", Some("default"), None).await;
    assert_eq!(st_status, StatusCode::OK);
    assert!(body_status["upgrade_required"].is_null());
    let paused_spaces = body_status["upgrade_required_spaces"].as_array().unwrap();
    assert_eq!(paused_spaces.len(), 1);
    assert_eq!(paused_spaces[0]["space_id"], "team");
    assert!(body_status["storage_capabilities"]["readable_snapshots"]
        .as_array()
        .unwrap()
        .contains(&json!(4)));

    // 3. `/api/v1/spaces` reports paused state on `team`
    let (st_spaces, body_spaces) =
        call_uds_json(&app, Method::GET, "/api/v1/spaces", Some("default"), None).await;
    assert_eq!(st_spaces, StatusCode::OK);
    let team_entry = body_spaces["spaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "team")
        .unwrap();
    assert_eq!(team_entry["sync_paused_for_upgrade"], true);

    // 4. HTTP `/api/v1/data-plane/sync` AND `/api/v1/sync/compact` return 409 upgrade_required
    let (st_dp, body_dp) = call_uds_json(
        &app,
        Method::POST,
        "/api/v1/data-plane/sync",
        Some("team"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st_dp, StatusCode::CONFLICT, "dp body={body_dp}");
    assert_eq!(body_dp["code"], "upgrade_required");

    let (st_comp, body_comp) = call_uds_json(
        &app,
        Method::POST,
        "/api/v1/sync/compact",
        Some("team"),
        Some(json!({"local_only": false})),
    )
    .await;
    assert_eq!(st_comp, StatusCode::CONFLICT, "compact body={body_comp}");
    assert_eq!(body_comp["code"], "upgrade_required");

    // 5. Direct offline `sync_data_plane(&store, req)` (dispatch_storage.rs path!) is ALSO blocked!
    let team_app = state.registry.resolve(Some("team"), None).unwrap();
    let offline_dp_err = sync_data_plane(&team_app.store, DataPlaneSyncRequest::default())
        .await
        .unwrap_err();
    let offline_upg = find_upgrade_required_error(offline_dp_err.as_ref())
        .expect("offline data_plane sync must enforce target-bound upgrade pause");
    assert_eq!(offline_upg.info.layer, UpgradeLayer::SyncProtocol);
    assert_eq!(offline_upg.info.source, UpgradeSource::Remote);

    // 6. Scheduled sync skips paused `team` without touching Data Plane
    state.registry.run_scheduled_syncs().await;
    assert_eq!(
        fs::read_dir(&team_dp).unwrap().count(),
        0,
        "scheduled sync must not upload data-plane files for a paused space"
    );

    // 7. Opening `newer-local` over HTTP preserves typed 409 local UpgradeRequired instead of 500
    let (st_local, body_local) =
        call_uds_json(&app, Method::GET, "/api/v1/status", Some("newer-local"), None).await;
    assert_eq!(st_local, StatusCode::CONFLICT, "local newer body={body_local}");
    assert_eq!(body_local["code"], "upgrade_required");
    assert_eq!(body_local["upgrade_required"]["source"], "local");
    assert_eq!(body_local["upgrade_required"]["layer"], "sqlite_projection");

    // 8. `GET /api/v1/spaces` STILL succeeds with 200 OK when the selected space is blocked by local 409
    let (st_spaces, body_spaces) =
        call_uds_json(&app, Method::GET, "/api/v1/spaces", Some("newer-local"), None).await;
    assert_eq!(st_spaces, StatusCode::OK, "list_spaces must not fail 409: {body_spaces}");
    assert_eq!(body_spaces["active_space"], "newer-local");
    let space_ids: Vec<&str> = body_spaces["spaces"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["id"].as_str())
        .collect();
    assert!(space_ids.contains(&"default"));
    assert!(space_ids.contains(&"newer-local"));
}
