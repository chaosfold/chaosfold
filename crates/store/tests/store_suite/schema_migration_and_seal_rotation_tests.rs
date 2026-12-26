//! Schema migration, schema-v20 lossless startup preservation, v1 snapshot compatibility,
//! and replica-bound `SealState` rotation tests (`F02`, `P03`).

use kernel_core::hlc::Hlc;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::oplog::{OpLogManager, SealState};
use kernel_store::replica::ReplicaIdentity;
use kernel_store::{SnapshotManager, Store};
use rusqlite::Connection;
use std::fs;
use tempfile::tempdir;

#[test]
fn f02_hardware_rotation_resets_seal_state_so_new_replica_starts_at_seq_1() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let old_rep = store.replica().replica_id;

    // Author 3 segments under old_rep -> seal.state.json has last_sealed_seq = 3
    for i in 1..=3 {
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::TodoDelete {
                    id: format!("tod_rot_{i}"),
                    timestamp: format!("2026-02-10T00:0{i}:00Z"),
                }],
            )
            .unwrap();
        let seg = store.seal_wal().unwrap().unwrap();
        assert!(seg
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(&format!("{i:06}-")));
    }
    drop(store);

    // Simulate cloning the disk onto a new machine with a different hardware fingerprint
    // AND even simulate a legacy v0.1.4 seal.state.json lacking `replica_id`!
    let rep_path = dir.path().join("replica.json");
    let mut rep: ReplicaIdentity =
        serde_json::from_str(&fs::read_to_string(&rep_path).unwrap()).unwrap();
    rep.hw_fingerprint_sha256 = "0000000000000000000000000000000000000000000000000000000000000001".into();
    fs::write(&rep_path, serde_json::to_vec_pretty(&rep).unwrap()).unwrap();

    let seal_path = dir.path().join("store/ops/seal.state.json");
    fs::write(
        &seal_path,
        r#"{"last_sealed_seq":42,"last_sealed_op_id":"op_legacy_42"}"#,
    )
    .unwrap();

    // Reopen Store -> hardware mismatch rotates replica_id AND resets seal.state.json!
    let cloned = Store::open(dir.path()).unwrap();
    let new_rep = cloned.replica().replica_id;
    assert_ne!(new_rep, old_rep, "hardware change must rotate replica_id");

    cloned
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TodoDelete {
                id: "tod_after_clone".into(),
                timestamp: "2026-02-10T01:00:00Z".into(),
            }],
        )
        .unwrap();
    let new_seg = cloned.seal_wal().unwrap().unwrap();
    assert!(
        new_seg
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("000001-"),
        "rotated replica MUST start at seq 1 instead of inheriting old seq 43, got {:?}",
        new_seg
    );
    let state: SealState =
        serde_json::from_str(&fs::read_to_string(&seal_path).unwrap()).unwrap();
    assert_eq!(state.replica_id, new_rep);
    assert_eq!(state.last_sealed_seq, 1);

    // Also verify crash-window resilience: if seal.state.json still carries an old replica_id
    // (or empty replica_id with another replica's segments present) without `rotated=true` on reopen,
    // sealing under a brand-new replica still resets to seq 1!
    let mut mgr = OpLogManager::open(cloned.store_dir(), "rep_crash_rotated".into()).unwrap();
    mgr.append(&OpEnvelope {
        op_id: "op_crash_rot_1".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(2_000_000, 0, "rep_crash_rotated"),
        replica_id: "rep_crash_rotated".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::TodoDelete {
            id: "tod_crash_rot".into(),
            timestamp: "2026-02-10T02:00:00Z".into(),
        },
    })
    .unwrap();
    let seg_crash = mgr.seal_wal().unwrap().unwrap();
    assert!(seg_crash
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("000001-"));
}

