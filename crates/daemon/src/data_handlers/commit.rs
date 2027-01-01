use crate::handlers::DaemonRequestContext;
use crate::state::AppState;
use crate::view_handlers::apply_post_commit_view_status_updates;
use kernel_app::dataset::LocalViewRunStatusUpdate;

pub(super) struct PostCommitDataPutEffects {
    pub candidate_paths: Vec<String>,
    pub unlinked_datasets: Vec<String>,
    pub emit_targets: Vec<(String, Option<String>)>,
    pub first_ws_id: Option<String>,
    pub local_view_status_updates: Vec<LocalViewRunStatusUpdate>,
}

/// Apply daemon-owned post-commit side effects (candidate indexing, session tracking,
/// SSE broadcast, and cached view status updates) after `kernel-app` commits durable ops.
pub(super) fn finalize_committed_data_puts(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    effects: PostCommitDataPutEffects,
) {
    for path in &effects.candidate_paths {
        let _ = state.store.mark_candidates_indexed_for_source(path);
    }
    req_ctx.mark_persisted(state);
    if !effects.unlinked_datasets.is_empty() {
        let _ = state.store.record_session_unlinked_datasets(
            req_ctx.session_id(),
            req_ctx.cwd(),
            &effects.unlinked_datasets,
        );
    }
    for (asset_id, ws_id) in &effects.emit_targets {
        state.emit("asset_registered", asset_id, ws_id.clone(), None);
    }
    apply_post_commit_view_status_updates(
        state,
        effects.first_ws_id,
        effects.local_view_status_updates,
    );
}
