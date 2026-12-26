use kernel_core::hlc::Hlc;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::apply::apply_ops_batch_in_tx;
use kernel_store::schema::configure_and_init;
use kernel_store::{encode_causal_base_op_id, encode_metadata_base_op_id, SnapshotManager, Store};
use rusqlite::Connection;
use serde_json::json;

fn mk_mem_op(
    op_id: &str,
    ms: i64,
    rep: &str,
    id: &str,
    body: &str,
    base: &str,
    actor_kind: &str,
) -> OpEnvelope {
    OpEnvelope {
        op_id: op_id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(ms, 0, rep),
        replica_id: rep.into(),
        scope_id: "personal".into(),
        actor: ActorRef {
            kind: actor_kind.into(),
            client: "test".into(),
            session_id: None,
        },
        payload: OpPayload::MemoryUpsert {
            id: id.into(),
            key: "shared.import_doc".into(),
            name: "shared.import_doc".into(),
            title: "Shared Import Doc".into(),
            layer: "detailed".into(),
            status: "active".into(),
            is_init: true,
            freshness_profile: "workflow".into(),
            description: "Desc".into(),
            body: body.into(),
            base_op_id: base.into(),
            causality: None,
            pattern_key: String::new(),
            component: String::new(),
            kind: "knowledge".into(),
            stage: String::new(),
            actionability: "reference".into(),
            recurrence_count: 1,
            last_updated_at: "2026-01-17T10:00:00Z".into(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({}),
        },
    }
}

fn read_memory_state(conn: &Connection) -> (String, String, String, String, String) {
    conn.query_row(
        "SELECT body, body_base_op_id, conflict_branches_json, revision, hlc_sort
         FROM memories WHERE key = 'shared.import_doc'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )
    .unwrap()
}

/// P1-03 regression:
/// Importer override MUST form a commutative join-semilattice across:
/// 1) Both arrival orders of `U(1000, user)` vs `I(2000, importer)` (exact Codex counterexample),
/// 2) Both arrival orders of older `I(1000, importer)` vs newer `U(2000, user)` (negative control),
/// 3) All 6 permutations of `{U(1000, user), I(2000, importer), V(3000, user)}`,
/// 4) Snapshot merge in both directions (`Snap(U) + Snap(I)` == `Snap(I) + Snap(U)`),
/// 5) Follow-up causal/metadata edits preserving `override:` without suppressing post-import edits.
#[test]
fn p1_03_importer_memory_override_is_commutative_across_permutations_and_snapshot_merge() {
    let op_u = mk_mem_op("op_u", 1000, "rep_a", "mem_a", "User body", "", "user");
    // Explicit causal conflict resolution: importer records observed head `dot:op_u`,
    // retiring `op_u` cleanly while NEVER silently eating unseen concurrent writes!
    let op_i = mk_mem_op("op_i", 2000, "rep_b", "mem_b", "Imported body", "dot:op_u", "importer");
    let op_v = mk_mem_op("op_v", 3000, "rep_c", "mem_c", "Later user body", "", "user");

    let run_order = |ops: &[OpEnvelope]| -> (String, String, String, String, String) {
        let mut conn = Connection::open_in_memory().unwrap();
        configure_and_init(&conn).unwrap();
        let tx = conn.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, ops).unwrap();
        tx.commit().unwrap();
        read_memory_state(&conn)
    };

    // 1. Exact Codex counterexample: U -> I MUST equal I -> U bit-for-bit!
    let ui = run_order(&[op_u.clone(), op_i.clone()]);
    let iu = run_order(&[op_i.clone(), op_u.clone()]);
    assert_eq!(ui, iu, "P1-03: U -> I and I -> U must converge bit-for-bit identically");
    assert_eq!(ui.0, "Imported body");
    assert_eq!(ui.2, "[]", "explicit observed_heads importer resolution must retire op_u");
    assert_eq!(ui.1, "dot:op_i");

    // 2. Negative control: blind importer WITHOUT observing op_u NEVER silently drops op_u!
    let op_i_blind = mk_mem_op("op_i_blind", 2500, "rep_b", "mem_b", "Blind import", "", "importer");
    let ub = run_order(&[op_u.clone(), op_i_blind.clone()]);
    let bu = run_order(&[op_i_blind, op_u.clone()]);
    assert_eq!(ub, bu, "blind importer vs concurrent user must converge in both orders");
    assert_eq!(ub.0, "Blind import");
    assert!(ub.2.contains("User body"), "unobserved user edit MUST be preserved as conflict branch");

    // 3. All 6 permutations of {U(1000), I(2000, dot:op_u), V(3000)} converge bit-for-bit!
    let perms = [
        [&op_u, &op_i, &op_v],
        [&op_u, &op_v, &op_i],
        [&op_i, &op_u, &op_v],
        [&op_i, &op_v, &op_u],
        [&op_v, &op_u, &op_i],
        [&op_v, &op_i, &op_u],
    ];
    let baseline = run_order(&[op_u.clone(), op_i.clone(), op_v.clone()]);
    assert_eq!(baseline.0, "Later user body");
    assert!(
        baseline.2.contains("Imported body") && !baseline.2.contains("User body"),
        "U(1000) must be retired by I(2000, dot:op_u) while I(2000) survives against unseen V(3000): {}",
        baseline.2
    );
    for (idx, p) in perms.iter().enumerate() {
        let got = run_order(&[p[0].clone(), p[1].clone(), p[2].clone()]);
        assert_eq!(got, baseline, "3-op permutation #{idx} diverged");
    }

    // 4. Snapshot merge commutativity: Snap(U) + Snap(I) == Snap(I) + Snap(U) == U -> I!
    let tmp = tempfile::tempdir().unwrap();
    let dir_u = tmp.path().join("snap_u");
    let dir_i = tmp.path().join("snap_i");
    let s_u = Store::open(&dir_u).unwrap();
    let s_i = Store::open(&dir_i).unwrap();
    let mut c_u = Connection::open_in_memory().unwrap();
    configure_and_init(&c_u).unwrap();
    {
        let tx = c_u.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, std::slice::from_ref(&op_u)).unwrap();
        tx.commit().unwrap();
    }
    let mut c_i = Connection::open_in_memory().unwrap();
    configure_and_init(&c_i).unwrap();
    {
        let tx = c_i.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, std::slice::from_ref(&op_i)).unwrap();
        tx.commit().unwrap();
    }
    let snap_u = SnapshotManager::write_staged_local_snapshot(
        &c_u,
        s_u.store_dir(),
        Default::default(),
        Default::default(),
        None,
        1024 * 1024,
    )
    .unwrap();
    let snap_i = SnapshotManager::write_staged_local_snapshot(
        &c_i,
        s_i.store_dir(),
        Default::default(),
        Default::default(),
        None,
        1024 * 1024,
    )
    .unwrap();
    let merge_snaps = |first_dir: &std::path::Path,
                       first_m: &kernel_store::SnapshotManifest,
                       second_dir: &std::path::Path,
                       second_m: &kernel_store::SnapshotManifest| {
        let mut conn = Connection::open_in_memory().unwrap();
        configure_and_init(&conn).unwrap();
        let tx = conn.transaction().unwrap();
        SnapshotManager::restore_snapshot_in_tx(&tx, first_dir, None, first_m).unwrap();
        SnapshotManager::merge_snapshot_in_tx(&tx, second_dir, None, second_m).unwrap();
        tx.commit().unwrap();
        read_memory_state(&conn)
    };
    let merged_ui = merge_snaps(s_u.store_dir(), &snap_u, s_i.store_dir(), &snap_i);
    let merged_iu = merge_snaps(s_i.store_dir(), &snap_i, s_u.store_dir(), &snap_u);
    assert_eq!(merged_ui, merged_iu);
    assert_eq!(merged_ui, ui);

    // 5. Causal & metadata follow-up edits carry exact `dot:` / `keep:` causality so retired `op_u`
    //    never resurrects while post-import concurrent `op_w` IS preserved as a conflict branch!
    let inherited_causal = encode_causal_base_op_id(&ui.4, &ui.1, &[]);
    let inherited_meta = encode_metadata_base_op_id(&ui.4, &ui.1);
    assert_eq!(inherited_causal, "dot:op_i");
    assert_eq!(inherited_meta, "keep:");
    let op_edit = mk_mem_op("op_edit", 3000, "rep_b", "mem_b", "Edited after import", &inherited_causal, "user");
    let op_w = mk_mem_op("op_w", 2500, "rep_d", "mem_d", "Concurrent post-import", "", "user");
    let fwd = run_order(&[op_i.clone(), op_edit.clone(), op_u.clone(), op_w.clone()]);
    let rev = run_order(&[op_w, op_u, op_edit, op_i]);
    assert_eq!(fwd, rev);
    assert_eq!(fwd.0, "Edited after import");
    assert!(fwd.2.contains("Concurrent post-import"));
    assert!(!fwd.2.contains("User body"));
}
