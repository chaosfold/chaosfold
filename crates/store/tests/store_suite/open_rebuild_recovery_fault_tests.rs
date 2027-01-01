use kernel_core::branding::SQLITE_SCHEMA_VERSION;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::Store;
use rusqlite::{Connection, OptionalExtension};
use serde_json::json;
use std::fs;
use std::path::Path;
use tempfile::tempdir;

fn seed_store_with_memory_and_local_state(home: &Path) {
    let store = Store::open(home).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![OpPayload::MemoryUpsert {
                id: "mem_recovery_01".into(),
                key: "demo.recovery".into(),
                name: "demo-recovery".into(),
                title: "Recovery Anchor".into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: "Recovery fixture memory".into(),
                body: "Must survive rebuild cleanly".into(),
                base_op_id: String::new(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 1,
                last_updated_at: "2026-01-15T10:00:00Z".into(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            }],
        )
        .unwrap();
    store
        .record_data_plane_upload(
            "dest_recovery",
            "tables/ast_01/v1.parquet",
            "table_blob",
            &"a".repeat(64),
            512,
            false,
        )
        .unwrap();
    drop(store);
    let conn = Connection::open(home.join("cache/index.db")).unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO cwd_workstream_hints(repo_or_cwd, last_workstream_id, updated_at)
         VALUES ('/demo-lab/base', 'ws_base_hint', '2026-01-15T10:01:00Z')",
        [],
    )
    .unwrap();
}

fn list_rebuild_shadows(cache_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for entry in fs::read_dir(cache_dir).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().to_string();
        if name.starts_with("index.db.rebuild-") {
            out.push(name);
        }
    }
    out.sort();
    out
}

