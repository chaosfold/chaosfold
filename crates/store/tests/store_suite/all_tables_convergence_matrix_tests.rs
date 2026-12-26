//! Wave 2 All-Table Algebraic Convergence & Mechanical `REPLAYED_TABLE_SPECS` Fuzz Matrix:
//! - Mechanically enumerates `kernel_store::REPLAYED_TABLE_SPECS` so any newly added replicated
//!   table MUST be classified and populated in this permutation + 2/3-snapshot merge oracle suite.
//! - Hardcoded proofs for P1-04 (EvalCase canonical merge), P1-05 & P2-10 (RecallTrace order-
//!   independent semilattice + step cap 64), P2-03 (out-of-order Dream watermark), P2-06
//!   (Workstream DAG deterministic cycle breaking), and Learning `external_dl_id` convergence.

use kernel_core::hlc::Hlc;
use kernel_core::models::{AssetDescriptor, EdgeKind, MemorySetField};
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::apply::{apply_ops_batch_in_tx, MAX_RECALL_TRACE_STEPS};
use kernel_store::replay_guard::{diff_control_plane_state, REPLAYED_TABLE_SPECS};
use kernel_store::schema::SCHEMA_SQL;
use kernel_store::workstream_dag::normalize_workstreams_dag_projection;
use kernel_store::{SnapshotManager, SnapshotManifest, Store, MAX_RAW_CHUNK_BYTES};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use tempfile::tempdir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TableConvergencePolicy {
    /// Strict join-semilattice: MUST be populated (`COUNT(*) > 0`) and have ZERO diffs across
    /// random op permutations, 2-snapshot commutativity, and 3-snapshot associativity.
    FuzzedStrict,
    /// Rebuilt locally from immutable content-addressed blobs rather than Control Plane rows.
    DerivedBlobHydrated,
}

