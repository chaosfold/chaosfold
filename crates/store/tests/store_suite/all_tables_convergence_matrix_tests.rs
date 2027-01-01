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
    // Hardcoded concurrent same-case_id counterexample:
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

#[test]
fn wave3_dual_live_row_asset_convergence_delete_before_update_stale_op_and_cycle_guard() {
    let mk_asset = |id: &str, uri: &str, title: &str, pub_id: &str, ts: &str| OpPayload::AssetUpsert {
        id: id.into(),
        uri: uri.into(),
        title: title.into(),
        description: String::new(),
        kind: "structured_dataset".into(),
        storage_mode: "managed".into(),
        source_url: String::new(),
        mount_name: "managed_local".into(),
        remote_prefix: String::new(),
        local_blob_sha256: "a".repeat(64),
        mime_type: "application/vnd.apache.parquet".into(),
        byte_size: 128,
        object_count: 1,
        etag: "a".repeat(16),
        schema: json!({}),
        descriptor: AssetDescriptor::default(),
        current_version: "v1".into(),
        tags: vec![],
        derived_from: vec![],
        provenance: json!({
            "versions": [{
                "publication_id": pub_id,
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": "a".repeat(64),
                "byte_size": 128
            }]
        }),
        verification_status: "verified".into(),
        timestamp: ts.into(),
    };

    // Case 1: Dual live rows X(u, T1) + Y(v, T2) where Y/v wins over X/u (`X < Y`).
    // Incoming op (X, v, T3) MUST delete Y BEFORE updating X.uri = 'v' (no UNIQUE(uri) error),
    // merge publications from both rows, and migrate hydrated_cache_entries + tombstones Y -> X.
    {
        let mut conn = new_mem_db();
        let op_x = mk_env("op_d1", 1_770_300_001_000, 0, "rep_a", "project:demo-lab",
            mk_asset("ast_x", "data://ws/demo-lab/u", "X Old", "pub_x", "2026-02-12T10:01:00Z"));
        let op_y = mk_env("op_d2", 1_770_300_002_000, 0, "rep_b", "project:demo-lab",
            mk_asset("ast_y", "data://ws/demo-lab/v", "Y Newer", "pub_y", "2026-02-12T10:02:00Z"));
        apply_ops(&mut conn, &[op_x, op_y]);
        conn.execute(
            "INSERT INTO hydrated_cache_entries(cache_key, asset_id, object_key, rel_path, byte_size, created_at, last_accessed_at)
             VALUES ('ck_y', 'ast_y', 'obj/y', 'hydrated/y.parquet', 64, '2026-02-12T10:02:00Z', '2026-02-12T10:02:00Z')",
            [],
        )
        .unwrap();
        let op_bridge = mk_env("op_d3", 1_770_300_003_000, 0, "rep_a", "project:demo-lab",
            mk_asset("ast_x", "data://ws/demo-lab/v", "X Bridge Win", "pub_b", "2026-02-12T10:03:00Z"));
        apply_ops(&mut conn, &[op_bridge]);

        let count: i64 = conn.query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 1, "dual live rows must converge to exactly one canonical row");
        let (id, uri, title, prov): (String, String, String, String) = conn
            .query_row("SELECT id, uri, title, provenance_json FROM assets", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .unwrap();
        assert_eq!((id.as_str(), uri.as_str(), title.as_str()), ("ast_x", "data://ws/demo-lab/v", "X Bridge Win"));
        let prov_val: Value = serde_json::from_str(&prov).unwrap();
        assert_eq!(prov_val["versions"].as_array().unwrap().len(), 3, "publications from X, Y, and bridge must all merge");
        let alias: String = conn
            .query_row("SELECT canonical_id FROM asset_id_aliases WHERE alias_id = 'ast_y'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(alias, "ast_x");
        let hyd_asset_id: String = conn
            .query_row("SELECT asset_id FROM hydrated_cache_entries WHERE object_key = 'obj/y'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(hyd_asset_id, "ast_x", "hydrated_cache_entries must migrate Y -> X");
    }

    // Case 2a: Stale historical rename (`X(u, T2) + Y(v, T1) + stale op (X, v, T0)` with `T0 < T2`):
    // Must preserve BOTH distinct assets (`ast_x@u`, `ast_y@v`), write ZERO bogus alias `ast_y -> ast_x`,
    // and converge identically with forward replay `[op_s0, op_s2, op_s1]`!
    {
        let op_s0 = mk_env("op_s0", 1_770_300_000_500, 0, "rep_c", "project:demo-lab",
            mk_asset("ast_x", "data://ws/demo-lab/v", "Stale X@v", "pub_s", "2026-02-12T10:00:30Z"));
        let op_s2 = mk_env("op_s2", 1_770_300_002_000, 0, "rep_a", "project:demo-lab",
            mk_asset("ast_x", "data://ws/demo-lab/u", "X Moved To u", "pub_x", "2026-02-12T10:02:00Z"));
        let op_s1 = mk_env("op_s1", 1_770_300_003_000, 0, "rep_b", "project:demo-lab",
            mk_asset("ast_y", "data://ws/demo-lab/v", "Y Reused v", "pub_y", "2026-02-12T10:03:00Z"));

        let mut db_fwd = new_mem_db();
        apply_ops(&mut db_fwd, &[op_s0.clone(), op_s2.clone(), op_s1.clone()]);
        let mut db_ooo = new_mem_db();
        apply_ops(&mut db_ooo, &[op_s2, op_s1, op_s0]);

        assert!(
            strict_diffs(&db_fwd, &db_ooo).is_empty(),
            "stale historical rename must converge bit-for-bit with forward replay (zero bogus alias): {:?}",
            strict_diffs(&db_fwd, &db_ooo)
        );
        let count: i64 = db_ooo.query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0)).unwrap();
        let alias_count: i64 = db_ooo.query_row("SELECT COUNT(*) FROM asset_id_aliases", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 2, "stale rename must keep ast_x@u and ast_y@v distinct");
        assert_eq!(alias_count, 0, "stale rename must NOT record a bogus alias ast_y -> ast_x");

        // Stale historical rename predating `ast_x`'s own tombstone (T0 <= T_del < T_live) must be
        // suppressed without mutating `ast_x@u` or aliasing `ast_y@v`.
        let mut db_tomb = new_mem_db();
        let op_del_x = mk_env("op_tdel", 1_770_300_001_000, 0, "rep_a", "project:demo-lab", OpPayload::AssetDelete {
            id: "ast_x".into(),
            timestamp: "2026-02-12T10:01:00Z".into(),
        });
        let op_x_new = mk_env("op_tx2", 1_770_300_002_000, 0, "rep_a", "project:demo-lab",
            mk_asset("ast_x", "data://ws/demo-lab/u", "X Recreated", "pub_x2", "2026-02-12T10:02:00Z"));
        let op_y_live = mk_env("op_ty3", 1_770_300_003_000, 0, "rep_b", "project:demo-lab",
            mk_asset("ast_y", "data://ws/demo-lab/v", "Y Live", "pub_y3", "2026-02-12T10:03:00Z"));
        let op_x_stale_pre_del = mk_env("op_tx0", 1_770_300_000_500, 0, "rep_c", "project:demo-lab",
            mk_asset("ast_x", "data://ws/demo-lab/v", "Stale Pre-Delete X", "pub_pre", "2026-02-12T10:00:30Z"));
        apply_ops(&mut db_tomb, &[op_del_x, op_x_new, op_y_live, op_x_stale_pre_del]);
        let cnt_tomb: i64 = db_tomb.query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0)).unwrap();
        let alias_tomb: i64 = db_tomb.query_row("SELECT COUNT(*) FROM asset_id_aliases", [], |r| r.get(0)).unwrap();
        let prov_x: String = db_tomb.query_row("SELECT provenance_json FROM assets WHERE id = 'ast_x'", [], |r| r.get(0)).unwrap();
        assert_eq!((cnt_tomb, alias_tomb), (2, 0));
        assert!(!prov_x.contains("pub_pre"), "tombstone-suppressed stale rename must not resurrect pub_pre");
    }

    // Case 2b: Genuine rename of X(u, T1) -> v at T2 when Y(v, T3) is already newer (`T1 < T2 < T3`):
    // `Y/v` beats BOTH `X/u` and incoming `X->v@T2` -> delete-before-update deletes `Y` BEFORE
    // updating `X.uri = 'v'` (no UNIQUE(uri) error) and keeps `Y`'s winning title/metadata + all 3 pubs!
    {
        let mut conn = new_mem_db();
        let op_x = mk_env("op_m1", 1_770_300_001_000, 0, "rep_a", "project:demo-lab",
            mk_asset("ast_x", "data://ws/demo-lab/u", "X Old", "pub_x", "2026-02-12T10:01:00Z"));
        let op_y = mk_env("op_m3", 1_770_300_003_000, 0, "rep_b", "project:demo-lab",
            mk_asset("ast_y", "data://ws/demo-lab/v", "Y Winning Title", "pub_y", "2026-02-12T10:03:00Z"));
        let op_ren = mk_env("op_m2", 1_770_300_002_000, 0, "rep_a", "project:demo-lab",
            mk_asset("ast_x", "data://ws/demo-lab/v", "X Rename Mid", "pub_r", "2026-02-12T10:02:00Z"));
        apply_ops(&mut conn, &[op_x, op_y, op_ren]);

        let count: i64 = conn.query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 1);
        let (id, uri, title, prov): (String, String, String, String) = conn
            .query_row("SELECT id, uri, title, provenance_json FROM assets", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .unwrap();
        assert_eq!((id.as_str(), uri.as_str(), title.as_str()), ("ast_x", "data://ws/demo-lab/v", "Y Winning Title"));
        let prov_val: Value = serde_json::from_str(&prov).unwrap();
        assert_eq!(prov_val["versions"].as_array().unwrap().len(), 3, "all 3 publications must survive");
    }

    // Case 3: Non-canonical live pair X(u, T2) + Y(v, T3) bridged with a snapshot-merged tombstone
    // on smaller canonical `ast_a` (T1, natural_key = v, no live row for `ast_a`).
    // Neither X nor Y equals canonical `ast_a` -> deletes BOTH X & Y FIRST, inserts merged `ast_a`,
    // and enforces tombstone `created_at = T1`!
    {
        let mut conn = new_mem_db();
        let op_x = mk_env("op_t2", 1_770_300_002_000, 0, "rep_b", "project:demo-lab",
            mk_asset("ast_x", "data://ws/demo-lab/u", "X Live", "pub_x", "2026-02-12T10:02:00Z"));
        let op_y = mk_env("op_t3", 1_770_300_003_000, 0, "rep_c", "project:demo-lab",
            mk_asset("ast_y", "data://ws/demo-lab/v", "Y Live Newer", "pub_y", "2026-02-12T10:03:00Z"));
        apply_ops(&mut conn, &[op_x, op_y]);
        let tomb_hlc = Hlc::new(1_770_300_001_000, 0, "rep_a").sort_key();
        conn.execute(
            "INSERT INTO entity_tombstones(entity_kind, entity_id, natural_key, hlc_sort, source_op_id, terminal_status, pruned_through_hlc, payload_json, updated_at)
             VALUES ('asset', 'ast_a', 'data://ws/demo-lab/v', ?1, 'op_t1', 'deleted', ?1, '', '2026-02-12T10:01:00Z')",
            [&tomb_hlc],
        )
        .unwrap();
        let op_bridge = mk_env("op_t4", 1_770_300_004_000, 0, "rep_b", "project:demo-lab",
            mk_asset("ast_x", "data://ws/demo-lab/v", "Bridge Reconciled", "pub_t4", "2026-02-12T10:04:00Z"));
        apply_ops(&mut conn, &[op_bridge]);
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 1);
        let (id, uri, created_at): (String, String, String) = conn
            .query_row("SELECT id, uri, created_at FROM assets", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap();
        assert_eq!((id.as_str(), uri.as_str(), created_at.as_str()), ("ast_a", "data://ws/demo-lab/v", "2026-02-12T10:01:00Z"));
    }

    // Case 4: Full 6-permutation SQLite convergence oracle for same-URI tombstone + alias bridge!
    {
        let ops = [
            mk_env("op_p1", 1_770_300_010_000, 0, "rep_a", "project:demo-lab",
                mk_asset("ast_x", "data://ws/demo-lab/shared", "Create X", "pub_1", "2026-02-12T10:10:00Z")),
            mk_env("op_p2", 1_770_300_020_000, 0, "rep_b", "project:demo-lab", OpPayload::AssetDelete {
                id: "ast_y".into(),
                timestamp: "2026-02-12T10:20:00Z".into(),
            }),
            mk_env("op_p3", 1_770_300_030_000, 0, "rep_c", "project:demo-lab",
                mk_asset("ast_y", "data://ws/demo-lab/shared", "Recreate Y", "pub_3", "2026-02-12T10:30:00Z")),
        ];
        let perms = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
        let mut baseline = new_mem_db();
        apply_ops(&mut baseline, &ops);
        for p in perms {
            let mut db = new_mem_db();
            let ordered = [ops[p[0]].clone(), ops[p[1]].clone(), ops[p[2]].clone()];
            apply_ops(&mut db, &ordered);
            assert!(
                strict_diffs(&baseline, &db).is_empty(),
                "6-permutation asset tombstone+alias bridge diverged for perm {p:?}: {:?}",
                strict_diffs(&baseline, &db)
            );
        }
        let (id, title, prov): (String, String, String) = baseline
            .query_row("SELECT id, title, provenance_json FROM assets", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap();
        assert_eq!((id.as_str(), title.as_str()), ("ast_x", "Recreate Y"));
        let prov_val: Value = serde_json::from_str(&prov).unwrap();
        let ver_ids: Vec<&str> = prov_val["versions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["publication_id"].as_str().unwrap())
            .collect();
        assert_eq!(ver_ids, vec!["pub_3"], "pre-delete pub_1 must be pruned identically across all 6 perms");
    }

    // Case 5: Alias cycle detection (`a -> b -> a` and 3-cycle `a -> b -> c -> b`) MUST fail closed
    // instead of silently truncating at hop 16!
    {
        let mut conn = new_mem_db();
        conn.execute(
            "INSERT INTO asset_id_aliases(alias_id, canonical_id) VALUES ('ast_c1', 'ast_c2'), ('ast_c2', 'ast_c1')",
            [],
        )
        .unwrap();
        let op_cyc = mk_env("op_cyc", 1_770_300_040_000, 0, "rep_a", "project:demo-lab",
            mk_asset("ast_c1", "data://ws/demo-lab/cyc", "Cycle", "pub_c", "2026-02-12T10:40:00Z"));
        let tx = conn.transaction().unwrap();
        let err = apply_ops_batch_in_tx(&tx, &[op_cyc]).unwrap_err();
        assert!(
            format!("{err:#}").contains("cycle detected in asset_id_aliases"),
            "expected explicit alias cycle error, got: {err:#}"
        );
        drop(tx);

        conn.execute("DELETE FROM asset_id_aliases", []).unwrap();
        conn.execute(
            "INSERT INTO asset_id_aliases(alias_id, canonical_id) VALUES ('ast_k1', 'ast_k2'), ('ast_k2', 'ast_k3'), ('ast_k3', 'ast_k2')",
            [],
        )
        .unwrap();
        let op_cyc3 = mk_env("op_cyc3", 1_770_300_041_000, 0, "rep_a", "project:demo-lab",
            mk_asset("ast_k1", "data://ws/demo-lab/cyc3", "Cycle3", "pub_c3", "2026-02-12T10:41:00Z"));
        let tx3 = conn.transaction().unwrap();
        let err3 = apply_ops_batch_in_tx(&tx3, &[op_cyc3]).unwrap_err();
        assert!(
            format!("{err3:#}").contains("cycle detected in asset_id_aliases"),
            "expected 3-node alias cycle error, got: {err3:#}"
        );
        drop(tx3);

        // Self-loop row `('ast_self', 'ast_self')` terminates cleanly on its own ID.
        conn.execute("DELETE FROM asset_id_aliases", []).unwrap();
        conn.execute(
            "INSERT INTO asset_id_aliases(alias_id, canonical_id) VALUES ('ast_self', 'ast_self')",
            [],
        )
        .unwrap();
        let op_self = mk_env("op_self", 1_770_300_042_000, 0, "rep_a", "project:demo-lab",
            mk_asset("ast_self", "data://ws/demo-lab/self", "Self", "pub_self", "2026-02-12T10:42:00Z"));
        apply_ops(&mut conn, &[op_self]);
        let self_uri: String = conn
            .query_row("SELECT uri FROM assets WHERE id = 'ast_self'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(self_uri, "data://ws/demo-lab/self");
    }

    // Case 6 (F16): Batch-end `CommitOutcome::assets[i].canonical_id` normalization!
    // Committing `[AssetUpsert(ast_z, uri), AssetUpsert(ast_a, uri)]` in a single batch aliases
    // `ast_z -> ast_a` on the second op; CommitOutcome MUST normalize BOTH outcomes to `ast_a`.
    {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let op1 = mk_asset("ast_z_batch", "data://ws/demo-lab/f16", "First Z", "pub_z", "2026-02-12T10:50:00Z");
        let op2 = mk_asset("ast_a_batch", "data://ws/demo-lab/f16", "Second A", "pub_a", "2026-02-12T10:51:00Z");
        let outcome = store
            .commit_scoped_ops_checked_many_with_outcome(
                ActorRef::default(),
                vec![
                    ("project:demo-lab".into(), op1),
                    ("project:demo-lab".into(), op2),
                ],
                &[kernel_store::RevisionCheck {
                    target: kernel_store::RevisionTarget::Asset("data://ws/demo-lab/f16".into()),
                    expected_revision: String::new(),
                }],
            )
            .unwrap();
        assert_eq!(outcome.assets.len(), 2);
        assert_eq!(outcome.assets[0].requested_id, "ast_z_batch");
        assert_eq!(
            outcome.assets[0].canonical_id, "ast_a_batch",
            "earlier same-batch AssetMutationOutcome must be normalized to final canonical_id"
        );
        assert_eq!(outcome.assets[1].canonical_id, "ast_a_batch");
        assert_eq!(outcome.canonical_asset_id("ast_z_batch"), Some("ast_a_batch"));
        assert_eq!(outcome.canonical_asset_id("ast_a_batch"), Some("ast_a_batch"));
        assert_eq!(outcome.asset_record("ast_z_batch").unwrap().id, "ast_a_batch");
        assert_eq!(outcome.asset_record("ast_a_batch").unwrap().id, "ast_a_batch");
    }

    // Case 7: 3-replica Recipe identity collision across all 6 op permutations + 3-way snapshot merge!
    {
        let mk_rcp = |id: &str, ver: i32, body: &str, ts: &str| OpPayload::RecipeUpsert {
            id: id.into(),
            uri: "recipe://demo-lab/audit-collision".into(),
            title: format!("Recipe {body}"),
            description: String::new(),
            tier: "sql_view".into(),
            version: ver,
            body: body.into(),
            input_assets: vec!["data://ws/demo-lab/service_metrics".into()],
            output_asset: String::new(),
            assertions: json!([]),
            provenance: json!({}),
            verification_status: "verified".into(),
            timestamp: ts.into(),
        };
        let ops = [
            mk_env("op_r1", 1_770_300_100_000, 0, "rep_a", "project:demo-lab",
                mk_rcp("rcp_c", 1, "body_c", "2026-02-12T11:00:00Z")),
            mk_env("op_r2", 1_770_300_200_000, 0, "rep_b", "project:demo-lab",
                mk_rcp("rcp_a", 2, "body_a", "2026-02-12T11:01:00Z")),
            mk_env("op_r3", 1_770_300_300_000, 0, "rep_c", "project:demo-lab",
                mk_rcp("rcp_b", 1, "body_b_win", "2026-02-12T11:02:00Z")),
        ];
        let snap_dir = tempdir().unwrap();
        let mut snaps = Vec::new();
        for op in &ops {
            let mut db = new_mem_db();
            apply_ops(&mut db, std::slice::from_ref(op));
            snaps.push(snap_of(&db, snap_dir.path()));
        }
        let mut baseline = new_mem_db();
        apply_ops(&mut baseline, &ops);
        for p in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
            let mut db_ops = new_mem_db();
            apply_ops(&mut db_ops, &[ops[p[0]].clone(), ops[p[1]].clone(), ops[p[2]].clone()]);
            assert!(strict_diffs(&baseline, &db_ops).is_empty());

            let mut db_snap = restore_snap(snap_dir.path(), &snaps[p[0]]);
            merge_snap(&mut db_snap, snap_dir.path(), &snaps[p[1]]);
            merge_snap(&mut db_snap, snap_dir.path(), &snaps[p[2]]);
            assert!(
                strict_diffs(&baseline, &db_snap).is_empty(),
                "3-way recipe snapshot merge diverged for perm {p:?}"
            );
        }
        let (rcp_id, rcp_body): (String, String) = baseline
            .query_row("SELECT id, body FROM recipes WHERE uri = 'recipe://demo-lab/audit-collision'", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((rcp_id.as_str(), rcp_body.as_str()), ("rcp_a", "body_b_win"));
    }
}

#[test]
fn tombstone_natkey_perms_checked_erased_batch_snapshot_pk_and_legacy_chain() {
    let mk_asset = |id: &str, uri: &str, title: &str, pub_id: &str, ts: &str| OpPayload::AssetUpsert {
        id: id.into(),
        uri: uri.into(),
        title: title.into(),
        description: String::new(),
        kind: "structured_dataset".into(),
        storage_mode: "managed".into(),
        source_url: String::new(),
        mount_name: "managed_local".into(),
        remote_prefix: String::new(),
        local_blob_sha256: "a".repeat(64),
        mime_type: "application/vnd.apache.parquet".into(),
        byte_size: 128,
        object_count: 1,
        etag: "a".repeat(16),
        schema: json!({}),
        descriptor: AssetDescriptor::default(),
        current_version: "v1".into(),
        tags: vec![],
        derived_from: vec![],
        provenance: json!({
            "versions": [{
                "publication_id": pub_id,
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": "a".repeat(64),
                "byte_size": 128
            }]
        }),
        verification_status: "verified".into(),
        timestamp: ts.into(),
    };

    // 1. Single-asset stale-rename tombstone natural_key convergence (`alpha < beta`):
    //    `try_apply_stale_rename_same_id` MUST enrich `entity_tombstones.natural_key` via MIN-semilattice
    //    so `[D(A)@1, A/beta@3, A/alpha@2]` matches causal `[D(A)@1, A/alpha@2, A/beta@3]` bit-for-bit!
    {
        let ops = [
            mk_env("op_n0", 1_770_400_001_000, 0, "rep_a", "project:demo-lab", OpPayload::AssetDelete {
                id: "ast_a".into(),
                timestamp: "2026-02-12T12:00:00Z".into(),
            }),
            mk_env("op_n1", 1_770_400_002_000, 0, "rep_a", "project:demo-lab",
                mk_asset("ast_a", "data://ws/demo-lab/alpha", "Alpha", "pub_1", "2026-02-12T12:01:00Z")),
            mk_env("op_n2", 1_770_400_003_000, 0, "rep_a", "project:demo-lab",
                mk_asset("ast_a", "data://ws/demo-lab/beta", "Beta", "pub_2", "2026-02-12T12:02:00Z")),
        ];
        let mut baseline = new_mem_db();
        apply_ops(&mut baseline, &ops);
        for p in [[0, 1, 2], [0, 2, 1], [1, 0, 2]] {
            let mut db = new_mem_db();
            apply_ops(&mut db, &[ops[p[0]].clone(), ops[p[1]].clone(), ops[p[2]].clone()]);
            assert!(
                strict_diffs(&baseline, &db).is_empty(),
                "tombstone natural_key diverged on perm {p:?}: {:?}",
                strict_diffs(&baseline, &db)
            );
        }
        let nk: String = baseline
            .query_row(
                "SELECT natural_key FROM entity_tombstones WHERE entity_kind = 'asset' AND entity_id = 'ast_a'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(nk, "data://ws/demo-lab/alpha");
    }

    // 2a. Stale pre-delete rename counterexample `[A/u@1, D(A)@2, A/v@3, B/u@4]` (`u < v`, `A < B`):
    //     Causal order vs `[D(A)@2, A/v@3, A/u@1, B/u@4]` (stale pre-delete `A/u@1` arriving after
    //     recreation `A/v@3`) MUST converge identically on `entity_tombstones.natural_key = u`, `assets`,
    //     and `asset_id_aliases = (B -> A)`. (Orders where `A/v@3` overwrites `A/u@1` before `D(A)@2`
    //     exists remain the documented frozen Snapshot v4 historical-URI boundary.)
    {
        let ops = [
            mk_env("op_q1", 1_770_400_010_000, 0, "rep_a", "project:demo-lab",
                mk_asset("ast_a", "data://ws/demo-lab/u", "A@u", "pub_q1", "2026-02-12T12:10:00Z")),
            mk_env("op_q2", 1_770_400_020_000, 0, "rep_a", "project:demo-lab", OpPayload::AssetDelete {
                id: "ast_a".into(),
                timestamp: "2026-02-12T12:11:00Z".into(),
            }),
            mk_env("op_q3", 1_770_400_030_000, 0, "rep_a", "project:demo-lab",
                mk_asset("ast_a", "data://ws/demo-lab/v", "A@v", "pub_q3", "2026-02-12T12:12:00Z")),
            mk_env("op_q4", 1_770_400_040_000, 0, "rep_b", "project:demo-lab",
                mk_asset("ast_b", "data://ws/demo-lab/u", "B@u", "pub_q4", "2026-02-12T12:13:00Z")),
        ];
        let mut baseline = new_mem_db();
        apply_ops(&mut baseline, &ops);
        for p in [[0, 1, 2, 3], [1, 2, 0, 3], [1, 0, 2, 3], [0, 1, 3, 2], [1, 0, 3, 2]] {
            let mut db = new_mem_db();
            apply_ops(&mut db, &[ops[p[0]].clone(), ops[p[1]].clone(), ops[p[2]].clone(), ops[p[3]].clone()]);
            assert!(
                strict_diffs(&baseline, &db).is_empty(),
                "tombstone-reuse order {p:?} diverged: {:?}",
                strict_diffs(&baseline, &db)
            );
        }
    }

    // 2b. Full 24-permutation (`4!`) oracle for same-URI lifecycle `[A/u@1, D(A)@2, A/u@3, B/u@4]`:
    //     ALL 24 arrival orders MUST converge identically with zero diffs!
    {
        let ops = [
            mk_env("op_f1", 1_770_400_050_000, 0, "rep_a", "project:demo-lab",
                mk_asset("ast_a", "data://ws/demo-lab/same-u", "A@1", "pub_f1", "2026-02-12T12:14:00Z")),
            mk_env("op_f2", 1_770_400_060_000, 0, "rep_a", "project:demo-lab", OpPayload::AssetDelete {
                id: "ast_a".into(),
                timestamp: "2026-02-12T12:15:00Z".into(),
            }),
            mk_env("op_f3", 1_770_400_070_000, 0, "rep_a", "project:demo-lab",
                mk_asset("ast_a", "data://ws/demo-lab/same-u", "A@3", "pub_f3", "2026-02-12T12:16:00Z")),
            mk_env("op_f4", 1_770_400_080_000, 0, "rep_b", "project:demo-lab",
                mk_asset("ast_b", "data://ws/demo-lab/same-u", "B@4", "pub_f4", "2026-02-12T12:17:00Z")),
        ];
        let mut baseline = new_mem_db();
        apply_ops(&mut baseline, &ops);
        let mut idx = [0usize, 1, 2, 3];
        let mut perms: Vec<[usize; 4]> = Vec::with_capacity(24);
        fn heap(k: usize, arr: &mut [usize; 4], out: &mut Vec<[usize; 4]>) {
            if k == 1 {
                out.push(*arr);
                return;
            }
            heap(k - 1, arr, out);
            for i in 0..(k - 1) {
                if k % 2 == 0 {
                    arr.swap(i, k - 1);
                } else {
                    arr.swap(0, k - 1);
                }
                heap(k - 1, arr, out);
            }
        }
        heap(4, &mut idx, &mut perms);
        assert_eq!(perms.len(), 24);
        for p in perms {
            let mut db = new_mem_db();
            apply_ops(&mut db, &[ops[p[0]].clone(), ops[p[1]].clone(), ops[p[2]].clone(), ops[p[3]].clone()]);
            assert!(
                strict_diffs(&baseline, &db).is_empty(),
                "4! same-URI lifecycle oracle diverged on perm {p:?}: {:?}",
                strict_diffs(&baseline, &db)
            );
        }
    }

    // 3. Checked batch `[AssetUpsert(Z, u), AssetDelete(M), AssetUpsert(A, u)]` with live `M/u` and
    //    valid RevisionCheck: first op was tombstoned by op 2, so `validate_checked_local_outcomes`
    //    MUST reject the batch with Conflict even though op 3 recreated live `A/u`!
    {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let init = store
            .commit_ops_with_outcome(
                ActorRef::default(),
                Some("project:demo-lab"),
                vec![mk_asset("ast_m", "data://ws/demo-lab/checked-u", "M Init", "pub_m", "2026-02-12T12:20:00Z")],
            )
            .unwrap();
        let rev_m = init.asset_record("ast_m").unwrap().revision.clone();
        let wal_ops_before = kernel_store::OpLogManager::read_wal_only(&dir.path().join("store"))
            .unwrap()
            .len();
        let err = store
            .commit_scoped_ops_checked_many_with_outcome(
                ActorRef::default(),
                vec![
                    ("project:demo-lab".into(), mk_asset("ast_z", "data://ws/demo-lab/checked-u", "Z Write", "pub_z", "2026-02-12T12:21:00Z")),
                    ("project:demo-lab".into(), OpPayload::AssetDelete {
                        id: "ast_m".into(),
                        timestamp: "2026-02-12T12:22:00Z".into(),
                    }),
                    ("project:demo-lab".into(), mk_asset("ast_a", "data://ws/demo-lab/checked-u", "A Recreate", "pub_a", "2026-02-12T12:23:00Z")),
                ],
                &[kernel_store::RevisionCheck {
                    target: kernel_store::RevisionTarget::Asset("ast_m".into()),
                    expected_revision: rev_m.clone(),
                }],
            )
            .unwrap_err();
        assert!(
            matches!(
                err.downcast_ref::<kernel_core::error::CoreError>(),
                Some(kernel_core::error::CoreError::Conflict(_))
            ),
            "tombstoned checked write must return typed CoreError::Conflict, got: {err:#}"
        );
        assert_eq!(
            kernel_store::OpLogManager::read_wal_only(&dir.path().join("store"))
                .unwrap()
                .len(),
            wal_ops_before,
            "rejected checked batch must not append any ops to WAL"
        );
        let live_after = store.get_asset("ast_m").unwrap().expect("rejected batch must leave ast_m untouched");
        assert_eq!(live_after.revision, rev_m);
        assert!(store.get_asset("ast_a").unwrap().is_none());
        assert!(store.doctor_verify().unwrap().ok);
    }

    // 4. Snapshot merge `converge_natural_key_tombstones_after_merge` dual-live-row PK safety:
    //    S1 has tombstone `(ast_a, nk=u1, T2)` + live `ast_a@u2@T3`; S2 has live `ast_b@u1@T1`.
    //    Both merge orders `S1 ⊔ S2` and `S2 ⊔ S1` MUST succeed without `UNIQUE constraint failed: assets.id`!
    {
        let snap_dir = tempdir().unwrap();
        let mut db1 = new_mem_db();
        apply_ops(
            &mut db1,
            &[
                mk_env("op_s1_1", 1_770_400_100_000, 0, "rep_a", "project:demo-lab",
                    mk_asset("ast_a", "data://ws/demo-lab/pk_u1", "A@u1", "pub_a1", "2026-02-12T12:30:00Z")),
                mk_env("op_s1_2", 1_770_400_102_000, 0, "rep_a", "project:demo-lab", OpPayload::AssetDelete {
                    id: "ast_a".into(),
                    timestamp: "2026-02-12T12:31:00Z".into(),
                }),
                mk_env("op_s1_3", 1_770_400_103_000, 0, "rep_a", "project:demo-lab",
                    mk_asset("ast_a", "data://ws/demo-lab/pk_u2", "A@u2", "pub_a3", "2026-02-12T12:32:00Z")),
            ],
        );
        let mut db2 = new_mem_db();
        apply_ops(
            &mut db2,
            &[mk_env("op_s2_1", 1_770_400_101_000, 0, "rep_b", "project:demo-lab",
                mk_asset("ast_b", "data://ws/demo-lab/pk_u1", "B@u1", "pub_b1", "2026-02-12T12:30:30Z"))],
        );
        let s1 = snap_of(&db1, snap_dir.path());
        let s2 = snap_of(&db2, snap_dir.path());

        let mut m12 = restore_snap(snap_dir.path(), &s1);
        merge_snap(&mut m12, snap_dir.path(), &s2);
        let mut m21 = restore_snap(snap_dir.path(), &s2);
        merge_snap(&mut m21, snap_dir.path(), &s1);
        assert!(
            strict_diffs(&m12, &m21).is_empty(),
            "snapshot dual-live-row tombstone convergence diverged: {:?}",
            strict_diffs(&m12, &m21)
        );
        let cnt: i64 = m21.query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0)).unwrap();
        assert_eq!(cnt, 1);
    }

    // 5. Non-minimal legacy alias chain `A -> B -> C` + tombstone `A/u` + incoming `D/u`:
    //    Full walk expansion + canonical root outgoing-edge cleanup MUST flatten to `A` with ZERO cycles!
    {
        let mut conn = new_mem_db();
        conn.execute(
            "INSERT INTO asset_id_aliases(alias_id, canonical_id) VALUES ('ast_a', 'ast_b'), ('ast_b', 'ast_c')",
            [],
        )
        .unwrap();
        let tomb_hlc = Hlc::new(1_770_400_200_000, 0, "rep_a").sort_key();
        conn.execute(
            "INSERT INTO entity_tombstones(entity_kind, entity_id, natural_key, hlc_sort, source_op_id, terminal_status, pruned_through_hlc, payload_json, updated_at)
             VALUES ('asset', 'ast_a', 'data://ws/demo-lab/chain-u', ?1, 'op_ch_t', 'deleted', ?1, '', '2026-02-12T12:40:00Z')",
            [&tomb_hlc],
        )
        .unwrap();
        let op_d = mk_env("op_ch_d", 1_770_400_201_000, 0, "rep_b", "project:demo-lab",
            mk_asset("ast_d", "data://ws/demo-lab/chain-u", "D Recreate", "pub_d", "2026-02-12T12:41:00Z"));
        apply_ops(&mut conn, &[op_d]);
        // Subsequent op targeting `ast_a`, `ast_b`, `ast_c`, or `ast_d` must resolve cleanly (no cycle!).
        let op_follow = mk_env("op_ch_f", 1_770_400_202_000, 0, "rep_b", "project:demo-lab",
            mk_asset("ast_b", "data://ws/demo-lab/chain-u", "B Follow", "pub_f", "2026-02-12T12:42:00Z"));
        apply_ops(&mut conn, &[op_follow]);
        let a_out: i64 = conn
            .query_row("SELECT COUNT(*) FROM asset_id_aliases WHERE alias_id = 'ast_a'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(a_out, 0, "canonical root ast_a must have no outgoing alias edge");
        for alias in ["ast_b", "ast_c", "ast_d"] {
            let target: String = conn
                .query_row("SELECT canonical_id FROM asset_id_aliases WHERE alias_id = ?1", [alias], |r| r.get(0))
                .unwrap();
            assert_eq!(target, "ast_a");
        }
    }

    // 6. Class-folding `changed = true` isolation on reference assets (zero publication/provenance delta)
    //    AND ID-order symmetry on single-row superseded writes.
    {
        let mk_ref = |id: &str, uri: &str, title: &str, ts: &str| OpPayload::AssetUpsert {
            id: id.into(),
            uri: uri.into(),
            title: title.into(),
            description: String::new(),
            kind: "reference_file".into(),
            storage_mode: "reference".into(),
            source_url: "https://example.com/ref.csv".into(),
            mount_name: String::new(),
            remote_prefix: String::new(),
            local_blob_sha256: String::new(),
            mime_type: "text/csv".into(),
            byte_size: 64,
            object_count: 1,
            etag: String::new(),
            schema: json!({}),
            descriptor: AssetDescriptor::default(),
            current_version: String::new(),
            tags: vec![],
            derived_from: vec![],
            provenance: json!({}),
            verification_status: "verified".into(),
            timestamp: ts.into(),
        };
        let mut conn = new_mem_db();
        let op_a = mk_env("op_cf1", 1_770_400_301_000, 0, "rep_a", "project:demo-lab",
            mk_ref("ast_a", "data://ws/demo-lab/cf-u", "A@u", "2026-02-12T12:50:00Z"));
        let op_b = mk_env("op_cf3", 1_770_400_303_000, 0, "rep_b", "project:demo-lab",
            mk_ref("ast_b", "data://ws/demo-lab/cf-v", "B@v", "2026-02-12T12:52:00Z"));
        apply_ops(&mut conn, &[op_a, op_b]);
        let op_bridge = mk_env("op_cf2", 1_770_400_302_000, 0, "rep_a", "project:demo-lab",
            mk_ref("ast_a", "data://ws/demo-lab/cf-v", "A@v", "2026-02-12T12:51:00Z"));
        let tx = conn.transaction().unwrap();
        let plan = kernel_store::apply::apply_ops_batch_in_tx_with_store(&tx, &[op_bridge], None).unwrap();
        tx.commit().unwrap();
        assert_eq!(plan.asset_outcomes.len(), 1);
        assert!(
            plan.asset_outcomes[0].changed,
            "bridging dual live reference rows must report changed = true"
        );

        // Single-row superseded write MUST report `changed = false` symmetrically regardless of
        // whether colliding loser ID sorts before (`ast_a < ast_b`) or after (`ast_z > ast_b`)!
        for loser_id in ["ast_a", "ast_z"] {
            let mut db = new_mem_db();
            let live = mk_env("op_sym2", 1_770_400_320_000, 0, "rep_b", "project:demo-lab",
                mk_ref("ast_b", "data://ws/demo-lab/sym-u", "Live B", "2026-02-12T12:55:00Z"));
            apply_ops(&mut db, &[live]);
            let stale = mk_env("op_sym1", 1_770_400_310_000, 0, "rep_a", "project:demo-lab",
                mk_ref(loser_id, "data://ws/demo-lab/sym-u", "Stale", "2026-02-12T12:54:00Z"));
            let tx = db.transaction().unwrap();
            let p = kernel_store::apply::apply_ops_batch_in_tx_with_store(&tx, &[stale], None).unwrap();
            tx.commit().unwrap();
            assert!(
                !p.asset_outcomes[0].changed,
                "single-row superseded write with loser_id={loser_id} must report changed = false symmetrically"
            );
        }
    }

    // 7. Overlapping snapshot natural-key tombstone groups (`S1: B/y@2, D(B)@4,
    //    A/x@5, D(A)@6`, `S2: C/y@1, D(C)@3, B/x@7`) MUST flatten globally to `A` (`B->A, C->A`) in
    //    BOTH merge orders `S1 ⊔ S2` and `S2 ⊔ S1`, and subsequent `D(B)@8` MUST delete live `A/x`!
    {
        let snap_dir = tempdir().unwrap();
        let mut db1 = new_mem_db();
        apply_ops(
            &mut db1,
            &[
                mk_env("op_ov2", 1_770_400_402_000, 0, "rep_a", "project:demo-lab",
                    mk_asset("ast_b", "data://ws/demo-lab/ov_y", "B@y", "pub_ov2", "2026-02-12T13:02:00Z")),
                mk_env("op_ov4", 1_770_400_404_000, 0, "rep_a", "project:demo-lab", OpPayload::AssetDelete {
                    id: "ast_b".into(),
                    timestamp: "2026-02-12T13:04:00Z".into(),
                }),
                mk_env("op_ov5", 1_770_400_405_000, 0, "rep_a", "project:demo-lab",
                    mk_asset("ast_a", "data://ws/demo-lab/ov_x", "A@x", "pub_ov5", "2026-02-12T13:05:00Z")),
                mk_env("op_ov6", 1_770_400_406_000, 0, "rep_a", "project:demo-lab", OpPayload::AssetDelete {
                    id: "ast_a".into(),
                    timestamp: "2026-02-12T13:06:00Z".into(),
                }),
            ],
        );
        let mut db2 = new_mem_db();
        apply_ops(
            &mut db2,
            &[
                mk_env("op_ov1", 1_770_400_401_000, 0, "rep_b", "project:demo-lab",
                    mk_asset("ast_c", "data://ws/demo-lab/ov_y", "C@y", "pub_ov1", "2026-02-12T13:01:00Z")),
                mk_env("op_ov3", 1_770_400_403_000, 0, "rep_b", "project:demo-lab", OpPayload::AssetDelete {
                    id: "ast_c".into(),
                    timestamp: "2026-02-12T13:03:00Z".into(),
                }),
                mk_env("op_ov7", 1_770_400_407_000, 0, "rep_b", "project:demo-lab",
                    mk_asset("ast_b", "data://ws/demo-lab/ov_x", "B@x", "pub_ov7", "2026-02-12T13:07:00Z")),
            ],
        );
        let s1 = snap_of(&db1, snap_dir.path());
        let s2 = snap_of(&db2, snap_dir.path());

        let mut m12 = restore_snap(snap_dir.path(), &s1);
        merge_snap(&mut m12, snap_dir.path(), &s2);
        let mut m21 = restore_snap(snap_dir.path(), &s2);
        merge_snap(&mut m21, snap_dir.path(), &s1);
        assert!(
            strict_diffs(&m12, &m21).is_empty(),
            "overlapping snapshot natural-key groups diverged between S1⊔S2 and S2⊔S1: {:?}",
            strict_diffs(&m12, &m21)
        );
        for (label, db) in [("S1⊔S2", &mut m12), ("S2⊔S1", &mut m21)] {
            for alias in ["ast_b", "ast_c"] {
                let target: String = db
                    .query_row(
                        "SELECT canonical_id FROM asset_id_aliases WHERE alias_id = ?1",
                        [alias],
                        |r| r.get(0),
                    )
                    .unwrap_or_else(|e| panic!("{label}: missing alias {alias} -> ast_a: {e}"));
                assert_eq!(target, "ast_a", "{label}: {alias} must stay flattened to ast_a");
            }
            let del_b = mk_env("op_ov8", 1_770_400_408_000, 0, "rep_b", "project:demo-lab", OpPayload::AssetDelete {
                id: "ast_b".into(),
                timestamp: "2026-02-12T13:08:00Z".into(),
            });
            apply_ops(db, &[del_b]);
            let live_cnt: i64 = db.query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0)).unwrap();
            assert_eq!(live_cnt, 0, "{label}: subsequent D(B)@8 must delete canonical live A/x");
        }
    }

    // 8. `try_apply_stale_rename_same_id` MUST NOT enrich `tombstone(A).natural_key`
    //    with `row.uri` when unrelated live asset `B` already occupies `row.uri`!
    //    Lifecycle: `[A/v@2, B/u@3, D(A)@4, A/w@5, A/u@1]` + snapshot self-merge + `B/u@6`.
    {
        let snap_dir = tempdir().unwrap();
        let ops = [
            mk_env("op_ne1", 1_770_400_501_000, 0, "rep_a", "project:demo-lab",
                mk_asset("ast_a", "data://ws/demo-lab/ne_u", "A@u", "pub_ne1", "2026-02-12T13:11:00Z")),
            mk_env("op_ne2", 1_770_400_502_000, 0, "rep_a", "project:demo-lab",
                mk_asset("ast_a", "data://ws/demo-lab/ne_v", "A@v", "pub_ne2", "2026-02-12T13:12:00Z")),
            mk_env("op_ne3", 1_770_400_503_000, 0, "rep_b", "project:demo-lab",
                mk_asset("ast_b", "data://ws/demo-lab/ne_u", "B@u", "pub_ne3", "2026-02-12T13:13:00Z")),
            mk_env("op_ne4", 1_770_400_504_000, 0, "rep_a", "project:demo-lab", OpPayload::AssetDelete {
                id: "ast_a".into(),
                timestamp: "2026-02-12T13:14:00Z".into(),
            }),
            mk_env("op_ne5", 1_770_400_505_000, 0, "rep_a", "project:demo-lab",
                mk_asset("ast_a", "data://ws/demo-lab/ne_w", "A@w", "pub_ne5", "2026-02-12T13:15:00Z")),
        ];
        let mut causal = new_mem_db();
        apply_ops(&mut causal, &ops);
        let mut delayed = new_mem_db();
        apply_ops(&mut delayed, &[ops[1].clone(), ops[2].clone(), ops[3].clone(), ops[4].clone(), ops[0].clone()]);
        assert!(
            strict_diffs(&causal, &delayed).is_empty(),
            "delayed stale rename A/u@1 must not poison unrelated live B/u@3: {:?}",
            strict_diffs(&causal, &delayed)
        );
        let nk: String = delayed
            .query_row("SELECT natural_key FROM entity_tombstones WHERE entity_kind='asset' AND entity_id='ast_a'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(nk, "data://ws/demo-lab/ne_v");

        // Snapshot merge AND subsequent B/u@6 MUST leave both A/w and B/u intact and unaliased!
        let s = snap_of(&delayed, snap_dir.path());
        merge_snap(&mut delayed, snap_dir.path(), &s);
        let op_b6 = mk_env("op_ne6", 1_770_400_506_000, 0, "rep_b", "project:demo-lab",
            mk_asset("ast_b", "data://ws/demo-lab/ne_u", "B@u updated", "pub_ne6", "2026-02-12T13:16:00Z"));
        apply_ops(&mut delayed, &[op_b6]);
        let live_ids: Vec<(String, String)> = {
            let mut stmt = delayed.prepare("SELECT id, uri FROM assets ORDER BY id ASC").unwrap();
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect()
        };
        assert_eq!(
            live_ids,
            vec![
                ("ast_a".to_string(), "data://ws/demo-lab/ne_w".to_string()),
                ("ast_b".to_string(), "data://ws/demo-lab/ne_u".to_string()),
            ]
        );
        let alias_cnt: i64 = delayed.query_row("SELECT COUNT(*) FROM asset_id_aliases", [], |r| r.get(0)).unwrap();
        assert_eq!(alias_cnt, 0);
    }

    // 9. Snapshot merge `converge_natural_key_tombstones_after_merge` for dual-live-row
    //    learnings (S1 has live `lrn_a` + tombstone `(lrn_a, ext_k)`; S2 has live `lrn_b` with `ext_k`)
    //    converges via `converge_learning_alias_classes` LWW merge without `learnings.id` PK clash!
    {
        let snap_dir = tempdir().unwrap();
        let mk_lrn = |id: &str, ext: &str, summary: &str, ts: &str| OpPayload::LearningCapture {
            id: id.into(),
            external_dl_id: Some(ext.into()),
            timestamp: ts.into(),
            source_workstream_id: None,
            source_slug: "demo-lab".into(),
            source_sections: String::new(),
            learning_type: "correction".into(),
            pattern_key: "pat".into(),
            summary: summary.into(),
            details: format!("Detail for {id}"),
            why_reusable: "Reusable".into(),
            suggested_targets: vec![],
            related_files: vec![],
            see_also: String::new(),
            status: "inbox".into(),
            promoted_memory_ids: vec![],
        };
        let mut db1 = new_mem_db();
        apply_ops(
            &mut db1,
            &[
                mk_env("op_l1", 1_770_400_601_000, 0, "rep_a", "project:demo-lab",
                    mk_lrn("lrn_a", "dl_a_shared", "Lrn A initial", "2026-02-12T13:30:00Z")),
                mk_env("op_l2", 1_770_400_602_000, 0, "rep_a", "project:demo-lab", OpPayload::LearningUpdateStatus {
                    id: "lrn_a".into(),
                    status: "dismissed".into(),
                    promoted_memory_ids: vec![],
                }),
                mk_env("op_l3", 1_770_400_605_000, 0, "rep_a", "project:demo-lab",
                    mk_lrn("lrn_a", "dl_z_moved", "Lrn A recreated", "2026-02-12T13:35:00Z")),
            ],
        );
        for b_ts in [1_770_400_604_000_i64, 1_770_400_606_000_i64] {
            let mut db2 = new_mem_db();
            apply_ops(
                &mut db2,
                &[mk_env(&format!("op_l4_{b_ts}"), b_ts, 0, "rep_b", "project:demo-lab",
                    mk_lrn("lrn_b", "dl_a_shared", "Lrn B wins or loses cleanly", "2026-02-12T13:34:00Z"))],
            );
            let s1 = snap_of(&db1, snap_dir.path());
            let s2 = snap_of(&db2, snap_dir.path());
            let mut m12 = restore_snap(snap_dir.path(), &s1);
            merge_snap(&mut m12, snap_dir.path(), &s2);
            let mut m21 = restore_snap(snap_dir.path(), &s2);
            merge_snap(&mut m21, snap_dir.path(), &s1);
            assert!(
                strict_diffs(&m12, &m21).is_empty(),
                "dual-live-row learning natural-key snapshot convergence diverged for b_ts={b_ts}: {:?}",
                strict_diffs(&m12, &m21)
            );
            let lrn_cnt: i64 = m21.query_row("SELECT COUNT(*) FROM learnings", [], |r| r.get(0)).unwrap();
            assert_eq!(lrn_cnt, 1);
        }
    }
}

#[test]
fn snapshot_learning_alias_convergence_preserves_external_dl_id_both_directions() {
    let snap_dir = tempdir().unwrap();
    let mk_lrn = |id: &str, ext: Option<&str>, summary: &str, ts: &str| OpPayload::LearningCapture {
        id: id.into(),
        external_dl_id: ext.map(str::to_string),
        timestamp: ts.into(),
        source_workstream_id: None,
        source_slug: "demo-lab".into(),
        source_sections: String::new(),
        learning_type: "correction".into(),
        pattern_key: "pat".into(),
        summary: summary.into(),
        details: format!("Detail for {id}"),
        why_reusable: "reusable".into(),
        suggested_targets: vec![],
        related_files: vec![],
        see_also: String::new(),
        status: "inbox".into(),
        promoted_memory_ids: vec![],
    };

    // Case 1: S1 has canonical lrn_a (DL-7) + alias lrn_b -> lrn_a; S2 has NEWER lrn_b with None external_dl_id.
    // Case 2: S1 has NEWER canonical lrn_a with None + alias lrn_b -> lrn_a; S2 has older lrn_b with DL-7.
    for (label, b_ts, a_dl, b_dl) in [
        ("alias_wins_over_canon_dl", 1_770_500_020_000_i64, Some("DL-7"), None),
        ("canon_wins_over_alias_dl", 1_770_500_005_000_i64, None, Some("DL-7")),
    ] {
        let mut db1 = new_mem_db();
        apply_ops(
            &mut db1,
            &[mk_env(
                "op_la1",
                1_770_500_010_000,
                0,
                "rep_a",
                "project:demo-lab",
                mk_lrn("lrn_a", a_dl, "Learning A", "2026-02-12T14:00:00Z"),
            )],
        );
        db1.execute(
            "INSERT INTO learning_id_aliases(alias_id, canonical_id) VALUES ('lrn_b', 'lrn_a')",
            [],
        )
        .unwrap();

        let mut db2 = new_mem_db();
        apply_ops(
            &mut db2,
            &[mk_env(
                "op_lb1",
                b_ts,
                0,
                "rep_b",
                "project:demo-lab",
                mk_lrn("lrn_b", b_dl, "Learning B", "2026-02-12T14:05:00Z"),
            )],
        );

        let s1 = snap_of(&db1, snap_dir.path());
        let s2 = snap_of(&db2, snap_dir.path());
        let mut m12 = restore_snap(snap_dir.path(), &s1);
        merge_snap(&mut m12, snap_dir.path(), &s2);
        let mut m21 = restore_snap(snap_dir.path(), &s2);
        merge_snap(&mut m21, snap_dir.path(), &s1);

        assert!(
            strict_diffs(&m12, &m21).is_empty(),
            "{label}: bidirectional snapshot merge diverged: {:?}",
            strict_diffs(&m12, &m21)
        );
        for (order, db) in [("S1⊔S2", &m12), ("S2⊔S1", &m21)] {
            let (id, ext): (String, Option<String>) = db
                .query_row("SELECT id, external_dl_id FROM learnings", [], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap();
            assert_eq!(id, "lrn_a", "{label} ({order}) must keep canonical id");
            assert_eq!(ext.as_deref(), Some("DL-7"), "{label} ({order}) must preserve external_dl_id");
        }
    }

    // Case 3: Tombstoned canonical learning (DL-Z) merged with alias learning (DL-A < DL-Z)
    // MUST converge identically on BOTH `learnings.external_dl_id` AND `entity_tombstones.natural_key`!
    {
        let mut db1 = new_mem_db();
        apply_ops(
            &mut db1,
            &[
                mk_env("op_lt1", 1_770_500_100_000, 0, "rep_a", "project:demo-lab",
                    mk_lrn("lrn_a", Some("DL-Z"), "Archived A", "2026-02-12T14:10:00Z")),
                mk_env("op_lt2", 1_770_500_101_000, 0, "rep_a", "project:demo-lab",
                    mk_lrn("lrn_b", Some("DL-Z"), "Alias B", "2026-02-12T14:11:00Z")),
                mk_env("op_lt3", 1_770_500_102_000, 0, "rep_a", "project:demo-lab", OpPayload::LearningUpdateStatus {
                    id: "lrn_a".into(),
                    status: "archived".into(),
                    promoted_memory_ids: vec![],
                }),
            ],
        );
        let mut db2 = new_mem_db();
        apply_ops(
            &mut db2,
            &[mk_env("op_lt4", 1_770_500_105_000, 0, "rep_b", "project:demo-lab",
                mk_lrn("lrn_b", Some("DL-A"), "Newer B", "2026-02-12T14:15:00Z"))],
        );
        let s1 = snap_of(&db1, snap_dir.path());
        let s2 = snap_of(&db2, snap_dir.path());
        let mut m12 = restore_snap(snap_dir.path(), &s1);
        merge_snap(&mut m12, snap_dir.path(), &s2);
        let mut m21 = restore_snap(snap_dir.path(), &s2);
        merge_snap(&mut m21, snap_dir.path(), &s1);
        assert!(
            strict_diffs(&m12, &m21).is_empty(),
            "tombstoned learning alias snapshot merge diverged: {:?}",
            strict_diffs(&m12, &m21)
        );
        let nk: String = m21
            .query_row("SELECT natural_key FROM entity_tombstones WHERE entity_kind = 'learning' AND entity_id = 'lrn_a'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(nk, "DL-A");
    }
}
