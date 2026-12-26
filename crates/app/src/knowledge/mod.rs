//! HTTP-free Knowledge domain application services (`memory`, `rebalance`, `learning`, `daily`).
//!
//! Sole application-layer write boundary for `OpPayload::MemoryUpsert`,
//! `OpPayload::LearningUpdateStatus`, and `OpPayload::DailyNoteUpsert`.
//! Unidirectional module DAG: `knowledge -> common` (zero cycles).

pub mod daily;
pub mod dto;
pub mod learning;
pub mod memory_ops;
pub mod rebalance;
pub mod scope_root;
pub mod upsert;

pub use daily::upsert_daily_note;
pub use dto::{
    ArchiveLearningsBatchInput, ArchiveLearningsBatchOutcome, CaptureLearningInput,
    CaptureLearningOutcome, EdgeInput, RebalanceGroupInput, RebalanceMemoriesInput,
    RebalanceMemoriesOutcome, UpdateLearningStatusInput, UpdateLearningStatusOutcome,
    UpsertDailyNoteInput, UpsertDailyNoteOutcome, UpsertMemoryConnectivity, UpsertMemoryInput,
    UpsertMemoryOutcome,
};
pub use learning::{
    archive_learnings_batch, build_conditional_learning_status_op, capture_learning,
    parse_archive_before_cutoff, update_learning_status,
};
pub use memory_ops::{
    build_memory_upsert_op, build_reflection_promote_or_merge_op, build_reflection_promote_scope_op,
    build_reflection_prune_op, build_reflection_supersede_op,
    build_reflection_update_description_op, push_canonical_edge_add,
    resolve_canonical_edge_endpoint, MemoryUpsertSpec, MemoryWriteIntent,
};
pub use rebalance::rebalance_memories;
pub use scope_root::{
    candidate_free_root_key, deterministic_root_key_for_scope, ensure_scope_root_ops,
    find_existing_scope_root,
};
pub use upsert::upsert_memory;
