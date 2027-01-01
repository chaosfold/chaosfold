use crate::handlers::{workstream_matches_cwd, DaemonRequestContext};
use crate::state::AppState;
use kernel_core::models::Workstream;
use kernel_core::scope::ScopeFilter;

pub use kernel_app::dataset::{parse_data_uri, ParsedDataUri};

pub(crate) fn resolve_context_workstream(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    explicit_ws: Option<&str>,
    active_scope: &str,
    scope_filter: &ScopeFilter,
) -> Option<Workstream> {
    if let Some(w) = explicit_ws.map(str::trim).filter(|s| !s.is_empty()) {
        return state.store.get_workstream_by_id_or_slug(w).ok().flatten();
    }
    let cwd = req_ctx.cwd();
    let (sid, explicit_sid) = req_ctx.resolve_effective_session_id(state, cwd, active_scope);
    let sess = state.store.get_session(&sid).ok().flatten();
    if let Some(bound) = sess
        .as_ref()
        .and_then(|s| s.bound_workstream_id.as_deref())
        .and_then(|id| state.store.get_workstream_by_id_or_slug(id).ok().flatten())
        .filter(|w| scope_filter.matches(&w.scope_id))
        .filter(|w| explicit_sid || workstream_matches_cwd(w, cwd))
    {
        return Some(bound);
    }
    cwd.and_then(|d| {
        state
            .store
            .get_cwd_hint_workstream(d)
            .ok()
            .flatten()
            .filter(|w| scope_filter.matches(&w.scope_id))
    })
}
