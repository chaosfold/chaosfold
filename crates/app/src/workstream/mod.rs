//! Workstream application domain (`L1-application`, `Step A2`).

pub mod context;
pub mod dag;
pub mod dto;
pub mod linked_assets;
pub mod ops;
pub mod refs;
pub mod swimlane;
pub mod upsert;

pub use context::{
    bind_workstream_session, compute_status_drift_warnings, resolve_bound_and_cwd_hint,
    resolve_status_hint, resolve_workstream_action_ctx,
};
pub use dto::{
    WorkstreamActionContext, WorkstreamBindResult, WorkstreamManageBody, WorkstreamRefWriteResult,
    WorkstreamWriteLockGuard, WorkstreamWritePermit, WorkstreamWriteResult,
};
pub use linked_assets::{
    collect_workstream_caution_lines, pending_correction_summaries,
    resolve_workstream_linked_assets,
};
pub use ops::build_ws_cautions_update_op;
pub use refs::add_ref_or_compact_workstream;
pub use swimlane::{
    build_workstream_swimlane, SwimlaneActivitySegment, SwimlaneLane, SwimlaneMarker, SwimlaneSpan,
    SwimlaneStageTotal, SwimlaneSummary, WorkstreamSwimlane, STAGE_TRANSITION_KIND,
};
pub use upsert::upsert_workstream;
