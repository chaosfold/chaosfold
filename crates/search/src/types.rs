use kernel_core::models::FreshnessAssessment;
use kernel_core::scope::ScopeFilter;
pub use kernel_store::graph::GoverningRouterBrief;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NavigateRequest {
    #[serde(default)]
    pub start_ids: Vec<String>,
    pub depth: Option<u8>,
    #[serde(default)]
    pub include_inactive: bool,
    #[serde(default)]
    pub include_all_children: bool,
    pub trace_id: Option<String>,
    pub session_id: Option<String>,
    pub question: Option<String>,
    #[serde(default)]
    pub scope: Option<ScopeFilter>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NavigateNode {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    pub key: String,
    pub title: String,
    pub layer: String,
    pub status: String,
    pub is_init: bool,
    pub depth: u8,
    #[serde(default)]
    pub activation_score: f64,
    #[serde(default)]
    pub citation_days: u32,
    #[serde(default)]
    pub last_touched_at: String,
    pub freshness: FreshnessAssessment,
    pub description: String,
    pub pattern_key: String,
    #[serde(default)]
    pub governing_routers: Vec<GoverningRouterBrief>,
    #[serde(default)]
    pub superseded_by: Vec<String>,
    pub load_next: Vec<String>,
    pub reverse_load_next: Vec<String>,
    pub related: Vec<String>,
    pub linked_assets: Vec<String>,
    pub linked_skills: Vec<String>,
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NavigateResponse {
    pub trace_id: String,
    pub mode: String, // "init_set" | "expand"
    pub depth: u8,
    pub missing_start_ids: Vec<String>,
    pub nodes: Vec<NavigateNode>,
    #[serde(default)]
    pub folded_cold_count: usize,
    pub next_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LocateRequest {
    pub query: Option<String>,
    pub file: Option<String>,
    pub symbol: Option<String>,
    pub pattern_key: Option<String>,
    pub asset_uri: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>, // memories | todos | workstreams | refs | learnings | assets | views | evals | all | transcripts (opt-in only)
    #[serde(default)]
    pub include_inactive: bool,
    pub limit: Option<usize>,
    pub trace_id: Option<String>,
    pub session_id: Option<String>,
    #[serde(default)]
    pub scope: Option<ScopeFilter>,
    #[serde(default)]
    pub from_ts: Option<String>,
    #[serde(default)]
    pub to_ts: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocateHit {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    pub key: String,
    pub title: String,
    pub layer: String,
    pub status: String,
    pub score: f64,
    #[serde(default)]
    pub activation_score: f64,
    #[serde(default)]
    pub citation_days: u32,
    #[serde(default)]
    pub last_touched_at: String,
    pub match_reasons: Vec<String>,
    pub freshness: FreshnessAssessment,
    pub description: String,
    pub pattern_key: String,
    #[serde(default)]
    pub governing_routers: Vec<GoverningRouterBrief>,
    #[serde(default)]
    pub superseded_by: Vec<String>,
    pub parents: Vec<String>,
    pub load_next: Vec<String>,
    pub linked_assets: Vec<String>,
    pub linked_skills: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchDiagnostics {
    pub parsed_terms: Vec<String>,
    pub term_doc_freq: BTreeMap<String, usize>,
    pub fallback_used: bool,
    pub hint: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub other_scope_matches: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrossEntityHit {
    pub entity_type: String, // workstream | workstream_ref | learning
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub workstream_slug: String,
    pub workstream_id: String,
    pub snippet: String,
    pub score: f64,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocateResponse {
    pub trace_id: String,
    pub hits: Vec<LocateHit>,
    #[serde(default)]
    pub related_evidence: Vec<CrossEntityHit>,
    pub diagnostics: SearchDiagnostics,
}

pub(crate) struct LocateQueryFilter<'a> {
    pub scope_filter: &'a ScopeFilter,
    pub from_ts: Option<&'a str>,
    pub to_ts: Option<&'a str>,
    pub limit: usize,
}

pub(crate) fn ts_in_window(ts: &str, from_ts: Option<&str>, to_ts: Option<&str>) -> bool {
    if from_ts.is_none() && to_ts.is_none() {
        return true;
    }
    let trimmed = ts.trim();
    if trimmed.is_empty() {
        return false;
    }
    let owned;
    let cmp_ts = if trimmed.len() == 10 {
        owned = format!("{}T12:00:00Z", trimmed);
        owned.as_str()
    } else {
        trimmed
    };
    if let Some(f) = from_ts {
        if cmp_ts < f {
            return false;
        }
    }
    if let Some(t) = to_ts {
        if cmp_ts >= t {
            return false;
        }
    }
    true
}
