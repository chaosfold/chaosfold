use kernel_core::config::{Config, CredentialsFile, MountCredentials, RedactMode};
use kernel_core::models::TranscriptTurn;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::remote::{save_remote_state, RemoteAccessState};
use kernel_store::{OpLogManager, Store, TranscriptIngestInput};
use serde_json::json;
use std::fs;
use tempfile::tempdir;

#[test]
fn p1_08_transcript_cursor_recovery_fills_prefix_and_tail_holes() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // Seed middle chunk [2..3] BEFORE cursor exists, simulating a missing prefix [0..1]
    // and upcoming tail [4..5].
    let mid_turns = vec![
        TranscriptTurn {
            turn_id: "ses_hole#2".into(),
            session_id: "ses_hole".into(),
            workstream_id: None,
            host: "generic".into(),
            turn_index: 2,
            source_seq: 2,
            role: "user".into(),
            phase: String::new(),
            timestamp: "2026-02-12T10:02:00Z".into(),
            content: "Turn 2 already recorded".into(),
            tool_calls: Vec::new(),
            signal_tags: Vec::new(),
            redacted: false,
            char_len: 23,
        },
        TranscriptTurn {
            turn_id: "ses_hole#3".into(),
            session_id: "ses_hole".into(),
            workstream_id: None,
            host: "generic".into(),
            turn_index: 3,
            source_seq: 3,
            role: "assistant".into(),
            phase: String::new(),
            timestamp: "2026-02-12T10:03:00Z".into(),
            content: "Turn 3 already recorded".into(),
            tool_calls: Vec::new(),
            signal_tags: Vec::new(),
            redacted: false,
            char_len: 23,
        },
    ];
    let mut mid_jsonl = String::new();
    for t in &mid_turns {
        mid_jsonl.push_str(&serde_json::to_string(t).unwrap());
        mid_jsonl.push('\n');
    }
    let compressed = zstd::stream::encode_all(mid_jsonl.as_bytes(), 3).unwrap();
    let mid_hash = blake3::hash(&compressed).to_hex().to_string();
    let mid_rel = format!("blobs/transcripts/ses_hole/000001-{}.jsonl.zst", &mid_hash[..16]);
    kernel_store::replica::atomic_write_bytes(&store.data_store_dir().join(&mid_rel), &compressed)
        .unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptChunkRecorded {
                chunk_id: "tchk_mid_2_3".into(),
                session_id: "ses_hole".into(),
                host: "generic".into(),
                workstream_id: None,
                cwd: "/Users/dev/demo-lab".into(),
                repo_root: "/Users/dev/demo-lab".into(),
                blob_rel_path: mid_rel,
                blake3_hash: mid_hash,
                start_turn_index: 2,
                end_turn_index: 3,
                turn_count: 2,
                user_turn_count: 1,
                signal_count: 0,
                user_turn_bitmap: String::new(),
                signal_turn_bitmap: String::new(),
                first_ts: "2026-02-12T10:02:00Z".into(),
                last_ts: "2026-02-12T10:03:00Z".into(),
                timestamp: "2026-02-12T10:03:00Z".into(),
            }],
        )
        .unwrap();

    // Source file contains all 6 turns (0..=5); NO cursor row exists yet.
    let src = dir.path().join("full_6_turns.jsonl");
    let lines = [
        r#"{"role":"user","content":"Turn 0 missing prefix","timestamp":"2026-02-12T10:00:00Z"}"#,
        r#"{"role":"assistant","content":"Turn 1 missing prefix","timestamp":"2026-02-12T10:01:00Z"}"#,
        r#"{"role":"user","content":"Turn 2 already recorded","timestamp":"2026-02-12T10:02:00Z"}"#,
        r#"{"role":"assistant","content":"Turn 3 already recorded","timestamp":"2026-02-12T10:03:00Z"}"#,
        r#"{"role":"user","content":"Turn 4 new tail","timestamp":"2026-02-12T10:04:00Z"}"#,
        r#"{"role":"assistant","content":"Turn 5 new tail","timestamp":"2026-02-12T10:05:00Z"}"#,
    ];
    fs::write(&src, format!("{}\n", lines.join("\n"))).unwrap();

    let rep = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &src,
            host_hint: "generic",
            session_id_override: Some("ses_hole"),
            workstream_id: None,
            cwd: "/Users/dev/demo-lab",
            repo_root: "/Users/dev/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert!(!rep.skipped);
    assert_eq!(rep.new_turns, 4, "must recover [0..1] AND append [4..5] while skipping [2..3]");

    // All 6 turns must exist in order with 3 distinct non-overlapping chunks!
    let turns = store.read_transcript_turns("ses_hole", 0, 20).unwrap();
    let indices: Vec<i64> = turns.iter().map(|t| t.turn_index).collect();
    assert_eq!(indices, vec![0, 1, 2, 3, 4, 5]);
    assert_eq!(turns[0].content, "Turn 0 missing prefix");
    assert_eq!(turns[5].content, "Turn 5 new tail");
    assert_eq!(store.list_transcript_chunks_for_sync().unwrap().len(), 3);
    assert!(store.doctor_verify().unwrap().ok);

    // Re-ingest must skip cleanly without duplicating anything.
    let rep2 = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &src,
            host_hint: "generic",
            session_id_override: Some("ses_hole"),
            workstream_id: None,
            cwd: "/Users/dev/demo-lab",
            repo_root: "/Users/dev/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert!(rep2.skipped);
    assert_eq!(store.read_transcript_turns("ses_hole", 0, 20).unwrap().len(), 6);
}

