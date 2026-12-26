//! Immutable `stage_transition` TimelineEvent builders (zero OpLog schema changes).

use super::intervals::{default_stage_for_status, effective_ws_status, normalize_stage_label};
use kernel_core::models::{new_ulid, Workstream};
use kernel_core::ops::OpPayload;
use serde_json::{json, Value};

/// Canonical `TimelineEvent.kind` emitted on real workstream/todo stage & status transitions.
pub const STAGE_TRANSITION_KIND: &str = "stage_transition";

pub struct WsTransitionSpec<'a> {
    pub ws_id: &'a str,
    pub slug: &'a str,
    pub prev: &'a Workstream,
    pub next_status: &'a str,
    pub next_stage: Option<&'a str>,
    pub next_blocked: bool,
    pub now_ts: &'a str,
}

pub struct TodoTransitionSpec<'a> {
    pub todo_id: &'a str,
    pub ws_id: &'a str,
    pub title: &'a str,
    pub prev_status: &'a str,
    pub next_status: &'a str,
    pub now_ts: &'a str,
}

pub fn extract_ws_stage(provenance: &Value) -> Option<String> {
    kernel_core::models::extract_ws_stage(provenance)
}

pub fn write_ws_stage_provenance(provenance: &mut Value, stage: Option<&str>) {
    let Some(stage_raw) = stage else {
        return;
    };
    let clean = normalize_stage_label(stage_raw);
    if !provenance.is_object() {
        *provenance = json!({});
    }
    if let Some(obj) = provenance.as_object_mut() {
        if clean.is_empty() {
            obj.remove("stage");
        } else {
            obj.insert("stage".into(), json!(clean));
        }
    }
}

fn truncate_title_preview(title: &str) -> String {
    let trimmed = title.trim();
    if trimmed.chars().count() <= 48 {
        trimmed.to_string()
    } else {
        format!("{}…", trimmed.chars().take(47).collect::<String>())
    }
}

/// Emit an immutable `TimelineAppend` (`kind = "stage_transition"`) whenever an existing
/// workstream changes status, explicit stage, or blocked state. Never emits on initial creation.
pub fn build_ws_transition_op(spec: WsTransitionSpec<'_>) -> Option<OpPayload> {
    let prev_blocked = !spec.prev.blockers.is_empty();
    let prev_eff = effective_ws_status(&spec.prev.status, prev_blocked);
    let next_eff = effective_ws_status(spec.next_status, spec.next_blocked);
    let prev_stage = extract_ws_stage(&spec.prev.provenance).unwrap_or_default();
    let next_stage_clean = spec.next_stage.map(normalize_stage_label).unwrap_or_default();

    let status_changed = prev_eff != next_eff;
    let stage_changed = !next_stage_clean.is_empty() && prev_stage != next_stage_clean;
    if !status_changed && !stage_changed {
        return None;
    }

    let stage_label = if !next_stage_clean.is_empty() {
        next_stage_clean
    } else if !prev_stage.is_empty() && next_eff == "active" {
        prev_stage.clone()
    } else {
        default_stage_for_status(&next_eff)
    };
    let from_stage_val = if prev_stage.is_empty() {
        Value::Null
    } else {
        json!(prev_stage)
    };
    let summary = if stage_changed && status_changed {
        format!("Stage → {} ({} → {})", stage_label, prev_eff, next_eff)
    } else if stage_changed {
        format!("Stage → {}", stage_label)
    } else {
        format!("Status: {} → {}", prev_eff, next_eff)
    };

    Some(OpPayload::TimelineAppend {
        id: format!("tml_{}", new_ulid()),
        timestamp: spec.now_ts.to_string(),
        workstream_id: Some(spec.ws_id.to_string()),
        todo_id: None,
        kind: STAGE_TRANSITION_KIND.to_string(),
        summary,
        details: String::new(),
        files: Vec::new(),
        commit_sha: String::new(),
        metadata: json!({
            "entity": "workstream",
            "lane": spec.slug,
            "from_stage": from_stage_val,
            "stage": stage_label,
            "from_status": prev_eff,
            "to_status": next_eff,
            "blocked": spec.next_blocked,
        }),
    })
}

/// Emit an immutable `TimelineAppend` (`kind = "stage_transition"`) whenever an existing
/// workstream-linked todo changes status (e.g. `inbox -> in_progress -> blocked -> done`).
pub fn build_todo_transition_op(spec: TodoTransitionSpec<'_>) -> Option<OpPayload> {
    if spec.prev_status == spec.next_status {
        return None;
    }
    let stage_label = default_stage_for_status(spec.next_status);
    Some(OpPayload::TimelineAppend {
        id: format!("tml_{}", new_ulid()),
        timestamp: spec.now_ts.to_string(),
        workstream_id: Some(spec.ws_id.to_string()),
        todo_id: Some(spec.todo_id.to_string()),
        kind: STAGE_TRANSITION_KIND.to_string(),
        summary: format!(
            "Todo: {} → {} ({})",
            spec.prev_status,
            spec.next_status,
            truncate_title_preview(spec.title)
        ),
        details: String::new(),
        files: Vec::new(),
        commit_sha: String::new(),
        metadata: json!({
            "entity": "todo",
            "todo_id": spec.todo_id,
            "stage": stage_label,
            "from_status": spec.prev_status,
            "to_status": spec.next_status,
        }),
    })
}