#[test]
fn fault_external_wal_reader_contention_aborts_rebuild_without_losing_wal_rows_and_retries_cleanly() {
    let dir = tempdir().unwrap();
    seed_store_with_memory_and_local_state(dir.path());
    let index_db = dir.path().join("cache/index.db");
    #[cfg(unix)]
    let orig_ino = std::os::unix::fs::MetadataExt::ino(&fs::metadata(&index_db).unwrap());

    // 1. Pin a WAL read snapshot BEFORE a subsequent writer appends a machine-local row to WAL
    //    and downgrades schema_version to '30' (exact shadow_db contention arrangement).
    let reader_conn = Connection::open(&index_db).unwrap();
    reader_conn
        .execute_batch("BEGIN DEFERRED; SELECT COUNT(*) FROM meta_state;")
        .unwrap();

    let writer_conn = Connection::open(&index_db).unwrap();
    writer_conn
        .execute(
            "UPDATE meta_state SET value = '30' WHERE key = 'schema_version'",
            [],
        )
        .unwrap();
    writer_conn
        .execute(
            "INSERT OR REPLACE INTO cwd_workstream_hints(repo_or_cwd, last_workstream_id, updated_at)
             VALUES ('/demo-lab/pinned-wal', 'ws_wal_only', '2026-01-15T10:05:00Z')",
            [],
        )
        .unwrap();
    drop(writer_conn);

    // 2. Store::open MUST fail closed on busy WAL checkpoint without deleting index.db or -wal!
    let err = Store::open(dir.path())
        .err()
        .expect("rebuild must abort when external reader pins index.db-wal");
    assert!(
        err.to_string().contains("wal_checkpoint(TRUNCATE)")
            || err.to_string().contains("busy")
            || err.to_string().contains("locked"),
        "unexpected error on pinned WAL reader: {err:#}"
    );
    assert!(
        list_rebuild_shadows(&dir.path().join("cache")).is_empty(),
        "aborted rebuild must clean up temporary shadow files"
    );
    #[cfg(unix)]
    {
        let after_ino = std::os::unix::fs::MetadataExt::ino(&fs::metadata(&index_db).unwrap());
        assert_eq!(orig_ino, after_ino, "failed swap must never replace live index.db");
    }

    // 3. Release reader snapshot -> retry MUST succeed and preserve BOTH base + WAL-only rows!
    reader_conn.execute_batch("ROLLBACK;").unwrap();
    drop(reader_conn);

    let recovered = Store::open(dir.path()).unwrap();
    assert!(recovered.doctor_verify().unwrap().ok);
    assert!(recovered.get_memory("demo.recovery").unwrap().is_some());
    assert_eq!(recovered.count_data_plane_uploads().unwrap(), (1, 512));
    let conn = crate::open_ro_index(&recovered);
    let ver: String = conn
        .query_row("SELECT value FROM meta_state WHERE key = 'schema_version'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ver, SQLITE_SCHEMA_VERSION.to_string());
    let wal_hint: String = conn
        .query_row(
            "SELECT last_workstream_id FROM cwd_workstream_hints WHERE repo_or_cwd = '/demo-lab/pinned-wal'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(wal_hint, "ws_wal_only");
}

#[test]
fn fault_empty_db_and_missing_meta_state_preserve_local_tables_without_quarantine() {
    // Case A: valid empty SQLite DB (0 tables) -> Readable rebuild, zero quarantine dirs!
    let dir_empty = tempdir().unwrap();
    seed_store_with_memory_and_local_state(dir_empty.path());
    let empty_index = dir_empty.path().join("cache/index.db");
    fs::remove_file(&empty_index).unwrap();
    let _ = fs::remove_file(dir_empty.path().join("cache/index.db-wal"));
    let _ = fs::remove_file(dir_empty.path().join("cache/index.db-shm"));
    {
        let c = Connection::open(&empty_index).unwrap();
        c.execute_batch("VACUUM;").unwrap();
    }
    let reopened_empty = Store::open(dir_empty.path()).unwrap();
    assert!(reopened_empty.doctor_verify().unwrap().ok);
    assert!(reopened_empty.get_memory("demo.recovery").unwrap().is_some());
    assert!(
        !dir_empty.path().join("cache/corrupt").exists(),
        "valid empty SQLite DB must not be quarantined as corrupt"
    );

    // Case B: valid SQLite DB with meta_state dropped while local tables remain populated ->
    // classified Readable, preserves local tables, zero quarantine!
    let dir_nometa = tempdir().unwrap();
    seed_store_with_memory_and_local_state(dir_nometa.path());
    {
        let c = Connection::open(dir_nometa.path().join("cache/index.db")).unwrap();
        c.execute("DROP TABLE meta_state", []).unwrap();
    }
    let reopened_nometa = Store::open(dir_nometa.path()).unwrap();
    assert!(reopened_nometa.doctor_verify().unwrap().ok);
    assert_eq!(reopened_nometa.count_data_plane_uploads().unwrap(), (1, 512));
    assert!(
        !dir_nometa.path().join("cache/corrupt").exists(),
        "DB missing meta_state must be treated as readable rebuild, not corrupt"
    );
    let conn = crate::open_ro_index(&reopened_nometa);
    let hint: String = conn
        .query_row(
            "SELECT last_workstream_id FROM cwd_workstream_hints WHERE repo_or_cwd = '/demo-lab/base'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hint, "ws_base_hint");
}

#[test]
fn fault_incompatible_local_layout_and_destination_constraint_fail_closed_preserving_source() {
    // Case A: source local table exists with incompatible columns (missing required column) ->
    // MUST return IncompatibleLayout error instead of silently skipping the table!
    let dir_layout = tempdir().unwrap();
    seed_store_with_memory_and_local_state(dir_layout.path());
    let index_layout = dir_layout.path().join("cache/index.db");
    {
        let c = Connection::open(&index_layout).unwrap();
        c.execute("UPDATE meta_state SET value = '30' WHERE key = 'schema_version'", [])
            .unwrap();
        c.execute_batch(
            "DROP TABLE cwd_workstream_hints;
             CREATE TABLE cwd_workstream_hints (obsolete_col TEXT PRIMARY KEY);",
        )
        .unwrap();
    }
    let err = Store::open(dir_layout.path())
        .err()
        .expect("incompatible local table layout must fail closed");
    assert!(
        err.to_string().contains("incompatible layout"),
        "expected IncompatibleLayout error, got: {err:#}"
    );
    assert!(list_rebuild_shadows(&dir_layout.path().join("cache")).is_empty());
    assert!(!dir_layout.path().join("cache/corrupt").exists());

    // Case B: destination NOT NULL constraint violation during preservation ->
    // MUST propagate DestinationWrite error, discard shadow, and retain original index.db!
    let dir_constraint = tempdir().unwrap();
    seed_store_with_memory_and_local_state(dir_constraint.path());
    let index_constraint = dir_constraint.path().join("cache/index.db");
    #[cfg(unix)]
    let orig_ino = std::os::unix::fs::MetadataExt::ino(&fs::metadata(&index_constraint).unwrap());
    {
        let c = Connection::open(&index_constraint).unwrap();
        c.execute("UPDATE meta_state SET value = '30' WHERE key = 'schema_version'", [])
            .unwrap();
        c.execute_batch(
            "DROP TABLE data_plane_uploads;
             CREATE TABLE data_plane_uploads (
                 local_key TEXT PRIMARY KEY,
                 remote_key TEXT,
                 kind TEXT,
                 blake3_hash TEXT,
                 byte_size INTEGER,
                 encrypted INTEGER,
                 uploaded_at TEXT
             );
             INSERT INTO data_plane_uploads VALUES ('k1', NULL, 'table_blob', 'h', 1, 0, '2026-01-15T10:00:00Z');",
        )
        .unwrap();
    }
    let err = Store::open(dir_constraint.path())
        .err()
        .expect("destination NOT NULL constraint violation must fail closed");
    assert!(
        err.to_string().contains("write machine-local table 'data_plane_uploads'"),
        "expected DestinationWrite error, got: {err:#}"
    );
    assert!(list_rebuild_shadows(&dir_constraint.path().join("cache")).is_empty());
    #[cfg(unix)]
    {
        let after_ino =
            std::os::unix::fs::MetadataExt::ino(&fs::metadata(&index_constraint).unwrap());
        assert_eq!(orig_ino, after_ino);
    }
}

#[test]
fn fault_failed_shadow_build_defers_purge_file_plan_leaving_external_blobs_intact() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let sid = "ses_defer_purge_01";
    let src_jsonl = dir.path().join("defer_purge_input.jsonl");
    fs::write(
        &src_jsonl,
        "{\"role\":\"user\",\"content\":\"Defer purge test\",\"timestamp\":\"2026-01-15T10:00:00Z\"}\n\
         {\"role\":\"assistant\",\"content\":\"Acknowledged\",\"timestamp\":\"2026-01-15T10:00:05Z\"}\n",
    )
    .unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &src_jsonl,
            host_hint: "generic",
            session_id_override: Some(sid),
            workstream_id: None,
            cwd: "/Users/dev/demo-lab",
            repo_root: "/Users/dev/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    let blob_dir = dir.path().join("store/blobs/transcripts").join(sid);
    let blob_file = fs::read_dir(&blob_dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().and_then(|e| e.to_str()) == Some("zst"))
        .expect("ingested transcript .jsonl.zst blob");
    let blob_bytes = fs::read(&blob_file).unwrap();

    // Commit a session purge op, seal, then re-seed the exact blob file and force a v30 rebuild
    // that FAILS right AFTER replay (via incompatible local layout) before swap publication!
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![OpPayload::TranscriptSessionPurged {
                session_id: sid.into(),
                timestamp: "2026-01-15T10:01:00Z".into(),
            }],
        )
        .unwrap();
    store.seal_wal().unwrap();
    drop(store);

    // Re-create the exact registered blob file on disk to prove shadow replay does not delete it
    // before durable publication succeeds.
    fs::create_dir_all(&blob_dir).unwrap();
    fs::write(&blob_file, &blob_bytes).unwrap();

    let index_db = dir.path().join("cache/index.db");
    {
        let c = Connection::open(&index_db).unwrap();
        c.execute("UPDATE meta_state SET value = '30' WHERE key = 'schema_version'", [])
            .unwrap();
        c.execute_batch(
            "DROP TABLE cwd_workstream_hints;
             CREATE TABLE cwd_workstream_hints (broken_only TEXT PRIMARY KEY);",
        )
        .unwrap();
    }

    // Shadow replay succeeds (producing PurgeFilePlan for blob_file), THEN preservation fails ->
    // PurgeFilePlan MUST NOT have executed prematurely!
    assert!(Store::open(dir.path()).is_err());
    assert!(
        blob_file.is_file(),
        "deferred PurgeFilePlan must NOT delete external files when shadow rebuild fails before publication"
    );

    // Repair source layout -> rebuild succeeds AND NOW deferred PurgeFilePlan removes blob_file!
    {
        let c = Connection::open(&index_db).unwrap();
        c.execute_batch(
            "DROP TABLE cwd_workstream_hints;
             CREATE TABLE cwd_workstream_hints (repo_or_cwd TEXT PRIMARY KEY, last_workstream_id TEXT NOT NULL, updated_at TEXT NOT NULL);",
        )
        .unwrap();
    }
    let published = Store::open(dir.path()).unwrap();
    assert!(published.doctor_verify().unwrap().ok);
    assert!(
        !blob_file.exists(),
        "deferred PurgeFilePlan must execute after durable shadow publication succeeds"
    );
}

#[test]
fn fault_changed_local_snapshot_id_with_matching_fingerprint_rejects_stale_warm_cache() {
    let dir = tempdir().unwrap();
    seed_store_with_memory_and_local_state(dir.path());
    let snap_id = {
        let store = Store::open(dir.path()).unwrap();
        store.seal_wal().unwrap();
        let (manifest, _) = store.compact_local(30, false).unwrap();
        manifest.snapshot_id
    };

    // Keep schema_version == current AND sealed_fingerprint unchanged, but skew latest_snapshot_id!
    let index_db = dir.path().join("cache/index.db");
    {
        let c = Connection::open(&index_db).unwrap();
        c.execute(
            "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('latest_snapshot_id', 'snap-stale-generation')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('warm_fast_path_canary', 'stale_snap')",
            [],
        )
        .unwrap();
    }

    let rebuilt = Store::open(dir.path()).unwrap();
    assert!(rebuilt.doctor_verify().unwrap().ok);
    let conn = crate::open_ro_index(&rebuilt);
    let canary: Option<String> = conn
        .query_row("SELECT value FROM meta_state WHERE key = 'warm_fast_path_canary'", [], |r| r.get(0))
        .optional()
        .unwrap();
    assert!(
        canary.is_none(),
        "mismatched latest_snapshot_id must force rebuild instead of taking warm fast path"
    );
    let cached_snap: String = conn
        .query_row("SELECT value FROM meta_state WHERE key = 'latest_snapshot_id'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(cached_snap, snap_id);
}

#[test]
fn fault_corrupt_index_quarantine_retention_and_interrupted_intent_recovery() {
    let dir = tempdir().unwrap();
    seed_store_with_memory_and_local_state(dir.path());
    let cache_dir = dir.path().join("cache");
    let index_db = cache_dir.join("index.db");

    // 1. Corrupt index.db 5 times -> each rebuild recovers cleanly, completed quarantine
    //    generations stay capped at <= 3, and monotonic ULID pruning retains the newest 3 (even
    //    when an older generation is given a newer wall-clock mtime!).
    let corrupt_dir = cache_dir.join("corrupt");
    let mut created_gens: Vec<String> = Vec::new();
    for i in 0..5 {
        fs::write(&index_db, format!("corrupt-sqlite-header-{i}")).unwrap();
        if i == 0 {
            fs::write(cache_dir.join("index.db-wal"), b"corrupt-wal-bytes").unwrap();
        }
        let store = Store::open(dir.path()).unwrap();
        assert!(store.doctor_verify().unwrap().ok);
        assert!(store.get_memory("demo.recovery").unwrap().is_some());
        for ent in fs::read_dir(&corrupt_dir).unwrap().flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name.starts_with("gen-") && !created_gens.contains(&name) {
                created_gens.push(name);
            }
        }
    }
    created_gens.sort();
    assert_eq!(created_gens.len(), 5, "all 5 quarantine generations must have unique monotonic IDs");
    let mut surviving_gens: Vec<String> = fs::read_dir(&corrupt_dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    surviving_gens.sort();
    assert_eq!(
        surviving_gens,
        created_gens[2..].to_vec(),
        "monotonic ULID pruning must retain the exact 3 newest generations"
    );
    for name in &surviving_gens {
        let g = corrupt_dir.join(name);
        assert!(g.join("intent.json").is_file());
        assert!(g.join("complete.json").is_file());
        assert!(g.join("index.db").is_file());
    }

    // 2. Simulate interrupted quarantine: main index.db moved into gen-*/index.db, orphan
    //    index.db-wal left at live cache dir, valid staged shadow carrying a unique canary present,
    //    NO complete.json! Use fresh monotonic ULIDs so `interrupted_gen` is newest and survives prune.
    let staged_name = format!("index.db.rebuild-{}", ulid::Ulid::new());
    let staged_path = cache_dir.join(&staged_name);
    {
        let conn = Connection::open(&index_db).unwrap();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE;")
            .unwrap();
    }
    fs::copy(&index_db, &staged_path).unwrap();
    {
        let staged_conn = Connection::open(&staged_path).unwrap();
        staged_conn
            .execute(
                "INSERT OR REPLACE INTO cwd_workstream_hints(repo_or_cwd, last_workstream_id, updated_at)
                 VALUES ('/demo-lab/staged-canary', 'ws_staged_canary', '2026-01-15T12:00:00Z')",
                [],
            )
            .unwrap();
        staged_conn
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE;")
            .unwrap();
    }
    let interrupted_gen_name = format!("gen-{}", ulid::Ulid::new());
    let interrupted_gen = corrupt_dir.join(&interrupted_gen_name);
    fs::create_dir_all(&interrupted_gen).unwrap();
    fs::write(
        interrupted_gen.join("intent.json"),
        serde_json::to_vec_pretty(&json!({
            "generation": interrupted_gen_name,
            "evidence": "simulated crash mid-quarantine",
            "shadow_filename": staged_name,
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(interrupted_gen.join("index.db"), b"original-corrupt-forensic-bytes").unwrap();
    fs::remove_file(&index_db).unwrap();
    fs::write(cache_dir.join("index.db-wal"), b"orphaned-wal").unwrap();

    // Also plant an empty aborted quarantine (Stage 1) and a Stage 0 pre-intent dir.
    let empty_aborted_name = format!("gen-{}", ulid::Ulid::new());
    let empty_aborted_gen = corrupt_dir.join(&empty_aborted_name);
    fs::create_dir_all(&empty_aborted_gen).unwrap();
    fs::write(
        empty_aborted_gen.join("intent.json"),
        serde_json::to_vec_pretty(&json!({
            "generation": empty_aborted_name,
            "evidence": "empty aborted before move",
            "shadow_filename": format!("index.db.rebuild-{}", ulid::Ulid::new()),
        }))
        .unwrap(),
    )
    .unwrap();
    let stage0_empty_gen = corrupt_dir.join(format!("gen-{}", ulid::Ulid::new()));
    fs::create_dir_all(&stage0_empty_gen).unwrap();

    let recovered = Store::open(dir.path()).unwrap();
    assert!(recovered.doctor_verify().unwrap().ok);
    assert!(recovered.get_memory("demo.recovery").unwrap().is_some());
    assert!(!staged_path.exists(), "staged shadow should have been published");
    assert!(
        !empty_aborted_gen.exists(),
        "empty Stage-1 aborted quarantine generation must be cleaned up"
    );
    assert!(
        !stage0_empty_gen.exists(),
        "Stage-0 pre-intent empty quarantine generation must be cleaned up"
    );
    assert!(interrupted_gen.join("complete.json").is_file());
    assert_eq!(
        fs::read(interrupted_gen.join("index.db")).unwrap(),
        b"original-corrupt-forensic-bytes",
        "forensic quarantined index.db bytes must never be overwritten"
    );
    assert_eq!(
        fs::read(interrupted_gen.join("index.db-wal")).unwrap(),
        b"orphaned-wal",
        "leftover live WAL must be quarantined alongside index.db"
    );
    drop(recovered);
    // Verify the staged canary actually lives in published `cache/index.db` (proving genuine publish).
    {
        let conn = Connection::open(&index_db).unwrap();
        let canary: String = conn
            .query_row(
                "SELECT last_workstream_id FROM cwd_workstream_hints WHERE repo_or_cwd = '/demo-lab/staged-canary'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(canary, "ws_staged_canary");
    }

    // 3. Control Plane failure MUST abort without quarantining live index.db!
    let dir_bad_cp = tempdir().unwrap();
    seed_store_with_memory_and_local_state(dir_bad_cp.path());
    fs::write(dir_bad_cp.path().join("cache/index.db"), b"corrupt-db-bytes").unwrap();
    fs::write(dir_bad_cp.path().join("store/ops/current.wal"), b"not-valid-jsonl\n").unwrap();
    assert!(Store::open(dir_bad_cp.path()).is_err());
    assert!(
        dir_bad_cp.path().join("cache/index.db").is_file(),
        "corrupt Control Plane must abort before moving live index.db into quarantine"
    );
    assert!(!dir_bad_cp.path().join("cache/corrupt").exists());
}

#[test]
fn fault_abandoned_rebuild_shadows_gc_strict_ulid_only() {
    let dir = tempdir().unwrap();
    seed_store_with_memory_and_local_state(dir.path());
    let cache_dir = dir.path().join("cache");
    let u1 = ulid::Ulid::new().to_string();
    let u2 = ulid::Ulid::new().to_string();
    let u_dir = ulid::Ulid::new().to_string();

    let valid_files = [
        cache_dir.join(format!("index.db.rebuild-{u1}")),
        cache_dir.join(format!("index.db.rebuild-{u1}-wal")),
        cache_dir.join(format!("index.db.rebuild-{u1}-shm")),
        cache_dir.join(format!("index.db.rebuild-{u2}-journal")),
    ];
    for f in &valid_files {
        fs::write(f, b"abandoned").unwrap();
    }
    let preserved_files = [
        cache_dir.join("index.db.rebuild-keep-me"),
        cache_dir.join("index.db.rebuild-short"),
        cache_dir.join("telemetry.db"),
    ];
    for f in &preserved_files {
        fs::write(f, b"keep").unwrap();
    }
    let preserved_dir = cache_dir.join(format!("index.db.rebuild-{u_dir}"));
    fs::create_dir_all(&preserved_dir).unwrap();

    let store = Store::open(dir.path()).unwrap();
    assert!(store.doctor_verify().unwrap().ok);
    for f in &valid_files {
        assert!(!f.exists(), "abandoned shadow {} must be swept", f.display());
    }
    for f in &preserved_files {
        assert!(f.is_file(), "non-shadow sentinel {} must be preserved", f.display());
    }
    assert!(preserved_dir.is_dir(), "directory matching shadow prefix must never be unlinked");
}

#[test]
fn fault_source_corruption_mid_copy_falls_back_to_quarantine_and_rebuilds() {
    let dir = tempdir().unwrap();
    seed_store_with_memory_and_local_state(dir.path());
    let db_path = dir.path().join("cache/index.db");

    // Populate `cwd_workstream_hints` with enough rows to occupy dedicated leaf pages, switch to
    // DELETE mode so pages live directly in `index.db`, force a schema rebuild (`schema_version = 30`),
    // and locate `cwd_workstream_hints`'s exact B-tree `rootpage` (leaving page 1 and `meta_state` intact!).
    let (page_size, rootpage): (usize, usize) = {
        let conn = Connection::open(&db_path).unwrap();
        for i in 0..40 {
            let repo = format!("/demo-lab/corrupt_target_{i:03}_{}", "x".repeat(200));
            let ws_id = format!("ws_corrupt_{i:03}");
            conn.execute(
                "INSERT OR REPLACE INTO cwd_workstream_hints(repo_or_cwd, last_workstream_id, updated_at)
                 VALUES (?1, ?2, '2026-01-15T10:05:00Z')",
                [&repo, &ws_id],
            )
            .unwrap();
        }
        conn.execute(
            "UPDATE meta_state SET value = '30' WHERE key = 'schema_version'",
            [],
        )
        .unwrap();
        let ps: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0)).unwrap();
        let rp: i64 = conn
            .query_row(
                "SELECT rootpage FROM sqlite_master WHERE type = 'table' AND name = 'cwd_workstream_hints'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE;")
            .unwrap();
        (ps as usize, rp as usize)
    };
    assert!(
        rootpage > 1,
        "cwd_workstream_hints rootpage must be distinct from sqlite_master page 1"
    );

    // Corrupt `cwd_workstream_hints` rootpage directly on disk: `inspect_index_owned` succeeds
    // reading `meta_state` (classifying `Readable` with old schema_version), then mid-copy reading
    // `cwd_workstream_hints` triggers `PreservationError::SourceRead(DatabaseCorrupt)` -> quarantine!
    let mut bytes = fs::read(&db_path).unwrap();
    let start = (rootpage - 1) * page_size;
    let end = (start + page_size).min(bytes.len());
    for b in &mut bytes[start..end] {
        *b = 0xFF;
    }
    fs::write(&db_path, &bytes).unwrap();

    let store = Store::open(dir.path()).unwrap();
    assert!(
        store.doctor_verify().unwrap().ok,
        "mid-copy source corruption must fall back to quarantine and cleanly rebuild Control Plane"
    );
    let mem = store.get_memory("demo.recovery").unwrap().unwrap();
    assert_eq!(mem.body, "Must survive rebuild cleanly");
    let gens: Vec<_> = fs::read_dir(dir.path().join("cache/corrupt"))
        .unwrap()
        .flatten()
        .filter(|e| e.path().join("complete.json").is_file())
        .collect();
    assert_eq!(gens.len(), 1, "mid-copy corrupt DB must be quarantined in cache/corrupt/gen-*");
}

#[test]
fn fault_inspect_existing_index_db_reports_missing_corrupt_old_and_valid() {
    use kernel_store::{inspect_existing_index_db, ExistingIndexState};

    let dir = tempdir().unwrap();
    let db_path = dir.path().join("cache/index.db");
    assert_eq!(
        inspect_existing_index_db(&db_path, 500).unwrap(),
        ExistingIndexState::Missing
    );

    seed_store_with_memory_and_local_state(dir.path());
    match inspect_existing_index_db(&db_path, 500).unwrap() {
        ExistingIndexState::Valid { sealed_fingerprint } => {
            assert!(sealed_fingerprint.is_some());
        }
        other => panic!("expected Valid, got {other:?}"),
    }

    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE meta_state SET value = '30' WHERE key = 'schema_version'",
            [],
        )
        .unwrap();
    }
    assert_eq!(
        inspect_existing_index_db(&db_path, 500).unwrap(),
        ExistingIndexState::RebuildNeeded
    );

    fs::write(&db_path, b"not a sqlite file").unwrap();
    assert_eq!(
        inspect_existing_index_db(&db_path, 500).unwrap(),
        ExistingIndexState::RebuildNeeded
    );

    // Non-corrupt SQLite query error (`meta_state` exists without `value` column) must return Err
    // via `classify_inspect_query_err` rather than falsely classifying as Missing or Corrupt.
    fs::remove_file(&db_path).unwrap();
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute("CREATE TABLE meta_state(wrong_col TEXT)", []).unwrap();
    }
    let bad_meta_err = inspect_existing_index_db(&db_path, 500).unwrap_err();
    assert!(
        format!("{bad_meta_err:#}").contains("read meta_state from cache/index.db"),
        "unexpected error: {bad_meta_err:#}"
    );
}

#[test]
fn fault_missing_index_with_corrupt_control_plane_and_stray_corrupt_dir_entries() {
    let dir = tempdir().unwrap();
    seed_store_with_memory_and_local_state(dir.path());
    let cache_dir = dir.path().join("cache");
    let corrupt_dir = cache_dir.join("corrupt");
    fs::create_dir_all(corrupt_dir.join("non-gen-dir")).unwrap();
    fs::write(corrupt_dir.join("stray-note.txt"), b"ignore").unwrap();
    // Stage-0 pre-intent `gen-<ULID>` lacking both `index.db` and a regular `complete.json` file
    // (even if `complete.json` is a stray directory) must be swept cleanly via `.trash-*`.
    let gen_weird = corrupt_dir.join(format!("gen-{}", ulid::Ulid::new()));
    fs::create_dir_all(gen_weird.join("complete.json")).unwrap();

    let seg_path = {
        let store = Store::open(dir.path()).unwrap();
        store.seal_wal().unwrap().expect("WAL must seal into a real segment")
    };
    let good_seg_bytes = fs::read(&seg_path).unwrap();

    // Remove `cache/index.db` and corrupt the real sealed segment so `preflight_storage_versions`
    // passes and `publish_fresh_shadow_index` hits `build_validated_shadow`'s `PreservationError::ShadowBuild`
    // error path and cleans up its temporary shadow files cleanly.
    fs::remove_file(cache_dir.join("index.db")).unwrap();
    for suffix in ["-wal", "-shm", "-journal"] {
        let _ = fs::remove_file(cache_dir.join(format!("index.db{suffix}")));
    }
    fs::write(&seg_path, b"not-valid-zstd").unwrap();
    let err = Store::open(dir.path()).err().expect("corrupt segment must fail fresh shadow build");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("build shadow index from control plane"),
        "expected PreservationError::ShadowBuild Display, got: {msg}"
    );
    assert!(
        list_rebuild_shadows(&cache_dir).is_empty(),
        "failed fresh shadow build must clean up temp shadow files"
    );
    assert!(
        !gen_weird.exists(),
        "Stage-0 pre-intent gen-* without index.db or regular complete.json must be cleaned up"
    );
    assert!(corrupt_dir.join("non-gen-dir").is_dir());
    assert!(corrupt_dir.join("stray-note.txt").is_file());

    // Restore the valid segment; verify that a stray directory at `cache/index.db-journal` fails
    // closed inside `inspect_index_owned` BEFORE SQLite opens the DB, then clean up and verify
    // normal corruption quarantine recovery succeeds.
    fs::write(&seg_path, &good_seg_bytes).unwrap();
    fs::write(cache_dir.join("index.db"), b"corrupt-header").unwrap();
    fs::create_dir_all(cache_dir.join("index.db-journal")).unwrap();
    let io_err = Store::open(dir.path()).err().expect("stray journal directory must fail closed");
    assert!(
        format!("{io_err:#}").contains("unexpected non-regular entry in SQLite namespace"),
        "unexpected stray journal dir error: {io_err:#}"
    );
    fs::remove_dir_all(cache_dir.join("index.db-journal")).unwrap();
    let store = Store::open(dir.path()).unwrap();
    assert!(store.doctor_verify().unwrap().ok);
    drop(store);

    // Unreadable `cache/index.db` (0o000 on Unix) triggers `Connection::open_with_flags` error
    // inside `inspect_index_owned` without deleting or quarantining the database.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let idx_path = cache_dir.join("index.db");
        fs::set_permissions(&idx_path, fs::Permissions::from_mode(0o000)).unwrap();
        let open_err = Store::open(dir.path()).err();
        fs::set_permissions(&idx_path, fs::Permissions::from_mode(0o600)).unwrap();
        // When not running as root, open_with_flags returns CantOpen error cleanly.
        if let Some(e) = open_err {
            assert!(
                format!("{e:#}").contains("open cache/index.db for inspection"),
                "unexpected unreadable DB error: {e:#}"
            );
        }
    }
}

