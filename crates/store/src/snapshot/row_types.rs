use super::types::{
    ActivationCitationDaysBlockSnapRow, ActivationPulseSnapRow, ActivationTraceFeedbackSnapRow,
    ActivationTraceTargetSnapRow, MemoryActivationSnapRow, MemoryContentVersionSnapRow,
    MemoryEdgeSnapRow, MemoryIdAliasSnapRow, MemoryRetiredDotsBlockSnapRow, MemorySetItemSnapRow,
    MemorySnapRow, TodoSnapRow, WorkstreamIdAliasSnapRow, WorkstreamRefSnapRow, WorkstreamSnapRow,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearningSnapRow {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub raw_scope_id: String,
    #[serde(default)]
    pub external_dl_id: Option<String>,
    pub timestamp: String,
    #[serde(default)]
    pub source_workstream_id: Option<String>,
    #[serde(default)]
    pub source_slug: String,
    #[serde(default)]
    pub source_sections: String,
    #[serde(default)]
    pub learning_type: String,
    #[serde(default)]
    pub pattern_key: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub details: String,
    #[serde(default)]
    pub why_reusable: String,
    #[serde(default)]
    pub suggested_targets_json: String,
    #[serde(default)]
    pub related_files_json: String,
    #[serde(default)]
    pub see_also: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub promoted_memory_ids_json: String,
    #[serde(default)]
    pub hlc_sort: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineEventSnapRow {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub raw_scope_id: String,
    pub timestamp: String,
    #[serde(default)]
    pub workstream_id: Option<String>,
    #[serde(default)]
    pub todo_id: Option<String>,
    pub kind: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub details: String,
    #[serde(default)]
    pub files_json: String,
    #[serde(default)]
    pub commit_sha: String,
    #[serde(default)]
    pub metadata_json: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetSnapRow {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub raw_scope_id: String,
    pub uri: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub kind: String,
    pub storage_mode: String,
    #[serde(default)]
    pub source_url: String,
    #[serde(default)]
    pub mount_name: String,
    #[serde(default)]
    pub remote_prefix: String,
    #[serde(default)]
    pub local_blob_sha256: String,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default)]
    pub byte_size: i64,
    #[serde(default)]
    pub object_count: i64,
    #[serde(default)]
    pub etag: String,
    #[serde(default)]
    pub schema_json: String,
    #[serde(default)]
    pub descriptor_json: String,
    #[serde(default)]
    pub current_version: String,
    #[serde(default)]
    pub tags_json: String,
    #[serde(default)]
    pub derived_from_json: String,
    #[serde(default)]
    pub provenance_json: String,
    #[serde(default)]
    pub verification_status: String,
    pub revision: String,
    #[serde(default)]
    pub version_rank: i64,
    #[serde(default)]
    pub hlc_sort: String,
    #[serde(default)]
    pub winner_op_id: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub deleted: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetIdAliasSnapRow {
    pub alias_id: String,
    pub canonical_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearningIdAliasSnapRow {
    pub alias_id: String,
    pub canonical_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScopeRedirectSnapRow {
    pub from_scope: String,
    pub to_scope: String,
    pub hlc_sort: String,
    #[serde(default)]
    pub source_op_id: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityTombstoneSnapRow {
    pub entity_kind: String,
    pub entity_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub natural_key: String,
    pub hlc_sort: String,
    #[serde(default)]
    pub source_op_id: String,
    #[serde(default)]
    pub terminal_status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pruned_through_hlc: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub payload_json: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecipeSnapRow {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub raw_scope_id: String,
    pub uri: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub tier: String,
    #[serde(default)]
    pub version: i64,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub input_assets_json: String,
    #[serde(default)]
    pub output_asset: String,
    #[serde(default)]
    pub assertions_json: String,
    #[serde(default)]
    pub provenance_json: String,
    #[serde(default)]
    pub verification_status: String,
    pub revision: String,
    #[serde(default)]
    pub hlc_sort: String,
    #[serde(default)]
    pub winner_op_id: String,
    pub updated_at: String,
    #[serde(default)]
    pub deleted: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalRunSnapRow {
    pub run_id: String,
    pub case_id: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub raw_scope_id: String,
    pub verdict: String,
    #[serde(default)]
    pub trace_id: String,
    #[serde(default)]
    pub summary_json: String,
    pub ran_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalCaseSnapRow {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub raw_scope_id: String,
    pub case_id: String,
    #[serde(default)]
    pub suite: String,
    #[serde(default)]
    pub case_type: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub active_answer_id: String,
    #[serde(default)]
    pub current_answer_json: String,
    #[serde(default)]
    pub answer_history_json: String,
    #[serde(default)]
    pub evidence_json: String,
    #[serde(default)]
    pub diagnostics_json: String,
    #[serde(default)]
    pub tags_json: String,
    #[serde(default)]
    pub hlc_sort: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecallTraceSnapRow {
    pub trace_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub steps_json: String,
    #[serde(default)]
    pub outcome: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub missing_target: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReflectionProposalSnapRow {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub raw_scope_id: String,
    pub kind: String,
    #[serde(default)]
    pub status: String,
    pub title: String,
    #[serde(default)]
    pub rationale: String,
    #[serde(default)]
    pub target_memory_key: String,
    #[serde(default)]
    pub payload_json: String,
    #[serde(default)]
    pub source_trace_ids_json: String,
    #[serde(default)]
    pub source_learning_ids_json: String,
    #[serde(default)]
    pub source_turn_refs_json: String,
    #[serde(default)]
    pub dream_run_id: Option<String>,
    pub created_at: String,
    #[serde(default)]
    pub resolved_at: Option<String>,
    #[serde(default)]
    pub hlc_sort: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptSessionSnapRow {
    pub session_id: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub raw_scope_id: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub repo_root: String,
    #[serde(default)]
    pub workstream_id: Option<String>,
    #[serde(default)]
    pub turn_count: i64,
    #[serde(default)]
    pub user_turn_count: i64,
    #[serde(default)]
    pub signal_count: i64,
    #[serde(default)]
    pub dreamed_up_to_turn: i64,
    #[serde(default)]
    pub first_ts: String,
    #[serde(default)]
    pub last_ts: String,
    #[serde(default)]
    pub purged: i64,
}

fn deserialize_required_opt_string<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptChunkSnapRow {
    pub chunk_id: String,
    pub session_id: String,
    pub blob_rel_path: String,
    pub blake3_hash: String,
    pub start_turn_index: i64,
    pub end_turn_index: i64,
    pub turn_count: i64,
    #[serde(default)]
    pub user_turn_count: i64,
    #[serde(default)]
    pub signal_count: i64,
    #[serde(deserialize_with = "deserialize_required_opt_string")]
    pub raw_workstream_id: Option<String>,
    pub user_turn_bitmap: String,
    pub signal_turn_bitmap: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptRemoteObjectSnapRow {
    pub destination_id: String,
    pub remote_key: String,
    pub session_id: String,
    pub chunk_id: String,
    #[serde(default)]
    pub blake3_hash: String,
    #[serde(default)]
    pub encrypted: i64,
    #[serde(default)]
    pub deleted: i64,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub key_fingerprint: String,
    #[serde(default)]
    pub updated_at: String,
}

fn default_empty_json_obj() -> String {
    "{}".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DreamRunSnapRow {
    pub run_id: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub raw_scope_id: String,
    pub mode: String,
    pub status: String,
    pub executor: String,
    #[serde(default)]
    pub lease_expires_at: String,
    #[serde(default)]
    pub sessions_covered_json: String,
    #[serde(default = "default_empty_json_obj")]
    pub session_watermarks_json: String,
    #[serde(default)]
    pub turns_scanned: i64,
    #[serde(default)]
    pub proposals_created: i64,
    #[serde(default)]
    pub notes: String,
    pub started_at: String,
    #[serde(default)]
    pub completed_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyNoteSnapRow {
    pub date: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub raw_scope_id: String,
    #[serde(default)]
    pub headline: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub user_notes: String,
    #[serde(default)]
    pub highlights_json: String,
    #[serde(default)]
    pub tags_json: String,
    pub revision: String,
    pub hlc_sort: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", content = "d", rename_all = "snake_case")]
pub enum SnapshotRecord {
    Workstream(WorkstreamSnapRow),
    WorkstreamIdAlias(WorkstreamIdAliasSnapRow),
    WorkstreamRef(WorkstreamRefSnapRow),
    Todo(TodoSnapRow),
    Memory(MemorySnapRow),
    MemoryContentVersion(MemoryContentVersionSnapRow),
    MemoryRetiredDotsBlock(MemoryRetiredDotsBlockSnapRow),
    MemoryIdAlias(MemoryIdAliasSnapRow),
    MemoryEdge(MemoryEdgeSnapRow),
    MemorySetItem(MemorySetItemSnapRow),
    MemoryActivation(MemoryActivationSnapRow),
    ActivationCitationDaysBlock(ActivationCitationDaysBlockSnapRow),
    ActivationPulse(ActivationPulseSnapRow),
    ActivationTraceTarget(ActivationTraceTargetSnapRow),
    ActivationTraceFeedback(ActivationTraceFeedbackSnapRow),
    Learning(LearningSnapRow),
    LearningIdAlias(LearningIdAliasSnapRow),
    TimelineEvent(TimelineEventSnapRow),
    Asset(AssetSnapRow),
    AssetIdAlias(AssetIdAliasSnapRow),
    ScopeRedirect(ScopeRedirectSnapRow),
    EntityTombstone(EntityTombstoneSnapRow),
    Recipe(RecipeSnapRow),
    EvalCase(EvalCaseSnapRow),
    EvalRun(EvalRunSnapRow),
    RecallTrace(RecallTraceSnapRow),
    ReflectionProposal(ReflectionProposalSnapRow),
    TranscriptSession(TranscriptSessionSnapRow),
    TranscriptChunk(TranscriptChunkSnapRow),
    TranscriptRemoteObject(TranscriptRemoteObjectSnapRow),
    DreamRun(DreamRunSnapRow),
    DailyNote(DailyNoteSnapRow),
}
