mod commit;
mod gather;
mod prepare;

use crate::state::AppState;
use anyhow::Result;
use kernel_core::models::{now_utc_rfc3339, DreamRun};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use commit::{abort_dream, complete_dream};
pub use prepare::prepare_dream;

pub const ALLOWED_PROPOSAL_KINDS: &[&str] = &[
    "add_alias",
    "add_edge",
    "update_description",
    "promote_learning",
    "merge_memory",
    "fix_stale",
    "supersede_memory",
    "prune_memory",
    "promote_scope",
    "update_ws_cautions",
    "archive_learning",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DreamStatusReport {
    pub undreamed_sessions: usize,
    #[serde(default)]
    pub remote_unhydrated_sessions: usize,
    pub undreamed_turns: usize,
    pub undreamed_signal_turns: usize,
    pub recommended: bool,
    pub recommendation_reason: String,
    pub active_lease: Option<DreamRun>,
    pub last_completed_run: Option<DreamRun>,
    pub recent_runs: Vec<DreamRun>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DreamProposalInput {
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub rationale: String,
    pub target_memory_key: String,
    #[serde(default)]
    pub payload: Value,
    #[serde(default)]
    pub source_trace_ids: Vec<String>,
    #[serde(default)]
    pub source_learning_ids: Vec<String>,
    #[serde(default)]
    pub source_turn_refs: Vec<String>,
}

fn compute_dream_recommendation(
    has_active_lease: bool,
    undreamed_sessions: usize,
    undreamed_signal_turns: usize,
    min_sessions: usize,
    min_signal_turns: usize,
) -> (bool, String) {
    if has_active_lease {
        (false, "a dream run is currently in progress".to_string())
    } else if undreamed_sessions >= min_sessions {
        (
            true,
            format!(
                "{} undreamed conversation session(s) >= threshold {}",
                undreamed_sessions, min_sessions
            ),
        )
    } else if undreamed_signal_turns >= min_signal_turns {
        (
            true,
            format!(
                "{} undreamed high-signal user turn(s) >= threshold {}",
                undreamed_signal_turns, min_signal_turns
            ),
        )
    } else {
        (
            false,
            format!(
                "below threshold ({} sessions / {} signal turns)",
                undreamed_sessions, undreamed_signal_turns
            ),
        )
    }
}

pub fn dream_status(state: &AppState) -> Result<DreamStatusReport> {
    let now = now_utc_rfc3339();
    let live_cfg = state.store.live_config();
    let cfg = &live_cfg.dream;

    let (undreamed_list, _) =
        state
            .store
            .list_transcript_sessions(None, None, true, 200, 0)?;
    let mut undreamed_sessions = 0usize;
    let mut remote_unhydrated_sessions = 0usize;
    let mut undreamed_turns = 0usize;
    for s in &undreamed_list {
        let (local_count, max_local_turn) =
            state.store.local_indexed_turn_stats(&s.session_id)?;
        if local_count > 0 && max_local_turn > s.dreamed_up_to_turn {
            undreamed_sessions += 1;
            undreamed_turns += (max_local_turn - s.dreamed_up_to_turn).max(0) as usize;
        } else {
            remote_unhydrated_sessions += 1;
        }
    }
    let undreamed_signal_turns = state.store.list_undreamed_turns(true, 500)?.len();

    let active_lease = state.store.get_active_dream_lease(&now)?;
    let recent_runs = state.store.list_dream_runs(10)?;
    let last_completed_run = recent_runs
        .iter()
        .find(|r| r.status == "completed")
        .cloned();
    let (recommended, recommendation_reason) = compute_dream_recommendation(
        active_lease.is_some(),
        undreamed_sessions,
        undreamed_signal_turns,
        cfg.nudge_min_sessions,
        cfg.nudge_min_signal_turns,
    );

    Ok(DreamStatusReport {
        undreamed_sessions,
        remote_unhydrated_sessions,
        undreamed_turns,
        undreamed_signal_turns,
        recommended,
        recommendation_reason,
        active_lease,
        last_completed_run,
        recent_runs,
    })
}
