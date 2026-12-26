//! Model-Based Multi-Entity Convergence Fuzz Suite:
//! - Independent mathematical Reference Oracle (ZERO production merge helpers!) verifying expected
//!   winning state, causal conflict branches, canonical IDs, tombstones, and monotonic DreamRuns.
//! - Zero-sleep controllable HLC simulator injecting ±10-minute cross-replica clock skew and ~25%
//!   exact same-`(physical_ms, logical)` cross-replica HLC ties.
//! - Verifies canonical replay, random arrival permutations, 2-snapshot commutativity
//!   (`merge(L, R) == merge(R, L)`), 3-snapshot associativity (`merge(merge(A,B),C) == merge(A,merge(B,C))`),
//!   full control-plane digest parity, and on-disk `Store::open` + `doctor_verify` E2E parity.

use kernel_core::hlc::Hlc;
use kernel_core::models::{AssetDescriptor, MemoryConflictBranch};
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::apply::apply_ops_batch_in_tx;
use kernel_store::replay_guard::diff_control_plane_state;
use kernel_store::schema::SCHEMA_SQL;
use kernel_store::{
    encode_metadata_base_op_id, SnapshotManager, SnapshotManifest, Store, MAX_RAW_CHUNK_BYTES,
};
use rusqlite::{Connection, OptionalExtension};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::tempdir;

struct SplitMix64(u64);
impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn usize(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }
    fn i64_range(&mut self, lo: i64, hi_inclusive: i64) -> i64 {
        lo + (self.next_u64() % ((hi_inclusive - lo + 1) as u64)) as i64
    }
    fn shuffle<T>(&mut self, slice: &mut [T]) {
        for i in (1..slice.len()).rev() {
            let j = self.usize(i + 1);
            slice.swap(i, j);
        }
    }
}

#[derive(Clone)]
struct SkewedClock {
    replica_id: String,
    offset_ms: i64,
    last_ms: i64,
    last_log: u32,
}

impl SkewedClock {
    fn new(replica_id: &str, offset_ms: i64) -> Self {
        Self { replica_id: replica_id.into(), offset_ms, last_ms: 0, last_log: 0 }
    }
    fn tick(&mut self, sim_now_ms: i64, force_tie: Option<(i64, u32)>) -> Hlc {
        if let Some((t_ms, t_log)) = force_tie {
            if (t_ms, t_log) > (self.last_ms, self.last_log) {
                self.last_ms = t_ms;
                self.last_log = t_log;
                return Hlc::new(t_ms, t_log, self.replica_id.clone());
            }
        }
        let wall = sim_now_ms + self.offset_ms;
        if wall > self.last_ms {
            self.last_ms = wall;
            self.last_log = 0;
        } else {
            self.last_log = self.last_log.saturating_add(1);
        }
        Hlc::new(self.last_ms, self.last_log, self.replica_id.clone())
    }
    fn observe(&mut self, sim_now_ms: i64, remote: &Hlc) {
        let wall = sim_now_ms + self.offset_ms;
        let max_ms = wall.max(self.last_ms).max(remote.physical_ms);
        self.last_log = if max_ms == self.last_ms && max_ms == remote.physical_ms {
            self.last_log.max(remote.logical).saturating_add(1)
        } else if max_ms == self.last_ms {
            self.last_log.saturating_add(1)
        } else if max_ms == remote.physical_ms {
            remote.logical.saturating_add(1)
        } else {
            0
        };
        self.last_ms = max_ms;
    }
}

fn new_mem_db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA_SQL).unwrap();
    conn
}

fn apply_ops(conn: &mut Connection, ops: &[OpEnvelope]) {
    let tx = conn.transaction().unwrap();
    apply_ops_batch_in_tx(&tx, ops).unwrap();
    tx.commit().unwrap();
}

fn snap_of(conn: &Connection, dir: &Path) -> SnapshotManifest {
    let max_hlc = SnapshotManager::query_max_applied_hlc(conn).unwrap();
    SnapshotManager::write_staged_local_snapshot(
        conn,
        dir,
        BTreeMap::new(),
        std::collections::BTreeSet::new(),
        max_hlc,
        MAX_RAW_CHUNK_BYTES,
    )
    .unwrap()
}

fn restore_snap(dir: &Path, m: &SnapshotManifest) -> Connection {
    let mut c = new_mem_db();
    let tx = c.transaction().unwrap();
    SnapshotManager::restore_snapshot_in_tx(&tx, dir, None, m).unwrap();
    tx.commit().unwrap();
    c
}

fn merge_snap(c: &mut Connection, dir: &Path, m: &SnapshotManifest) {
    let tx = c.transaction().unwrap();
    SnapshotManager::merge_snapshot_in_tx(&tx, dir, None, m).unwrap();
    tx.commit().unwrap();
}

