use crate::convergence_harness::{
    assert_all_permutations_converge, assert_three_replica_snapshot_semilattice,
    replay_ops_one_per_tx,
};
use kernel_core::branding::OPLOG_SCHEMA_VERSION;
use kernel_core::hlc::Hlc;
use kernel_core::models::AssetDescriptor;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::replay_guard::diff_control_plane_state;
use kernel_store::schema::configure_and_init;
use kernel_store::{RevisionCheck, RevisionTarget, SnapshotManager, Store};
use rusqlite::Connection;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use tempfile::tempdir;

fn mk_op(op_id: &str, ms: i64, rep: &str, scope: &str, payload: OpPayload) -> OpEnvelope {
    OpEnvelope {
        op_id: op_id.into(),
        schema_v: OPLOG_SCHEMA_VERSION,
        hlc: Hlc {
            physical_ms: ms,
            logical: 0,
            replica_id: rep.into(),
        },
        replica_id: rep.into(),
        scope_id: scope.into(),
        actor: ActorRef::default(),
        payload,
    }
}

fn mk_ws(op_id: &str, ms: i64, rep: &str, scope: &str, id: &str, slug: &str) -> OpEnvelope {
    mk_op(
        op_id,
        ms,
        rep,
        scope,
        OpPayload::WorkstreamUpsert {
            id: id.into(),
            slug: slug.into(),
            title: format!("WS {slug}"),
            status: "active".into(),
            goal: "demo-lab convergence".into(),
            current_state: "running".into(),
            cautions: vec![],
            decisions: vec![],
            blockers: vec![],
            open_questions: vec![],
            next_steps: vec![],
            touched_files: vec![],
            provenance: json!({}),
            repo_refs: vec![],
            canvas_layout: json!({}),
            timestamp: "2026-02-01T10:00:00Z".into(),
        },
    )
}

fn mk_todo(
    op_id: &str,
    ms: i64,
    rep: &str,
    scope: &str,
    id: &str,
    ws_id: Option<&str>,
    title: &str,
) -> OpEnvelope {
    mk_op(
        op_id,
        ms,
        rep,
        scope,
        OpPayload::TodoUpsert {
            id: id.into(),
            workstream_id: ws_id.map(ToString::to_string),
            title: title.into(),
            description: "service_metrics follow-up".into(),
            status: "open".into(),
            priority: 1,
            due_at: None,
            source: "manual".into(),
            blocker_reason: String::new(),
            tags: vec!["ops".into()],
            attachments: vec![],
            timestamp: "2026-02-01T10:05:00Z".into(),
        },
    )
}

