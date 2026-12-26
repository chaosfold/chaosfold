use kernel_core::models::EdgeKind;
use kernel_core::ops::OpPayload;
use serde_json::Value;

/// Compile-time capability enum restricting [`super::Store::append_monotonic_ops`] strictly to
/// append-only telemetry/events, monotonic remote-object ledger transitions, fresh-ULID creations,
/// and idempotent graph-edge transitions.
///
/// Mutable entity upserts (`WorkstreamUpsert`, `TodoUpsert`, `MemoryUpsert`, `AssetUpsert`,
/// `RecipeUpsert`, `DailyNoteUpsert`, `EvalCaseUpsert`) and `LearningUpdateStatus` are
/// intentionally unrepresentable here and MUST flow through `commit_ops_checked*` / CAS.
#[derive(Debug, Clone)]
pub enum MonotonicOp {
    TimelineAppend {
        id: String,
        timestamp: String,
        workstream_id: Option<String>,
        todo_id: Option<String>,
        kind: String,
        summary: String,
        details: String,
        files: Vec<String>,
        commit_sha: String,
        metadata: Value,
    },
    RecallTraceUpsert {
        trace_id: String,
        session_id: Option<String>,
        question: String,
        step: Option<Value>,
        outcome: Option<String>,
        notes: Option<String>,
        missing_target: Option<String>,
        timestamp: String,
    },
    TranscriptRemoteObjectRecorded {
        session_id: String,
        chunk_id: String,
        destination_id: String,
        remote_key: String,
        blake3_hash: String,
        encrypted: bool,
        state: Option<String>,
        key_fingerprint: Option<String>,
        timestamp: String,
    },
    TranscriptRemoteObjectDeleted {
        destination_id: String,
        remote_key: String,
        state: Option<String>,
        timestamp: String,
    },
    LearningCapture {
        id: String,
        external_dl_id: Option<String>,
        timestamp: String,
        source_workstream_id: Option<String>,
        source_slug: String,
        source_sections: String,
        learning_type: String,
        pattern_key: String,
        summary: String,
        details: String,
        why_reusable: String,
        suggested_targets: Vec<String>,
        related_files: Vec<String>,
        see_also: String,
        status: String,
        promoted_memory_ids: Vec<String>,
    },
    ReflectionProposalUpsert {
        id: String,
        kind: String,
        status: String,
        title: String,
        rationale: String,
        target_memory_key: String,
        payload: Value,
        source_trace_ids: Vec<String>,
        source_learning_ids: Vec<String>,
        source_turn_refs: Vec<String>,
        dream_run_id: Option<String>,
        timestamp: String,
    },
    EdgeAdd {
        src_id: String,
        kind: EdgeKind,
        dst_id: String,
    },
    EdgeRemove {
        src_id: String,
        kind: EdgeKind,
        dst_id: String,
    },
}

