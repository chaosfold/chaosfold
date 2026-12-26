use anyhow::Result;
use kernel_core::ops::OpPayload;
use serde_json::json;

use super::clock::DemoClock;
use super::fixtures::{
    parse_fixture, DailyNoteSpec, DemoEdgeSpec, DemoMemorySpec, PersonalGraphFixture,
    DAILY_NOTES_JSON, PERSONAL_GRAPH_JSON, PROJECT_CHECKOUT_MEMORIES_JSON, PROJECT_EDGES_JSON,
    PROJECT_PLATFORM_MEMORIES_JSON, PROJECT_SECURITY_MEMORIES_JSON,
};

fn build_memory_op(spec: DemoMemorySpec, ts: &str) -> OpPayload {
    let pattern_key = spec.name.clone();
    OpPayload::MemoryUpsert {
        id: spec.id,
        key: spec.key,
        name: spec.name,
        title: spec.title,
        layer: spec.layer,
        status: "active".into(),
        is_init: spec.is_init,
        freshness_profile: spec.freshness,
        description: spec.description,
        body: spec.body,
        base_op_id: String::new(),
        causality: None,
        pattern_key,
        component: spec.component,
        kind: spec.kind,
        stage: String::new(),
        actionability: spec.actionability,
        recurrence_count: spec.recurrence,
        last_updated_at: ts.into(),
        last_confirmed_at: Some(ts.into()),
        verification_status: "verified".into(),
        provenance: json!({ "demo": true }),
    }
}

fn push_edge_ops(ops: &mut Vec<OpPayload>, edges: Vec<DemoEdgeSpec>) {
    for DemoEdgeSpec(src_id, kind, dst_id) in edges {
        ops.push(OpPayload::EdgeAdd {
            src_id,
            kind,
            dst_id,
        });
    }
}

fn build_daily_note_op(spec: DailyNoteSpec, clock: &DemoClock) -> OpPayload {
    OpPayload::DailyNoteUpsert {
        date: clock.day(spec.day_offset).to_string(),
        headline: spec.headline,
        summary: spec.summary,
        user_notes: spec.user_notes,
        highlights: spec.highlights,
        tags: spec.tags,
        timestamp: clock.ts(spec.day_offset).to_string(),
    }
}

pub(crate) fn build_personal_ops(clock: &DemoClock) -> Result<(Vec<OpPayload>, usize, usize)> {
    let graph: PersonalGraphFixture = parse_fixture(PERSONAL_GRAPH_JSON)?;
    let daily_notes: Vec<DailyNoteSpec> = parse_fixture(DAILY_NOTES_JSON)?;
    let memory_count = graph.memories.len();
    let edge_count = graph.edges.len();
    let ts = clock.ts(0);

    let mut ops = Vec::with_capacity(memory_count + edge_count + daily_notes.len());
    ops.extend(graph.memories.into_iter().map(|s| build_memory_op(s, ts)));
    push_edge_ops(&mut ops, graph.edges);
    ops.extend(
        daily_notes
            .into_iter()
            .map(|note| build_daily_note_op(note, clock)),
    );
    Ok((ops, memory_count, edge_count))
}

pub(crate) fn build_project_graph_ops(clock: &DemoClock) -> Result<(Vec<OpPayload>, usize, usize)> {
    let mut memories: Vec<DemoMemorySpec> = parse_fixture(PROJECT_CHECKOUT_MEMORIES_JSON)?;
    memories.extend(parse_fixture::<Vec<DemoMemorySpec>>(
        PROJECT_PLATFORM_MEMORIES_JSON,
    )?);
    memories.extend(parse_fixture::<Vec<DemoMemorySpec>>(
        PROJECT_SECURITY_MEMORIES_JSON,
    )?);
    let edges: Vec<DemoEdgeSpec> = parse_fixture(PROJECT_EDGES_JSON)?;

    let memory_count = memories.len();
    let edge_count = edges.len();
    let ts = clock.ts(0);

    let mut ops = Vec::with_capacity(memory_count + edge_count);
    ops.extend(memories.into_iter().map(|s| build_memory_op(s, ts)));
    push_edge_ops(&mut ops, edges);
    Ok((ops, memory_count, edge_count))
}
