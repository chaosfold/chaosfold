//! HTTP-free DTOs for the Knowledge domain (`memory`, `rebalance`, `learning`, `daily`).

use kernel_core::models::{DailyNote, LearningRecord, MemoryRecord};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Deserialize)]
pub struct EdgeInput {
    pub kind: String,
    pub dst: String,
}

#[derive(Debug, Clone, Default)]
pub struct UpsertMemoryInput {
    pub key: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub body: Option<String>,
    pub layer: Option<String>,
    pub status: Option<String>,
    pub is_init: Option<bool>,
    pub freshness_profile: Option<String>,
    pub pattern_key: Option<String>,
    pub add_edges: Vec<EdgeInput>,
    pub remove_edges: Vec<EdgeInput>,
    pub add_parents: Vec<String>,
    pub add_load_next: Vec<String>,
    pub add_related: Vec<String>,
    pub add_aliases: Vec<String>,
    pub remove_aliases: Vec<String>,
    pub add_tags: Vec<String>,
    pub remove_tags: Vec<String>,
    pub add_related_files: Vec<String>,
    pub remove_related_files: Vec<String>,
    pub add_related_symbols: Vec<String>,
    pub source_learning_ids: Vec<String>,
    pub promote_learning_ids: Vec<String>,
    /// Server-side learning-promotion merge intent (`S7_01`): preserves existing title/description
    /// and appends a dated section to `existing.body` via `merge_promoted_memory_fields`. Requires
    /// an explicit `expected_revision` (`""` for confirmed absence) and eligible `promote_learning_ids`.
    pub promote_append: bool,
    pub scope_id: Option<String>,
    pub expected_revision: Option<String>,
    pub resolve_conflicts: bool,
}

#[derive(Debug, Clone)]
pub struct UpsertMemoryConnectivity {
    pub reachable_from_init: bool,
    pub warning: Option<String>,
    pub suggested_init_roots: Vec<String>,
    pub rehomed_parents: Vec<Value>,
    pub parents: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct UpsertMemoryOutcome {
    pub id: String,
    pub key: String,
    pub revision: Option<String>,
    pub is_active_status: bool,
    pub memory: Option<MemoryRecord>,
    pub graph_connectivity: UpsertMemoryConnectivity,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RebalanceGroupInput {
    pub router_key: String,
    pub parent_root_key: String,
    pub title: String,
    pub description: String,
    #[serde(default)]
    pub member_keys: Vec<String>,
    #[serde(default)]
    pub supersede_pairs: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default)]
pub struct RebalanceMemoriesInput {
    pub dry_run: bool,
    pub scope: Option<String>,
    pub groups: Vec<RebalanceGroupInput>,
}

#[derive(Debug, Clone)]
pub enum RebalanceMemoriesOutcome {
    ApplyPlan {
        active_scope: String,
        dry_run: bool,
        routers_upserted: Vec<String>,
        members_moved: usize,
        supersedes_added: usize,
        ops_count: usize,
    },
    Flatten {
        active_scope: String,
        dry_run: bool,
        promoted_routers: Vec<String>,
        demoted_inits: Vec<String>,
        rehomed_edges: usize,
        ops_count: usize,
    },
}

#[derive(Debug, Clone, Default)]
pub struct CaptureLearningInput {
    pub summary: String,
    pub details: String,
    pub why_reusable: String,
    pub learning_type: String,
    pub pattern_key: String,
    pub suggested_targets: Vec<String>,
    pub related_files: Vec<String>,
    pub workstream_id: Option<String>,
    pub scope_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CaptureLearningOutcome {
    pub id: String,
    pub status: String,
    pub workstream_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct UpdateLearningStatusInput {
    pub status: String,
    pub promoted_memory_ids: Vec<String>,
    pub expected_revision: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UpdateLearningStatusOutcome {
    pub id: String,
    pub status: String,
    pub changed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ArchiveLearningsBatchInput {
    pub ids: Vec<String>,
    pub learning_type: Option<String>,
    pub before: Option<String>,
    pub dl_prefix: Option<String>,
    pub status: Option<String>,
    pub scope: Option<String>,
    pub dry_run: bool,
}

#[derive(Debug, Clone)]
pub enum ArchiveLearningsBatchOutcome {
    DryRun {
        matched: Vec<LearningRecord>,
        before_cutoff: Option<String>,
    },
    Archived {
        matched_count: usize,
        archived_ids: Vec<String>,
        before_cutoff: Option<String>,
    },
}

#[derive(Debug, Clone, Default)]
pub struct UpsertDailyNoteInput {
    pub headline: Option<String>,
    pub summary: Option<String>,
    pub user_notes: Option<String>,
    pub highlights: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    pub scope_id: Option<String>,
    pub tz_offset: Option<i32>,
    pub expected_revision: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UpsertDailyNoteOutcome {
    pub date: String,
    pub note: Option<DailyNote>,
}