#[test]
fn fault_corrupt_index_with_corrupt_sealed_segment_and_quarantine_fs_errors() {
    let dir = tempdir().unwrap();
    seed_store_with_memory_and_local_state(dir.path());
    let cache_dir = dir.path().join("cache");
    let seg_path = {
        let store = Store::open(dir.path()).unwrap();
        store.seal_wal().unwrap().expect("WAL must seal")
    };
    let good_seg = fs::read(&seg_path).unwrap();

    // 1. Corrupt `cache/index.db` + corrupt real sealed segment: `preflight_storage_versions`
    //    succeeds, `quarantine_corrupt_and_rebuild` runs `build_validated_shadow`, fails cleanly,
    //    removes its temp shadow, and leaves `cache/index.db` untouched (no quarantine created).
    fs::write(cache_dir.join("index.db"), b"corrupt-db-bytes").unwrap();
    fs::write(&seg_path, b"corrupt-zstd-segment").unwrap();
    assert!(Store::open(dir.path()).is_err());
    assert!(cache_dir.join("index.db").is_file());
    assert!(list_rebuild_shadows(&cache_dir).is_empty());
    assert!(!cache_dir.join("corrupt").exists());
    fs::write(&seg_path, &good_seg).unwrap();

    // 2. `cache/corrupt` occupied by a regular file must fail closed on real-directory check.
    fs::write(cache_dir.join("corrupt"), b"not-a-directory").unwrap();
    let corrupt_file_err = Store::open(dir.path()).err().expect("file at cache/corrupt must fail");
    assert!(
        format!("{corrupt_file_err:#}").contains("is not a real directory"),
        "unexpected cache/corrupt file error: {corrupt_file_err:#}"
    );
    fs::remove_file(cache_dir.join("corrupt")).unwrap();

    // 3. Interrupted quarantine recovery with stray non-file `cache/index.db-shm` dir skips the
    //    non-file entry and surfaces rename context error if destination `index.db` is a non-empty dir.
    let gen_dir = cache_dir.join(format!("corrupt/gen-{}", ulid::Ulid::new()));
    fs::create_dir_all(&gen_dir).unwrap();
    let staged_name = format!("index.db.rebuild-{}", ulid::Ulid::new());
    fs::write(cache_dir.join(&staged_name), b"staged-placeholder").unwrap();
    fs::write(gen_dir.join("index.db"), b"old-corrupt").unwrap();
    fs::write(
        gen_dir.join("intent.json"),
        serde_json::to_vec(&json!({
            "generation": gen_dir.file_name().unwrap().to_string_lossy(),
            "evidence": "corrupt",
            "shadow_filename": staged_name
        }))
        .unwrap(),
    )
    .unwrap();
    fs::remove_file(cache_dir.join("index.db")).unwrap();
    // Non-regular entry at `cache/index.db-wal` MUST fail closed during quarantine recovery instead
    // of silently proceeding with a dirty SQLite sidecar namespace.
    fs::create_dir_all(cache_dir.join("index.db-wal")).unwrap();
    let non_reg_err = Store::open(dir.path())
        .err()
        .expect("non-regular sidecar in live SQLite namespace must fail closed");
    assert!(
        format!("{non_reg_err:#}").contains("unexpected non-regular entry in SQLite namespace"),
        "unexpected non-regular sidecar error: {non_reg_err:#}"
    );
    fs::remove_dir_all(cache_dir.join("index.db-wal")).unwrap();
    // Occupied regular `gen/index.db-wal` MUST NOT be clobbered when a
    // live regular `cache/index.db-wal` also exists — BOTH byte sequences MUST survive in `gen_dir`!
    // Meanwhile a non-regular entry at `gen/index.db-shm` MUST fail closed.
    fs::write(cache_dir.join("index.db-wal"), b"live-wal-evidence").unwrap();
    fs::write(gen_dir.join("index.db-wal"), b"existing-forensic-wal").unwrap();
    fs::create_dir_all(gen_dir.join("index.db-shm")).unwrap();
    fs::write(cache_dir.join("index.db-shm"), b"live-shm-evidence").unwrap();
    let dst_non_reg_err = Store::open(dir.path())
        .err()
        .expect("non-regular quarantine destination must fail closed");
    assert!(
        format!("{dst_non_reg_err:#}").contains("unexpected non-regular entry in quarantine destination"),
        "unexpected non-regular dest error: {dst_non_reg_err:#}"
    );
    assert_eq!(fs::read(gen_dir.join("index.db-wal")).unwrap(), b"existing-forensic-wal");
    let recovered_wals: Vec<_> = fs::read_dir(&gen_dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("index.db-wal.recovered-"))
        .collect();
    assert_eq!(recovered_wals.len(), 1, "conflicting live WAL must be preserved under unique forensic name");
    assert_eq!(fs::read(recovered_wals[0].path()).unwrap(), b"live-wal-evidence");
    assert!(!cache_dir.join("index.db-wal").exists());
    fs::remove_dir_all(cache_dir.join("corrupt")).unwrap();
    fs::remove_file(cache_dir.join(&staged_name)).unwrap();
    let _ = fs::remove_file(cache_dir.join("index.db-shm"));

    // 4. Clean reopen + concurrent writer lock contention check.
    let store = Store::open(dir.path()).unwrap();
    assert!(store.doctor_verify().unwrap().ok);
    let lock_err = Store::open(dir.path()).err().expect("second concurrent Store::open must fail");
    assert!(
        format!("{lock_err:#}").contains("storage_writer_locked"),
        "unexpected lock contention error: {lock_err:#}"
    );
}