impl MonotonicOp {
    pub(super) fn into_payload(self) -> OpPayload {
        match self {
            Self::TimelineAppend { id, timestamp, workstream_id, todo_id, kind, summary, details, files, commit_sha, metadata } => {
                OpPayload::TimelineAppend { id, timestamp, workstream_id, todo_id, kind, summary, details, files, commit_sha, metadata }
            }
            Self::RecallTraceUpsert { trace_id, session_id, question, step, outcome, notes, missing_target, timestamp } => {
                OpPayload::RecallTraceUpsert { trace_id, session_id, question, step, outcome, notes, missing_target, timestamp }
            }
            Self::TranscriptRemoteObjectRecorded { session_id, chunk_id, destination_id, remote_key, blake3_hash, encrypted, state, key_fingerprint, timestamp } => {
                OpPayload::TranscriptRemoteObjectRecorded { session_id, chunk_id, destination_id, remote_key, blake3_hash, encrypted, state, key_fingerprint, timestamp }
            }
            Self::TranscriptRemoteObjectDeleted { destination_id, remote_key, state, timestamp } => {
                OpPayload::TranscriptRemoteObjectDeleted { destination_id, remote_key, state, timestamp }
            }
            Self::LearningCapture { id, external_dl_id, timestamp, source_workstream_id, source_slug, source_sections, learning_type, pattern_key, summary, details, why_reusable, suggested_targets, related_files, see_also, status, promoted_memory_ids } => {
                OpPayload::LearningCapture { id, external_dl_id, timestamp, source_workstream_id, source_slug, source_sections, learning_type, pattern_key, summary, details, why_reusable, suggested_targets, related_files, see_also, status, promoted_memory_ids }
            }
            Self::ReflectionProposalUpsert { id, kind, status, title, rationale, target_memory_key, payload, source_trace_ids, source_learning_ids, source_turn_refs, dream_run_id, timestamp } => {
                OpPayload::ReflectionProposalUpsert { id, kind, status, title, rationale, target_memory_key, payload, source_trace_ids, source_learning_ids, source_turn_refs, dream_run_id, timestamp }
            }
            Self::EdgeAdd { src_id, kind, dst_id } => OpPayload::EdgeAdd { src_id, kind, dst_id },
            Self::EdgeRemove { src_id, kind, dst_id } => OpPayload::EdgeRemove { src_id, kind, dst_id },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::MonotonicOp;
    use crate::Store;
    use kernel_core::models::EdgeKind;
    use kernel_core::ops::ActorRef;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn monotonic_op_covers_all_variants_and_scoped_append() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let ops = vec![
            MonotonicOp::TimelineAppend {
                id: "tml_m1".into(),
                timestamp: "2026-02-10T10:00:00Z".into(),
                workstream_id: None,
                todo_id: None,
                kind: "milestone".into(),
                summary: "mono".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: json!({}),
            },
            MonotonicOp::RecallTraceUpsert {
                trace_id: "trc_m1".into(),
                session_id: None,
                question: "q".into(),
                step: None,
                outcome: Some("hit".into()),
                notes: None,
                missing_target: None,
                timestamp: "2026-02-10T10:00:00Z".into(),
            },
            MonotonicOp::TranscriptRemoteObjectRecorded {
                session_id: "ses_m1".into(),
                chunk_id: "chk_m1".into(),
                destination_id: "dest_1".into(),
                remote_key: "k1".into(),
                blake3_hash: "a".repeat(64),
                encrypted: true,
                state: Some("intent".into()),
                key_fingerprint: Some("fp1".into()),
                timestamp: "2026-02-10T10:00:00Z".into(),
            },
            MonotonicOp::TranscriptRemoteObjectDeleted {
                destination_id: "dest_1".into(),
                remote_key: "k1".into(),
                state: Some("delete_confirmed".into()),
                timestamp: "2026-02-10T10:00:01Z".into(),
            },
            MonotonicOp::LearningCapture {
                id: "lrn_m1".into(),
                external_dl_id: None,
                timestamp: "2026-02-10T10:00:00Z".into(),
                source_workstream_id: None,
                source_slug: String::new(),
                source_sections: String::new(),
                learning_type: "pitfall".into(),
                pattern_key: String::new(),
                summary: "s".into(),
                details: String::new(),
                why_reusable: String::new(),
                suggested_targets: vec![],
                related_files: vec![],
                see_also: String::new(),
                status: "inbox".into(),
                promoted_memory_ids: vec![],
            },
            MonotonicOp::ReflectionProposalUpsert {
                id: "prp_m1".into(),
                kind: "add_alias".into(),
                status: "pending".into(),
                title: "t".into(),
                rationale: "r".into(),
                target_memory_key: "demo.k".into(),
                payload: json!({}),
                source_trace_ids: vec![],
                source_learning_ids: vec![],
                source_turn_refs: vec![],
                dream_run_id: None,
                timestamp: "2026-02-10T10:00:00Z".into(),
            },
        ];
        let envs = store
            .append_monotonic_ops(ActorRef::default(), Some("personal"), ops)
            .unwrap();
        assert_eq!(envs.len(), 6);

        let scoped_edges = vec![
            (
                "personal".to_string(),
                MonotonicOp::EdgeAdd {
                    src_id: "a".into(),
                    kind: EdgeKind::Related,
                    dst_id: "b".into(),
                },
            ),
            (
                "personal".to_string(),
                MonotonicOp::EdgeRemove {
                    src_id: "a".into(),
                    kind: EdgeKind::Related,
                    dst_id: "b".into(),
                },
            ),
        ];
        let edge_envs = store
            .append_scoped_monotonic_ops(ActorRef::default(), scoped_edges)
            .unwrap();
        assert_eq!(edge_envs.len(), 2);
    }
}