fn mk_mem(op_id: &str, ms: i64, rep: &str, scope: &str, id: &str, key: &str) -> OpEnvelope {
    mk_op(
        op_id,
        ms,
        rep,
        scope,
        OpPayload::MemoryUpsert {
            id: id.into(),
            key: key.into(),
            name: key.into(),
            title: format!("Mem {key}"),
            layer: "detailed".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "team-alpha doc".into(),
            body: "p99_ms threshold".into(),
            base_op_id: String::new(),
            causality: None,
            pattern_key: String::new(),
            component: "core".into(),
            kind: "rule".into(),
            stage: "runtime".into(),
            actionability: "required".into(),
            recurrence_count: 1,
            last_updated_at: "2026-02-01T10:06:00Z".into(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({}),
        },
    )
}

fn mk_asset(
    op_id: &str,
    ms: i64,
    rep: &str,
    scope: &str,
    id: &str,
    uri: &str,
    title: &str,
    ts: &str,
) -> OpEnvelope {
    mk_op(
        op_id,
        ms,
        rep,
        scope,
        OpPayload::AssetUpsert {
            id: id.into(),
            uri: uri.into(),
            title: title.into(),
            description: "service_metrics dataset".into(),
            kind: "structured_dataset".into(),
            storage_mode: "managed".into(),
            source_url: "https://example.com/metrics.parquet".into(),
            mount_name: "managed_local".into(),
            remote_prefix: String::new(),
            local_blob_sha256: "deadbeef".into(),
            mime_type: "application/vnd.apache.parquet".into(),
            byte_size: 256,
            object_count: 1,
            etag: format!("etag-{op_id}"),
            schema: json!({}),
            descriptor: AssetDescriptor::default(),
            current_version: "v1".into(),
            tags: vec!["metrics".into()],
            derived_from: vec![],
            provenance: json!({"versions": []}),
            verification_status: "verified".into(),
            timestamp: ts.into(),
        },
    )
}

fn mk_scope_merge(op_id: &str, ms: i64, rep: &str, from: &str, to: &str) -> OpEnvelope {
    mk_op(
        op_id,
        ms,
        rep,
        to,
        OpPayload::ScopeMerged {
            from_scope: from.into(),
            to_scope: to.into(),
            timestamp: "2026-02-01T10:10:00Z".into(),
        },
    )
}

#[test]
fn s01_scope_merged_out_of_order_and_todo_revision_converge_across_all_permutations() {
    let ops = vec![
        mk_scope_merge("op_m1", 1000, "rep_a", "project:demo-old", "project:demo-new"),
        mk_ws("op_ws1", 1100, "rep_b", "project:demo-old", "ws_s01", "s01-ws"),
        mk_todo("op_td1", 1200, "rep_b", "project:demo-old", "tod_s01", Some("ws_s01"), "Check p99_ms"),
        mk_mem("op_mm1", 1300, "rep_c", "project:demo-old", "mem_s01", "demo.s01"),
    ];
    let baseline = assert_all_permutations_converge("S01", &ops);

    let (ws_scope, ws_raw): (String, String) = baseline
        .query_row("SELECT scope_id, raw_scope_id FROM workstreams WHERE id = 'ws_s01'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(ws_scope, "project:demo-new");
    assert_eq!(ws_raw, "project:demo-old");

    let (td_scope, td_raw): (String, String) = baseline
        .query_row("SELECT scope_id, raw_scope_id FROM todos WHERE id = 'tod_s01'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(td_scope, "project:demo-new");
    assert_eq!(td_raw, "project:demo-old");

    let (mm_scope, mm_raw): (String, String) = baseline
        .query_row("SELECT scope_id, raw_scope_id FROM memories WHERE id = 'mem_s01'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(mm_scope, "project:demo-new");
    assert_eq!(mm_raw, "project:demo-old");

    // 3-replica snapshot semilattice check
    let merged = assert_three_replica_snapshot_semilattice(
        "S01-3rep",
        &ops[0..1],
        &ops[1..3],
        &ops[3..4],
    );
    let diffs = diff_control_plane_state(&baseline, &merged, false).unwrap();
    assert!(diffs.is_empty(), "S01 3-rep diffs: {diffs:#?}");
}

#[test]
fn s02_chained_and_cyclic_scope_merged_converge_by_breaking_weakest_cycle_edge_only() {
    // 1. Chained redirects S1 -> S2 -> S3 with concurrent writes in S1 and S2
    let chain_ops = vec![
        mk_scope_merge("op_c1", 1000, "rep_a", "project:s1", "project:s2"),
        mk_scope_merge("op_c2", 1100, "rep_b", "project:s2", "project:s3"),
        mk_ws("op_ws1", 1200, "rep_c", "project:s1", "ws_c1", "c1-ws"),
        mk_todo("op_td2", 1300, "rep_c", "project:s2", "tod_c2", None, "Chain todo"),
    ];
    let chain_db = assert_all_permutations_converge("S02-chain", &chain_ops);
    let ws_scope: String = chain_db
        .query_row("SELECT scope_id FROM workstreams WHERE id = 'ws_c1'", [], |r| r.get(0))
        .unwrap();
    let td_scope: String = chain_db
        .query_row("SELECT scope_id FROM todos WHERE id = 'tod_c2'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ws_scope, "project:s3");
    assert_eq!(td_scope, "project:s3");

    // 2. Cycle S1->S2 (100), S2->S3 (200), S3->S1 (300) PLUS tail S0->S1 (50, smaller HLC!).
    // Weakest edge STRICTLY inside the cycle is S1->S2 (100), so EVERY node (S0, S1, S2, S3)
    // MUST converge to canonical sink `project:s1`, and S0->S1 must NEVER be broken.
    let cycle_ops = vec![
        mk_scope_merge("op_tail", 50, "rep_d", "project:s0", "project:s1"),
        mk_scope_merge("op_e1", 100, "rep_a", "project:s1", "project:s2"),
        mk_scope_merge("op_e2", 200, "rep_b", "project:s2", "project:s3"),
        mk_scope_merge("op_e3", 300, "rep_c", "project:s3", "project:s1"),
        mk_ws("op_ws0", 150, "rep_d", "project:s0", "ws_s0", "s0-ws"),
        mk_ws("op_ws2", 250, "rep_b", "project:s2", "ws_s2", "s2-ws"),
    ];
    let cycle_db = assert_all_permutations_converge("S02-cycle", &cycle_ops);
    for ws_id in ["ws_s0", "ws_s2"] {
        let sc: String = cycle_db
            .query_row("SELECT scope_id FROM workstreams WHERE id = ?1", [ws_id], |r| r.get(0))
            .unwrap();
        assert_eq!(sc, "project:s1", "cycle node {ws_id} must converge to weakest cycle edge origin");
    }

    assert_three_replica_snapshot_semilattice(
        "S02-cycle-3rep",
        &[cycle_ops[0].clone(), cycle_ops[1].clone()],
        &[cycle_ops[2].clone(), cycle_ops[4].clone()],
        &[cycle_ops[3].clone(), cycle_ops[5].clone()],
    );
}

#[test]
fn s03_offline_snapshot_merge_reconciles_scopes_and_normalizes_machine_local_tables() {
    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();
    let store_a = Store::open(dir_a.path()).unwrap();
    let store_b = Store::open(dir_b.path()).unwrap();

    // Replica A has an entity and an active local session on `project:legacy`
    store_a
        .commit_ops(
            ActorRef::default(),
            Some("project:legacy"),
            vec![
                OpPayload::WorkstreamUpsert {
                    id: "ws_s03_z".into(),
                    slug: "shared-s03".into(),
                    title: "Legacy WS".into(),
                    status: "active".into(),
                    goal: "goal".into(),
                    current_state: "state".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: "2026-02-01T10:00:00Z".into(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_s03_z".into(),
                    uri: "data://shared/s03/metrics".into(),
                    title: "Legacy Asset".into(),
                    description: "d".into(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: "deadbeef".into(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 100,
                    object_count: 1,
                    etag: "e1".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({"versions": []}),
                    verification_status: "verified".into(),
                    timestamp: "2026-02-01T10:00:00Z".into(),
                },
            ],
        )
        .unwrap();
    store_a
        .upsert_session("ses_local_s03", "cli", "/workspace/demo-lab", "/workspace/demo-lab", "project:legacy")
        .unwrap();
    store_a
        .bind_session_workstream("ses_local_s03", "ws_s03_z", None)
        .unwrap();
    store_a
        .upsert_hydrated_cache_entry(&kernel_core::models::HydratedCacheEntry {
            cache_key: "ck_s03".into(),
            asset_id: "ast_s03_z".into(),
            source_url: "https://example.com/metrics.parquet".into(),
            bucket: "demo".into(),
            object_key: "metrics.parquet".into(),
            etag: "e1".into(),
            rel_path: "metrics.parquet".into(),
            byte_size: 100,
            pinned: false,
            created_at: "2026-02-01T10:00:00Z".into(),
            last_accessed_at: "2026-02-01T10:00:00Z".into(),
        })
        .unwrap();
    let (local_snap, _) = store_a.compact_local(30, false).unwrap();

    // Replica B merges `project:legacy -> project:canonical` and creates smaller canonical IDs
    store_b
        .commit_ops(
            ActorRef::default(),
            Some("project:canonical"),
            vec![
                OpPayload::ScopeMerged {
                    from_scope: "project:legacy".into(),
                    to_scope: "project:canonical".into(),
                    timestamp: "2026-02-01T11:00:00Z".into(),
                },
                OpPayload::WorkstreamUpsert {
                    id: "ws_s03_a".into(),
                    slug: "shared-s03".into(),
                    title: "Canonical WS".into(),
                    status: "active".into(),
                    goal: "goal".into(),
                    current_state: "state".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: "2026-02-01T11:00:00Z".into(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_s03_a".into(),
                    uri: "data://shared/s03/metrics".into(),
                    title: "Canonical Asset".into(),
                    description: "d".into(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: "cafebabe".into(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 200,
                    object_count: 1,
                    etag: "e2".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v2".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({"versions": []}),
                    verification_status: "verified".into(),
                    timestamp: "2026-02-01T11:00:00Z".into(),
                },
            ],
        )
        .unwrap();
    let (remote_snap, _) = store_b.compact_local(30, false).unwrap();
    let chunks: Vec<(String, Vec<u8>)> = remote_snap
        .chunks
        .iter()
        .map(|c| {
            (
                c.blake3_hash.clone(),
                fs::read(SnapshotManager::chunk_path(store_b.store_dir(), &c.blake3_hash)).unwrap(),
            )
        })
        .collect();

    store_a
        .merge_remote_snapshot(&remote_snap, &chunks, &local_snap, false)
        .unwrap();

    // ArcSwap scope redirect cache must update live on swap
    assert_eq!(store_a.resolve_canonical_scope("project:legacy"), "project:canonical");
    assert_eq!(
        store_a.resolve_scope_filter(ScopeFilter::Layered { project: "project:legacy".into() }),
        ScopeFilter::Layered { project: "project:canonical".into() }
    );

    // Machine-local tables must be normalized to canonical scope, workstream_id, and asset_id
    let sess = store_a.get_session("ses_local_s03").unwrap().unwrap();
    assert_eq!(sess.scope_id, "project:canonical");
    assert_eq!(sess.bound_workstream_id.as_deref(), Some("ws_s03_a"));
    let hydrated = store_a.get_hydrated_cache_entry("ck_s03").unwrap().unwrap();
    assert_eq!(hydrated.asset_id, "ast_s03_a");
    assert!(store_a.doctor_verify().unwrap().ok);
}

#[test]
fn a01_concurrent_same_uri_assets_converge_to_min_id_with_alias_resolution() {
    let ops = vec![
        mk_asset("op_a1", 1000, "rep_a", "personal", "ast_alpha", "data://shared/team-alpha/p99", "Alpha v1", "2026-02-01T10:00:00Z"),
        mk_asset("op_b1", 2000, "rep_b", "personal", "ast_zeta", "data://shared/team-alpha/p99", "Zeta v2", "2026-02-01T10:05:00Z"),
        mk_asset("op_b2", 3000, "rep_b", "personal", "ast_zeta", "data://shared/team-alpha/p99", "Zeta v3", "2026-02-01T10:10:00Z"),
    ];
    let baseline = assert_all_permutations_converge("A01", &ops);

    let (id, title): (String, String) = baseline
        .query_row("SELECT id, title FROM assets WHERE uri = 'data://shared/team-alpha/p99'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(id, "ast_alpha");
    assert_eq!(title, "Zeta v3");

    let canonical_alias: String = baseline
        .query_row("SELECT canonical_id FROM asset_id_aliases WHERE alias_id = 'ast_zeta'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(canonical_alias, "ast_alpha");

    assert_three_replica_snapshot_semilattice("A01-3rep", &ops[0..1], &ops[1..2], &ops[2..3]);
}

#[test]
fn a02_three_way_asset_alias_union_find_converges_across_divergent_snapshots() {
    // S1 has asset `b` with alias `c -> b`; S2 has asset `a` with alias `c -> a`.
    // Merging S1 and S2 in EITHER order MUST converge `{a, b, c}` to canonical `a`!
    let dir = tempdir().unwrap();
    let build_snap = |winner_id: &str, alias_from: &str, uri: &str, hlc_ms: i64, title: &str| {
        let mut conn = Connection::open_in_memory().unwrap();
        configure_and_init(&conn).unwrap();
        let op = mk_asset(
            &format!("op_{winner_id}"),
            hlc_ms,
            "rep_x",
            "personal",
            winner_id,
            uri,
            title,
            "2026-02-01T10:00:00Z",
        );
        let tx = conn.transaction().unwrap();
        kernel_store::apply::apply_ops_batch_in_tx_with_store(&tx, &[op], None).unwrap();
        tx.execute(
            "INSERT INTO asset_id_aliases(alias_id, canonical_id) VALUES (?1, ?2)",
            [alias_from, winner_id],
        )
        .unwrap();
        tx.commit().unwrap();
        SnapshotManager::write_staged_local_snapshot(
            &conn,
            dir.path(),
            BTreeMap::new(),
            std::collections::BTreeSet::new(),
            None,
            64 * 1024,
        )
        .unwrap()
    };

    let snap_1 = build_snap("ast_b", "ast_c", "data://shared/uf/u1", 1000, "From B");
    let snap_2 = build_snap("ast_a", "ast_c", "data://shared/uf/u2", 2000, "From A");

    let merge = |first: &kernel_store::SnapshotManifest, second: &kernel_store::SnapshotManifest| {
        let mut conn = Connection::open_in_memory().unwrap();
        configure_and_init(&conn).unwrap();
        let tx = conn.transaction().unwrap();
        SnapshotManager::restore_snapshot_in_tx(&tx, dir.path(), None, first).unwrap();
        SnapshotManager::merge_snapshot_in_tx(&tx, dir.path(), None, second).unwrap();
        tx.commit().unwrap();
        conn
    };

    let m12 = merge(&snap_1, &snap_2);
    let m21 = merge(&snap_2, &snap_1);
    let diffs = diff_control_plane_state(&m12, &m21, false).unwrap();
    assert!(diffs.is_empty(), "A02 Union-Find merge order diverged: {diffs:#?}");

    let count: i64 = m12.query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0)).unwrap();
    assert_eq!(count, 1);
    let (id, title): (String, String) = m12
        .query_row("SELECT id, title FROM assets LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(id, "ast_a");
    assert_eq!(title, "From A");
    for alias in ["ast_b", "ast_c"] {
        let target: String = m12
            .query_row("SELECT canonical_id FROM asset_id_aliases WHERE alias_id = ?1", [alias], |r| r.get(0))
            .unwrap();
        assert_eq!(target, "ast_a");
    }
}

#[test]
fn a03_asset_rename_onto_existing_uri_converges_and_stale_rename_is_ignored() {
    // Genuine rename R(ast_a -> U2, H=20) colliding with B(ast_b @ U2, H=30) after A(ast_a @ U1, H=10)
    let ops = vec![
        mk_asset("op_a", 1000, "rep_a", "personal", "ast_a", "data://shared/r/u1", "A@U1", "2026-02-01T10:00:00Z"),
        mk_asset("op_r", 2000, "rep_a", "personal", "ast_a", "data://shared/r/u2", "A->U2", "2026-02-01T10:02:00Z"),
        mk_asset("op_b", 3000, "rep_b", "personal", "ast_b", "data://shared/r/u2", "B@U2", "2026-02-01T10:03:00Z"),
    ];
    let baseline = assert_all_permutations_converge("A03-rename-collision", &ops);
    let count: i64 = baseline.query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0)).unwrap();
    assert_eq!(count, 1);
    let (id, uri, title): (String, String, String) = baseline
        .query_row("SELECT id, uri, title FROM assets LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap();
    assert_eq!((id.as_str(), uri.as_str(), title.as_str()), ("ast_a", "data://shared/r/u2", "B@U2"));

    // Stale rename arriving after newer state for ast_a must NOT delete ast_a or collide with ast_b
    let stale_seq = vec![
        mk_asset("op_a2", 1500, "rep_a", "personal", "ast_a", "data://shared/r/u1", "A@U1-new", "2026-02-01T10:05:00Z"),
        mk_asset("op_b2", 3000, "rep_b", "personal", "ast_b", "data://shared/r/u2", "B@U2", "2026-02-01T10:06:00Z"),
        mk_asset("op_rs", 1200, "rep_a", "personal", "ast_a", "data://shared/r/u2", "A->U2-stale", "2026-02-01T10:01:00Z"),
    ];
    let stale_db = replay_ops_one_per_tx(&stale_seq, None);
    let stale_count: i64 = stale_db.query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0)).unwrap();
    assert_eq!(stale_count, 2);
}

#[test]
fn a04_commit_outcome_reports_canonical_id_and_alias_resolves_get_and_occ() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    let first = store
        .commit_ops_with_outcome(
            ActorRef::default(),
            Some("personal"),
            vec![mk_asset("x", 0, "r", "personal", "ast_001", "data://shared/a04/item", "First", "2026-02-01T10:00:00Z").payload],
        )
        .unwrap();
    assert_eq!(first.canonical_asset_id("ast_001"), Some("ast_001"));

    // Commit a second upsert with a lexicographically LARGER id on the SAME URI:
    // canonical_id MUST remain `ast_001`, NOT the pre-guessed `ast_999`!
    let second = store
        .commit_ops_with_outcome(
            ActorRef::default(),
            Some("personal"),
            vec![mk_asset("y", 0, "r", "personal", "ast_999", "data://shared/a04/item", "Updated", "2026-02-01T10:05:00Z").payload],
        )
        .unwrap();
    assert_eq!(second.canonical_asset_id("ast_999"), Some("ast_001"));
    assert_eq!(second.asset_for_op(&second.envelopes[0].op_id).unwrap().canonical_id, "ast_001");

    // Alias lookup works via get_asset AND RevisionTarget::Asset OCC check!
    let via_alias = store.get_asset("ast_999").unwrap().unwrap();
    assert_eq!(via_alias.id, "ast_001");
    assert_eq!(via_alias.title, "Updated");

    let rev_chk = RevisionCheck {
        target: RevisionTarget::Asset("ast_999".into()),
        expected_revision: via_alias.revision.clone(),
    };
    let third = store
        .commit_ops_checked_with_outcome(
            ActorRef::default(),
            Some("personal"),
            vec![mk_asset("z", 0, "r", "personal", "ast_999", "data://shared/a04/item", "OCC Passed", "2026-02-01T10:10:00Z").payload],
            Some(&rev_chk),
        )
        .unwrap();
    assert_eq!(third.canonical_asset_id("ast_999"), Some("ast_001"));
    assert_eq!(store.get_asset("ast_001").unwrap().unwrap().title, "OCC Passed");
    assert!(store.doctor_verify().unwrap().ok);
}