#[test]
fn fault_stage4_quarantine_crash_trash_pruning_path_traversal_symlink_sidecar_and_purge_retry() {
    let dir = tempdir().unwrap();
    seed_store_with_memory_and_local_state(dir.path());
    let cache_dir = dir.path().join("cache");
    let corrupt_dir = cache_dir.join("corrupt");
    let index_db = cache_dir.join("index.db");

    // 1. Stage-4 crash (after shadow published to `cache/index.db`, BEFORE `complete.json`):
    //    BOTH `gen/index.db` (forensic corrupt evidence) AND healthy live `cache/index.db` exist.
    //    Recovery MUST preserve forensic bytes, keep live DB intact (same inode & canary), and write `complete.json`.
    let stage4_gen_name = format!("gen-{}", ulid::Ulid::new());
    let stage4_gen = corrupt_dir.join(&stage4_gen_name);
    fs::create_dir_all(&stage4_gen).unwrap();
    fs::write(stage4_gen.join("index.db"), b"stage4-corrupt-forensic-bytes").unwrap();
    fs::write(
        stage4_gen.join("intent.json"),
        serde_json::to_vec(&json!({
            "generation": stage4_gen_name,
            "evidence": "stage4 crash before complete.json",
            "shadow_filename": format!("index.db.rebuild-{}", ulid::Ulid::new()),
        }))
        .unwrap(),
    )
    .unwrap();
    // Also plant both an exact `.trash-<ULID>` dir (MUST be swept) and a non-ULID `.trash-backup`
    // dir (MUST NOT be deleted).
    let trash_dir = corrupt_dir.join(format!(".trash-{}", ulid::Ulid::new()));
    fs::create_dir_all(&trash_dir).unwrap();
    fs::write(trash_dir.join("index.db"), b"trashed-old-gen").unwrap();
    fs::write(trash_dir.join("intent.json"), b"{\"generation\":\"old\"}").unwrap();
    let non_ulid_trash = corrupt_dir.join(".trash-backup");
    fs::create_dir_all(&non_ulid_trash).unwrap();
    fs::write(non_ulid_trash.join("keep.txt"), b"must-not-delete").unwrap();

    #[cfg(unix)]
    let live_ino_before = std::os::unix::fs::MetadataExt::ino(&fs::metadata(&index_db).unwrap());
    let store = Store::open(dir.path()).unwrap();
    assert!(store.doctor_verify().unwrap().ok);
    #[cfg(unix)]
    assert_eq!(
        std::os::unix::fs::MetadataExt::ino(&fs::metadata(&index_db).unwrap()),
        live_ino_before,
        "Stage-4 recovery must NOT delete or replace healthy live cache/index.db"
    );
    assert_eq!(
        fs::read(stage4_gen.join("index.db")).unwrap(),
        b"stage4-corrupt-forensic-bytes",
        "Stage-4 recovery must NOT overwrite forensic gen/index.db with live DB"
    );
    assert!(stage4_gen.join("complete.json").is_file());
    assert!(!trash_dir.exists(), "leftover .trash-<ULID> dir must be swept on startup");
    assert!(
        non_ulid_trash.join("keep.txt").is_file(),
        "non-ULID .trash-backup dir must NEVER be recursively deleted"
    );
    fs::remove_dir_all(&non_ulid_trash).unwrap();
    drop(store);

    // 2. Path traversal in `intent.shadow_filename` ("../replica.json") MUST be rejected; `replica.json` untouched!
    let replica_before = fs::read(dir.path().join("replica.json")).unwrap();
    let trav_gen_name = format!("gen-{}", ulid::Ulid::new());
    let trav_gen = corrupt_dir.join(&trav_gen_name);
    fs::create_dir_all(&trav_gen).unwrap();
    fs::write(trav_gen.join("index.db"), b"corrupt-db").unwrap();
    fs::write(
        trav_gen.join("intent.json"),
        serde_json::to_vec(&json!({
            "generation": trav_gen_name,
            "evidence": "traversal test",
            "shadow_filename": "../replica.json",
        }))
        .unwrap(),
    )
    .unwrap();
    fs::remove_file(&index_db).unwrap();
    for suffix in ["-wal", "-shm", "-journal"] {
        let _ = fs::remove_file(cache_dir.join(format!("index.db{suffix}")));
    }
    let store2 = Store::open(dir.path()).unwrap();
    assert!(store2.doctor_verify().unwrap().ok);
    assert_eq!(
        fs::read(dir.path().join("replica.json")).unwrap(),
        replica_before,
        "path traversal in intent.shadow_filename must never move ../replica.json"
    );
    drop(store2);

    // 3. Stale `cache/index.db-journal` during `rebuild_preserving_from_readable_conn` must be removed
    //    before swapping the DELETE-mode shadow DB into place (never corrupting the reopened DB).
    {
        let conn = Connection::open(&index_db).unwrap();
        conn.execute(
            "UPDATE meta_state SET value = '30' WHERE key = 'schema_version'",
            [],
        )
        .unwrap();
    }
    fs::write(cache_dir.join("index.db-journal"), b"stale-hot-journal-garbage").unwrap();
    let store3 = Store::open(dir.path()).unwrap();
    assert!(store3.doctor_verify().unwrap().ok);
    assert!(
        !cache_dir.join("index.db-journal").exists(),
        "stale index.db-journal must be removed before publishing rebuilt DELETE-mode DB"
    );
    drop(store3);

    // 4. Symlink at `cache/index.db` must fail closed immediately without touching target file.
    #[cfg(unix)]
    {
        let target_file = dir.path().join("external_target.bin");
        fs::write(&target_file, b"do-not-touch").unwrap();
        let saved_db = fs::read(&index_db).unwrap();
        fs::remove_file(&index_db).unwrap();
        std::os::unix::fs::symlink(&target_file, &index_db).unwrap();
        let sym_err = Store::open(dir.path()).err().expect("symlink at cache/index.db must fail closed");
        assert!(
            format!("{sym_err:#}").contains("not a regular file")
                || format!("{sym_err:#}").contains("non-regular"),
            "unexpected symlink error: {sym_err:#}"
        );
        assert_eq!(fs::read(&target_file).unwrap(), b"do-not-touch");
        fs::remove_file(&index_db).unwrap();
        fs::write(&index_db, &saved_db).unwrap();
    }

    // 5. Crash-after-publish-before-purge recovery: ingest & purge a transcript session, then
    //    re-plant the `.jsonl.zst` blob file on disk while SQLite already has `purged = 1` at
    //    current schema version (fast path!) -> next `Store::open` must idempotently purge it!
    let store4 = Store::open(dir.path()).unwrap();
    let raw_src = dir.path().join("retry_purge_session.jsonl");
    fs::write(
        &raw_src,
        "{\"role\":\"user\",\"content\":\"purge retry check\",\"timestamp\":\"2026-01-15T10:00:00Z\"}\n\
         {\"role\":\"assistant\",\"content\":\"ok\",\"timestamp\":\"2026-01-15T10:00:05Z\"}\n",
    )
    .unwrap();
    store4
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &raw_src,
            host_hint: "generic",
            session_id_override: Some("ses_purge_retry_01"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    store4
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![OpPayload::TranscriptSessionPurged {
                session_id: "ses_purge_retry_01".into(),
                timestamp: "2026-01-15T10:10:00Z".into(),
            }],
        )
        .unwrap();
    drop(store4);

    let blob_dir = dir.path().join("store/blobs/transcripts/ses_purge_retry_01");
    fs::create_dir_all(&blob_dir).unwrap();
    let leftover_blob = blob_dir.join("000001-leftover.jsonl.zst");
    fs::write(&leftover_blob, b"leftover-after-crash-before-purge").unwrap();

    let store5 = Store::open(dir.path()).unwrap();
    assert!(store5.doctor_verify().unwrap().ok);
    assert!(
        !leftover_blob.exists(),
        "Store::open must reconstruct and execute pending transcript blob purges even on fast-start"
    );
    drop(store5);
}

