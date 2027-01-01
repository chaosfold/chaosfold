//! Workstream application domain (`L1-application`, `Step A2`).

pub mod activity_summary;
pub mod context;
pub mod dag;
pub mod dto;
pub mod linked_assets;
pub mod ops;
pub mod refs;
pub mod upsert;

pub use activity_summary::{
    build_workstream_activity_summary, build_workstream_activity_summary_from_parts,
    WorkstreamActivitySummary,
};
pub use context::{
    bind_workstream_session, compute_status_drift_warnings, resolve_bound_and_cwd_hint,
    resolve_status_hint, resolve_workstream_action_ctx, resolve_workstream_action_ctx_from_cap,
};
pub use dto::{
    ChangedTodo, WorkstreamActionContext, WorkstreamBindResult, WorkstreamManageBody,
    WorkstreamRefWriteResult, WorkstreamWriteLockGuard, WorkstreamWritePermit,
    WorkstreamWriteResult,
};
pub use linked_assets::{
    collect_workstream_caution_lines, pending_correction_summaries,
    pending_correction_summaries_scoped, resolve_workstream_linked_assets,
    resolve_workstream_linked_assets_scoped,
};
pub use ops::build_ws_cautions_update_op;
pub use refs::add_ref_or_compact_workstream;
pub use upsert::upsert_workstream;
