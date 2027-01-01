use kernel_core::branding::{OPLOG_SCHEMA_VERSION, SQLITE_SCHEMA_VERSION};
use kernel_core::limits::{zstd_encode_bounded, MAX_RAW_SNAPSHOT_CHUNK_BYTES};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::replay_guard::{compute_control_plane_digests, diff_control_plane_state};
use kernel_store::{
    RevisionCheck, RevisionConflictError, RevisionTarget, SnapshotManifest, Store,
    SNAPSHOT_FORMAT_VERSION,
};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tempfile::tempdir;

fn read_lf_bytes(path: &Path) -> Vec<u8> {
    fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
        .replace("\r\n", "\n")
        .into_bytes()
}

pub(crate) fn materialize_golden_v021_home(fixture_root: &Path, dst_home: &Path) {
    let replica: Value =
        serde_json::from_str(&fs::read_to_string(fixture_root.join("replica.json")).unwrap())
            .unwrap();
    let replica_id = replica["replica_id"].as_str().unwrap();

    let ops_dir = dst_home.join("store/ops");
    let rep_ops_dir = ops_dir.join(replica_id);
    let snap_manifests_dir = dst_home.join("store/snapshots/manifests");
    let snap_chunks_dir = dst_home.join("store/snapshots/chunks");
    fs::create_dir_all(&rep_ops_dir).unwrap();
    fs::create_dir_all(&snap_manifests_dir).unwrap();
    fs::create_dir_all(&snap_chunks_dir).unwrap();

    fs::write(dst_home.join("config.toml"), read_lf_bytes(&fixture_root.join("config.toml")))
        .unwrap();
    fs::write(dst_home.join("replica.json"), read_lf_bytes(&fixture_root.join("replica.json")))
        .unwrap();
    fs::write(ops_dir.join("current.wal"), read_lf_bytes(&fixture_root.join("tail_active.wal")))
        .unwrap();
    fs::write(
        ops_dir.join("seal.state.json"),
        read_lf_bytes(&fixture_root.join("seal.state.json")),
    )
    .unwrap();
    fs::write(
        dst_home.join("store/snapshots/latest.json"),
        read_lf_bytes(&fixture_root.join("latest.json")),
    )
    .unwrap();

    // Compress frozen plain-text v2 sealed tail segment with bounded zstd framing (LF-normalized for cross-OS parity)
    let tail_raw = read_lf_bytes(&fixture_root.join("tail_sealed_ops.jsonl"));
    let tail_zst =
        zstd_encode_bounded(&tail_raw, MAX_RAW_SNAPSHOT_CHUNK_BYTES, 3, "golden-tail").unwrap();
    let tail_hash16 = &blake3::hash(&tail_zst).to_hex().to_string()[..16];
    fs::write(
        rep_ops_dir.join(format!("000002-{tail_hash16}.seg.zst")),
        &tail_zst,
    )
    .unwrap();

    // Compress frozen plain-text v4 Snapshot chunks and align manifest hashes/sizes portably
    let mut snap_manifest: SnapshotManifest = serde_json::from_str(
        &fs::read_to_string(fixture_root.join("snapshot_manifest.json")).unwrap(),
    )
    .unwrap();
    for ch in &mut snap_manifest.chunks {
        let raw_name = match ch.kind.as_str() {
            "core" => "snapshot_core.jsonl",
            "refs" => "snapshot_refs.jsonl",
            other => panic!("unexpected golden snapshot chunk kind: {other}"),
        };
        let raw = read_lf_bytes(&fixture_root.join(raw_name));
        assert_eq!(raw.len() as u64, ch.raw_bytes, "frozen raw chunk size drift on {raw_name}");
        let zst =
            zstd_encode_bounded(&raw, MAX_RAW_SNAPSHOT_CHUNK_BYTES, 3, raw_name).unwrap();
        let hash = blake3::hash(&zst).to_hex().to_string();
        ch.blake3_hash = hash.clone();
        ch.compressed_bytes = zst.len() as u64;
        fs::write(snap_chunks_dir.join(format!("{hash}.chunk.zst")), &zst).unwrap();
    }
    fs::write(
        snap_manifests_dir.join(format!("{}.json", snap_manifest.snapshot_id)),
        serde_json::to_string_pretty(&snap_manifest).unwrap(),
    )
    .unwrap();
}