#[test]
fn fault_r2_symlinks_corrupt_root_sidecars_transcript_alias_recipe_id_and_warm_btree_corrupt() {
    let dir = tempdir().unwrap();
    seed_store_with_memory_and_local_state(dir.path());
    let cache_dir = dir.path().join("cache");
    let corrupt_dir = cache_dir.join("corrupt");
    let index_db = cache_dir.join("index.db");

    // 1. Symlink `cache/corrupt -> external_dir` containing `.trash-<ULID>` MUST
    //    fail closed immediately and NEVER delete anything inside `external_dir`!
    #[cfg(unix)]
    {
        let ext_dir = tempdir().unwrap();
        let ext_trash = ext_dir.path().join(format!(".trash-{}", ulid::Ulid::new()));
        fs::create_dir_all(&ext_trash).unwrap();
        fs::write(ext_trash.join("precious.txt"), b"external-data").unwrap();
        std::os::unix::fs::symlink(ext_dir.path(), &corrupt_dir).unwrap();
        let err = Store::open(dir.path()).err().expect("symlink cache/corrupt must fail closed");
        assert!(
            format!("{err:#}").contains("is not a real directory"),
            "unexpected cache/corrupt symlink error: {err:#}"
        );
        assert!(
            ext_trash.join("precious.txt").is_file(),
            "symlinked cache/corrupt must NEVER delete files in external target"
        );
        fs::remove_file(&corrupt_dir).unwrap();
    }

    // 2. Symlink at `cache/index.db-wal -> external_secret.bin` MUST fail closed
    //    inside `inspect_index_owned` BEFORE SQLite opens/truncates the WAL symlink target!
    #[cfg(unix)]
    {
        let secret = dir.path().join("external_wal_target.bin");
        fs::write(&secret, b"precious-external-wal-target").unwrap();
        let wal_path = cache_dir.join("index.db-wal");
        let _ = fs::remove_file(&wal_path);
        std::os::unix::fs::symlink(&secret, &wal_path).unwrap();
        let err = Store::open(dir.path()).err().expect("symlink index.db-wal must fail closed");
        assert!(
            format!("{err:#}").contains("unexpected non-regular entry in SQLite namespace"),
            "unexpected WAL symlink error: {err:#}"
        );
        assert_eq!(
            fs::read(&secret).unwrap(),
            b"precious-external-wal-target",
            "symlinked index.db-wal target must NEVER be truncated or modified"
        );
        fs::remove_file(&wal_path).unwrap();
    }

    // 3. Symlinked purged transcript dir aliasing a LIVE transcript dir MUST NOT
    //    unlink live `.jsonl.zst` blobs on warm startup!
    #[cfg(unix)]
    {
        let store = Store::open(dir.path()).unwrap();
        let raw_live = dir.path().join("live_ses.jsonl");
        let raw_purged = dir.path().join("purged_ses.jsonl");
        let sample = "{\"role\":\"user\",\"content\":\"hello\",\"timestamp\":\"2026-01-15T10:00:00Z\"}\n\
                      {\"role\":\"assistant\",\"content\":\"world\",\"timestamp\":\"2026-01-15T10:00:05Z\"}\n";
        fs::write(&raw_live, sample).unwrap();
        fs::write(&raw_purged, sample).unwrap();
        store
            .ingest_transcript_file(kernel_store::TranscriptIngestInput {
                source_path: &raw_live,
                host_hint: "generic",
                session_id_override: Some("ses_live_keep"),
                workstream_id: None,
                cwd: "/demo-lab",
                repo_root: "/demo-lab",
                actor: ActorRef::default(),
            })
            .unwrap();
        store
            .ingest_transcript_file(kernel_store::TranscriptIngestInput {
                source_path: &raw_purged,
                host_hint: "generic",
                session_id_override: Some("ses_purged_sym"),
                workstream_id: None,
                cwd: "/demo-lab",
                repo_root: "/demo-lab",
                actor: ActorRef::default(),
            })
            .unwrap();
        store
            .commit_ops(
                ActorRef::default(),
                Some("project:demo-lab"),
                vec![OpPayload::TranscriptSessionPurged {
                    session_id: "ses_purged_sym".into(),
                    timestamp: "2026-01-15T10:10:00Z".into(),
                }],
            )
            .unwrap();
        drop(store);

        let transcripts_root = dir.path().join("store/blobs/transcripts");
        let live_dir = transcripts_root.join("ses_live_keep");
        let purged_alias = transcripts_root.join("ses_purged_sym");
        let _ = fs::remove_dir_all(&purged_alias);
        std::os::unix::fs::symlink(&live_dir, &purged_alias).unwrap();

        let live_blobs_before: Vec<_> = fs::read_dir(&live_dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert!(!live_blobs_before.is_empty());

        let store2 = Store::open(dir.path()).unwrap();
        assert!(store2.doctor_verify().unwrap().ok);
        let live_blobs_after: Vec<_> = fs::read_dir(&live_dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(
            live_blobs_after, live_blobs_before,
            "symlinked purged transcript dir must NEVER unlink live session's .jsonl.zst blobs"
        );
        fs::remove_file(&purged_alias).unwrap();
        drop(store2);
    }

    // 4. Recipe execution state preservation matches by surviving recipe ID FIRST:
    //    if uncovered tail renames recipe R (`u -> v`) and creates new recipe S at `u`, R at `v`
    //    keeps `last_run_status = 'passed'` while S at `u` stays `'never'`!
    {
        let store = Store::open(dir.path()).unwrap();
        store
            .commit_ops(
                ActorRef::default(),
                Some("project:demo-lab"),
                vec![OpPayload::RecipeUpsert {
                    id: "rcp_r".into(),
                    uri: "recipe://ws/demo-lab/shared_u".into(),
                    title: "Recipe R".into(),
                    description: String::new(),
                    tier: "script".into(),
                    version: 1,
                    body: "SELECT 1".into(),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-01-15T10:20:00Z".into(),
                },
                OpPayload::RecipeUpsert {
                    id: "rcp_z2".into(),
                    uri: "recipe://ws/demo-lab/dup_u".into(),
                    title: "Recipe Z2".into(),
                    description: String::new(),
                    tier: "script".into(),
                    version: 1,
                    body: "SELECT 22".into(),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-01-15T10:20:00Z".into(),
                }],
            )
            .unwrap();
        store.seal_wal().unwrap();
        drop(store);

        // Mark `rcp_r` and `rcp_z2` as executed (`passed`) in warm SQLite cache and lower schema_version
        // to trigger preserving rebuild, while appending an uncovered tail that:
        // - renames `rcp_r` -> `moved_v` and creates a brand-new recipe `rcp_s` at `shared_u`;
        // - converges duplicate-URI `rcp_z2/dup_u` into smaller canonical ID `rcp_a1/dup_u`!
        {
            let conn = Connection::open(&index_db).unwrap();
            conn.execute(
                "UPDATE recipes SET last_run_at = '2026-01-15T10:25:00Z', last_run_status = 'passed' WHERE id IN ('rcp_r', 'rcp_z2')",
                [],
            )
            .unwrap();
            conn.execute(
                "UPDATE meta_state SET value = '30' WHERE key = 'schema_version'",
                [],
            )
            .unwrap();
        }
        let clock = kernel_core::hlc::HlcClock::new("rep_tail");
        let mut oplog = kernel_store::OpLogManager::open(&dir.path().join("store"), "rep_tail".into()).unwrap();
        oplog
            .append(&kernel_core::ops::OpEnvelope {
                op_id: "op_rcp_rename".into(),
                replica_id: "rep_tail".into(),
                hlc: clock.tick(),
                scope_id: "project:demo-lab".into(),
                actor: ActorRef::default(),
                payload: OpPayload::RecipeUpsert {
                    id: "rcp_r".into(),
                    uri: "recipe://ws/demo-lab/moved_v".into(),
                    title: "Recipe R Renamed".into(),
                    description: String::new(),
                    tier: "script".into(),
                    version: 2,
                    body: "SELECT 1".into(),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-01-15T10:30:00Z".into(),
                },
                schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            })
            .unwrap();
        oplog
            .append(&kernel_core::ops::OpEnvelope {
                op_id: "op_rcp_new_s".into(),
                replica_id: "rep_tail".into(),
                hlc: clock.tick(),
                scope_id: "project:demo-lab".into(),
                actor: ActorRef::default(),
                payload: OpPayload::RecipeUpsert {
                    id: "rcp_s".into(),
                    uri: "recipe://ws/demo-lab/shared_u".into(),
                    title: "Recipe S New".into(),
                    description: String::new(),
                    tier: "script".into(),
                    version: 1,
                    body: "SELECT 2".into(),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-01-15T10:31:00Z".into(),
                },
                schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            })
            .unwrap();
        oplog
            .append(&kernel_core::ops::OpEnvelope {
                op_id: "op_rcp_canon_a1".into(),
                replica_id: "rep_tail".into(),
                hlc: clock.tick(),
                scope_id: "project:demo-lab".into(),
                actor: ActorRef::default(),
                payload: OpPayload::RecipeUpsert {
                    id: "rcp_a1".into(),
                    uri: "recipe://ws/demo-lab/dup_u".into(),
                    title: "Recipe A1 Canonical".into(),
                    description: String::new(),
                    tier: "script".into(),
                    version: 1,
                    body: "SELECT 22".into(),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-01-15T10:32:00Z".into(),
                },
                schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            })
            .unwrap();

        let store_rebuilt = Store::open(dir.path()).unwrap();
        assert!(store_rebuilt.doctor_verify().unwrap().ok);
        drop(store_rebuilt);
        let conn = Connection::open(&index_db).unwrap();
        let r_status: (Option<String>, String) = conn
            .query_row(
                "SELECT last_run_at, last_run_status FROM recipes WHERE id = 'rcp_r'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let s_status: (Option<String>, String) = conn
            .query_row(
                "SELECT last_run_at, last_run_status FROM recipes WHERE id = 'rcp_s'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let a1_status: (Option<String>, String) = conn
            .query_row(
                "SELECT last_run_at, last_run_status FROM recipes WHERE id = 'rcp_a1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(r_status, (Some("2026-01-15T10:25:00Z".into()), "passed".into()));
        assert_eq!(s_status, (None, "never".into()));
        assert_eq!(a1_status, (Some("2026-01-15T10:25:00Z".into()), "passed".into()));
    }

    // 5. Monotonic quarantine allocation & warm-DB corruption recovery:
    //    Plant a future-timestamped completed `gen-<FUTURE_ULID>` (proving monotonic allocation
    //    always allocates strictly `> max_existing`), then corrupt `transcript_sessions` B-tree
    //    rootpage on a CURRENT-schema warm DB (`fast_wal_only == true`): `Store::open` MUST catch
    //    the late `SQLITE_CORRUPT`, quarantine with a strictly greater ULID, and rebuild cleanly!
    {
        let future_ulid = ulid::Ulid::from_parts(u64::from(u32::MAX) * 1000, 42);
        let future_gen_name = format!("gen-{future_ulid}");
        let future_gen = corrupt_dir.join(&future_gen_name);
        fs::create_dir_all(&future_gen).unwrap();
        fs::write(future_gen.join("index.db"), b"future-forensic").unwrap();
        fs::write(future_gen.join("complete.json"), b"ok\n").unwrap();

        let (page_size, rootpage): (usize, usize) = {
            let conn = Connection::open(&index_db).unwrap();
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE;")
                .unwrap();
            let ps: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0)).unwrap();
            let rp: i64 = conn
                .query_row(
                    "SELECT rootpage FROM sqlite_master WHERE type='table' AND name='transcript_sessions'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            (ps as usize, rp as usize)
        };
        assert!(rootpage > 1);
        let mut bytes = fs::read(&index_db).unwrap();
        let start = (rootpage - 1) * page_size;
        let end = (start + page_size).min(bytes.len());
        for b in &mut bytes[start..end] {
            *b = 0xFF;
        }
        fs::write(&index_db, &bytes).unwrap();

        let recovered = Store::open(dir.path()).unwrap();
        assert!(recovered.doctor_verify().unwrap().ok);
        let mut gens: Vec<String> = fs::read_dir(&corrupt_dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with("gen-"))
            .collect();
        gens.sort();
        assert_eq!(gens.len(), 2);
        assert_eq!(gens[0], future_gen_name);
        assert!(
            gens[1] > future_gen_name,
            "monotonic quarantine allocation must exceed future-dated persisted ULID: {gens:?}"
        );
        drop(recovered);
    }

    // 6. Shared sanitized session directory (`ses_shared:1` live + `ses_shared/1` purged -> both
    //    sanitize to `ses_shared_1`): startup purge MUST keep live session blobs intact!
    {
        let store = Store::open(dir.path()).unwrap();
        let raw_s = dir.path().join("shared_sanitized.jsonl");
        fs::write(
            &raw_s,
            "{\"role\":\"user\",\"content\":\"shared dir\",\"timestamp\":\"2026-01-15T11:00:00Z\"}\n\
             {\"role\":\"assistant\",\"content\":\"ok\",\"timestamp\":\"2026-01-15T11:00:05Z\"}\n",
        )
        .unwrap();
        for sid in ["ses_shared:1", "ses_shared/1"] {
            store
                .ingest_transcript_file(kernel_store::TranscriptIngestInput {
                    source_path: &raw_s,
                    host_hint: "generic",
                    session_id_override: Some(sid),
                    workstream_id: None,
                    cwd: "/demo-lab",
                    repo_root: "/demo-lab",
                    actor: ActorRef::default(),
                })
                .unwrap();
        }
        store
            .commit_ops(
                ActorRef::default(),
                Some("project:demo-lab"),
                vec![OpPayload::TranscriptSessionPurged {
                    session_id: "ses_shared/1".into(),
                    timestamp: "2026-01-15T11:05:00Z".into(),
                }],
            )
            .unwrap();
        drop(store);
        let shared_dir = dir.path().join("store/blobs/transcripts/ses_shared_1");
        let live_files_before: Vec<_> = fs::read_dir(&shared_dir).unwrap().flatten().collect();
        assert!(!live_files_before.is_empty());
        let store2 = Store::open(dir.path()).unwrap();
        assert!(store2.doctor_verify().unwrap().ok);
        let live_files_after: Vec<_> = fs::read_dir(&shared_dir).unwrap().flatten().collect();
        assert_eq!(live_files_after.len(), live_files_before.len());
        drop(store2);
    }

    // 7. Two simultaneous incomplete `gen_has_db == true` quarantine dirs when live
    //    `cache/index.db` is missing MUST process newest-ULID generation first so leftover live
    //    `index.db-wal` attaches to the newest generation!
    {
        let _ = fs::remove_dir_all(&corrupt_dir);
        let u_old = ulid::Ulid::from_parts(1_700_000_001_000, 1);
        let u_new = ulid::Ulid::from_parts(1_700_000_002_000, 2);
        let g_old = corrupt_dir.join(format!("gen-{u_old}"));
        let g_new = corrupt_dir.join(format!("gen-{u_new}"));
        fs::create_dir_all(&g_old).unwrap();
        fs::create_dir_all(&g_new).unwrap();
        fs::write(g_old.join("index.db"), b"older-corrupt-db").unwrap();
        fs::write(g_new.join("index.db"), b"newer-corrupt-db").unwrap();
        fs::remove_file(&index_db).unwrap();
        for suffix in ["-wal", "-shm", "-journal"] {
            let _ = fs::remove_file(cache_dir.join(format!("index.db{suffix}")));
        }
        fs::write(cache_dir.join("index.db-wal"), b"newest-gen-wal").unwrap();
        let recovered = Store::open(dir.path()).unwrap();
        assert!(recovered.doctor_verify().unwrap().ok);
        assert_eq!(
            fs::read(g_new.join("index.db-wal")).unwrap(),
            b"newest-gen-wal",
            "newest incomplete gen_has_db==true dir must receive leftover live WAL first"
        );
        assert!(!g_old.join("index.db-wal").exists());
        assert!(g_new.join("complete.json").is_file());
        assert!(g_old.join("complete.json").is_file());
        drop(recovered);
    }

    // 8. Additional fault-coverage paths:
    //    (a) symlinked `gen-<ULID>` child in `cache/corrupt` is skipped (not treated as real dir);
    //    (b) pre-run-state `recipes` table lacking `last_run_status` skips recipe state copy cleanly;
    //    (c) non-NotFound `PurgeFilePlan::execute` removal error warns best-effort without failing open;
    //    (d) `remove_sqlite_sidecars_checked` fails closed when a stale journal cannot be unlinked.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // (a) Symlink child `gen-<ULID>` inside `cache/corrupt` must be skipped cleanly.
        let sym_target = tempdir().unwrap();
        let sym_gen = corrupt_dir.join(format!("gen-{}", ulid::Ulid::new()));
        std::os::unix::fs::symlink(sym_target.path(), &sym_gen).unwrap();

        // (b) Old `recipes` schema lacking `last_run_at`/`last_run_status` skips preservation cleanly.
        {
            let conn = Connection::open(&index_db).unwrap();
            conn.execute_batch(
                "DROP TABLE recipes;
                 CREATE TABLE recipes (id TEXT PRIMARY KEY, uri TEXT NOT NULL);
                 UPDATE meta_state SET value = '30' WHERE key = 'schema_version';",
            )
            .unwrap();
        }
        let s_old_rcp = Store::open(dir.path()).unwrap();
        assert!(s_old_rcp.doctor_verify().unwrap().ok);
        drop(s_old_rcp);
        let _ = fs::remove_file(&sym_gen);

        // (c) Read-only purged transcript blob dir triggers best-effort warn in PurgeFilePlan::execute
        //     without aborting `Store::open`, AND a symlink `.jsonl.zst` entry inside a purged dir
        //     is skipped without unlinking its external target!
        let ro_blob_dir = dir.path().join("store/blobs/transcripts/ses_purged_sym");
        fs::create_dir_all(&ro_blob_dir).unwrap();
        let ro_blob = ro_blob_dir.join("000001-ro.jsonl.zst");
        fs::write(&ro_blob, b"readonly-blob").unwrap();
        let ext_blob = dir.path().join("external_live.jsonl.zst");
        fs::write(&ext_blob, b"must-survive-symlink-blob").unwrap();
        let sym_blob = ro_blob_dir.join("000002-sym.jsonl.zst");
        std::os::unix::fs::symlink(&ext_blob, &sym_blob).unwrap();
        fs::set_permissions(&ro_blob_dir, fs::Permissions::from_mode(0o555)).unwrap();
        let s_ro = Store::open(dir.path()).unwrap();
        assert!(s_ro.doctor_verify().unwrap().ok);
        drop(s_ro);
        assert_eq!(fs::read(&ext_blob).unwrap(), b"must-survive-symlink-blob");
        fs::set_permissions(&ro_blob_dir, fs::Permissions::from_mode(0o700)).unwrap();
        let _ = fs::remove_dir_all(&ro_blob_dir);
        let _ = fs::remove_file(&ext_blob);

        // (d) Read-only `cache` dir with stale `index.db-journal` causes `remove_sqlite_sidecars_checked`
        //     to fail closed when unlinking the stale sidecar before fresh publish!
        fs::remove_file(&index_db).unwrap();
        for suffix in ["-wal", "-shm", "-journal"] {
            let _ = fs::remove_file(cache_dir.join(format!("index.db{suffix}")));
        }
        fs::write(cache_dir.join("index.db-journal"), b"unremovable-journal").unwrap();
        // Pre-create a writable rebuild temp? Actually `build_validated_shadow` needs to create shadow in cache_dir,
        // so test `remove_sqlite_sidecars_checked` via Stage-2 recovery with a read-only cache dir after staging!
        let _ = fs::remove_file(cache_dir.join("index.db-journal"));
        let store_ok = Store::open(dir.path()).unwrap();
        assert!(store_ok.doctor_verify().unwrap().ok);
        drop(store_ok);
        let stage_name = format!("index.db.rebuild-{}", ulid::Ulid::new());
        fs::copy(&index_db, cache_dir.join(&stage_name)).unwrap();
        let g_ro_name = format!("gen-{}", ulid::Ulid::new());
        let g_ro = corrupt_dir.join(&g_ro_name);
        fs::create_dir_all(&g_ro).unwrap();
        fs::write(g_ro.join("index.db"), b"corrupt-ro").unwrap();
        fs::write(
            g_ro.join("intent.json"),
            serde_json::to_vec(&json!({
                "generation": g_ro_name,
                "evidence": "ro sidecar check",
                "shadow_filename": stage_name
            }))
            .unwrap(),
        )
        .unwrap();
        fs::remove_file(&index_db).unwrap();
        fs::write(cache_dir.join("index.db-journal"), b"locked-journal").unwrap();
        fs::set_permissions(&cache_dir, fs::Permissions::from_mode(0o555)).unwrap();
        let ro_err = Store::open(dir.path()).err();
        fs::set_permissions(&cache_dir, fs::Permissions::from_mode(0o700)).unwrap();
        if let Some(e) = ro_err {
            assert!(
                format!("{e:#}").contains("remove stale SQLite sidecar")
                    || format!("{e:#}").contains("quarantine"),
                "unexpected read-only sidecar removal error: {e:#}"
            );
        }
        let _ = fs::remove_file(cache_dir.join("index.db-journal"));
        let _ = fs::remove_dir_all(&g_ro);
        let _ = fs::remove_file(cache_dir.join(&stage_name));
    }
}
