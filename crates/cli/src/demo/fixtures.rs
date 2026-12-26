use anyhow::Result;
use kernel_core::models::EdgeKind;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::Value;

pub(crate) const DAILY_NOTES_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/daily_notes.json"
));
pub(crate) const PERSONAL_GRAPH_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/memories/personal.json"
));
pub(crate) const PROJECT_CHECKOUT_MEMORIES_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/memories/project_checkout.json"
));
pub(crate) const PROJECT_PLATFORM_MEMORIES_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/memories/project_platform.json"
));
pub(crate) const PROJECT_SECURITY_MEMORIES_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/memories/project_security.json"
));
pub(crate) const PROJECT_EDGES_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/memories/project_edges.json"
));
pub(crate) const WORKSTREAMS_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/workstreams/workstreams.json"
));
pub(crate) const WORKSTREAM_REFS_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/workstreams/refs.json"
));
pub(crate) const TODOS_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/workstreams/todos.json"
));
pub(crate) const TIMELINE_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/workstreams/timeline.json"
));
pub(crate) const STAGE_TRANSITIONS_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/workstreams/stage_transitions.json"
));
pub(crate) const SESSIONS_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/workstreams/sessions.json"
));
pub(crate) const LEARNINGS_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/quality/learnings.json"
));
pub(crate) const REFLECTIONS_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/quality/reflections.json"
));
pub(crate) const RECALL_TRACES_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/quality/recall_traces.json"
));
pub(crate) const EVALS_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/quality/evals.json"
));
pub(crate) const DATASET_ASSETS_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/datasets/assets.json"
));
pub(crate) const SKILLS_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/skills/skills.json"
));
pub(crate) const VIEW_RECIPES_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/views/recipes.json"
));

const DATASET_LATENCY_BENCH: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/datasets/latency_bench.jsonl"
));
const DATASET_SERVICE_METRICS: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/datasets/service_metrics.jsonl"
));
const DATASET_CANARY_TELEMETRY: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/datasets/canary_telemetry.jsonl"
));

const VIEW_LATENCY_OVERVIEW: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/views/latency_overview.json"
));
const VIEW_SERVICE_SLO_OVERVIEW: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/views/service_slo_overview.json"
));
const VIEW_CANARY_TREND: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/views/canary_trend.json"
));

const REF_BENCHMARK_NOTES: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/refs/benchmark-notes.md"
));
const REF_CANARY_RUNBOOK: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/refs/canary-rollout-runbook.md"
));
const REF_WEBHOOK_SPEC: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/refs/webhook-retry-spec.md"
));

const SKILL_CANARY_AUDIT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/skills/canary-gate-audit.md"
));
const SKILL_LATENCY_TRIAGE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/demo/skills/latency-regression-triage.md"
));

