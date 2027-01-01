use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::Store;
use serde_json::json;
use std::fs;
use tempfile::tempdir;


#[test]
fn store_live_config_credentials_asset_candidates_and_source_lookup() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // live_config & live_credentials reflect disk changes without restart
    assert_eq!(store.live_config().device_label, store.config().device_label);
    assert!(store.live_credentials().mounts.is_empty());
    fs::write(
        dir.path().join("config.toml"),
        "device_label = \"reloaded-mac\"\n",
    )
    .unwrap();
    assert_eq!(store.live_config().device_label, "reloaded-mac");

    // Register a directory asset + file asset to test find_asset_by_source_or_prefix
    let ts = now_utc_rfc3339();
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_dir".into(),
                    uri: "dataset://fs/events".into(),
                    title: "Events Dir".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "external".into(),
                    source_url: "file:///data/ops/events".into(),
                    mount_name: "local_fs".into(),
                    remote_prefix: "/data/ops/events".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "inode/directory".into(),
                    byte_size: 2048,
                    object_count: 10,
                    etag: "e1".into(),
                    schema: json!({}),
                    descriptor: Default::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: ts.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_analytics".into(),
                    uri: "dataset://bkt/analytics".into(),
                    title: "S3 Analytics".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "external".into(),
                    source_url: "s3://bkt/analytics/".into(),
                    mount_name: "s3:bkt".into(),
                    remote_prefix: "analytics/".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "inode/directory".into(),
                    byte_size: 4096,
                    object_count: 5,
                    etag: "e2".into(),
                    schema: json!({}),
                    descriptor: Default::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: ts,
                },
            ],
        )
        .unwrap();

    assert!(store.find_asset_by_source_or_prefix("   ").unwrap().is_none());
    assert_eq!(
        store
            .find_asset_by_source_or_prefix("/data/ops/events")
            .unwrap()
            .unwrap()
            .id,
        "ast_dir"
    );
    assert_eq!(
        store
            .find_asset_by_source_or_prefix("/data/ops/events/2026/batch.parquet")
            .unwrap()
            .unwrap()
            .id,
        "ast_dir"
    );
    assert_eq!(
        store
            .find_asset_by_source_or_prefix("s3://bkt/analytics/")
            .unwrap()
            .unwrap()
            .id,
        "ast_analytics"
    );
    assert_eq!(
        store
            .find_asset_by_source_or_prefix("s3://bkt/analytics/sub/part.parquet")
            .unwrap()
            .unwrap()
            .id,
        "ast_analytics"
    );
    assert!(store
        .find_asset_by_source_or_prefix("/unrelated/path.csv")
        .unwrap()
        .is_none());

    // Asset candidate lifecycle: record -> bump -> dismiss (stays dismissed) -> list -> mark indexed
    assert!(store
        .record_asset_candidate(&kernel_store::AssetCandidateInput { path: "/Users/alice/Downloads/metrics.csv", kind_hint: "file", ext: "csv", byte_size: 1024, session_id: "ses_1", cwd: "/Users/alice", suggested_virtual_path: "Analytics/Series" })
        .unwrap());
    assert!(store
        .record_asset_candidate(&kernel_store::AssetCandidateInput { path: "/Users/alice/Downloads/metrics.csv", kind_hint: "file", ext: "csv", byte_size: 2048, session_id: "ses_1", cwd: "/Users/alice", suggested_virtual_path: "" })
        .unwrap());
    assert!(store
        .record_asset_candidate(&kernel_store::AssetCandidateInput { path: "/Users/alice/Reports/q1/summary.pdf", kind_hint: "file", ext: "pdf", byte_size: 512, session_id: "ses_2", cwd: "/Users/alice/Reports", suggested_virtual_path: "Research/Reports" })
        .unwrap());

    let pending = store.list_asset_candidates(Some("pending"), 50).unwrap();
    assert_eq!(pending.len(), 2);
    let cand = pending
        .iter()
        .find(|c| c.path == "/Users/alice/Downloads/metrics.csv")
        .unwrap();
    assert_eq!(cand.seen_count, 2);
    assert_eq!(cand.byte_size, 2048);
    assert_eq!(cand.suggested_virtual_path, "Analytics/Series");

    // Dismissing preserves status even if touched again
    assert!(store
        .set_asset_candidate_status("/Users/alice/Downloads/metrics.csv", "dismissed")
        .unwrap());
    assert!(!store
        .set_asset_candidate_status("/Users/alice/does_not_exist.csv", "dismissed")
        .unwrap());
    assert!(!store
        .record_asset_candidate(&kernel_store::AssetCandidateInput { path: "/Users/alice/Downloads/metrics.csv", kind_hint: "file", ext: "csv", byte_size: 2048, session_id: "ses_1", cwd: "/Users/alice", suggested_virtual_path: "" })
        .unwrap());

    assert_eq!(store.list_asset_candidates(Some("pending"), 50).unwrap().len(), 1);
    assert_eq!(store.list_asset_candidates(None, 50).unwrap().len(), 2);
    assert_eq!(store.list_asset_candidates(Some("all"), 50).unwrap().len(), 2);

    // mark_candidates_indexed_for_source: empty -> 0, directory prefix -> marks child pending candidate
    assert_eq!(store.mark_candidates_indexed_for_source("  ").unwrap(), 0);
    assert_eq!(
        store
            .mark_candidates_indexed_for_source("file:///Users/alice/Reports/")
            .unwrap(),
        1
    );
    assert!(store.list_asset_candidates(Some("pending"), 50).unwrap().is_empty());

    // Unnudged candidate listing, one-time nudge marking, external hints, and orphan MCP session correlation
    store
        .record_asset_candidate(&kernel_store::AssetCandidateInput { path: "/Users/alice/Data/sales.csv", kind_hint: "file", ext: "csv", byte_size: 4096, session_id: "hook_s1", cwd: "/Users/alice/Data", suggested_virtual_path: "Business/Sales" })
        .unwrap();
    assert_eq!(store.list_unnudged_asset_candidates(Some("hook_s1"), 10).unwrap().len(), 1);
    assert_eq!(store.list_unnudged_asset_candidates(None, 10).unwrap().len(), 1);
    assert_eq!(store.mark_asset_candidates_nudged(&[]).unwrap(), 0);
    assert_eq!(
        store
            .mark_asset_candidates_nudged(&["/Users/alice/Data/sales.csv".into()])
            .unwrap(),
        1
    );
    assert!(store.list_unnudged_asset_candidates(Some("hook_s1"), 10).unwrap().is_empty());

    assert!(!store.record_session_external_hint("hook_s1", "  ").unwrap());
    assert!(store.record_session_external_hint("hook_s1", "AWS S3 / R2").unwrap());
    assert!(!store.record_session_external_hint("hook_s1", "AWS S3 / R2").unwrap());
    assert_eq!(
        store.take_session_external_hints("hook_s1").unwrap(),
        vec!["AWS S3 / R2".to_string()]
    );
    assert!(store.take_session_external_hints("hook_s1").unwrap().is_empty());
}

