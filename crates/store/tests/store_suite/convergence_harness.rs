//! Shared algebraic convergence harness for deterministic multi-replica permutation testing.
//! Applies operations one-op-per-transaction (bypassing `read_segments` batch sorting), across
//! all requested permutations, interleaved snapshots/merges, and cache wipes, asserting 100%
//! `diff_control_plane_state(..., false)` parity (commutativity, associativity, idempotence).

#![allow(dead_code)]

use kernel_core::ops::OpEnvelope;
use kernel_store::apply::apply_ops_batch_in_tx_with_store;
use kernel_store::replay_guard::diff_control_plane_state;
use kernel_store::schema::configure_and_init;
use kernel_store::SnapshotManager;
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::path::Path;
use tempfile::tempdir;

pub fn permutations<T: Clone>(items: &[T]) -> Vec<Vec<T>> {
    if items.is_empty() {
        return vec![Vec::new()];
    }
    let mut out = Vec::new();
    for i in 0..items.len() {
        let mut rest = Vec::with_capacity(items.len() - 1);
        rest.extend_from_slice(&items[..i]);
        rest.extend_from_slice(&items[i + 1..]);
        for mut sub in permutations(&rest) {
            let mut perm = Vec::with_capacity(items.len());
            perm.push(items[i].clone());
            perm.append(&mut sub);
            out.push(perm);
        }
    }
    out
}

/// Apply `ops` strictly one-op-per-transaction (never batch-sorted!) into a fresh in-memory SQLite DB.
pub fn replay_ops_one_per_tx(ops: &[OpEnvelope], data_store_dir: Option<&Path>) -> Connection {
    let mut conn = Connection::open_in_memory().expect("open in-memory db");
    configure_and_init(&conn).expect("init v20 schema");
    for env in ops {
        let tx = conn.transaction().expect("begin tx");
        let plan = apply_ops_batch_in_tx_with_store(&tx, std::slice::from_ref(env), data_store_dir)
            .expect("apply single op");
        tx.commit().expect("commit tx");
        plan.execute();
    }
    conn
}

/// Verify that EVERY permutation of `ops` (applied one-op-per-tx), plus snapshot restore/merge
/// round-trip, converges to the exact same canonical Control Plane state as the first permutation.
pub fn assert_all_permutations_converge(label: &str, ops: &[OpEnvelope]) -> Connection {
    let perms = permutations(ops);
    assert!(!perms.is_empty());
    let baseline = replay_ops_one_per_tx(&perms[0], None);

    // 1. Every permutation of one-op-per-tx arrival orders must match baseline identically
    for (idx, perm) in perms.iter().enumerate().skip(1) {
        let candidate = replay_ops_one_per_tx(perm, None);
        let diffs = diff_control_plane_state(&baseline, &candidate, false)
            .expect("diff control plane state");
        assert!(
            diffs.is_empty(),
            "[{label}] permutation #{idx} diverged from baseline:\n  order={:?}\n  diffs={:#?}",
            perm.iter().map(|e| e.op_id.as_str()).collect::<Vec<_>>(),
            diffs
        );
    }

    // 2. Snapshot round-trip + idempotence: restore(snap(baseline)) == baseline and merge(baseline, snap(baseline)) == baseline
    let snap_dir = tempdir().expect("snap dir");
    let manifest = SnapshotManager::create_local_snapshot(
        &baseline,
        snap_dir.path(),
        BTreeMap::new(),
        std::collections::BTreeSet::new(),
        None,
        64 * 1024,
    )
    .expect("create snapshot");

    let mut restored = Connection::open_in_memory().expect("open restored db");
    configure_and_init(&restored).expect("init restored db");
    {
        let tx = restored.transaction().expect("begin restore tx");
        SnapshotManager::restore_snapshot_in_tx(&tx, snap_dir.path(), None, &manifest)
            .expect("restore snapshot");
        tx.commit().expect("commit restore tx");
    }
    let restore_diffs = diff_control_plane_state(&baseline, &restored, false)
        .expect("diff baseline vs restored");
    assert!(
        restore_diffs.is_empty(),
        "[{label}] snapshot restore diverged from live baseline: {restore_diffs:#?}"
    );

    // Idempotent self-merge: merge(A, A) == A
    {
        let tx = restored.transaction().expect("begin self-merge tx");
        SnapshotManager::merge_snapshot_in_tx(&tx, snap_dir.path(), None, &manifest)
            .expect("self-merge snapshot");
        tx.commit().expect("commit self-merge tx");
    }
    let idem_diffs = diff_control_plane_state(&baseline, &restored, false)
        .expect("diff baseline vs self-merged");
    assert!(
        idem_diffs.is_empty(),
        "[{label}] self-merge violated idempotence merge(A, A) == A: {idem_diffs:#?}"
    );

    baseline
}