pub(crate) fn parse_fixture<T: DeserializeOwned>(raw: &str) -> Result<T> {
    Ok(serde_json::from_str(raw)?)
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DatasetKey {
    LatencyBench,
    ServiceMetrics,
    CanaryTelemetry,
}

impl DatasetKey {
    pub(crate) fn jsonl(self) -> &'static str {
        match self {
            Self::LatencyBench => DATASET_LATENCY_BENCH,
            Self::ServiceMetrics => DATASET_SERVICE_METRICS,
            Self::CanaryTelemetry => DATASET_CANARY_TELEMETRY,
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ViewSpecKey {
    LatencyOverview,
    ServiceSloOverview,
    CanaryTrend,
}

impl ViewSpecKey {
    pub(crate) fn json(self) -> &'static str {
        match self {
            Self::LatencyOverview => VIEW_LATENCY_OVERVIEW,
            Self::ServiceSloOverview => VIEW_SERVICE_SLO_OVERVIEW,
            Self::CanaryTrend => VIEW_CANARY_TREND,
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RefContentKey {
    BenchmarkNotes,
    CanaryRolloutRunbook,
    WebhookRetrySpec,
}

impl RefContentKey {
    pub(crate) fn markdown(self) -> &'static str {
        match self {
            Self::BenchmarkNotes => REF_BENCHMARK_NOTES,
            Self::CanaryRolloutRunbook => REF_CANARY_RUNBOOK,
            Self::WebhookRetrySpec => REF_WEBHOOK_SPEC,
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SkillKey {
    CanaryGateAudit,
    LatencyRegressionTriage,
}

impl SkillKey {
    pub(crate) fn markdown(self) -> &'static str {
        match self {
            Self::CanaryGateAudit => SKILL_CANARY_AUDIT,
            Self::LatencyRegressionTriage => SKILL_LATENCY_TRIAGE,
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct DemoMemorySpec {
    pub(crate) id: String,
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) title: String,
    pub(crate) layer: String,
    pub(crate) is_init: bool,
    pub(crate) freshness: String,
    pub(crate) component: String,
    pub(crate) kind: String,
    pub(crate) actionability: String,
    pub(crate) recurrence: i64,
    pub(crate) description: String,
    pub(crate) body: String,
}

#[derive(Deserialize)]
pub(crate) struct DemoEdgeSpec(pub(crate) String, pub(crate) EdgeKind, pub(crate) String);

#[derive(Deserialize)]
pub(crate) struct PersonalGraphFixture {
    pub(crate) memories: Vec<DemoMemorySpec>,
    pub(crate) edges: Vec<DemoEdgeSpec>,
}

#[derive(Deserialize)]
pub(crate) struct DailyNoteSpec {
    pub(crate) day_offset: u8,
    pub(crate) headline: String,
    pub(crate) summary: String,
    pub(crate) user_notes: String,
    pub(crate) highlights: Vec<String>,
    pub(crate) tags: Vec<String>,
}

#[derive(Deserialize)]
pub(crate) struct WorkstreamSpec {
    pub(crate) id: String,
    pub(crate) slug: String,
    pub(crate) title: String,
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) stage: Option<String>,
    pub(crate) goal: String,
    pub(crate) current_state: String,
    #[serde(default)]
    pub(crate) cautions: Vec<String>,
    #[serde(default)]
    pub(crate) decisions: Vec<String>,
    #[serde(default)]
    pub(crate) blockers: Vec<String>,
    #[serde(default)]
    pub(crate) open_questions: Vec<String>,
    #[serde(default)]
    pub(crate) next_steps: Vec<String>,
    #[serde(default)]
    pub(crate) touched_files: Vec<String>,
    #[serde(default)]
    pub(crate) pinned: bool,
    #[serde(default)]
    pub(crate) parent_id: Option<String>,
    #[serde(default)]
    pub(crate) parent_todo_id: Option<String>,
    #[serde(default)]
    pub(crate) depends_on: Vec<String>,
    pub(crate) repo_refs: Vec<String>,
    pub(crate) day_offset: u8,
    #[serde(default)]
    pub(crate) created_hours_ago: Option<f64>,
    #[serde(default)]
    pub(crate) updated_hours_ago: Option<f64>,
}

#[derive(Deserialize)]
pub(crate) struct WorkstreamRefSpec {
    pub(crate) ref_id: String,
    pub(crate) workstream_id: String,
    pub(crate) name: String,
    pub(crate) content_key: RefContentKey,
    pub(crate) description: String,
    pub(crate) kind: String,
    pub(crate) day_offset: u8,
}

#[derive(Deserialize)]
pub(crate) struct TodoSpec {
    pub(crate) id: String,
    pub(crate) workstream_id: String,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) status: String,
    pub(crate) priority: i32,
    pub(crate) tag: String,
    pub(crate) day_offset: u8,
    #[serde(default)]
    pub(crate) created_hours_ago: Option<f64>,
    #[serde(default)]
    pub(crate) updated_hours_ago: Option<f64>,
}

#[derive(Deserialize)]
pub(crate) struct TimelineSpec {
    pub(crate) id: String,
    pub(crate) day_offset: u8,
    #[serde(default)]
    pub(crate) hours_ago: Option<f64>,
    pub(crate) workstream_id: Option<String>,
    pub(crate) todo_id: Option<String>,
    pub(crate) kind: String,
    pub(crate) summary: String,
    pub(crate) details: String,
    pub(crate) files: Vec<String>,
    pub(crate) commit_sha: String,
}

#[derive(Deserialize)]
pub(crate) struct StageTransitionSpec {
    pub(crate) id: String,
    pub(crate) hours_ago: f64,
    pub(crate) workstream_id: String,
    pub(crate) todo_id: Option<String>,
    pub(crate) summary: String,
    pub(crate) metadata: Value,
}

#[derive(Deserialize)]
pub(crate) struct DemoSessionTurnSpec {
    pub(crate) hours_ago: f64,
    pub(crate) role: String,
    pub(crate) content: String,
}

#[derive(Deserialize)]
pub(crate) struct DemoSessionSpec {
    pub(crate) session_id: String,
    pub(crate) host: String,
    pub(crate) workstream_id: String,
    pub(crate) turns: Vec<DemoSessionTurnSpec>,
}

#[derive(Deserialize)]
pub(crate) struct LearningSpec {
    pub(crate) id: String,
    pub(crate) day_offset: u8,
    pub(crate) source_workstream_id: Option<String>,
    pub(crate) source_slug: String,
    pub(crate) source_sections: String,
    pub(crate) learning_type: String,
    pub(crate) pattern_key: String,
    pub(crate) summary: String,
    pub(crate) details: String,
    pub(crate) why_reusable: String,
    pub(crate) suggested_targets: Vec<String>,
    pub(crate) related_files: Vec<String>,
    pub(crate) see_also: String,
    pub(crate) status: String,
    pub(crate) promoted_memory_ids: Vec<String>,
}

#[derive(Deserialize)]
pub(crate) struct ReflectionSpec {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) status: String,
    pub(crate) title: String,
    pub(crate) rationale: String,
    pub(crate) target_memory_key: String,
    pub(crate) payload: Value,
    pub(crate) source_trace_ids: Vec<String>,
    pub(crate) source_learning_ids: Vec<String>,
    pub(crate) day_offset: u8,
}

#[derive(Deserialize)]
pub(crate) struct RecallTraceSpec {
    pub(crate) trace_id: String,
    pub(crate) session_id: Option<String>,
    pub(crate) question: String,
    pub(crate) step: Option<Value>,
    pub(crate) outcome: Option<String>,
    pub(crate) notes: Option<String>,
    pub(crate) day_offset: u8,
}

#[derive(Deserialize)]
pub(crate) struct EvalRunSpec {
    pub(crate) run_id: String,
    pub(crate) verdict: String,
    pub(crate) trace_id: String,
    pub(crate) summary: Value,
    pub(crate) day_offset: u8,
}

#[derive(Deserialize)]
pub(crate) struct EvalSpec {
    pub(crate) id: String,
    pub(crate) case_id: String,
    pub(crate) suite: String,
    pub(crate) case_type: String,
    pub(crate) status: String,
    pub(crate) description: String,
    pub(crate) question: String,
    pub(crate) active_answer_id: String,
    pub(crate) current_answer: Value,
    pub(crate) evidence: Value,
    pub(crate) diagnostics: Value,
    pub(crate) tags: Vec<String>,
    pub(crate) day_offset: u8,
    pub(crate) run: EvalRunSpec,
}

#[derive(Deserialize)]
pub(crate) struct DatasetAssetSpec {
    pub(crate) id: String,
    pub(crate) dataset_key: DatasetKey,
    pub(crate) uri: String,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) virtual_path: String,
    pub(crate) when_to_use: String,
    pub(crate) access_recipe: String,
    pub(crate) tags: Vec<String>,
    pub(crate) role: String,
    #[serde(default)]
    pub(crate) workstream_id: Option<String>,
    #[serde(default)]
    pub(crate) workstream_slug: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct SkillSpec {
    pub(crate) id: String,
    pub(crate) slug: String,
    pub(crate) skill_key: SkillKey,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) when_to_use: String,
}

#[derive(Deserialize)]
pub(crate) struct ViewRecipeSpec {
    pub(crate) id: String,
    pub(crate) spec_key: ViewSpecKey,
    pub(crate) uri: String,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) input_assets: Vec<String>,
    pub(crate) assertions: Value,
    pub(crate) category: String,
    #[serde(default)]
    pub(crate) workstream_id: Option<String>,
    #[serde(default)]
    pub(crate) workstream_slug: Option<String>,
}
