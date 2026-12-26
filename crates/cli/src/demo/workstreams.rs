use anyhow::Result;
use kernel_core::models::write_ws_dag_provenance;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::{Store, TranscriptIngestInput};
use serde_json::{json, Value};

use super::clock::DemoClock;
use super::fixtures::{
    parse_fixture, DemoSessionSpec, DemoSessionTurnSpec, StageTransitionSpec, TimelineSpec,
    TodoSpec, WorkstreamRefSpec, WorkstreamSpec, SESSIONS_JSON, STAGE_TRANSITIONS_JSON,
    TIMELINE_JSON, TODOS_JSON, WORKSTREAMS_JSON, WORKSTREAM_REFS_JSON,
};

fn build_workstream_provenance(spec: &WorkstreamSpec) -> Value {
    let mut prov = if spec.pinned {
        json!({ "demo": true, "pinned": true })
    } else {
        json!({ "demo": true })
    };
    if let Some(stage) = spec.stage.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(obj) = prov.as_object_mut() {
            obj.insert("stage".into(), json!(stage));
        }
    }
    if let (Some(parent_id), Some(parent_todo_id)) = (&spec.parent_id, &spec.parent_todo_id) {
        write_ws_dag_provenance(
            &mut prov,
            Some(parent_id),
            Some(parent_todo_id),
            &spec.depends_on,
        );
    }
    prov
}

fn build_workstream_op(spec: &WorkstreamSpec, timestamp: String) -> OpPayload {
    let provenance = build_workstream_provenance(spec);
    OpPayload::WorkstreamUpsert {
        id: spec.id.clone(),
        slug: spec.slug.clone(),
        title: spec.title.clone(),
        status: spec.status.clone(),
        goal: spec.goal.clone(),
        current_state: spec.current_state.clone(),
        cautions: spec.cautions.clone(),
        decisions: spec.decisions.clone(),
        blockers: spec.blockers.clone(),
        open_questions: spec.open_questions.clone(),
        next_steps: spec.next_steps.clone(),
        touched_files: spec.touched_files.clone(),
        provenance,
        repo_refs: spec.repo_refs.clone(),
        canvas_layout: json!({}),
        timestamp,
    }
}

fn push_workstream_lifecycle_ops(ops: &mut Vec<OpPayload>, spec: WorkstreamSpec, clock: &DemoClock) {
    let created_ts = spec
        .created_hours_ago
        .map(|h| clock.ts_hours_ago(h))
        .unwrap_or_else(|| clock.ts(spec.day_offset).to_string());
    let updated_ts = spec
        .updated_hours_ago
        .map(|h| clock.ts_hours_ago(h))
        .unwrap_or_else(|| created_ts.clone());
    ops.push(build_workstream_op(&spec, created_ts.clone()));
    if updated_ts != created_ts {
        ops.push(build_workstream_op(&spec, updated_ts));
    }
}

fn build_ref_op(spec: WorkstreamRefSpec, clock: &DemoClock) -> OpPayload {
    OpPayload::WorkstreamAddRef {
        ref_id: spec.ref_id,
        workstream_id: spec.workstream_id,
        name: spec.name,
        description: spec.description,
        kind: spec.kind,
        content_md: spec.content_key.markdown().to_string(),
        metadata: json!({ "demo": true }),
        timestamp: clock.ts(spec.day_offset).to_string(),
    }
}

fn build_todo_op(spec: &TodoSpec, timestamp: String) -> OpPayload {
    OpPayload::TodoUpsert {
        id: spec.id.clone(),
        workstream_id: Some(spec.workstream_id.clone()),
        title: spec.title.clone(),
        description: spec.description.clone(),
        status: spec.status.clone(),
        priority: spec.priority,
        due_at: None,
        source: "demo".into(),
        blocker_reason: String::new(),
        tags: vec![spec.tag.clone()],
        attachments: vec![],
        timestamp,
    }
}

fn push_todo_lifecycle_ops(ops: &mut Vec<OpPayload>, spec: TodoSpec, clock: &DemoClock) {
    let created_ts = spec
        .created_hours_ago
        .map(|h| clock.ts_hours_ago(h))
        .unwrap_or_else(|| clock.ts(spec.day_offset).to_string());
    let updated_ts = spec
        .updated_hours_ago
        .map(|h| clock.ts_hours_ago(h))
        .unwrap_or_else(|| created_ts.clone());
    ops.push(build_todo_op(&spec, created_ts.clone()));
    if updated_ts != created_ts {
        ops.push(build_todo_op(&spec, updated_ts));
    }
}