pub(crate) fn golden_fixture_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/v021_golden_baseline")
}

pub(crate) fn digests_to_json(conn: &Connection) -> Value {
    let digests = compute_control_plane_digests(conn, false).unwrap();
    let mut map = serde_json::Map::new();
    for (tbl, d) in digests {
        map.insert(
            tbl,
            json!({
                "row_count": d.row_count,
                "blake3_hash": d.blake3_hash,
            }),
        );
    }
    Value::Object(map)
}

fn actor() -> ActorRef {
    ActorRef {
        kind: "agent".into(),
        client: "golden-v021".into(),
        session_id: Some("sess_golden_v021".into()),
    }
}

#[test]
fn wave_d_golden_v021_baseline_warm_open_cold_rebuild_doctor_fts_and_compact() {
    let fixture_root = golden_fixture_root();
    let manifest: Value = serde_json::from_str(
        &fs::read_to_string(fixture_root.join("manifest.json"))
            .expect("missing fixtures/v021_golden_baseline/manifest.json"),
    )
    .unwrap();

    assert_eq!(manifest["fixture_version"], "0.2.1");
    assert_eq!(manifest["schema_versions"]["oplog"], OPLOG_SCHEMA_VERSION);
    let baseline_snap_v = u32::try_from(manifest["schema_versions"]["snapshot"].as_u64().unwrap())
        .expect("baseline snapshot format_v must fit in u32");
    assert_eq!(baseline_snap_v, 4);
    assert!(
        kernel_store::StoreStorageCapabilities::current().supports_read_snapshot(baseline_snap_v),
        "live readable_snapshots must include frozen v0.2.1 baseline snapshot format_v {baseline_snap_v}"
    );
    let _ = SNAPSHOT_FORMAT_VERSION;
    let baseline_sqlite_v =
        u32::try_from(manifest["schema_versions"]["sqlite"].as_u64().unwrap())
            .expect("baseline sqlite schema version must fit in u32");
    assert_eq!(baseline_sqlite_v, 30);
    assert!(
        SQLITE_SCHEMA_VERSION >= baseline_sqlite_v,
        "live SQLITE_SCHEMA_VERSION ({SQLITE_SCHEMA_VERSION}) must stay >= frozen v0.2.1 baseline ({baseline_sqlite_v})"
    );
    assert_eq!(manifest["schema_versions"]["sync"], 5);

    // Materialize frozen plain-text v0.2.1 Golden Baseline into isolated tempdir (zero binary repo bloat)
    let tmp = tempdir().unwrap();
    let warm_home = tmp.path().join("warm_home");
    materialize_golden_v021_home(&fixture_root, &warm_home);

    // 1. Initial cold build from frozen v4 Snapshot + v2 Sealed Tail + Active WAL -> then warm-cache reopen!
    {
        let first_open = Store::open(&warm_home).unwrap();
        let first_digests = {
            let conn = crate::open_ro_index(&first_open);
            digests_to_json(&conn)
        };
        assert_eq!(first_digests, manifest["expected_digests"]);
    }
    assert!(warm_home.join("cache/index.db").is_file());
    let warm_store = Store::open(&warm_home).unwrap();
    let warm_digests = {
        let conn = crate::open_ro_index(&warm_store);
        digests_to_json(&conn)
    };
    assert_eq!(
        warm_digests, manifest["expected_digests"],
        "warm-cache reopen canonical digests must match frozen v0.2.1 manifest"
    );

    // Verify every expected_counts entry from manifest.json across Snapshot + Sealed Tail + Active WAL
    let counts = &manifest["expected_counts"];
    assert_eq!(warm_store.list_memories(false).unwrap().len() as u64, counts["memories"].as_u64().unwrap());
    assert_eq!(
        warm_store.list_workstreams(None, &ScopeFilter::All).unwrap().len() as u64,
        counts["workstreams"].as_u64().unwrap()
    );
    assert_eq!(
        warm_store.list_workstream_refs("ws_golden_api").unwrap().len() as u64,
        counts["workstream_refs"].as_u64().unwrap()
    );
    assert_eq!(
        warm_store.list_all_todos_in_scope(&ScopeFilter::All).unwrap().len() as u64,
        counts["todos"].as_u64().unwrap()
    );
    assert_eq!(
        warm_store.list_learnings(None, 50).unwrap().len() as u64,
        counts["learnings"].as_u64().unwrap()
    );
    assert_eq!(
        warm_store.list_timeline(None, 50, &ScopeFilter::All).unwrap().len() as u64,
        counts["timeline_events"].as_u64().unwrap()
    );
    assert_eq!(
        warm_store.list_assets(None, None, 50, &ScopeFilter::All).unwrap().len() as u64,
        counts["assets"].as_u64().unwrap()
    );
    assert_eq!(
        warm_store.list_recipes(50).unwrap().len() as u64,
        counts["sql_recipes_excluding_views"].as_u64().unwrap(),
        "list_recipes must exclude view_v1/view:// recipes"
    );
    assert!(warm_store.get_eval_case("demo-lab.slo-check").unwrap().is_some());
    assert_eq!(counts["eval_cases"].as_u64().unwrap(), 1);
    assert!(warm_store.get_daily_note("2026-01-15").unwrap().is_some());
    assert_eq!(counts["daily_notes"].as_u64().unwrap(), 1);
    assert_eq!(
        warm_store.resolve_scope_filter(ScopeFilter::Layered {
            project: "project:demo-lab-legacy".into()
        }),
        ScopeFilter::Layered {
            project: "project:demo-lab".into()
        }
    );

    // 2. doctor_verify canonical parity on warm-opened golden baseline
    let doc_warm = warm_store.doctor_verify().unwrap();
    assert!(doc_warm.ok, "doctor_verify failed on warm golden baseline: {doc_warm:?}");
    assert_eq!(
        doc_warm.snapshot_id.as_deref(),
        manifest["snapshot_id"].as_str()
    );
    assert_eq!(doc_warm.sealed_segments, 1, "expected exact 1 sealed tail segment");
    assert_eq!(doc_warm.total_ops_replayed, 5, "expected exact 5 tail ops (4 sealed + 1 active WAL)");

    // 3. Cold rebuild: materialize fresh copy with NO cache/index.db and reopen strictly from v4 Snapshot + v2 Tail OpLog
    let cold_home = tmp.path().join("cold_home");
    materialize_golden_v021_home(&fixture_root, &cold_home);
    assert!(!cold_home.join("cache/index.db").exists());

    let cold_store = Store::open(&cold_home).unwrap();
    let cold_digests = {
        let conn = crate::open_ro_index(&cold_store);
        digests_to_json(&conn)
    };
    assert_eq!(
        cold_digests, manifest["expected_digests"],
        "cold Snapshot+Tail rebuild must reproduce identical canonical digests"
    );
    {
        let warm_conn = crate::open_ro_index(&warm_store);
        let cold_conn = crate::open_ro_index(&cold_store);
        let diffs = diff_control_plane_state(&warm_conn, &cold_conn, false).unwrap();
        assert!(diffs.is_empty(), "warm vs cold rebuild diverged: {diffs:?}");

        // Direct FTS5 table parity check across warm vs cold index
        let mut w_stmt = warm_conn
            .prepare("SELECT memory_id FROM memories_fts WHERE memories_fts MATCH 'canary' ORDER BY memory_id")
            .unwrap();
        let w_hits: Vec<String> = w_stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        let mut c_stmt = cold_conn
            .prepare("SELECT memory_id FROM memories_fts WHERE memories_fts MATCH 'canary' ORDER BY memory_id")
            .unwrap();
        let c_hits: Vec<String> = c_stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(w_hits, vec!["mem_golden_cache".to_string()]);
        assert_eq!(w_hits, c_hits, "FTS5 index parity between warm and cold rebuild");
    }

    // 4. Local compaction on the cold-rebuilt golden baseline must publish a NEW snapshot,
    //    be selected by doctor_verify, and cold-rebuild cleanly with identical canonical digest!
    let (new_manifest, compact_rep) = cold_store.compact_local(30, true).unwrap();
    assert_eq!(new_manifest.format_v, SNAPSHOT_FORMAT_VERSION);
    assert_ne!(
        new_manifest.snapshot_id.as_str(),
        manifest["snapshot_id"].as_str().unwrap(),
        "local compact must publish a fresh snapshot ID"
    );
    assert!(compact_rep.chunks_total >= 1);
    let post_compact_doc = cold_store.doctor_verify().unwrap();
    assert!(
        post_compact_doc.ok,
        "doctor_verify failed after local compact: {post_compact_doc:?}"
    );
    assert_eq!(
        post_compact_doc.snapshot_id.as_deref(),
        Some(new_manifest.snapshot_id.as_str()),
        "doctor_verify must select the newly published compacted snapshot"
    );
    let post_compact_digests = {
        let conn = crate::open_ro_index(&cold_store);
        digests_to_json(&conn)
    };
    assert_eq!(
        post_compact_digests, manifest["expected_digests"],
        "local compaction must preserve exact control-plane canonical digest"
    );
    drop(cold_store);
    fs::remove_file(cold_home.join("cache/index.db")).unwrap();
    let _ = fs::remove_file(cold_home.join("cache/index.db-wal"));
    let _ = fs::remove_file(cold_home.join("cache/index.db-shm"));
    let post_compact_reopen = Store::open(&cold_home).unwrap();
    let post_compact_reopen_digests = {
        let conn = crate::open_ro_index(&post_compact_reopen);
        digests_to_json(&conn)
    };
    assert_eq!(
        post_compact_reopen_digests, manifest["expected_digests"],
        "cold rebuild strictly from the newly compacted snapshot must match frozen digests"
    );
    assert_eq!(
        post_compact_reopen.doctor_verify().unwrap().snapshot_id.as_deref(),
        Some(new_manifest.snapshot_id.as_str())
    );

    // 5. Assertion-strength check: tampering with derived cache/index.db MUST cause doctor_verify to FAIL
    drop(warm_store);
    {
        let tamper_conn = Connection::open(warm_home.join("cache/index.db")).unwrap();
        tamper_conn
            .execute(
                "UPDATE todos SET title = 'TAMPERED_DERIVED_TITLE' WHERE id = 'tod_golden_1'",
                [],
            )
            .unwrap();
    }
    let tampered_store = Store::open(&warm_home).unwrap();
    let tampered_doc = tampered_store.doctor_verify().unwrap();
    assert!(
        !tampered_doc.ok,
        "doctor_verify must detect tampered derived SQLite projection"
    );
    assert!(
        !tampered_doc.content_mismatches.is_empty(),
        "expected non-empty content_mismatches on tampered projection"
    );
}