const CONVERGENCE_MATRIX_REGISTRY: &[(&str, TableConvergencePolicy)] = &[
    ("workstreams", TableConvergencePolicy::FuzzedStrict),
    ("workstream_id_aliases", TableConvergencePolicy::FuzzedStrict),
    ("workstream_refs", TableConvergencePolicy::FuzzedStrict),
    ("todos", TableConvergencePolicy::FuzzedStrict),
    ("memories", TableConvergencePolicy::FuzzedStrict),
    ("memory_content_versions", TableConvergencePolicy::FuzzedStrict),
    ("memory_retired_dots", TableConvergencePolicy::FuzzedStrict),
    ("memory_id_aliases", TableConvergencePolicy::FuzzedStrict),
    ("memory_edges", TableConvergencePolicy::FuzzedStrict),
    ("memory_set_items", TableConvergencePolicy::FuzzedStrict),
    ("learnings", TableConvergencePolicy::FuzzedStrict),
    ("learning_id_aliases", TableConvergencePolicy::FuzzedStrict),
    ("timeline_events", TableConvergencePolicy::FuzzedStrict),
    ("assets", TableConvergencePolicy::FuzzedStrict),
    ("asset_id_aliases", TableConvergencePolicy::FuzzedStrict),
    ("scope_redirects", TableConvergencePolicy::FuzzedStrict),
    ("entity_tombstones", TableConvergencePolicy::FuzzedStrict),
    ("recipes", TableConvergencePolicy::FuzzedStrict),
    ("eval_cases", TableConvergencePolicy::FuzzedStrict),
    ("eval_runs", TableConvergencePolicy::FuzzedStrict),
    ("recall_traces", TableConvergencePolicy::FuzzedStrict),
    ("memory_activation_stats", TableConvergencePolicy::FuzzedStrict),
    ("activation_citation_days", TableConvergencePolicy::FuzzedStrict),
    ("activation_pulses", TableConvergencePolicy::FuzzedStrict),
    ("activation_trace_targets", TableConvergencePolicy::FuzzedStrict),
    ("activation_trace_feedbacks", TableConvergencePolicy::FuzzedStrict),
    ("reflection_proposals", TableConvergencePolicy::FuzzedStrict),
    ("transcript_sessions", TableConvergencePolicy::FuzzedStrict),
    ("transcript_chunks", TableConvergencePolicy::FuzzedStrict),
    ("dream_runs", TableConvergencePolicy::FuzzedStrict),
    ("daily_notes", TableConvergencePolicy::FuzzedStrict),
    ("transcript_remote_objects", TableConvergencePolicy::FuzzedStrict),
    ("transcript_turns", TableConvergencePolicy::DerivedBlobHydrated),
];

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
    fn shuffle<T>(&mut self, slice: &mut [T]) {
        for i in (1..slice.len()).rev() {
            let j = self.usize(i + 1);
            slice.swap(i, j);
        }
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

fn strict_diffs(a: &Connection, b: &Connection) -> Vec<String> {
    diff_control_plane_state(a, b, false).unwrap()
}

fn mk_env(id: &str, ms: i64, log: u32, rep: &str, scope: &str, mut payload: OpPayload) -> OpEnvelope {
    let hlc = Hlc::new(ms, log, rep);
    let hlc_sort = hlc.sort_key();
    if let OpPayload::AssetUpsert { ref mut provenance, .. } = payload {
        if let Some(arr) = provenance.get_mut("versions").and_then(Value::as_array_mut) {
            for entry in arr.iter_mut().filter_map(Value::as_object_mut) {
                if entry.get("hlc_sort").and_then(Value::as_str).unwrap_or("").is_empty() {
                    entry.insert("hlc_sort".into(), json!(hlc_sort));
                    entry.insert("op_id".into(), json!(id));
                    entry.insert("replica_id".into(), json!(rep));
                }
                if !entry.get("object_key").and_then(Value::as_str).unwrap_or("").is_empty()
                    && entry
                        .get("location_hlc_sort")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .is_empty()
                {
                    entry.insert("location_hlc_sort".into(), json!(hlc_sort));
                }
            }
        }
    }
    OpEnvelope {
        op_id: id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc,
        replica_id: rep.into(),
        scope_id: scope.into(),
        actor: ActorRef::default(),
        payload,
    }
}

fn mk_eval_op(id: &str, case_id: &str, suite: &str, status: &str, ans: &str, ts: &str) -> OpPayload {
    OpPayload::EvalCaseUpsert {
        id: id.into(),
        case_id: case_id.into(),
        suite: suite.into(),
        case_type: "behavior".into(),
        status: status.into(),
        description: format!("Eval {case_id}"),
        question: format!("Question for {case_id}?"),
        active_answer_id: ans.into(),
        current_answer: json!({ "answer": ans }),
        answer_history: json!([{ "id": ans }]),
        evidence: json!({ "source_memory_ids": [] }),
        diagnostics: json!({}),
        tags: vec!["fuzz".into()],
        timestamp: ts.into(),
    }
}

fn build_all_table_round_ops(round: usize, rng: &mut SplitMix64) -> Vec<Vec<OpEnvelope>> {
    let base_ms = 1_770_200_000_000i64 + (round as i64) * 50_000;
    let reps = ["rep_a", "rep_b", "rep_c"];
    let mut by_rep: Vec<Vec<OpEnvelope>> = vec![Vec::new(); 3];
    let mut push_op = |r: usize, step: i64, scope: &str, payload: OpPayload| {
        let rep = reps[r];
        let tie = rng.usize(4) == 0;
        let ms = base_ms + if tie { 100 } else { step * 13 + (r as i64) * 7 };
        let log = if tie { 0 } else { (step % 3) as u32 };
        let op_id = format!("op_r{round:02}_{r}_{step:03}");
        by_rep[r].push(mk_env(&op_id, ms, log, rep, scope, payload));
    };

    // 1. Workstreams + aliases + refs + Todos + tombstones
    for r in 0..3 {
        let ts = format!("2026-02-12T10:{:02}:{:02}Z", round % 60, r);
        push_op(
            r,
            1,
            "project:demo-lab",
            OpPayload::WorkstreamUpsert {
                id: format!("ws_col_{r}"),
                slug: "shared-ws".into(),
                title: format!("WS {round}-{r}"),
                status: "active".into(),
                goal: "Goal".into(),
                current_state: format!("State {r}"),
                cautions: vec![format!("c{r}")],
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                provenance: json!({
                    "linked_asset_uris": [format!("data://ws/demo-lab/matrix_d2_{r}")]
                }),
                repo_refs: vec![],
                canvas_layout: json!({}),
                timestamp: ts.clone(),
            },
        );
        push_op(
            r,
            2,
            "project:demo-lab",
            OpPayload::WorkstreamAddRef {
                ref_id: format!("ref_col_{r}"),
                workstream_id: format!("ws_col_{r}"),
                name: "shared-spec".into(),
                description: format!("Desc {r}"),
                kind: "spec".into(),
                content_md: format!("# Spec {round}-{r}"),
                metadata: json!({}),
                timestamp: ts.clone(),
            },
        );
        push_op(
            r,
            3,
            "project:demo-lab",
            OpPayload::TodoUpsert {
                id: "tod_all_1".into(),
                workstream_id: Some(format!("ws_col_{r}")),
                title: format!("Todo {r}"),
                description: String::new(),
                status: ["open", "in_progress", "done"][r % 3].into(),
                priority: r as i32,
                due_at: None,
                source: "manual".into(),
                blocker_reason: String::new(),
                tags: vec!["t".into()],
                attachments: vec![],
                timestamp: ts.clone(),
            },
        );
    }
    push_op(
        1,
        4,
        "personal",
        OpPayload::TodoDelete {
            id: "tod_deleted_tomb".into(),
            timestamp: "2026-02-12T10:05:00Z".into(),
        },
    );

    // 2. Memories + aliases + MV-Register retired dots + edges + set_items
    for r in 0..3 {
        let ts = format!("2026-02-12T10:{:02}:1{r}Z", round % 60);
        let retired = if r == 2 {
            Some(kernel_core::ops::MemoryCausality {
                v: 1,
                intent: kernel_core::ops::MemoryContentIntent::ContentUpdate,
                observed_heads: vec![format!("op_r{round:02}_0_010")],
            })
        } else {
            None
        };
        push_op(
            r,
            10,
            "personal",
            OpPayload::MemoryUpsert {
                id: format!("mem_col_{r}"),
                key: "demo.shared-mem".into(),
                name: "shared-mem".into(),
                title: format!("Mem {r}"),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: format!("Desc {r}"),
                body: format!("Body {round}-{r}"),
                base_op_id: String::new(),
                causality: retired,
                pattern_key: String::new(),
                component: String::new(),
                kind: "knowledge".into(),
                stage: String::new(),
                actionability: "reference".into(),
                recurrence_count: 1,
                last_updated_at: ts.clone(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            },
        );
        push_op(
            r,
            11,
            "personal",
            OpPayload::MemoryUpsert {
                id: "mem_target".into(),
                key: "demo.target".into(),
                name: "target".into(),
                title: "Target".into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: "Target".into(),
                body: "Target body".into(),
                base_op_id: String::new(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: "knowledge".into(),
                stage: String::new(),
                actionability: "reference".into(),
                recurrence_count: 1,
                last_updated_at: ts.clone(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            },
        );
        push_op(
            r,
            12,
            "personal",
            OpPayload::EdgeAdd {
                src_id: format!("mem_col_{r}"),
                dst_id: "mem_target".into(),
                kind: EdgeKind::LoadNext,
            },
        );
        push_op(
            r,
            13,
            "personal",
            OpPayload::MemorySetAdd {
                memory_id: format!("mem_col_{r}"),
                field: MemorySetField::Tags,
                value: format!("tag-{r}"),
            },
        );
    }

    // 3. Learnings (colliding external_dl_id) + Timeline + Assets + Aliases + Recipes + ScopeRedirects
    for r in 0..3 {
        let ts = format!("2026-02-12T10:{:02}:2{r}Z", round % 60);
        push_op(
            r,
            20,
            "project:demo-old",
            OpPayload::LearningCapture {
                id: format!("lrn_col_{r}"),
                external_dl_id: Some("DL-SHARED-1".into()),
                timestamp: ts.clone(),
                source_workstream_id: Some(format!("ws_col_{r}")),
                source_slug: "shared-ws".into(),
                source_sections: String::new(),
                learning_type: "correction".into(),
                pattern_key: "pat".into(),
                summary: format!("Summary {r}"),
                details: format!("Details {r}"),
                why_reusable: "Reusable".into(),
                suggested_targets: vec![],
                related_files: vec![],
                see_also: String::new(),
                status: if r == 2 { "promoted" } else { "inbox" }.into(),
                promoted_memory_ids: if r == 2 { vec!["mem_target".into()] } else { vec![] },
            },
        );
        push_op(
            r,
            21,
            "project:demo-old",
            OpPayload::TimelineAppend {
                id: format!("tml_{round}_{r}"),
                timestamp: ts.clone(),
                workstream_id: Some(format!("ws_col_{r}")),
                todo_id: None,
                kind: "milestone".into(),
                summary: format!("Milestone {r}"),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: json!({}),
            },
        );
        push_op(
            r,
            22,
            "project:demo-old",
            OpPayload::AssetUpsert {
                id: format!("ast_col_{r}"),
                uri: "s3://demo-lab/shared.parquet".into(),
                title: format!("Asset {r}"),
                description: String::new(),
                kind: "table".into(),
                storage_mode: "reference".into(),
                source_url: String::new(),
                mount_name: String::new(),
                remote_prefix: String::new(),
                local_blob_sha256: String::new(),
                mime_type: "application/parquet".into(),
                byte_size: 100 + r as i64,
                object_count: 1,
                etag: format!("etag-{r}"),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: format!("v{r}"),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: ts.clone(),
            },
        );
        // Real D2 managed Parquet dataset with per-replica concurrent publications + URI collision
        let d2_hash = format!("{:064x}", round * 10 + r + 1);
        let d2_pid = format!("pub_mat_r{round}_{r}");
        push_op(
            r,
            25,
            "project:demo-old",
            OpPayload::AssetUpsert {
                id: format!("ast_d2_col_{r}"),
                uri: "data://ws/demo-lab/matrix_d2".into(),
                title: format!("Matrix D2 {r}"),
                description: format!("Branch {r}"),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: format!("fs:///artifacts/ws/demo-lab/matrix_d2/v1-{r}.parquet"),
                mount_name: "m_dp".into(),
                remote_prefix: format!("artifacts/ws/demo-lab/matrix_d2/v1-{r}.parquet"),
                local_blob_sha256: d2_hash.clone(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 256 + r as i64,
                object_count: 1,
                etag: d2_hash[..16].to_string(),
                schema: json!({"columns": [{"name": "k", "type": "Utf8"}]}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({
                    "sql_table": "ws_demo_lab_matrix_d2",
                    "head_publication_id": d2_pid,
                    "latest_blake3": d2_hash,
                    "row_count": 10 + r,
                    "columns": ["k", format!("c{r}")],
                    "versions": [{
                        "publication_id": d2_pid,
                        "version": "v1",
                        "kind": "structured_dataset",
                        "mime_type": "application/vnd.apache.parquet",
                        "blake3": d2_hash,
                        "local_blob_sha256": d2_hash,
                        "object_key": format!("artifacts/ws/demo-lab/matrix_d2/v1-{r}.parquet"),
                        "source_url": format!("fs:///artifacts/ws/demo-lab/matrix_d2/v1-{r}.parquet"),
                        "mount_name": "m_dp",
                        "byte_size": 256 + r,
                        "row_count": 10 + r,
                        "columns": ["k", format!("c{r}")],
                        "encrypted": r == 2,
                        "created_at": ts
                    }]
                }),
                verification_status: "verified".into(),
                timestamp: ts.clone(),
            },
        );
        push_op(
            r,
            23,
            "personal",
            OpPayload::RecipeUpsert {
                id: format!("rcp_col_{r}"),
                uri: "recipe://demo-lab/shared".into(),
                title: format!("Recipe {r}"),
                description: String::new(),
                tier: "sql".into(),
                version: (r as i32) + 1,
                body: format!("SELECT {r}"),
                input_assets: vec![],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: ts.clone(),
            },
        );
    }
    push_op(
        0,
        24,
        "personal",
        OpPayload::ScopeMerged {
            from_scope: "project:demo-old".into(),
            to_scope: "project:demo-lab".into(),
            timestamp: "2026-02-12T10:25:00Z".into(),
        },
    );

    // 4. EvalCases (P1-04) + EvalRuns + RecallTraces (P1-05) + ReflectionProposals + DailyNotes
    for r in 0..3 {
        let ts = format!("2026-02-12T10:{:02}:3{r}Z", round % 60);
        push_op(
            r,
            30,
            "project:demo-old",
            mk_eval_op(
                &format!("ev_col_{r}"),
                "case.shared",
                if r == 0 { "suite-a" } else { "suite-b" },
                if r == 2 { "verified" } else { "draft" },
                &format!("ans_{r}"),
                &ts,
            ),
        );
        push_op(
            r,
            31,
            "project:demo-old",
            OpPayload::EvalRunAppend {
                run_id: format!("evr_{round}_{r}"),
                case_id: "case.shared".into(),
                verdict: "pass".into(),
                trace_id: "trc_shared".into(),
                summary: json!({ "score": r }),
                ran_at: ts.clone(),
            },
        );
        let cite_days = ["2026-01-01", "2026-02-12", "2026-04-20"];
        push_op(
            r,
            32,
            "personal",
            OpPayload::RecallTraceUpsert {
                trace_id: "trc_shared".into(),
                session_id: (r == 0).then(|| "ses_trc".into()),
                question: if r == 0 { "how does sync work?".into() } else { String::new() },
                step: Some(json!({
                    "kind": "get_batch",
                    "day": cite_days[r],
                    "keys": [format!("mem_col_{r}"), "demo.shared-mem"],
                    "ts": ts,
                    "val": r
                })),
                outcome: (r > 0).then(|| if r == 1 { "helpful" } else { "stale" }.into()),
                notes: (r > 0).then(|| format!("note-{r}")),
                missing_target: (r == 1).then(|| "demo.missing".into()),
                timestamp: ts.clone(),
            },
        );
        push_op(
            r,
            33,
            "personal",
            OpPayload::ReflectionProposalUpsert {
                id: "prp_shared".into(),
                kind: "memory_update".into(),
                status: "pending".into(),
                title: format!("Prop {r}"),
                rationale: "Why".into(),
                target_memory_key: "demo.target".into(),
                payload: json!({}),
                source_trace_ids: vec![],
                source_learning_ids: vec![],
                source_turn_refs: vec![],
                dream_run_id: Some("drm_all_1".into()),
                timestamp: ts.clone(),
            },
        );
        push_op(
            r,
            34,
            "personal",
            OpPayload::DailyNoteUpsert {
                date: "2026-02-12".into(),
                headline: format!("Headline {r}"),
                summary: format!("Summary {r}"),
                user_notes: format!("Notes {r}"),
                highlights: vec![format!("h{r}")],
                tags: vec!["daily".into()],
                timestamp: ts.clone(),
            },
        );
    }
    push_op(
        2,
        35,
        "personal",
        OpPayload::ReflectionProposalResolve {
            id: "prp_shared".into(),
            status: "applied".into(),
            timestamp: "2026-02-12T10:36:00Z".into(),
        },
    );

    // 5. TranscriptSessions + TranscriptChunks + DreamRuns (P2-03 out-of-order!) + TranscriptRemoteObjects
    push_op(
        0,
        40,
        "project:demo-lab",
        OpPayload::TranscriptChunkRecorded {
            chunk_id: "tchk_all_1".into(),
            session_id: "ses_all_1".into(),
            host: "generic".into(),
            workstream_id: Some("ws_col_0".into()),
            cwd: "/work/demo".into(),
            repo_root: "/work/demo".into(),
            blob_rel_path: "blobs/transcripts/ses_all_1/000001-0123456789abcdef.jsonl.zst".into(),
            blake3_hash: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
            start_turn_index: 0,
            end_turn_index: 5,
            turn_count: 6,
            user_turn_count: 3,
            signal_count: 1,
            user_turn_bitmap: String::new(),
            signal_turn_bitmap: String::new(),
            first_ts: "2026-02-12T10:00:00Z".into(),
            last_ts: "2026-02-12T10:05:00Z".into(),
            timestamp: "2026-02-12T10:05:00Z".into(),
        },
    );
    push_op(
        1,
        41,
        "personal",
        OpPayload::DreamRunUpsert {
            run_id: "drm_all_1".into(),
            mode: "host_cli".into(),
            status: "completed".into(),
            executor: "codex".into(),
            lease_expires_at: String::new(),
            sessions_covered: vec!["ses_all_1".into()],
            session_watermarks: BTreeMap::from([("ses_all_1".into(), 5)]),
            turns_scanned: 6,
            proposals_created: 1,
            notes: "done".into(),
            started_at: "2026-02-12T10:06:00Z".into(),
            completed_at: Some("2026-02-12T10:07:00Z".into()),
        },
    );
    for (r, st) in [(0, "intent"), (1, "uploaded"), (2, "retiring")] {
        push_op(
            r,
            42,
            "personal",
            OpPayload::TranscriptRemoteObjectRecorded {
                session_id: "ses_all_1".into(),
                chunk_id: "tchk_all_1".into(),
                destination_id: "s3:demo".into(),
                remote_key: "tx/ses_all_1/obj1.enc".into(),
                blake3_hash: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                    .into(),
                encrypted: true,
                state: Some(st.into()),
                key_fingerprint: Some("fp1".into()),
                timestamp: format!("2026-02-12T10:4{r}:00Z"),
            },
        );
    }
    drop(push_op);

    // Same-(ms, log, replica_id), different-op_id tie-break fuzz injection (P1-01):
    // verifies that LWW tables converge deterministically even under backup-fork / same-clock ties.
    for (tie_idx, title, status) in [(0usize, "Tie Alpha", "open"), (1usize, "Tie Zeta", "done")] {
        let op_id = format!("op_r{round:02}_same_hlc_{tie_idx}");
        by_rep[tie_idx].push(mk_env(
            &op_id,
            base_ms + 777,
            0,
            reps[0],
            "project:demo-lab",
            OpPayload::TodoUpsert {
                id: "tod_same_hlc_tie".into(),
                workstream_id: Some("ws_col_0".into()),
                title: format!("{title}-{round}"),
                description: String::new(),
                status: status.into(),
                priority: tie_idx as i32,
                due_at: None,
                source: "manual".into(),
                blocker_reason: String::new(),
                tags: vec!["tie".into()],
                attachments: vec![],
                timestamp: "2026-02-12T10:04:00Z".into(),
            },
        ));
    }

    by_rep
}

#[test]
fn all_replayed_table_specs_100_percent_registered_and_fuzzed_across_permutations_and_merges() {
    // 1. Mechanical exhaustiveness assertion against live REPLAYED_TABLE_SPECS:
    //    any newly added table MUST be registered here or CI fails immediately!
    let reg_map: BTreeMap<&str, TableConvergencePolicy> =
        CONVERGENCE_MATRIX_REGISTRY.iter().copied().collect();
    let spec_names: BTreeSet<&str> = REPLAYED_TABLE_SPECS.iter().map(|s| s.name).collect();
    let reg_names: BTreeSet<&str> = reg_map.keys().copied().collect();
    assert_eq!(
        spec_names, reg_names,
        "REPLAYED_TABLE_SPECS and CONVERGENCE_MATRIX_REGISTRY drifted! Register and fuzz every new replicated table."
    );

    let mut rng = SplitMix64(0xA11_7AB1_E520_2601);
    let snap_root = tempdir().unwrap();

    for round in 0..24 {
        let by_rep = build_all_table_round_ops(round, &mut rng);
        let all_ops: Vec<OpEnvelope> = by_rep.iter().flatten().cloned().collect();
        let mut sorted = all_ops.clone();
        sorted.sort_by(|a, b| (&a.hlc, &a.op_id).cmp(&(&b.hlc, &b.op_id)));

        let mut c_base = new_mem_db();
        apply_ops(&mut c_base, &sorted);

        // Verify EVERY FuzzedStrict table is actually non-empty on round 0 (no hollow registry entries!).
        if round == 0 {
            for &(tbl, policy) in CONVERGENCE_MATRIX_REGISTRY {
                if policy == TableConvergencePolicy::FuzzedStrict {
                    let cnt: i64 = c_base
                        .query_row(&format!("SELECT COUNT(*) FROM \"{}\"", tbl), [], |r| r.get(0))
                        .unwrap();
                    assert!(
                        cnt > 0,
                        "FuzzedStrict table '{}' had 0 rows — generator must exercise every strict table!",
                        tbl
                    );
                }
            }
        }

        // Verify 3 random single-op arrival permutations match canonical base across ALL 24 strict tables.
        for p in 0..3 {
            let mut perm = all_ops.clone();
            rng.shuffle(&mut perm);
            let mut c_p = new_mem_db();
            for op in &perm {
                apply_ops(&mut c_p, std::slice::from_ref(op));
            }
            let diffs = strict_diffs(&c_base, &c_p);
            assert!(diffs.is_empty(), "round {round} perm {p} diffs: {diffs:?}");
        }

        // Verify 2-snapshot commutativity & 3-snapshot associativity across ALL 24 strict tables.
        if round % 3 == 0 {
            let r_dir = snap_root.path().join(format!("r_{round}"));
            let mut buckets2 = vec![Vec::new(); 2];
            for rep_ops in &by_rep {
                let owner = rng.usize(2);
                for (i, b) in buckets2.iter_mut().enumerate() {
                    let n = if i == owner { rep_ops.len() } else { rng.usize(rep_ops.len() + 1) };
                    b.extend(rep_ops[..n].iter().cloned());
                }
            }
            let snaps2: Vec<_> = buckets2
                .iter()
                .map(|ops| {
                    let mut c = new_mem_db();
                    apply_ops(&mut c, ops);
                    snap_of(&c, &r_dir)
                })
                .collect();
            let mut c_lr = restore_snap(&r_dir, &snaps2[0]);
            merge_snap(&mut c_lr, &r_dir, &snaps2[1]);
            let mut c_rl = restore_snap(&r_dir, &snaps2[1]);
            merge_snap(&mut c_rl, &r_dir, &snaps2[0]);
            assert!(strict_diffs(&c_base, &c_lr).is_empty(), "round {round} merge(L,R) drifted");
            assert!(strict_diffs(&c_base, &c_rl).is_empty(), "round {round} merge(R,L) drifted");

            // R12-L3: Repeated snapshot merge idempotency (`merge(merge(L, R), R) == merge(L, R)`)
            // across ALL 25 tables INCLUDING `memory_activation_stats` (`R12-P1-04`).
            let snap_lr = snap_of(&c_lr, &r_dir);
            let mut c_lr_r = restore_snap(&r_dir, &snap_lr);
            merge_snap(&mut c_lr_r, &r_dir, &snaps2[1]);
            let idemp_diffs = diff_control_plane_state(&c_lr, &c_lr_r, false).unwrap();
            assert!(
                idemp_diffs.is_empty(),
                "round {round} merge(merge(L,R),R) broke idempotency: {idemp_diffs:?}"
            );

            let snaps3: Vec<_> = by_rep
                .iter()
                .map(|ops| {
                    let mut c = new_mem_db();
                    apply_ops(&mut c, ops);
                    snap_of(&c, &r_dir)
                })
                .collect();
            let mut c_ab = restore_snap(&r_dir, &snaps3[0]);
            merge_snap(&mut c_ab, &r_dir, &snaps3[1]);
            let snap_ab = snap_of(&c_ab, &r_dir);
            let mut c_ab_c = restore_snap(&r_dir, &snap_ab);
            merge_snap(&mut c_ab_c, &r_dir, &snaps3[2]);

            let mut c_bc = restore_snap(&r_dir, &snaps3[1]);
            merge_snap(&mut c_bc, &r_dir, &snaps3[2]);
            let snap_bc = snap_of(&c_bc, &r_dir);
            let mut c_a_bc = restore_snap(&r_dir, &snaps3[0]);
            merge_snap(&mut c_a_bc, &r_dir, &snap_bc);
            assert!(strict_diffs(&c_base, &c_ab_c).is_empty(), "round {round} merge((A,B),C) drifted");
            assert!(strict_diffs(&c_base, &c_a_bc).is_empty(), "round {round} merge(A,(B,C)) drifted");
        }
    }
}

#[test]
fn p1_04_eval_case_concurrent_same_case_id_converges_to_min_id_regardless_of_hlc_order() {
    // Hardcoded Codex P1-04 counterexample:
    // Op A: case_id="example-case", id="ev_A", hlc=10
    // Op B: case_id="example-case", id="ev_B", hlc=20 (higher HLC, larger ID)
    // Both A->B, B->A, and snapshot merges MUST produce id="ev_A" with B's winning content!
    let op_a = mk_env(
        "op_ev_a",
        1_770_000_000_010,
        0,
        "rep_a",
        "personal",
        mk_eval_op("ev_A", "example-case", "suite-a", "draft", "ans_a", "2026-02-12T10:00:10Z"),
    );
    let op_b = mk_env(
        "op_ev_b",
        1_770_000_000_020,
        0,
        "rep_b",
        "personal",
        mk_eval_op("ev_B", "example-case", "suite-b", "verified", "ans_b", "2026-02-12T10:00:20Z"),
    );

    let mut c_ab = new_mem_db();
    apply_ops(&mut c_ab, &[op_a.clone(), op_b.clone()]);
    let mut c_ba = new_mem_db();
    apply_ops(&mut c_ba, &[op_b.clone(), op_a.clone()]);

    let dir = tempdir().unwrap();
    let mut ca = new_mem_db();
    apply_ops(&mut ca, &[op_a]);
    let mut cb = new_mem_db();
    apply_ops(&mut cb, &[op_b]);
    let sa = snap_of(&ca, dir.path());
    let sb = snap_of(&cb, dir.path());
    let mut c_mab = restore_snap(dir.path(), &sa);
    merge_snap(&mut c_mab, dir.path(), &sb);
    let mut c_mba = restore_snap(dir.path(), &sb);
    merge_snap(&mut c_mba, dir.path(), &sa);

    for (label, c) in [("A->B", &c_ab), ("B->A", &c_ba), ("merge(A,B)", &c_mab), ("merge(B,A)", &c_mba)] {
        let row: (String, String, String, String) = c
            .query_row(
                "SELECT id, suite, status, active_answer_id FROM eval_cases WHERE case_id = 'example-case'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            row,
            ("ev_A".into(), "suite-b".into(), "verified".into(), "ans_b".into()),
            "P1-04 mismatch on {label}"
        );
    }
    assert!(strict_diffs(&c_ab, &c_ba).is_empty());
    assert!(strict_diffs(&c_ab, &c_mab).is_empty());
    assert!(strict_diffs(&c_ab, &c_mba).is_empty());
}

#[test]
fn p1_05_and_p2_10_recall_trace_out_of_order_feedback_and_step_cap_64_converge() {
    let op_locate = mk_env(
        "op_trc_1",
        1_770_000_001_000,
        0,
        "rep_a",
        "personal",
        OpPayload::RecallTraceUpsert {
            trace_id: "trc_p105".into(),
            session_id: Some("ses_1".into()),
            question: "how does WAL recovery work?".into(),
            step: Some(json!({"kind": "locate", "ts": "2026-02-12T10:00:00Z"})),
            outcome: None,
            notes: None,
            missing_target: None,
            timestamp: "2026-02-12T10:00:00Z".into(),
        },
    );
    let op_fb_old = mk_env(
        "op_trc_2",
        1_770_000_002_000,
        0,
        "rep_b",
        "personal",
        OpPayload::RecallTraceUpsert {
            trace_id: "trc_p105".into(),
            session_id: None,
            question: String::new(),
            step: Some(json!({"kind": "feedback_target", "ts": "2026-02-12T10:01:00Z", "k": "a"})),
            outcome: Some("missed".into()),
            notes: Some("missing doc".into()),
            missing_target: Some("doc.wal".into()),
            timestamp: "2026-02-12T10:01:00Z".into(),
        },
    );
    let op_fb_new = mk_env(
        "op_trc_3",
        1_770_000_003_000,
        0,
        "rep_c",
        "personal",
        OpPayload::RecallTraceUpsert {
            trace_id: "trc_p105".into(),
            session_id: None,
            question: String::new(),
            step: Some(json!({"kind": "feedback_target", "ts": "2026-02-12T10:02:00Z", "k": "b"})),
            outcome: Some("hit".into()),
            notes: Some("fixed after link".into()),
            missing_target: Some(String::new()),
            timestamp: "2026-02-12T10:02:00Z".into(),
        },
    );

    // Test feedback-before-locate AND reverse feedback order!
    let mut c1 = new_mem_db();
    apply_ops(&mut c1, &[op_locate.clone(), op_fb_old.clone(), op_fb_new.clone()]);
    let mut c2 = new_mem_db();
    apply_ops(&mut c2, &[op_fb_new.clone(), op_fb_old.clone(), op_locate.clone()]);
    assert!(strict_diffs(&c1, &c2).is_empty());

    let (q, out, notes, steps_raw): (String, String, String, String) = c2
        .query_row(
            "SELECT question, outcome, notes, steps_json FROM recall_traces WHERE trace_id = 'trc_p105'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(q, "how does WAL recovery work?");
    assert_eq!(out, "hit");
    assert_eq!(notes, "fixed after link");
    assert_eq!(serde_json::from_str::<Vec<Value>>(&steps_raw).unwrap().len(), 3);

    // P2-10: 90 distinct steps applied in forward vs reverse order converge to the EXACT same
    // deterministic top-64 steps (bounded row size, associative top_K semilattice)!
    let mut many_ops = Vec::new();
    for i in 0..90usize {
        many_ops.push(mk_env(
            &format!("op_cap_{i:03}"),
            1_770_000_010_000 + i as i64,
            0,
            "rep_a",
            "personal",
            OpPayload::RecallTraceUpsert {
                trace_id: "trc_cap".into(),
                session_id: None,
                question: "bounded steps".into(),
                step: Some(json!({"kind": "locate", "ts": format!("2026-02-12T10:{:02}:{:02}Z", i / 60, i % 60), "i": i})),
                outcome: None,
                notes: None,
                missing_target: None,
                timestamp: "2026-02-12T10:00:00Z".into(),
            },
        ));
    }
    let mut c_fwd = new_mem_db();
    apply_ops(&mut c_fwd, &many_ops);
    many_ops.reverse();
    let mut c_rev = new_mem_db();
    apply_ops(&mut c_rev, &many_ops);
    assert!(strict_diffs(&c_fwd, &c_rev).is_empty());
    let capped_steps: Vec<Value> = serde_json::from_str(
        &c_fwd
            .query_row("SELECT steps_json FROM recall_traces WHERE trace_id = 'trc_cap'", [], |r| r.get::<_, String>(0))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(capped_steps.len(), MAX_RECALL_TRACE_STEPS);
    assert_eq!(capped_steps[0]["i"], 26);
    assert_eq!(capped_steps[MAX_RECALL_TRACE_STEPS - 1]["i"], 89);
}

#[test]
fn p2_03_dream_completed_before_transcript_chunk_preserves_watermark_and_scope() {
    let op_dream = mk_env(
        "op_drm_first",
        1_770_000_020_000,
        0,
        "rep_b",
        "personal",
        OpPayload::DreamRunUpsert {
            run_id: "drm_ooo".into(),
            mode: "host_cli".into(),
            status: "completed".into(),
            executor: "codex".into(),
            lease_expires_at: String::new(),
            sessions_covered: vec!["ses_ooo".into()],
            session_watermarks: BTreeMap::from([("ses_ooo".into(), 19)]),
            turns_scanned: 20,
            proposals_created: 0,
            notes: "completed first".into(),
            started_at: "2026-02-12T10:10:00Z".into(),
            completed_at: Some("2026-02-12T10:11:00Z".into()),
        },
    );
    let op_chunk = mk_env(
        "op_chk_second",
        1_770_000_019_000,
        0,
        "rep_a",
        "project:demo-lab",
        OpPayload::TranscriptChunkRecorded {
            chunk_id: "tchk_ooo_1".into(),
            session_id: "ses_ooo".into(),
            host: "codex".into(),
            workstream_id: None,
            cwd: "/work/demo".into(),
            repo_root: "/work/demo".into(),
            blob_rel_path: "blobs/transcripts/ses_ooo/000001-0123456789abcdef.jsonl.zst".into(),
            blake3_hash: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
            start_turn_index: 0,
            end_turn_index: 19,
            turn_count: 20,
            user_turn_count: 10,
            signal_count: 2,
            user_turn_bitmap: String::new(),
            signal_turn_bitmap: String::new(),
            first_ts: "2026-02-12T10:00:00Z".into(),
            last_ts: "2026-02-12T10:09:00Z".into(),
            timestamp: "2026-02-12T10:09:00Z".into(),
        },
    );

    let mut c_normal = new_mem_db();
    apply_ops(&mut c_normal, &[op_chunk.clone(), op_dream.clone()]);
    let mut c_reverse = new_mem_db();
    apply_ops(&mut c_reverse, &[op_dream, op_chunk]);
    assert!(strict_diffs(&c_normal, &c_reverse).is_empty());

    let (wm, scope, turns): (i64, String, i64) = c_reverse
        .query_row(
            "SELECT dreamed_up_to_turn, scope_id, turn_count FROM transcript_sessions WHERE session_id = 'ses_ooo'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!((wm, scope.as_str(), turns), (19, "project:demo-lab", 20));
}

#[test]
fn p2_06_concurrent_workstream_dag_cycle_projects_identically_on_both_replicas() {
    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();
    let store_a = Store::open(dir_a.path()).unwrap();
    let store_b = Store::open(dir_b.path()).unwrap();

    // Two offline replicas create A depends_on B (newer) and B depends_on A (older).
    let op_a = OpPayload::WorkstreamUpsert {
        id: "ws_cyc_a".into(),
        slug: "cyc-a".into(),
        title: "Cycle A".into(),
        status: "planned".into(),
        goal: "A".into(),
        current_state: String::new(),
        cautions: vec![],
        decisions: vec![],
        blockers: vec![],
        open_questions: vec![],
        next_steps: vec![],
        touched_files: vec![],
        provenance: json!({ "depends_on": ["ws_cyc_b"] }),
        repo_refs: vec![],
        canvas_layout: json!({}),
        timestamp: "2026-02-12T10:05:00Z".into(),
    };
    let op_b = OpPayload::WorkstreamUpsert {
        id: "ws_cyc_b".into(),
        slug: "cyc-b".into(),
        title: "Cycle B".into(),
        status: "planned".into(),
        goal: "B".into(),
        current_state: String::new(),
        cautions: vec![],
        decisions: vec![],
        blockers: vec![],
        open_questions: vec![],
        next_steps: vec![],
        touched_files: vec![],
        provenance: json!({ "depends_on": ["ws_cyc_a"] }),
        repo_refs: vec![],
        canvas_layout: json!({}),
        timestamp: "2026-02-12T10:02:00Z".into(),
    };
    store_a
        .commit_ops(ActorRef::default(), Some("personal"), vec![op_a.clone(), op_b.clone()])
        .unwrap();
    store_b
        .commit_ops(ActorRef::default(), Some("personal"), vec![op_b, op_a])
        .unwrap();

    let mut ws_a = store_a
        .list_workstreams(None, &kernel_core::scope::ScopeFilter::All)
        .unwrap();
    let mut ws_b = store_b
        .list_workstreams(None, &kernel_core::scope::ScopeFilter::All)
        .unwrap();
    normalize_workstreams_dag_projection(&mut ws_a);
    normalize_workstreams_dag_projection(&mut ws_b);
    ws_a.sort_by(|x, y| x.id.cmp(&y.id));
    ws_b.sort_by(|x, y| x.id.cmp(&y.id));

    assert_eq!(ws_a[0].depends_on, vec!["ws_cyc_b".to_string()]);
    assert!(ws_a[1].depends_on.is_empty(), "older back-edge B->A must be deterministically broken");
    assert_eq!(ws_a[0].depends_on, ws_b[0].depends_on);
    assert_eq!(ws_a[1].depends_on, ws_b[1].depends_on);
}