fn build_timeline_op(spec: TimelineSpec, clock: &DemoClock) -> OpPayload {
    let timestamp = spec
        .hours_ago
        .map(|h| clock.ts_hours_ago(h))
        .unwrap_or_else(|| clock.ts(spec.day_offset).to_string());
    OpPayload::TimelineAppend {
        id: spec.id,
        timestamp,
        workstream_id: spec.workstream_id,
        todo_id: spec.todo_id,
        kind: spec.kind,
        summary: spec.summary,
        details: spec.details,
        files: spec.files,
        commit_sha: spec.commit_sha,
        metadata: json!({ "demo": true }),
    }
}

fn build_stage_transition_op(spec: StageTransitionSpec, clock: &DemoClock) -> OpPayload {
    OpPayload::TimelineAppend {
        id: spec.id,
        timestamp: clock.ts_hours_ago(spec.hours_ago),
        workstream_id: Some(spec.workstream_id),
        todo_id: spec.todo_id,
        kind: "stage_transition".into(),
        summary: spec.summary,
        details: String::new(),
        files: Vec::new(),
        commit_sha: String::new(),
        metadata: spec.metadata,
    }
}

pub(crate) fn push_workstream_ops(
    ops: &mut Vec<OpPayload>,
    clock: &DemoClock,
) -> Result<(usize, usize)> {
    let workstreams: Vec<WorkstreamSpec> = parse_fixture(WORKSTREAMS_JSON)?;
    let refs: Vec<WorkstreamRefSpec> = parse_fixture(WORKSTREAM_REFS_JSON)?;
    let todos: Vec<TodoSpec> = parse_fixture(TODOS_JSON)?;
    let timeline: Vec<TimelineSpec> = parse_fixture(TIMELINE_JSON)?;
    let transitions: Vec<StageTransitionSpec> = parse_fixture(STAGE_TRANSITIONS_JSON)?;

    let ws_count = workstreams.len();
    let todo_count = todos.len();

    for ws in workstreams {
        push_workstream_lifecycle_ops(ops, ws, clock);
    }
    ops.extend(refs.into_iter().map(|s| build_ref_op(s, clock)));
    for todo in todos {
        push_todo_lifecycle_ops(ops, todo, clock);
    }
    ops.extend(timeline.into_iter().map(|s| build_timeline_op(s, clock)));
    ops.extend(
        transitions
            .into_iter()
            .map(|s| build_stage_transition_op(s, clock)),
    );
    Ok((ws_count, todo_count))
}

fn format_demo_session_line(host: &str, turn: &DemoSessionTurnSpec, ts: &str, idx: usize) -> Value {
    match host {
        "antigravity" => json!({
            "type": if turn.role == "user" { "USER_INPUT" } else { "PLANNER_RESPONSE" },
            "step_index": idx as i64,
            "created_at": ts,
            "content": turn.content,
        }),
        "codex" => json!({
            "type": "response_item",
            "ordinal": idx as i64,
            "timestamp": ts,
            "payload": {
                "type": "message",
                "role": turn.role,
                "content": turn.content,
            }
        }),
        "claude-code" => json!({
            "type": turn.role,
            "timestamp": ts,
            "message": {
                "role": turn.role,
                "content": turn.content,
            }
        }),
        "cursor" => json!({
            "role": turn.role,
            "timestamp": ts,
            "message": {
                "content": turn.content,
            }
        }),
        _ => json!({
            "role": turn.role,
            "timestamp": ts,
            "content": turn.content,
        }),
    }
}

pub(crate) fn seed_demo_sessions(store: &Store, clock: &DemoClock) -> Result<()> {
    let sessions: Vec<DemoSessionSpec> = parse_fixture(SESSIONS_JSON)?;
    let tmp = tempfile::Builder::new().prefix("demo-tx-").tempdir()?;
    let actor = ActorRef {
        kind: "system".into(),
        client: "demo".into(),
        session_id: None,
    };
    for session in sessions {
        let mut lines = Vec::with_capacity(session.turns.len());
        for (idx, turn) in session.turns.iter().enumerate() {
            let ts = clock.ts_hours_ago(turn.hours_ago);
            lines.push(format_demo_session_line(&session.host, turn, &ts, idx).to_string());
        }
        let path = tmp.path().join(format!("{}.jsonl", session.session_id));
        kernel_core::atomic_fs::atomic_write_bytes(
            &path,
            format!("{}\n", lines.join("\n")).as_bytes(),
        )?;
        store.ingest_transcript_file(TranscriptIngestInput {
            source_path: &path,
            host_hint: &session.host,
            session_id_override: Some(&session.session_id),
            workstream_id: Some(&session.workstream_id),
            cwd: "/workspace/acme-checkout",
            repo_root: "/workspace/acme-checkout",
            actor: actor.clone(),
        })?;
    }
    Ok(())
}
