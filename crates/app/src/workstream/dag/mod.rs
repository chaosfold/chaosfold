//! Acyclic workstream DAG projection, readiness, roadmap, and validation helpers.

mod queries;
mod readiness;
mod roadmap;
mod validate;

pub use queries::{
    check_parent_all_children_done, count_unfinished_children, find_newly_unblocked_dependents,
    format_session_start_dag_lines, list_ready_planned_children_for_masters,
};
pub use readiness::derive_readiness;
pub use roadmap::{build_roadmap_context, build_roadmap_context_scoped, WorkstreamRoadmapContext};
pub use validate::resolve_and_validate_dag_refs;
