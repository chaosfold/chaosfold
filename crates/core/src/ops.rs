use crate::hlc::Hlc;
use crate::models::{AssetDescriptor, EdgeKind, MemorySetField, TodoAttachment};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActorRef {
    pub kind: String, // agent | user | importer | hook | system
    pub client: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

impl Default for ActorRef {
    fn default() -> Self {
        Self {
            kind: "system".to_string(),
            client: "daemon".to_string(),
            session_id: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpEnvelope {
    pub op_id: String,
    pub schema_v: u16,
    pub hlc: Hlc,
    pub replica_id: String,
    pub scope_id: String,
    pub actor: ActorRef,
    pub payload: OpPayload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", content = "data", rename_all = "snake_case")]
pub enum OpPayload {
    WorkstreamUpsert {
        id: String,
        slug: String,
        title: String,
        status: String,
        goal: String,
        current_state: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        cautions: Vec<String>,
        #[serde(default)]
        decisions: Vec<String>,
        #[serde(default)]
        blockers: Vec<String>,
        #[serde(default)]
        open_questions: Vec<String>,
        #[serde(default)]
        next_steps: Vec<String>,
        #[serde(default)]
        touched_files: Vec<String>,
        #[serde(default)]
        provenance: Value,
        repo_refs: Vec<String>,
        canvas_layout: Value,
        timestamp: String,
    },
    WorkstreamAddRef {
        ref_id: String,
        workstream_id: String,
        name: String,
        description: String,
        kind: String,
        content_md: String,
        #[serde(default)]
        metadata: Value,
        timestamp: String,
    },
    WorkstreamDelete {
        id: String,
        timestamp: String,
    },
    TodoUpsert {
        id: String,
        workstream_id: Option<String>,
        title: String,
        description: String,
        status: String,
        priority: i32,
        due_at: Option<String>,
        source: String,
        blocker_reason: String,
        tags: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<TodoAttachment>,
        timestamp: String,
    },
    TodoDelete {
        id: String,
        timestamp: String,
    },
    MemoryUpsert {
        id: String,
        key: String,
        name: String,
        title: String,
        layer: String,
        status: String,
        is_init: bool,
        freshness_profile: String,
        description: String,
        body: String,
        base_op_id: String,
        pattern_key: String,
        component: String,
        kind: String,
        stage: String,
        actionability: String,
        recurrence_count: i64,
        last_updated_at: String,
        last_confirmed_at: Option<String>,
        verification_status: String,
        provenance: Value,
    },
    MemorySetAdd {
        memory_id: String,
        field: MemorySetField,
        value: String,
    },
    MemorySetRemove {
        memory_id: String,
        field: MemorySetField,
        value: String,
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
    LearningUpdateStatus {
        id: String,
        status: String,
        promoted_memory_ids: Vec<String>,
    },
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
    AssetUpsert {
        id: String,
        uri: String,
        title: String,
        description: String,
        kind: String,
        storage_mode: String,
        source_url: String,
        mount_name: String,
        remote_prefix: String,
        local_blob_sha256: String,
        mime_type: String,
        byte_size: i64,
        object_count: i64,
        etag: String,
        schema: Value,
        #[serde(default)]
        descriptor: AssetDescriptor,
        current_version: String,
        tags: Vec<String>,
        derived_from: Vec<String>,
        provenance: Value,
        verification_status: String,
        timestamp: String,
    },
    AssetDelete {
        id: String,
        timestamp: String,
    },
    RecipeUpsert {
        id: String,
        uri: String,
        title: String,
        description: String,
        tier: String,
        version: i32,
        body: String,
        input_assets: Vec<String>,
        output_asset: String,
        assertions: Value,
        provenance: Value,
        verification_status: String,
        timestamp: String,
    },
    EvalCaseUpsert {
        id: String,
        case_id: String,
        suite: String,
        case_type: String,
        status: String,
        description: String,
        question: String,
        active_answer_id: String,
        current_answer: Value,
        answer_history: Value,
        evidence: Value,
        diagnostics: Value,
        tags: Vec<String>,
        timestamp: String,
    },
    EvalRunAppend {
        run_id: String,
        case_id: String,
        verdict: String,
        trace_id: String,
        summary: Value,
        ran_at: String,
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
        #[serde(default)]
        source_turn_refs: Vec<String>,
        #[serde(default)]
        dream_run_id: Option<String>,
        timestamp: String,
    },
    ReflectionProposalResolve {
        id: String,
        status: String, // applied | rejected
        timestamp: String,
    },
    TranscriptChunkRecorded {
        chunk_id: String,
        session_id: String,
        host: String,
        workstream_id: Option<String>,
        cwd: String,
        repo_root: String,
        blob_rel_path: String,
        blake3_hash: String,
        start_turn_index: i64,
        end_turn_index: i64,
        turn_count: i64,
        user_turn_count: i64,
        signal_count: i64,
        first_ts: String,
        last_ts: String,
        timestamp: String,
    },
    TranscriptSessionPurged {
        session_id: String,
        timestamp: String,
    },
    TranscriptRemoteObjectRecorded {
        session_id: String,
        chunk_id: String,
        destination_id: String,
        remote_key: String,
        blake3_hash: String,
        encrypted: bool,
        timestamp: String,
    },
    TranscriptRemoteObjectDeleted {
        destination_id: String,
        remote_key: String,
        timestamp: String,
    },
    DreamRunUpsert {
        run_id: String,
        mode: String,
        status: String,
        executor: String,
        lease_expires_at: String,
        sessions_covered: Vec<String>,
        #[serde(default)]
        session_watermarks: BTreeMap<String, i64>,
        turns_scanned: i64,
        proposals_created: i64,
        notes: String,
        started_at: String,
        completed_at: Option<String>,
    },
    ScopeMerged {
        from_scope: String,
        to_scope: String,
        timestamp: String,
    },
    DailyNoteUpsert {
        date: String, // YYYY-MM-DD (local calendar date)
        headline: String,
        summary: String,
        user_notes: String,
        #[serde(default)]
        highlights: Vec<String>,
        #[serde(default)]
        tags: Vec<String>,
        timestamp: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actor_ref_default_values() {
        let actor = ActorRef::default();
        assert_eq!(actor.kind, "system");
        assert_eq!(actor.client, "daemon");
        assert!(actor.session_id.is_none());

        // Legacy WorkstreamUpsert JSON without `cautions` deserializes cleanly to empty Vec and omits empty `cautions` on re-serialize
        let legacy = r#"{"op":"workstream_upsert","data":{"id":"ws1","slug":"s","title":"T","status":"active","goal":"","current_state":"","repo_refs":[],"canvas_layout":{},"timestamp":"2026-01-21T00:00:00Z"}}"#;
        let parsed: OpPayload = serde_json::from_str(legacy).unwrap();
        let reserialized = serde_json::to_value(&parsed).unwrap();
        assert_eq!(reserialized["op"], "workstream_upsert");
        assert!(reserialized["data"].get("cautions").is_none());
    }
}