#[test]
fn wave_d_concurrent_cas_contention_and_list_recipes_view_exclusion_before_limit() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let ts = "2026-01-15T10:00:00Z".to_string();

    // Seed 1 workstream + 3 view recipes + 2 SQL recipes
    let mut ops = vec![OpPayload::WorkstreamUpsert {
        id: "ws_race".into(),
        slug: "ws-race".into(),
        title: "Race WS".into(),
        status: "active".into(),
        goal: "Initial goal".into(),
        current_state: "v0".into(),
        cautions: vec![],
        decisions: vec![],
        blockers: vec![],
        open_questions: vec![],
        next_steps: vec![],
        touched_files: vec![],
        provenance: json!({}),
        repo_refs: vec![],
        canvas_layout: json!({}),
        timestamp: ts,
    }];
    for i in 1..=3 {
        ops.push(OpPayload::RecipeUpsert {
            id: format!("rcp_view_{i}"),
            uri: format!("view://shared/ops/v_{i}"),
            title: format!("View {i}"),
            description: String::new(),
            tier: "view_v1".into(),
            version: 1,
            body: "{}".into(),
            input_assets: vec![],
            output_asset: String::new(),
            assertions: json!([]),
            provenance: json!({}),
            verification_status: "verified".into(),
            timestamp: format!("2026-01-15T12:0{i}:00Z"),
        });
    }
    for i in 1..=2 {
        ops.push(OpPayload::RecipeUpsert {
            id: format!("rcp_sql_{i}"),
            uri: format!("recipe://shared/ops/s_{i}"),
            title: format!("SQL {i}"),
            description: String::new(),
            tier: "sql_view".into(),
            version: 1,
            body: format!("SELECT {i}"),
            input_assets: vec![],
            output_asset: String::new(),
            assertions: json!([]),
            provenance: json!({}),
            verification_status: "verified".into(),
            timestamp: format!("2026-01-15T10:0{i}:00Z"),
        });
    }
    store
        .commit_ops(actor(), Some("project:demo-lab"), ops)
        .unwrap();

    // 1. Even with LIMIT=2 when 3 newer view_v1 recipes exist, list_recipes MUST return both SQL recipes!
    let limited = store.list_recipes(2).unwrap();
    assert_eq!(limited.len(), 2);
    assert!(limited.iter().all(|r| r.tier == "sql_view" && !r.uri.starts_with("view://")));

    // 2. Concurrent multi-thread CAS schedule: 8 threads race on the exact same base revision;
    //    EXACTLY 1 succeeds and 7 fail with RevisionConflictError carrying the winner's actual revision.
    let base_rev = store
        .get_workstream_by_id_or_slug("ws-race")
        .unwrap()
        .unwrap()
        .revision;
    let barrier = Arc::new(std::sync::Barrier::new(8));
    let mut handles = Vec::new();
    for idx in 0..8usize {
        let st = store.clone();
        let b = barrier.clone();
        let expected = base_rev.clone();
        handles.push(std::thread::spawn(move || {
            b.wait();
            let chk = RevisionCheck {
                target: RevisionTarget::Workstream("ws_race".into()),
                expected_revision: expected,
            };
            let res = st.commit_ops_checked(
                actor(),
                Some("project:demo-lab"),
                vec![OpPayload::WorkstreamUpsert {
                    id: "ws_race".into(),
                    slug: "ws-race".into(),
                    title: "Race WS".into(),
                    status: "active".into(),
                    goal: format!("Winner {idx}"),
                    current_state: format!("v1-{idx}"),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: "2026-01-15T10:20:00Z".into(),
                }],
                &chk,
            );
            (idx, res)
        }));
    }

    let mut winners = Vec::new();
    let mut conflicts = Vec::new();
    for h in handles {
        let (idx, res) = h.join().unwrap();
        match res {
            Ok(_) => winners.push(idx),
            Err(err) => {
                let conflict = err
                    .downcast_ref::<RevisionConflictError>()
                    .unwrap_or_else(|| panic!("expected RevisionConflictError, got {err:?}"));
                conflicts.push((idx, conflict.expected.clone(), conflict.actual.clone()));
            }
        }
    }
    assert_eq!(winners.len(), 1, "exactly one CAS racer must win");
    assert_eq!(conflicts.len(), 7, "all 7 other racers must receive RevisionConflictError");

    let final_ws = store
        .get_workstream_by_id_or_slug("ws-race")
        .unwrap()
        .unwrap();
    assert_eq!(final_ws.goal, format!("Winner {}", winners[0]));
    for (_, exp, act) in &conflicts {
        assert_eq!(exp, &base_rev);
        assert_eq!(act, &final_ws.revision);
    }

    assert!(store.doctor_verify().unwrap().ok);
}