fn partition_k_snaps(rng: &mut SplitMix64, by_rep: &[Vec<OpEnvelope>], k: usize) -> Vec<Vec<OpEnvelope>> {
    let mut buckets = vec![Vec::new(); k];
    for rep_ops in by_rep {
        if rep_ops.is_empty() {
            continue;
        }
        let owner = rng.usize(k);
        for (i, b) in buckets.iter_mut().enumerate() {
            let n = if i == owner { rep_ops.len() } else { rng.usize(rep_ops.len() + 1) };
            b.extend(rep_ops[..n].iter().cloned());
        }
    }
    buckets
}

fn build_snaps(dir: &Path, buckets: &[Vec<OpEnvelope>]) -> Vec<SnapshotManifest> {
    buckets
        .iter()
        .map(|ops| {
            let mut c = new_mem_db();
            apply_ops(&mut c, ops);
            snap_of(&c, dir)
        })
        .collect()
}

fn build_2_and_3_snap_merges(
    rng: &mut SplitMix64,
    dir: &Path,
    envs_by_rep: &[Vec<OpEnvelope>],
) -> [(&'static str, Connection); 4] {
    let s2 = build_snaps(dir, &partition_k_snaps(rng, envs_by_rep, 2));
    let mut c_lr = restore_snap(dir, &s2[0]);
    merge_snap(&mut c_lr, dir, &s2[1]);
    let mut c_rl = restore_snap(dir, &s2[1]);
    merge_snap(&mut c_rl, dir, &s2[0]);

    let s3 = build_snaps(dir, &partition_k_snaps(rng, envs_by_rep, 3));
    let mut c_ab = restore_snap(dir, &s3[0]);
    merge_snap(&mut c_ab, dir, &s3[1]);
    let snap_ab = snap_of(&c_ab, dir);
    let mut c_ab_c = restore_snap(dir, &snap_ab);
    merge_snap(&mut c_ab_c, dir, &s3[2]);

    let mut c_bc = restore_snap(dir, &s3[1]);
    merge_snap(&mut c_bc, dir, &s3[2]);
    let snap_bc = snap_of(&c_bc, dir);
    let mut c_a_bc = restore_snap(dir, &s3[0]);
    merge_snap(&mut c_a_bc, dir, &snap_bc);

    [
        ("merge(L,R)", c_lr),
        ("merge(R,L)", c_rl),
        ("merge(merge(A,B),C)", c_ab_c),
        ("merge(A,merge(B,C))", c_a_bc),
    ]
}

fn mk_mem_payload(
    id: &str,
    key: &str,
    title: String,
    description: String,
    body: String,
    base_op_id: String,
    ts: String,
) -> OpPayload {
    OpPayload::MemoryUpsert {
        id: id.into(),
        key: key.into(),
        name: key.replace('.', "-"),
        title,
        layer: "detailed".into(),
        status: "active".into(),
        is_init: false,
        freshness_profile: "conceptual".into(),
        description,
        body,
        base_op_id,
        causality: None,
        pattern_key: String::new(),
        component: String::new(),
        kind: "knowledge".into(),
        stage: String::new(),
        actionability: "reference".into(),
        recurrence_count: 1,
        last_updated_at: ts,
        last_confirmed_at: None,
        verification_status: "verified".into(),
        provenance: json!({}),
    }
}

#[derive(Clone, Debug)]
struct ModelMemOp {
    op_id: String,
    hlc_sort: String,
    replica_id: String,
    title: String,
    description: String,
    body: String,
    is_meta_only: bool,
    retired_dots: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct ExpectedMemState {
    title: String,
    description: String,
    body: String,
    /// Pure MV-Register surviving loser heads sorted by `(hlc_sort, dot_op_id)`: `(replica_id, hlc_sort, body)`.
    conflicts: Vec<(String, String, String)>,
}

/// Pure mathematical MV-Register `S = (H, T)` + `MetadataRegister` Reference Oracle (ZERO production merge helpers!).
fn memory_reference_oracle(ops: &[ModelMemOp]) -> ExpectedMemState {
    let meta_winner = ops
        .iter()
        .max_by(|a, b| (a.hlc_sort.as_str(), a.op_id.as_str()).cmp(&(b.hlc_sort.as_str(), b.op_id.as_str())))
        .expect("non-empty ops");
    let mut retired: BTreeSet<&str> = BTreeSet::new();
    for op in ops {
        if !op.is_meta_only {
            for dot in &op.retired_dots {
                if dot.as_str() != op.op_id.as_str() {
                    retired.insert(dot.as_str());
                }
            }
        }
    }
    let mut heads: Vec<&ModelMemOp> = ops
        .iter()
        .filter(|op| !op.is_meta_only && !retired.contains(op.op_id.as_str()))
        .collect();
    heads.sort_by(|a, b| (a.hlc_sort.as_str(), a.op_id.as_str()).cmp(&(b.hlc_sort.as_str(), b.op_id.as_str())));
    let (description, body, conflicts) = if let Some((win, losers)) = heads.split_last() {
        (
            win.description.clone(),
            win.body.clone(),
            losers
                .iter()
                .map(|c| (c.replica_id.clone(), c.hlc_sort.clone(), c.body.clone()))
                .collect(),
        )
    } else {
        (
            meta_winner.description.clone(),
            meta_winner.body.clone(),
            Vec::new(),
        )
    };
    ExpectedMemState {
        title: meta_winner.title.clone(),
        description,
        body,
        conflicts,
    }
}

fn read_actual_mem(conn: &Connection) -> (ExpectedMemState, String) {
    let (title, description, body, cj, rev): (String, String, String, String, String) = conn
        .query_row(
            "SELECT title, description, body, conflict_branches_json, revision FROM memories WHERE key = 'demo.fuzz'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    let branches: Vec<MemoryConflictBranch> = serde_json::from_str(&cj).unwrap();
    let conflicts = branches.into_iter().map(|b| (b.replica_id, b.hlc_sort, b.body)).collect();
    (ExpectedMemState { title, description, body, conflicts }, rev)
}

fn read_author_row(conn: &Connection) -> Option<(String, String, String, String, String, String)> {
    conn.query_row(
        "SELECT description, body, revision, hlc_sort, body_base_op_id, conflict_branches_json
         FROM memories WHERE key = 'demo.fuzz'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
    )
    .optional()
    .unwrap()
}

fn read_author_head_dots(conn: &Connection) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT dot_op_id FROM memory_content_versions ORDER BY dot_op_id ASC")
        .unwrap();
    stmt.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
}

#[test]
fn model_based_memory_convergence_fuzz_120_rounds_with_independent_oracle() {
    let mut rng = SplitMix64(0xC4A0_5F01_D120_2026);
    let snap_root = tempdir().unwrap();

    for round in 0..120 {
        let rep_count = 3 + rng.usize(2);
        let rep_names: Vec<String> = (0..rep_count).map(|i| format!("rep_{}", (b'a' + i as u8) as char)).collect();
        let mut clocks: Vec<SkewedClock> = rep_names
            .iter()
            .map(|r| SkewedClock::new(r, rng.i64_range(-600_000, 600_000)))
            .collect();
        let mut sim_now_ms: i64 = 1_770_000_000_000 + (round as i64) * 10_000;
        let mut rep_conns: Vec<Connection> = (0..rep_count).map(|_| new_mem_db()).collect();
        let mut rep_observed: Vec<Vec<usize>> = vec![Vec::new(); rep_count];
        let mut all_envs: Vec<OpEnvelope> = Vec::new();
        let mut all_model: Vec<ModelMemOp> = Vec::new();
        let mut envs_by_rep: Vec<Vec<OpEnvelope>> = vec![Vec::new(); rep_count];
        let op_count = 6 + rng.usize(5);

        for step in 0..op_count {
            sim_now_ms += rng.i64_range(0, 50);
            let r = rng.usize(rep_count);
            let mode = rng.usize(6);

            // Mid-run partial sync before explicit multi-parent conflict resolution (mode 2).
            if mode == 2 && !all_envs.is_empty() {
                for _ in 0..(1 + rng.usize(2.min(rep_count - 1))) {
                    let peer = (r + 1 + rng.usize(rep_count - 1)) % rep_count;
                    if envs_by_rep[peer].is_empty() {
                        continue;
                    }
                    let pull_n = 1 + rng.usize(envs_by_rep[peer].len());
                    let batch = envs_by_rep[peer][..pull_n].to_vec();
                    for env in &batch {
                        clocks[r].observe(sim_now_ms, &env.hlc);
                    }
                    apply_ops(&mut rep_conns[r], &batch);
                    for (idx, env) in all_envs.iter().enumerate() {
                        if batch.iter().any(|b| b.op_id == env.op_id) && !rep_observed[r].contains(&idx) {
                            rep_observed[r].push(idx);
                        }
                    }
                }
            }

            // ~25% exact same-(physical_ms, logical) cross-replica HLC tie injection!
            let force_tie = if mode != 2 && rng.usize(4) == 0 && !all_envs.is_empty() {
                let s = &all_envs[rng.usize(all_envs.len())];
                (s.replica_id != rep_names[r]).then_some((s.hlc.physical_ms, s.hlc.logical))
            } else {
                None
            };
            let hlc = clocks[r].tick(sim_now_ms, force_tie);
            let hlc_sort = hlc.sort_key();
            let live_cur = read_author_row(&rep_conns[r]);
            let live_dots = read_author_head_dots(&rep_conns[r]);

            let (title, desc, body, base_op_id, is_meta_only, retired_dots) = if mode == 4 && live_cur.is_some() {
                // Metadata-only edit (`keep:`) preserving body/desc & unresolved conflicts!
                let (cur_desc, cur_body, _, cur_hlc, cur_base, _) = live_cur.unwrap();
                let base = encode_metadata_base_op_id(&cur_hlc, &cur_base);
                (format!("T-meta-{round}-{step}"), cur_desc, cur_body, base, true, Vec::new())
            } else {
                let base = live_dots
                    .iter()
                    .map(|d| format!("dot:{d}"))
                    .collect::<Vec<_>>()
                    .join(",");
                let (t, d, b) = match mode {
                    0 => (format!("T-h2-{round}-{step}"), "Shared desc".into(), format!("## Sec{}\nval-{round}-{step}-r{r}", step % 3)),
                    1 => (format!("T-div-{round}-{step}"), format!("DivDesc-{round}-{step}-r{r}"), format!("Divergent body {round}/{step} on r{r}")),
                    2 | 3 => (format!("T-res-{round}-{step}"), format!("ResDesc-{round}-{step}-r{r}"), format!("Resolved body {round}/{step} on r{r}")),
                    _ if !all_model.is_empty() => {
                        let pick = &all_model[rng.usize(all_model.len())];
                        (format!("T-same-{round}-{step}"), pick.description.clone(), pick.body.clone())
                    }
                    _ => (format!("T-init-{round}-{step}"), format!("InitDesc-{round}-{step}"), format!("Init body {round}/{step} on r{r}")),
                };
                (t, d, b, base, false, live_dots)
            };

            let ts = format!("2026-02-12T10:{:02}:{:02}Z", round % 60, step % 60);
            let op_id = format!("op_m{round:03}_{step:02}_{}", rep_names[r]);
            let env = OpEnvelope {
                op_id: op_id.clone(),
                schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
                hlc,
                replica_id: rep_names[r].clone(),
                scope_id: "personal".into(),
                actor: ActorRef::default(),
                payload: mk_mem_payload("mem_fuzz", "demo.fuzz", title.clone(), desc.clone(), body.clone(), base_op_id, ts),
            };
            apply_ops(&mut rep_conns[r], std::slice::from_ref(&env));
            rep_observed[r].push(all_envs.len());
            envs_by_rep[r].push(env.clone());
            all_envs.push(env);
            all_model.push(ModelMemOp {
                op_id,
                hlc_sort,
                replica_id: rep_names[r].clone(),
                title,
                description: desc,
                body,
                is_meta_only,
                retired_dots,
            });
        }

        let expected = memory_reference_oracle(&all_model);

        // 1. Canonical sorted replay == Independent Oracle.
        let mut sorted = all_envs.clone();
        sorted.sort_by(|a, b| a.hlc.sort_key().cmp(&b.hlc.sort_key()));
        let mut c_base = new_mem_db();
        apply_ops(&mut c_base, &sorted);
        let (act_base, base_rev) = read_actual_mem(&c_base);
        assert_eq!(act_base, expected, "round {round} canonical replay != independent oracle");

        // 2. 3 random arrival permutations == Independent Oracle + identical revision.
        for p in 0..3 {
            let mut perm = all_envs.clone();
            rng.shuffle(&mut perm);
            let mut c_p = new_mem_db();
            for op in &perm {
                apply_ops(&mut c_p, std::slice::from_ref(op));
            }
            let (act_p, rev_p) = read_actual_mem(&c_p);
            assert_eq!(
                act_p, expected,
                "round {round} perm {p} != oracle\nperm_ops={:#?}\nmodel={:#?}",
                perm.iter().map(|e| (&e.op_id, e.hlc.sort_key(), match &e.payload { OpPayload::MemoryUpsert { title, body, base_op_id, .. } => (title.as_str(), body.as_str(), base_op_id.as_str()), _ => ("", "", "") })).collect::<Vec<_>>(),
                all_model
            );
            assert_eq!(rev_p, base_rev, "round {round} perm {p} rev mismatch");
        }

        // 3. 2-snapshot commutativity + 3-snapshot associativity (60 full rounds).
        if round % 2 == 0 {
            let r_dir = snap_root.path().join(format!("m_{round}"));
            for (lbl, conn) in build_2_and_3_snap_merges(&mut rng, &r_dir, &envs_by_rep) {
                let (act, rev) = read_actual_mem(&conn);
                assert_eq!(act, expected, "round {round} {lbl} != oracle");
                assert_eq!(rev, base_rev, "round {round} {lbl} rev mismatch");
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct MultiEntityState {
    ws_collide: Option<(String, String, String, String)>,
    ws_del: Option<(String, String, String)>,
    todo: Option<(String, String, i32, String)>,
    ast_collide: Option<(String, String, String, String)>,
    ast_del: Option<(String, String, String)>,
    dream: Option<(String, String, i64, Option<String>)>,
}

/// Pure mathematical Reference Oracle for Workstream, Todo, Asset & DreamRun (ZERO prod helpers!).
fn multi_entity_reference_oracle(ops: &[OpEnvelope]) -> MultiEntityState {
    let mut ws_col_ids: BTreeSet<&str> = BTreeSet::new();
    let mut ws_col_best: Option<(&str, &str, &str)> = None;
    let mut ws_del_up: Option<(&str, &str, &str)> = None;
    let mut ws_del_tomb: Option<&str> = None;
    let mut todo_up: Option<(&str, &str, &str, i32)> = None;
    let mut todo_tomb: Option<&str> = None;
    let mut ast_col_ids: BTreeSet<&str> = BTreeSet::new();
    let mut ast_col_best: Option<((&str, &str), &str, &str)> = None;
    let mut ast_del_up: Option<((&str, &str), &str, &str)> = None;
    let mut ast_del_tomb: Option<(&str, &str)> = None;
    let mut dream_best: Option<((u8, &str, &str, &str, i64, i64, &str), &str, &str, i64, Option<&str>)> = None;

    let keys: Vec<String> = ops.iter().map(|e| e.hlc.sort_key()).collect();
    for (env, hlc) in ops.iter().zip(keys.iter()) {
        match &env.payload {
            OpPayload::WorkstreamUpsert { id, slug, title, status, .. } if slug == "fuzz-ws-collide" => {
                ws_col_ids.insert(id.as_str());
                if ws_col_best.is_none_or(|b| hlc.as_str() > b.0) {
                    ws_col_best = Some((hlc.as_str(), title.as_str(), status.as_str()));
                }
            }
            OpPayload::WorkstreamUpsert { id, title, status, .. } if id == "ws_fuzz_del" => {
                if ws_del_up.is_none_or(|b| hlc.as_str() > b.0) {
                    ws_del_up = Some((hlc.as_str(), title.as_str(), status.as_str()));
                }
            }
            OpPayload::WorkstreamDelete { id, .. } if id == "ws_fuzz_del" => {
                if ws_del_tomb.is_none_or(|t| hlc.as_str() > t) {
                    ws_del_tomb = Some(hlc.as_str());
                }
            }
            OpPayload::TodoUpsert { id, title, status, priority, .. } if id == "todo_fuzz_1" => {
                if todo_up.is_none_or(|b| hlc.as_str() > b.0) {
                    todo_up = Some((hlc.as_str(), title.as_str(), status.as_str(), *priority));
                }
            }
            OpPayload::TodoDelete { id, .. } if id == "todo_fuzz_1" => {
                if todo_tomb.is_none_or(|t| hlc.as_str() > t) {
                    todo_tomb = Some(hlc.as_str());
                }
            }
            OpPayload::AssetUpsert { id, uri, title, current_version, .. }
                if uri == "s3://demo-lab/collide.parquet" =>
            {
                ast_col_ids.insert(id.as_str());
                let k = (hlc.as_str(), env.op_id.as_str());
                if ast_col_best.is_none_or(|b| k > b.0) {
                    ast_col_best = Some((k, title.as_str(), current_version.as_str()));
                }
            }
            OpPayload::AssetUpsert { id, title, current_version, .. } if id == "ast_fuzz_del" => {
                let k = (hlc.as_str(), env.op_id.as_str());
                if ast_del_up.is_none_or(|b| k > b.0) {
                    ast_del_up = Some((k, title.as_str(), current_version.as_str()));
                }
            }
            OpPayload::AssetDelete { id, .. } if id == "ast_fuzz_del" => {
                let k = (hlc.as_str(), env.op_id.as_str());
                if ast_del_tomb.is_none_or(|t| k > t) {
                    ast_del_tomb = Some(k);
                }
            }
            OpPayload::DreamRunUpsert {
                run_id, status, lease_expires_at, turns_scanned, proposals_created, notes,
                started_at, completed_at, ..
            } if run_id == "drm_fuzz_1" => {
                let ts = completed_at.as_deref().unwrap_or(started_at.as_str());
                let k = (u8::from(status != "running"), ts, status.as_str(), lease_expires_at.as_str(), *turns_scanned, *proposals_created, notes.as_str());
                if dream_best.is_none_or(|b| k > b.0) {
                    dream_best = Some((k, status.as_str(), notes.as_str(), *turns_scanned, completed_at.as_deref()));
                }
            }
            _ => {}
        }
    }
    MultiEntityState {
        ws_collide: ws_col_best.map(|(h, t, s)| (ws_col_ids.first().unwrap().to_string(), t.into(), s.into(), h.into())),
        ws_del: ws_del_up.filter(|(h, _, _)| ws_del_tomb.is_none_or(|t| *h > t)).map(|(h, t, s)| (t.into(), s.into(), h.into())),
        todo: todo_up.filter(|(h, _, _, _)| todo_tomb.is_none_or(|t| *h > t)).map(|(h, t, s, p)| (t.into(), s.into(), p, h.into())),
        ast_collide: ast_col_best.map(|((h, _), t, v)| (ast_col_ids.first().unwrap().to_string(), t.into(), v.into(), h.into())),
        ast_del: ast_del_up.filter(|(k, _, _)| ast_del_tomb.is_none_or(|t| *k > t)).map(|((h, _), t, v)| (t.into(), v.into(), h.into())),
        dream: dream_best.map(|(_, st, notes, turns, comp)| (st.into(), notes.into(), turns, comp.map(ToString::to_string))),
    }
}

fn read_actual_multi(c: &Connection) -> MultiEntityState {
    MultiEntityState {
        ws_collide: c.query_row("SELECT id, title, status, hlc_sort FROM workstreams WHERE slug = 'fuzz-ws-collide' AND deleted = 0", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional().unwrap(),
        ws_del: c.query_row("SELECT title, status, hlc_sort FROM workstreams WHERE id = 'ws_fuzz_del' AND deleted = 0", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional().unwrap(),
        todo: c.query_row("SELECT title, status, priority, hlc_sort FROM todos WHERE id = 'todo_fuzz_1' AND deleted = 0", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional().unwrap(),
        ast_collide: c.query_row("SELECT id, title, current_version, hlc_sort FROM assets WHERE uri = 's3://demo-lab/collide.parquet' AND deleted = 0", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional().unwrap(),
        ast_del: c.query_row("SELECT title, current_version, hlc_sort FROM assets WHERE id = 'ast_fuzz_del' AND deleted = 0", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional().unwrap(),
        dream: c.query_row("SELECT status, notes, turns_scanned, completed_at FROM dream_runs WHERE run_id = 'drm_fuzz_1'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional().unwrap(),
    }
}

fn mk_ws_op(id: String, slug: &str, title: String, status: &str, ts: String) -> OpPayload {
    OpPayload::WorkstreamUpsert {
        id, slug: slug.into(), title, status: status.into(), goal: "Goal".into(), current_state: "State".into(),
        cautions: vec![], decisions: vec![], blockers: vec![], open_questions: vec![], next_steps: vec![],
        touched_files: vec![], provenance: json!({}), repo_refs: vec![], canvas_layout: json!({}), timestamp: ts,
    }
}

fn mk_ast_op(id: String, uri: &str, title: String, ver: String, ts: String) -> OpPayload {
    OpPayload::AssetUpsert {
        id, uri: uri.into(), title, description: "Asset".into(), kind: "table".into(), storage_mode: "remote".into(),
        source_url: String::new(), mount_name: "demo-lab".into(), remote_prefix: "p.parquet".into(),
        local_blob_sha256: String::new(), mime_type: "application/parquet".into(), byte_size: 1024, object_count: 1,
        etag: ver.clone(), schema: json!({}), descriptor: AssetDescriptor::default(), current_version: ver,
        tags: vec![], derived_from: vec![], provenance: json!({}), verification_status: "verified".into(), timestamp: ts,
    }
}

fn gen_multi_payload(rng: &mut SplitMix64, round: usize, step: usize, r: usize, ts: String) -> OpPayload {
    match rng.usize(9) {
        0 => mk_ws_op(format!("ws_col_{r}"), "fuzz-ws-collide", format!("WS-Col-{round}-{step}-r{r}"), ["active", "paused", "completed"][rng.usize(3)], ts),
        1 => mk_ws_op("ws_fuzz_del".into(), "fuzz-ws-del", format!("WS-Del-{round}-{step}-r{r}"), ["active", "paused"][rng.usize(2)], ts),
        2 => OpPayload::WorkstreamDelete { id: "ws_fuzz_del".into(), timestamp: ts },
        3 => OpPayload::TodoUpsert {
            id: "todo_fuzz_1".into(), workstream_id: None, title: format!("Todo-{round}-{step}-r{r}"),
            description: format!("D{step}"), status: ["open", "in_progress", "done"][rng.usize(3)].into(),
            priority: (step % 4) as i32, due_at: None, source: "manual".into(), blocker_reason: String::new(),
            tags: vec!["fuzz".into()], attachments: vec![], timestamp: ts,
        },
        4 => OpPayload::TodoDelete { id: "todo_fuzz_1".into(), timestamp: ts },
        5 => mk_ast_op(format!("ast_col_{r}"), "s3://demo-lab/collide.parquet", format!("Ast-Col-{round}-{step}-r{r}"), format!("v{step}"), ts),
        6 => mk_ast_op("ast_fuzz_del".into(), "s3://demo-lab/del.parquet", format!("Ast-Del-{round}-{step}-r{r}"), format!("v{step}"), ts),
        7 => OpPayload::AssetDelete { id: "ast_fuzz_del".into(), timestamp: ts },
        _ => {
            let st = ["running", "completed", "aborted"][rng.usize(3)];
            let lease = if st == "running" { format!("2026-02-12T11:{:02}:{:02}Z", round % 60, step % 60) } else { String::new() };
            OpPayload::DreamRunUpsert {
                run_id: "drm_fuzz_1".into(), mode: "host_cli".into(), status: st.into(), executor: "claude".into(),
                lease_expires_at: lease, sessions_covered: vec!["s1".into()],
                session_watermarks: BTreeMap::from([("s1".into(), step as i64)]),
                turns_scanned: (step as i64) + 1, proposals_created: (step % 3) as i64,
                notes: format!("note-{round}-{step}-r{r}"), started_at: "2026-02-12T10:00:00Z".into(),
                completed_at: (st != "running").then_some(ts),
            }
        }
    }
}

#[test]
fn model_based_multi_entity_convergence_fuzz_80_rounds_ws_todo_asset_dream() {
    let mut rng = SplitMix64(0xC4A0_5F01_E080_2026);
    let snap_root = tempdir().unwrap();

    for round in 0..80 {
        let rep_count = 3 + rng.usize(2);
        let rep_names: Vec<String> = (0..rep_count).map(|i| format!("rep_{}", (b'a' + i as u8) as char)).collect();
        let mut clocks: Vec<SkewedClock> = rep_names.iter().map(|r| SkewedClock::new(r, rng.i64_range(-600_000, 600_000))).collect();
        let mut sim_now_ms: i64 = 1_770_100_000_000 + (round as i64) * 10_000;
        let op_count = 10 + rng.usize(5);
        let mut all_envs: Vec<OpEnvelope> = Vec::new();
        let mut envs_by_rep: Vec<Vec<OpEnvelope>> = vec![Vec::new(); rep_count];

        for step in 0..op_count {
            sim_now_ms += rng.i64_range(0, 50);
            let r = rng.usize(rep_count);
            let force_tie = if rng.usize(4) == 0 && !all_envs.is_empty() {
                let s = &all_envs[rng.usize(all_envs.len())];
                (s.replica_id != rep_names[r]).then_some((s.hlc.physical_ms, s.hlc.logical))
            } else {
                None
            };
            let hlc = clocks[r].tick(sim_now_ms, force_tie);
            let ts = format!("2026-02-12T10:{:02}:{:02}Z", round % 60, step % 60);
            let env = OpEnvelope {
                op_id: format!("op_e{round:03}_{step:02}_{}", rep_names[r]),
                schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
                hlc,
                replica_id: rep_names[r].clone(),
                scope_id: "personal".into(),
                actor: ActorRef::default(),
                payload: gen_multi_payload(&mut rng, round, step, r, ts),
            };
            envs_by_rep[r].push(env.clone());
            all_envs.push(env);
        }

        let expected = multi_entity_reference_oracle(&all_envs);
        let mut sorted = all_envs.clone();
        sorted.sort_by(|a, b| a.hlc.sort_key().cmp(&b.hlc.sort_key()));
        let mut c_base = new_mem_db();
        apply_ops(&mut c_base, &sorted);
        assert_eq!(read_actual_multi(&c_base), expected, "round {round} canonical != oracle");

        for p in 0..3 {
            let mut perm = all_envs.clone();
            rng.shuffle(&mut perm);
            let mut c_p = new_mem_db();
            for op in &perm {
                apply_ops(&mut c_p, std::slice::from_ref(op));
            }
            assert_eq!(read_actual_multi(&c_p), expected, "round {round} perm {p} != oracle");
            let diffs = diff_control_plane_state(&c_base, &c_p, false).unwrap();
            assert!(diffs.is_empty(), "round {round} perm {p} digest diffs: {diffs:?}");
        }

        if round % 2 == 0 {
            let r_dir = snap_root.path().join(format!("e_{round}"));
            for (lbl, conn) in build_2_and_3_snap_merges(&mut rng, &r_dir, &envs_by_rep) {
                assert_eq!(read_actual_multi(&conn), expected, "round {round} {lbl} != oracle");
                let diffs = diff_control_plane_state(&c_base, &conn, false).unwrap();
                assert!(diffs.is_empty(), "round {round} {lbl} digest diffs: {diffs:?}");
            }
        }
    }
}

fn copy_seg(store: &Store, seg: &Path) -> PathBuf {
    let dst = store.store_dir().join("ops").join(seg.parent().unwrap().file_name().unwrap()).join(seg.file_name().unwrap());
    fs::create_dir_all(dst.parent().unwrap()).unwrap();
    fs::copy(seg, &dst).unwrap();
    dst
}

fn collect_chunks(store_dir: &Path, manifest: &SnapshotManifest) -> Vec<(String, Vec<u8>)> {
    manifest.chunks.iter().map(|c| (c.blake3_hash.clone(), fs::read(SnapshotManager::chunk_path(store_dir, &c.blake3_hash)).unwrap())).collect()
}

fn compact_seg_subset(segs: &[PathBuf]) -> (SnapshotManifest, Vec<(String, Vec<u8>)>) {
    let dir = tempdir().unwrap();
    let st = Store::open(dir.path()).unwrap();
    for seg in segs {
        let p = copy_seg(&st, seg);
        st.ingest_remote_segments(&[p]).unwrap();
    }
    let (snap, _) = st.compact_local(0, true).unwrap();
    let chunks = collect_chunks(st.store_dir(), &snap);
    (snap, chunks)
}

#[test]
fn model_based_on_disk_store_e2e_oracle_fuzz() {
    let mut rng = SplitMix64(0xC4A0_5F01_D008_2026);
    for round in 0..8 {
        let dirs: Vec<_> = (0..3).map(|_| tempdir().unwrap()).collect();
        let stores: Vec<Store> = dirs.iter().map(|d| Store::open(d.path()).unwrap()).collect();
        let mut segs: Vec<PathBuf> = Vec::new();
        let mut segs_by_rep: Vec<Vec<PathBuf>> = vec![Vec::new(); 3];
        for step in 0..6 {
            let r = rng.usize(3);
            let st = &stores[r];
            let mode = rng.usize(4);
            if mode == 2 && !segs.is_empty() {
                if let Some(seg) = segs_by_rep[(r + 1 + rng.usize(2)) % 3].last() {
                    let p = copy_seg(st, seg);
                    st.ingest_remote_segments(&[p]).unwrap();
                }
            }
            let cur = st.get_memory("demo.e2e").unwrap();
            let (desc, body, base_op_id) = match mode {
                0 => ("Shared".into(), format!("## H{}\ne2e-{round}-{step}", step % 2), st.memory_base_op_id("mem_e2e", true).unwrap()),
                1 if cur.is_some() => (cur.as_ref().unwrap().description.clone(), cur.as_ref().unwrap().body.clone(), st.memory_base_op_id("mem_e2e", false).unwrap()),
                2 if cur.is_some() => (format!("Res-{step}"), format!("Resolved e2e {round}/{step}"), st.memory_base_op_id("mem_e2e", true).unwrap()),
                _ => (format!("Div-{step}-r{r}"), format!("Div e2e {round}/{step} r{r}"), st.memory_base_op_id("mem_e2e", true).unwrap()),
            };
            let ts = format!("2026-02-12T10:{:02}:{:02}Z", round, step);
            st.commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![
                    mk_mem_payload("mem_e2e", "demo.e2e", format!("T-{round}-{step}"), desc, body, base_op_id, ts.clone()),
                    OpPayload::TodoUpsert {
                        id: "todo_e2e".into(), workstream_id: None, title: format!("Todo-{round}-{step}"),
                        description: String::new(), status: if step % 2 == 0 { "open" } else { "done" }.into(),
                        priority: (step % 3) as i32, due_at: None, source: "manual".into(),
                        blocker_reason: String::new(), tags: vec![], attachments: vec![], timestamp: ts,
                    },
                ],
            )
            .unwrap();
            if let Some(seg) = st.seal_wal().unwrap() {
                segs_by_rep[r].push(seg.clone());
                segs.push(seg);
            }
        }
        let d_base = tempdir().unwrap();
        let s_base = Store::open(d_base.path()).unwrap();
        let copied: Vec<PathBuf> = segs.iter().map(|s| copy_seg(&s_base, s)).collect();
        s_base.ingest_remote_segments(&copied).unwrap();
        let base_mem = s_base.get_memory("demo.e2e").unwrap().unwrap();
        let base_todo = s_base.get_todo("todo_e2e").unwrap().unwrap();
        assert!(s_base.doctor_verify().unwrap().ok, "e2e round {round} base doctor failed");

        let mut perm = segs.clone();
        rng.shuffle(&mut perm);
        let d_p = tempdir().unwrap();
        let s_p = Store::open(d_p.path()).unwrap();
        for seg in &perm {
            let p = copy_seg(&s_p, seg);
            s_p.ingest_remote_segments(&[p]).unwrap();
        }
        let pm = s_p.get_memory("demo.e2e").unwrap().unwrap();
        assert_eq!((pm.body, pm.conflict_branches, pm.revision), (base_mem.body.clone(), base_mem.conflict_branches.clone(), base_mem.revision.clone()));
        assert_eq!(s_p.get_todo("todo_e2e").unwrap().unwrap().revision, base_todo.revision);
        assert!(s_p.doctor_verify().unwrap().ok, "e2e round {round} perm doctor failed");

        let (mut left, mut right) = (Vec::new(), Vec::new());
        for rep_segs in &segs_by_rep {
            if rep_segs.is_empty() {
                continue;
            }
            if rng.usize(2) == 0 {
                left.extend(rep_segs.iter().cloned());
                right.extend(rep_segs[..rng.usize(rep_segs.len() + 1)].iter().cloned());
            } else {
                left.extend(rep_segs[..rng.usize(rep_segs.len() + 1)].iter().cloned());
                right.extend(rep_segs.iter().cloned());
            }
        }
        let (snap_l, chunks_l) = compact_seg_subset(&left);
        let (snap_r, chunks_r) = compact_seg_subset(&right);
        for swap in [false, true] {
            let dm = tempdir().unwrap();
            let sm = Store::open(dm.path()).unwrap();
            if !swap {
                sm.restore_from_remote_snapshot(&snap_l, &chunks_l, true).unwrap();
                sm.merge_remote_snapshot(&snap_r, &chunks_r, &snap_l, true).unwrap();
            } else {
                sm.restore_from_remote_snapshot(&snap_r, &chunks_r, true).unwrap();
                sm.merge_remote_snapshot(&snap_l, &chunks_l, &snap_r, true).unwrap();
            }
            let mm = sm.get_memory("demo.e2e").unwrap().unwrap();
            assert_eq!((mm.body, mm.conflict_branches, mm.revision), (base_mem.body.clone(), base_mem.conflict_branches.clone(), base_mem.revision.clone()), "e2e round {round} swap={swap}");
            assert_eq!(sm.get_todo("todo_e2e").unwrap().unwrap().revision, base_todo.revision);
            assert!(sm.doctor_verify().unwrap().ok, "e2e round {round} swap={swap} doctor failed");
        }
    }
}
