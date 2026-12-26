//! Shared HTTP-free application primitives (`common/`).

pub mod cas;
pub mod error;
pub mod guard;
pub mod request;

pub use cas::commit_with_implicit_cas;
pub use error::ControlPlaneError;
pub use guard::{
    guard_fields_mut, guard_json_value, guard_mut, guard_opt_mut, guard_opt_vec_mut, guard_text,
    guard_vec_mut, GuardError,
};
pub use request::{
    canonicalize_existing_cwd, count_numeric_markdown_table_rows, resolve_effective_session_id,
    resolve_optional_workstream_id, resolve_read_scope, session_bound_workstream_id,
    validate_safe_path_segment, workstream_matches_cwd, RequestFacts,
};
