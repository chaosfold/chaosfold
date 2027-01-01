//! Workstream DTOs, outcome types, and write critical-section witness (`Step A2`).

use crate::common::{CallerReadCap, ScopeAuthoritySource};
use kernel_core::models::{SessionRecord, Workstream};
use kernel_core::scope::ScopeFilter;
use kernel_store::store::WorkstreamRefMeta;
use serde::Deserialize;
use serde_json::Value;
use std::marker::PhantomData;

/// Marker trait for a held space-level workstream/todo write-lock guard.
///
/// Only explicit space-level write-lock guards implement this trait, preventing accidental
/// fabrication of `WorkstreamWritePermit` from arbitrary local values (`P3-01`).
pub trait WorkstreamWriteLockGuard {}

/// Zero-cost witness token proving the caller holds the space-level workstream/todo write lock
/// (or is running serialized in direct in-memory tests).
///
/// Tie `'a` to the `ws_write_lock` guard so the permit cannot outlive the locked critical section.
#[derive(Clone, Copy)]
pub struct WorkstreamWritePermit<'a>(PhantomData<&'a ()>);

impl<'a> WorkstreamWritePermit<'a> {
    pub fn from_guard<G: WorkstreamWriteLockGuard>(_guard: &'a G) -> Self {
        Self(PhantomData)
    }
}

#[derive(Clone, Default, Deserialize)]
pub struct WorkstreamManageBody {
    pub action: String, // status | get | dag | list | create | bind | update | pin | unpin | add_ref | search_refs | get_ref | compact
    pub slug: Option<String>,
    pub title: Option<String>,
    pub goal: Option<String>,
    pub current_state: Option<String>,
    pub cautions: Option<Vec<String>>,
    #[serde(default)]
    pub add_cautions: Vec<String>,
    #[serde(default)]
    pub remove_cautions: Vec<String>,
    pub decisions: Option<Vec<String>>,
    pub blockers: Option<Vec<String>>,
    pub open_questions: Option<Vec<String>>,
    pub next_steps: Option<Vec<String>>,
    pub touched_files: Option<Vec<String>>,
    pub status: Option<String>,
    pub stage: Option<String>,
    #[serde(default)]
    pub pinned: Option<bool>,
    #[serde(default, alias = "parent", alias = "parent_workstream_id")]
    pub parent_workstream: Option<String>,
    #[serde(default, alias = "parent_todo")]
    pub parent_todo_id: Option<String>,
    pub depends_on: Option<Vec<String>>,
    #[serde(default)]
    pub add_depends_on: Vec<String>,
    #[serde(default)]
    pub remove_depends_on: Vec<String>,
    #[serde(default)]
    pub linked_assets: Option<Vec<String>>,
    #[serde(default)]
    pub add_assets: Vec<String>,
    #[serde(default)]
    pub remove_assets: Vec<String>,
    #[serde(default)]
    pub cancel_open_todos: bool,
    #[serde(default)]
    pub complete_open_todos: bool,
    pub canvas_layout: Option<Value>,
    pub ref_name: Option<String>,
    pub ref_description: Option<String>,
    pub ref_content: Option<String>,
    pub query: Option<String>,
    pub scope: Option<String>,
    pub cwd: Option<String>,
    pub expected_revision: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WorkstreamActionContext {
    pub source: ScopeAuthoritySource,
    pub active_scope: String,
    pub ambient_cap: CallerReadCap,
    pub read_cap: CallerReadCap,
    pub scope_filter: ScopeFilter,
    pub effective_cwd: Option<String>,
    pub sid: String,
    pub explicit_sid: bool,
    pub sess: Option<SessionRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedTodo {
    pub id: String,
    pub workstream_id: Option<String>,
    pub revision: String,
}

#[derive(Debug, Clone)]
pub struct WorkstreamWriteResult {
    pub ws_id: String,
    pub workstream: Option<Workstream>,
    pub session_id: String,
    pub parent_workstream_id: Option<String>,
    pub previous_parent_workstream_id: Option<String>,
    pub changed_todos: Vec<ChangedTodo>,
    pub completed_todos_count: usize,
    pub cancelled_todos_count: usize,
    pub migrated_todos_count: usize,
    pub synced_parent_todo: Option<String>,
    pub unblocked_workstreams: Vec<String>,
    pub parent_all_children_done: bool,
    pub next_hint: Option<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct WorkstreamRefWriteResult {
    pub ws_id: String,
    pub workstream: Option<Workstream>,
    pub refs: Vec<WorkstreamRefMeta>,
    pub refs_total: usize,
    pub warnings: Vec<String>,
    pub changed: bool,
}

#[derive(Debug, Clone)]
pub struct WorkstreamBindResult {
    pub session_id: String,
    pub workstream: Workstream,
    pub pending_corrections: Vec<Value>,
    pub refs: Vec<WorkstreamRefMeta>,
    pub refs_total: usize,
}