#[test]
fn hydrated_cache_and_data_plane_hydration_methods() {
    use kernel_core::models::HydratedCacheEntry;

    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(store.hydrated_cache_dir(), dir.path().join("cache").join("hydrated"));
    assert!(store.get_hydrated_cache_entry("missing").unwrap().is_none());

    let mk = |key: &str, asset: &str, bytes: i64, pinned: bool, ts: &str| HydratedCacheEntry {
        cache_key: key.into(),
        asset_id: asset.into(),
        source_url: format!("s3://bucket/{key}"),
        bucket: "bucket".into(),
        object_key: format!("data/{key}"),
        etag: "etag1".into(),
        rel_path: format!("ab/{key}"),
        byte_size: bytes,
        pinned,
        created_at: ts.into(),
        last_accessed_at: ts.into(),
    };

    store
        .upsert_hydrated_cache_entry(&mk("k1", "ast_1", 100, false, "2026-01-01T00:00:01Z"))
        .unwrap();
    store
        .upsert_hydrated_cache_entry(&mk("k2", "ast_2", 200, true, "2026-01-01T00:00:02Z"))
        .unwrap();
    store
        .upsert_hydrated_cache_entry(&mk("k3", "ast_3", 150, false, "2026-01-01T00:00:03Z"))
        .unwrap();

    // Touch k1 so k3 becomes oldest unpinned
    store
        .touch_hydrated_cache_entry("k1", "2026-01-01T00:00:09Z")
        .unwrap();
    let fetched = store.get_hydrated_cache_entry("k1").unwrap().unwrap();
    assert_eq!(fetched.last_accessed_at, "2026-01-01T00:00:09Z");
    assert_eq!(store.list_hydrated_cache_entries().unwrap().len(), 3);

    // Budget fits all 450 bytes -> no eviction
    assert!(store.evict_unpinned_cache_entries(500, false).unwrap().is_empty());

    // Budget 320 bytes -> evicts k3 (150 bytes, oldest unpinned), total becomes 300 <= 320
    let ev1 = store.evict_unpinned_cache_entries(320, false).unwrap();
    assert_eq!(ev1, vec![("ab/k3".to_string(), 150)]);

    // Pin/unpin by asset_id and cache_key
    assert_eq!(store.set_hydrated_cache_pin("ast_1", true).unwrap(), 1);
    assert!(store.get_hydrated_cache_entry("k1").unwrap().unwrap().pinned);
    assert_eq!(store.set_hydrated_cache_pin("k1", false).unwrap(), 1);
    assert!(!store.get_hydrated_cache_entry("k1").unwrap().unwrap().pinned);

    // Force-evict unpinned leaves pinned k2 intact
    let ev2 = store.evict_unpinned_cache_entries(10_000, true).unwrap();
    assert_eq!(ev2, vec![("ab/k1".to_string(), 100)]);
    assert_eq!(store.list_hydrated_cache_entries().unwrap().len(), 1);

    // Explicit remove cleans remaining entry
    store.remove_hydrated_cache_entry("k2").unwrap();
    assert!(store.list_hydrated_cache_entries().unwrap().is_empty());

    // Data plane upload ledger
    assert!(!store.is_data_plane_uploaded("chunk:1").unwrap());
    assert_eq!(store.count_data_plane_uploads().unwrap(), (0, 0));
    store
        .record_data_plane_upload(
            "todo_image:1",
            "todo_images/img1.png.0123456789abcdef.enc",
            "todo_image",
            "abc123",
            512,
            true,
        )
        .unwrap();
    assert!(store.is_data_plane_uploaded("todo_image:1").unwrap());
    assert_eq!(store.count_data_plane_uploads().unwrap(), (1, 512));

    // Transcript chunk hydration: simulate a remote-only chunk op (blob not on disk yet)
    let raw_turn = serde_json::json!({
        "turn_id": "turn_remote_1",
        "session_id": "ses_remote_1",
        "workstream_id": null,
        "host": "codex",
        "turn_index": 0,
        "source_seq": 1,
        "role": "user",
        "phase": "final_answer",
        "timestamp": "2026-01-18T00:00:00Z",
        "content": "Hydrated remote transcript memory check",
        "tool_calls": [],
        "signal_tags": ["decision"],
        "redacted": false,
        "char_len": 39
    });
    let jsonl = format!("{}\n", serde_json::to_string(&raw_turn).unwrap());
    let compressed = zstd::encode_all(jsonl.as_bytes(), 3).unwrap();
    let expected_hash = blake3::hash(&compressed).to_hex().to_string();
    let blob_rel = "blobs/transcripts/ses_remote_1/chunk_0001.jsonl.zst";

    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TranscriptChunkRecorded {
                chunk_id: "chk_remote_1".into(),
                session_id: "ses_remote_1".into(),
                host: "codex".into(),
                cwd: "/tmp/demo".into(),
                repo_root: "/tmp/demo".into(),
                workstream_id: None,
                blob_rel_path: blob_rel.into(),
                blake3_hash: expected_hash.clone(),
                start_turn_index: 0,
                end_turn_index: 0,
                turn_count: 1,
                user_turn_count: 1,
                signal_count: 1,
                user_turn_bitmap: String::new(),
                signal_turn_bitmap: String::new(),
                first_ts: "2026-01-18T00:00:00Z".into(),
                last_ts: "2026-01-18T00:00:00Z".into(),
                timestamp: "2026-01-18T00:00:00Z".into(),
            }],
        )
        .unwrap();

    let chunks = store.list_transcript_chunks_for_sync().unwrap();
    assert_eq!(chunks.len(), 1);
    assert!(!chunks[0].indexed_local);

    // Path traversal rejected
    assert!(store
        .hydrate_local_transcript_chunk("chk_remote_1", "../escape.zst", &expected_hash, &compressed)
        .is_err());
    // Corrupt BLAKE3 rejected fail-closed
    assert!(store
        .hydrate_local_transcript_chunk("chk_remote_1", blob_rel, "bad_hash", &compressed)
        .is_err());
    assert!(!store.store_dir().join(blob_rel).exists());

    // Valid hydration writes blob, indexes turns + FTS5, flips indexed_local = 1, keeps doctor green!
    let outcome = store
        .hydrate_local_transcript_chunk("chk_remote_1", blob_rel, &expected_hash, &compressed)
        .unwrap();
    assert_eq!(outcome, kernel_store::HydrateChunkOutcome::Hydrated(1));
    // Missing chunk returns SkippedMissing (never masquerading as Hydrated!)
    assert_eq!(
        store
            .hydrate_local_transcript_chunk("chk_missing_99", blob_rel, &expected_hash, &compressed)
            .unwrap(),
        kernel_store::HydrateChunkOutcome::SkippedMissing
    );
    assert!(store.store_dir().join(blob_rel).exists());
    let chunks_after = store.list_transcript_chunks_for_sync().unwrap();
    assert!(chunks_after[0].indexed_local);

    let turns = store.read_transcript_turns("ses_remote_1", 0, 10).unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].content, "Hydrated remote transcript memory check");
    assert_eq!(store.local_indexed_turn_stats("ses_remote_1").unwrap(), (1, 0));
    let fts_cnt: i64 = crate::open_ro_index(&store)
        .query_row(
            "SELECT COUNT(*) FROM transcript_turns_fts WHERE session_id = 'ses_remote_1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(fts_cnt, 1);
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn split_memory_and_data_dir_namespace_layout_and_strict_credentials() {
    let tmp = tempfile::tempdir().unwrap();
    let global_home = tmp.path().join("global-home");
    let mem_dir = tmp.path().join("analytics-memory");
    let data_dir = tmp.path().join("analytics-data");
    std::fs::create_dir_all(&global_home).unwrap();

    let mut cfg = kernel_core::config::Config::default();
    cfg.mounts.insert(
        "personal_storage".into(),
        kernel_core::config::MountConfig {
            backend: "s3".into(),
            bucket: "personal-bkt".into(),
            region: "us-east-1".into(),
            access_mode: "read_write".into(),
            ..kernel_core::config::MountConfig::default()
        },
    );
    let mut ns_cfg = kernel_core::config::SpaceConfig::default();
    ns_cfg.label = "Analytics Split".into();
    ns_cfg.memory_dir = mem_dir.to_string_lossy().to_string().into();
    ns_cfg.data_dir = data_dir.to_string_lossy().to_string().into();
    ns_cfg.mounts.insert(
        "telemetry_s3".into(),
        kernel_core::config::MountConfig {
            backend: "s3".into(),
            bucket: "telemetry-bkt".into(),
            region: "us-west-2".into(),
            ..kernel_core::config::MountConfig::default()
        },
    );
    cfg.spaces.insert("analytics".into(), ns_cfg);
    cfg.save(&global_home).unwrap();

    let mut creds = kernel_core::config::CredentialsFile::default();
    creds.mounts.insert(
        "personal_storage".into(),
        kernel_core::config::MountCredentials {
            access_key_id: "p-id".into(),
            secret_access_key: "p-key".into(),
            region: "us-east-1".into(),
            endpoint: String::new(),
        },
    );
    let mut q_creds = kernel_core::config::SpaceCredentials::default();
    q_creds.mounts.insert(
        "telemetry_s3".into(),
        kernel_core::config::MountCredentials {
            access_key_id: "q-id".into(),
            secret_access_key: "q-key".into(),
            region: "us-west-2".into(),
            endpoint: String::new(),
        },
    );
    creds.spaces.insert("analytics".into(), q_creds);
    creds.save_secure(&global_home).unwrap();

    let paths =
        kernel_core::space::resolve_space_paths(&global_home, &cfg, "analytics").unwrap();
    let layout = kernel_store::StoreLayout::for_space(&global_home, &paths);
    let store = Store::open_with_layout(layout).unwrap();

    assert_eq!(store.space_id(), "analytics");
    assert_eq!(store.global_home(), global_home.as_path());
    assert_eq!(store.home(), mem_dir.as_path());
    assert_eq!(store.data_dir(), data_dir.as_path());
    assert_eq!(store.data_store_dir(), data_dir.join("store").as_path());
    assert_eq!(store.hydrated_cache_dir(), data_dir.join("cache/hydrated"));
    assert_eq!(store.run_dir(), global_home.join("run").as_path());

    // Strict config & credentials isolation
    let live_cfg = store.live_config();
    assert!(live_cfg.mounts.contains_key("telemetry_s3"));
    assert!(!live_cfg.mounts.contains_key("personal_storage"));
    let live_creds = store.live_credentials();
    assert_eq!(live_creds.find_mount("telemetry_s3", "").unwrap().access_key_id, "q-id");
    assert!(live_creds.find_mount("personal_storage", "").is_none());

    // Write managed blob -> lands strictly inside data_dir, NOT memory_dir
    let hash = store.write_managed_blob(b"split-data-payload").unwrap();
    let blob_path = store.managed_blob_path(&hash);
    assert!(blob_path.starts_with(&data_dir));
    assert!(blob_path.exists());
    assert!(!mem_dir.join("store/blobs/sha256").exists());

    // Write Control Plane op -> lands strictly inside memory_dir/store/ops
    store
        .commit_ops(
            ActorRef {
                kind: "user".into(),
                client: "test".into(),
                session_id: None,
            },
            Some("personal"),
            vec![OpPayload::TimelineAppend {
                id: "tml_split_1".into(),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: "Split namespace memory op".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: serde_json::json!({}),
                timestamp: "2026-01-19T00:00:00Z".into(),
            }],
        )
        .unwrap();
    store.seal_wal().unwrap();
    assert!(mem_dir.join("store/ops").exists());
    assert!(!data_dir.join("cache/tables.db").exists());
    assert!(store.doctor_verify().unwrap().ok);
}