#[test]
fn p03_schema_rebuild_preserves_machine_local_tables_without_legacy_promotion() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // Seed a real transcript chunk + session + machine-local rows (cwd_workstream_hints,
    // data_plane_uploads for todo_image)
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![OpPayload::TranscriptChunkRecorded {
                chunk_id: "chk_rebuild_01".into(),
                session_id: "ses_rebuild_01".into(),
                host: "generic".into(),
                workstream_id: None,
                cwd: "/demo-lab".into(),
                repo_root: "/demo-lab".into(),
                blob_rel_path: "blobs/transcripts/ses_rebuild_01/chk_rebuild_01.jsonl.zst".into(),
                blake3_hash: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                    .into(),
                start_turn_index: 0,
                end_turn_index: 1,
                turn_count: 2,
                user_turn_count: 1,
                signal_count: 0,
                user_turn_bitmap: String::new(),
                signal_turn_bitmap: String::new(),
                first_ts: "2026-02-10T10:00:00Z".into(),
                last_ts: "2026-02-10T10:01:00Z".into(),
                timestamp: "2026-02-10T10:01:00Z".into(),
            }],
        )
        .unwrap();
    store.seal_wal().unwrap();

    // Populate machine-local tables (todo_image marker + cwd_workstream_hints)
    store
        .record_data_plane_upload(
            "todo_image:dest_dp:todo_images/aaaa.png.0123456789abcdef.enc",
            "todo_images/aaaa.png.0123456789abcdef.enc",
            "todo_image",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            1024,
            true,
        )
        .unwrap();
    drop(store);

    // Downgrade schema_version in cache/index.db to trigger clean rebuild while preserving
    // all 7 machine-local tables (cwd_workstream_hints, data_plane_uploads, etc.)
    {
        let conn = Connection::open(dir.path().join("cache/index.db")).unwrap();
        conn.execute(
            "UPDATE meta_state SET value = '25' WHERE key = 'schema_version'",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO cwd_workstream_hints(repo_or_cwd, last_workstream_id, updated_at)
             VALUES ('/demo-lab', 'ws_preserved_01', '2026-02-10T10:05:00Z')",
            [],
        )
        .unwrap();
    }

    // Reopen Store -> triggers schema rebuild!
    let upgraded = Store::open(dir.path()).unwrap();

    // 1. Machine-local tables MUST survive the rebuild intact!
    assert_eq!(upgraded.count_data_plane_uploads().unwrap(), (1, 1024));
    {
        let conn = Connection::open(dir.path().join("cache/index.db")).unwrap();
        let hint: String = conn
            .query_row(
                "SELECT last_workstream_id FROM cwd_workstream_hints WHERE repo_or_cwd = '/demo-lab'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(hint, "ws_preserved_01");
        let ver: String = conn
            .query_row(
                "SELECT value FROM meta_state WHERE key = 'schema_version'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ver, kernel_core::branding::SQLITE_SCHEMA_VERSION.to_string());
    }

    // 2. Pure v2 NEVER auto-promotes ephemeral data_plane_uploads into transcript_remote_objects
    assert!(upgraded
        .list_transcript_remote_objects("ses_rebuild_01")
        .unwrap()
        .is_empty());

    // 3. Doctor verify MUST pass 100%
    let doc = upgraded.doctor_verify().unwrap();
    assert!(doc.ok, "doctor_verify failed after schema rebuild: {doc:?}");
    assert!(doc.live_counts.contains_key("scope_redirects"));
    assert!(doc.live_counts.contains_key("asset_id_aliases"));
    assert!(doc.live_counts.contains_key("entity_tombstones"));
}

#[test]
fn wave0_v1_legacy_snapshot_restores_cleanly_into_v20_schema_and_normalizes_defaults() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // Synthesize a legacy v0.1.4 format_v = 1 snapshot JSONL chunk lacking raw_scope_id,
    // asset hlc_sort/version_rank/winner_op_id, and transcript_remote_objects state/key_fingerprint.
    let v1_chunk_jsonl = concat!(
        r#"{"t":"workstream","d":{"id":"ws_v1","scope_id":"project:demo-lab","slug":"v1-ws","title":"Legacy WS","status":"active","goal":"","current_state":"","cautions_json":"[]","decisions_json":"[]","blockers_json":"[]","open_questions_json":"[]","next_steps_json":"[]","touched_files_json":"[]","provenance_json":"{}","repo_refs_json":"[]","canvas_layout_json":"{}","revision":"rev_ws","hlc_sort":"0001770000000000-00000000-rep_old","created_at":"2026-01-10T00:00:00Z","updated_at":"2026-01-10T00:00:00Z","deleted":0}}"#,
        "\n",
        r#"{"t":"asset","d":{"id":"ast_v1","scope_id":"project:demo-lab","uri":"cf://tables/service_metrics","title":"Legacy Asset","description":"","kind":"table","storage_mode":"managed","source_url":"","mount_name":"","remote_prefix":"","local_blob_sha256":"","mime_type":"application/octet-stream","byte_size":42,"object_count":1,"etag":"","schema_json":"{}","descriptor_json":"{}","current_version":"v1","tags_json":"[]","derived_from_json":"[]","provenance_json":"{}","verification_status":"verified","revision":"rev_ast","created_at":"2026-01-10T00:00:00Z","updated_at":"2026-01-10T00:00:00Z","deleted":0}}"#,
        "\n",
        r#"{"t":"transcript_remote_object","d":{"destination_id":"dest_v1","remote_key":"transcripts/s1/c1.jsonl.zst","session_id":"s1","chunk_id":"c1","blake3_hash":"abcd","encrypted":0,"deleted":0,"updated_at":"2026-01-10T00:00:00Z"}}"#,
        "\n",
        r#"{"t":"transcript_remote_object","d":{"destination_id":"dest_v1","remote_key":"transcripts/s2/c2.jsonl.zst","session_id":"s2","chunk_id":"c2","blake3_hash":"ef01","encrypted":0,"deleted":1,"updated_at":"2026-01-10T00:05:00Z"}}"#,
        "\n"
    );
    let compressed = kernel_core::limits::zstd_encode_bounded(
        v1_chunk_jsonl.as_bytes(),
        kernel_core::limits::MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES,
        3,
        "legacy v1 snapshot chunk",
    )
    .unwrap();
    let chunk_hash = blake3::hash(&compressed).to_hex().to_string();
    let v1_manifest_json = serde_json::json!({
        "snapshot_id": "snap-20260110000000-legacyv1",
        "format_v": 1,
        "created_at": "2026-01-10T00:05:00Z",
        "covered_frontier": { "rep_old": 5 },
        "chunks": [{
            "kind": "core",
            "bucket": null,
            "seq": 0,
            "blake3_hash": chunk_hash,
            "raw_bytes": v1_chunk_jsonl.len(),
            "compressed_bytes": compressed.len(),
            "row_count": 4
        }],
        "table_counts": { "workstreams": 1, "assets": 1, "transcript_remote_objects": 2 }
    });
    let manifest: kernel_store::SnapshotManifest =
        serde_json::from_value(v1_manifest_json).unwrap();
    assert_eq!(manifest.format_v, 1);

    // Pure-v2 Store MUST fail closed on legacy format_v = 1 and format_v = 2 snapshots!
    let err_v1 = store
        .restore_from_remote_snapshot(&manifest, &[(chunk_hash.clone(), compressed.clone())], false)
        .unwrap_err()
        .to_string();
    assert!(
        err_v1.contains("unsupported snapshot format_v 1"),
        "expected strict format_v=1 rejection, got: {err_v1}"
    );
    let mut v2_manifest = manifest.clone();
    v2_manifest.format_v = 2;
    let err_v2 = store
        .restore_from_remote_snapshot(&v2_manifest, &[(chunk_hash, compressed)], false)
        .unwrap_err()
        .to_string();
    assert!(
        err_v2.contains("unsupported snapshot format_v 2"),
        "expected strict format_v=2 rejection, got: {err_v2}"
    );

    // Preflight on Store::open also fails closed before mutating WAL or cache when a legacy local snapshot is present.
    let preflight_dir = tempdir().unwrap();
    fs::create_dir_all(SnapshotManager::manifests_dir(&preflight_dir.path().join("store"))).unwrap();
    fs::write(
        SnapshotManager::manifest_path(&preflight_dir.path().join("store"), &manifest.snapshot_id),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(
        SnapshotManager::latest_pointer_path(&preflight_dir.path().join("store")),
        serde_json::to_vec(&serde_json::json!({ "snapshot_id": manifest.snapshot_id })).unwrap(),
    )
    .unwrap();
    let preflight_err = Store::open(preflight_dir.path())
        .err()
        .expect("Store::open preflight must fail closed on legacy format_v=1")
        .to_string();
    assert!(
        preflight_err.contains("unsupported snapshot format_v 1"),
        "Store::open preflight must fail closed on legacy format_v=1: {preflight_err}"
    );

    // Repeated compactions of a v2 Store preserve exact covered_segment_names, format_v=3,
    // and memory_activation_stats parity with zero double-replay!
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::MemoryUpsert {
                id: "mem_v2_act".into(),
                key: "demo-lab.activation-parity".into(),
                name: "activation-parity".into(),
                title: "Activation Parity".into(),
                layer: "procedural".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "procedural".into(),
                description: "Verify no double-pulse on rebuild across repeated compactions".into(),
                body: "Body".into(),
                base_op_id: String::new(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 0,
                last_updated_at: "2026-02-10T10:00:00Z".into(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: serde_json::json!({}),
            }],
        )
        .unwrap();
    let (v3_after_mem, comp_rep) = store.compact_local(90, true).unwrap();
    assert_eq!(v3_after_mem.format_v, kernel_store::SNAPSHOT_FORMAT_VERSION);
    assert_eq!(comp_rep.covered_segments_pruned, 1);
    assert!(
        !v3_after_mem.covered_segment_names.is_empty(),
        "compacted manifest must record exact absorbed segment names"
    );
    let doc1 = store.doctor_verify().unwrap();
    assert!(
        doc1.ok,
        "doctor_verify must preserve exact memory_activation_stats parity: {:?}",
        doc1.content_mismatches
    );
    assert_eq!(doc1.total_ops_replayed, 0);

    let (v3_second, _) = store.compact_local(90, true).unwrap();
    assert_eq!(v3_second.format_v, kernel_store::SNAPSHOT_FORMAT_VERSION);
    assert_eq!(v3_second.covered_segment_names, v3_after_mem.covered_segment_names);
    assert!(store.doctor_verify().unwrap().ok);
    assert!(SnapshotManager::load_latest_local_manifest(store.store_dir())
        .unwrap()
        .is_some());
}