/// Verify snapshot merge commutativity `merge(A, B) == merge(B, A)` and associativity
/// `merge(merge(A, B), C) == merge(A, merge(B, C))` across three replica op sets.
pub fn assert_three_replica_snapshot_semilattice(
    label: &str,
    ops_a: &[OpEnvelope],
    ops_b: &[OpEnvelope],
    ops_c: &[OpEnvelope],
) -> Connection {
    let dir = tempdir().expect("semilattice dir");
    let conn_a = replay_ops_one_per_tx(ops_a, None);
    let conn_b = replay_ops_one_per_tx(ops_b, None);
    let conn_c = replay_ops_one_per_tx(ops_c, None);

    let snap_a = SnapshotManager::write_staged_local_snapshot(
        &conn_a,
        dir.path(),
        BTreeMap::new(),
        std::collections::BTreeSet::new(),
        None,
        64 * 1024,
    )
    .expect("snap A");
    let snap_b = SnapshotManager::write_staged_local_snapshot(
        &conn_b,
        dir.path(),
        BTreeMap::new(),
        std::collections::BTreeSet::new(),
        None,
        64 * 1024,
    )
    .expect("snap B");
    let snap_c = SnapshotManager::write_staged_local_snapshot(
        &conn_c,
        dir.path(),
        BTreeMap::new(),
        std::collections::BTreeSet::new(),
        None,
        64 * 1024,
    )
    .expect("snap C");

    let merge_pair = |left: &kernel_store::SnapshotManifest,
                      right: &kernel_store::SnapshotManifest|
     -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        configure_and_init(&conn).unwrap();
        let tx = conn.transaction().unwrap();
        SnapshotManager::restore_snapshot_in_tx(&tx, dir.path(), None, left).unwrap();
        SnapshotManager::merge_snapshot_in_tx(&tx, dir.path(), None, right).unwrap();
        tx.commit().unwrap();
        conn
    };

    // Commutativity: merge(A, B) == merge(B, A)
    let ab = merge_pair(&snap_a, &snap_b);
    let ba = merge_pair(&snap_b, &snap_a);
    let comm_diffs = diff_control_plane_state(&ab, &ba, false).unwrap();
    assert!(
        comm_diffs.is_empty(),
        "[{label}] commutativity merge(A, B) != merge(B, A): {comm_diffs:#?}"
    );

    // Associativity: merge(merge(A, B), C) == merge(A, merge(B, C))
    let snap_ab = SnapshotManager::write_staged_local_snapshot(
        &ab,
        dir.path(),
        BTreeMap::new(),
        std::collections::BTreeSet::new(),
        None,
        64 * 1024,
    )
    .unwrap();
    let bc = merge_pair(&snap_b, &snap_c);
    let snap_bc = SnapshotManager::write_staged_local_snapshot(
        &bc,
        dir.path(),
        BTreeMap::new(),
        std::collections::BTreeSet::new(),
        None,
        64 * 1024,
    )
    .unwrap();

    let ab_c = merge_pair(&snap_ab, &snap_c);
    let a_bc = merge_pair(&snap_a, &snap_bc);
    let assoc_diffs = diff_control_plane_state(&ab_c, &a_bc, false).unwrap();
    assert!(
        assoc_diffs.is_empty(),
        "[{label}] associativity merge(merge(A,B),C) != merge(A,merge(B,C)): {assoc_diffs:#?}"
    );

    // Also must match full union replayed in canonical HLC order!
    let mut union_ops = Vec::new();
    union_ops.extend_from_slice(ops_a);
    union_ops.extend_from_slice(ops_b);
    union_ops.extend_from_slice(ops_c);
    union_ops.sort_by(|x, y| (&x.hlc, &x.op_id).cmp(&(&y.hlc, &y.op_id)));
    let canonical = replay_ops_one_per_tx(&union_ops, None);
    let union_diffs = diff_control_plane_state(&canonical, &ab_c, false).unwrap();
    assert!(
        union_diffs.is_empty(),
        "[{label}] snapshot merge(A,B,C) diverged from canonical OpLog replay: {union_diffs:#?}"
    );

    ab_c
}