#[test]
fn p2_13_live_security_bundle_hot_reloads_rotated_credentials_and_retains_old() {
    let dir = tempdir().unwrap();
    let secret_old = "cf_old_rot_secret_9911223344";
    let secret_new = "cf_new_rot_secret_5566778899";

    let mut cfg = Config::default();
    cfg.redact_mode = RedactMode::Mask;
    cfg.save(dir.path()).unwrap();

    let mut creds = CredentialsFile::default();
    creds.mounts.insert(
        "s3".into(),
        MountCredentials {
            access_key_id: "DEMO_ACCESS_KEY_123456".into(),
            secret_access_key: secret_old.into(),
            region: "us-east-1".into(),
            endpoint: "https://s3.example.com".into(),
        },
    );
    creds.save_secure(dir.path()).unwrap();

    let store = Store::open(dir.path()).unwrap();
    let g1 = store.guard_text(&format!("leak {secret_old}")).unwrap();
    assert!(!g1.contains(secret_old));
    assert!(g1.contains("[REDACTED:known_secret]"));

    // Rotate credentials on disk WITHOUT restarting Store.
    creds.mounts.get_mut("s3").unwrap().secret_access_key = secret_new.into();
    creds.save_secure(dir.path()).unwrap();

    // New secret MUST be redacted immediately AND old secret MUST stay redacted across rotation!
    let g_new = store.guard_text(&format!("new={secret_new}")).unwrap();
    assert!(!g_new.contains(secret_new), "new rotated credential must be redacted live");
    let g_old = store.guard_text(&format!("old={secret_old}")).unwrap();
    assert!(!g_old.contains(secret_old), "rotated-out credential must remain redacted during window");

    // Live commit_ops also sanitizes rotated credentials using live_security().
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::MemoryUpsert {
                id: "mem_rot".into(),
                key: "personal.rot-check".into(),
                name: "rot-check".into(),
                title: "Rotation Check".into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: format!("contains {secret_new}"),
                body: format!("old {secret_old} and new {secret_new}"),
                base_op_id: String::new(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: "knowledge".into(),
                stage: String::new(),
                actionability: "reference".into(),
                recurrence_count: 1,
                last_updated_at: "2026-02-12T10:00:00Z".into(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            }],
        )
        .unwrap();
    let mem = store.get_memory("personal.rot-check").unwrap().unwrap();
    assert!(!mem.description.contains(secret_new));
    assert!(!mem.body.contains(secret_old));
    assert!(!mem.body.contains(secret_new));

    // Hot-reload redact_mode from Mask -> Block without restart!
    cfg.redact_mode = RedactMode::Block;
    cfg.save(dir.path()).unwrap();
    assert!(store.guard_text(&format!("blocked {secret_new}")).is_err());

    // Invalid config.toml preserves last known-good config (Block).
    fs::write(dir.path().join("config.toml"), "invalid = [toml").unwrap();
    assert_eq!(store.live_config().redact_mode, RedactMode::Block);
}

#[test]
fn p3_02_remote_ingest_report_distinguishes_decoded_applied_and_duplicate() {
    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();
    let store_a = Store::open(dir_a.path()).unwrap();
    let store_b = Store::open(dir_b.path()).unwrap();

    store_a
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::TimelineAppend {
                    id: "tml_p302_1".into(),
                    timestamp: "2026-02-12T10:00:00Z".into(),
                    workstream_id: None,
                    todo_id: None,
                    kind: "milestone".into(),
                    summary: "First event".into(),
                    details: String::new(),
                    files: Vec::new(),
                    commit_sha: String::new(),
                    metadata: json!({}),
                },
                OpPayload::TimelineAppend {
                    id: "tml_p302_2".into(),
                    timestamp: "2026-02-12T10:01:00Z".into(),
                    workstream_id: None,
                    todo_id: None,
                    kind: "milestone".into(),
                    summary: "Second event".into(),
                    details: String::new(),
                    files: Vec::new(),
                    commit_sha: String::new(),
                    metadata: json!({}),
                },
            ],
        )
        .unwrap();
    store_a.seal_wal().unwrap();
    let segs = OpLogManager::list_sealed_segments(store_a.store_dir()).unwrap();
    assert_eq!(segs.len(), 1);
    let dst_dir = store_b.store_dir().join("ops").join(&segs[0].replica_id);
    let dst_seg = dst_dir.join(&segs[0].filename);
    kernel_store::replica::atomic_write_bytes(&dst_seg, &fs::read(&segs[0].path).unwrap()).unwrap();

    let rep1 = store_b.ingest_remote_segments(&[dst_seg.clone()]).unwrap();
    assert_eq!(rep1.ops_decoded, 2);
    assert_eq!(rep1.ops_applied, 2);
    assert_eq!(rep1.ops_duplicate, 0);

    // Re-ingesting the exact same segment must report 0 newly applied and 2 duplicates!
    let rep2 = store_b.ingest_remote_segments(&[dst_seg]).unwrap();
    assert_eq!(rep2.ops_decoded, 2);
    assert_eq!(rep2.ops_applied, 0);
    assert_eq!(rep2.ops_duplicate, 2);
}

#[test]
fn p1_02_managed_and_todo_image_blobs_and_remote_state_publish_cleanly() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    let blob_hash = store.write_managed_blob(b"durable-managed-blob").unwrap();
    assert_eq!(
        fs::read(store.managed_blob_path(&blob_hash)).unwrap(),
        b"durable-managed-blob"
    );
    let (img_file, img_path) = store.write_todo_image_blob(b"fake-png-bytes", "png").unwrap();
    assert!(img_file.ends_with(".png"));
    assert_eq!(fs::read(&img_path).unwrap(), b"fake-png-bytes");

    save_remote_state(
        dir.path(),
        &RemoteAccessState {
            provider: "tailscale".into(),
            mode: "https".into(),
            url: "https://demo.example.com".into(),
            local_port: 3737,
            serve_port: 443,
            dns_name: "demo.example.com".into(),
            https_only_hosts: vec!["demo.example.com".into()],
            tcp_hosts: Vec::new(),
            updated_at: "2026-02-12T10:00:00Z".into(),
        },
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(kernel_core::remote::remote_state_path(dir.path()))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}
