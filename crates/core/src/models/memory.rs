use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    LoadNext,
    Related,
    Supersedes,
    Abstracts,
    SubsumedBy,
    GovernsAsset,
    RoutesSkill,
}

impl EdgeKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::LoadNext => "load_next",
            Self::Related => "related",
            Self::Supersedes => "supersedes",
            Self::Abstracts => "abstracts",
            Self::SubsumedBy => "subsumed_by",
            Self::GovernsAsset => "governs_asset",
            Self::RoutesSkill => "routes_skill",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "load_next" => Some(Self::LoadNext),
            "related" => Some(Self::Related),
            "supersedes" => Some(Self::Supersedes),
            "abstracts" => Some(Self::Abstracts),
            "subsumed_by" => Some(Self::SubsumedBy),
            "governs_asset" => Some(Self::GovernsAsset),
            "routes_skill" => Some(Self::RoutesSkill),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum MemorySetField {
    Tags,
    Aliases,
    RelatedFiles,
    RelatedSymbols,
    SourceLearningIds,
    RecentConfirmationIds,
    WhenCues,
}

impl MemorySetField {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Tags => "tags",
            Self::Aliases => "aliases",
            Self::RelatedFiles => "related_files",
            Self::RelatedSymbols => "related_symbols",
            Self::SourceLearningIds => "source_learning_ids",
            Self::RecentConfirmationIds => "recent_confirmation_ids",
            Self::WhenCues => "when_cues",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "tags" => Some(Self::Tags),
            "aliases" => Some(Self::Aliases),
            "related_files" => Some(Self::RelatedFiles),
            "related_symbols" => Some(Self::RelatedSymbols),
            "source_learning_ids" => Some(Self::SourceLearningIds),
            "recent_confirmation_ids" => Some(Self::RecentConfirmationIds),
            "when_cues" => Some(Self::WhenCues),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FreshnessAssessment {
    pub profile: String,
    pub window: String,
    pub age_hours: Option<f64>,
    pub freshness: String,   // fresh | contextual | stale
    pub use_posture: String, // normal | skeptical
    pub guidance: String,
}

pub fn assess_freshness(profile: &str, last_updated_at: &str, now: DateTime<Utc>) -> FreshnessAssessment {
    let parsed = DateTime::parse_from_rfc3339(last_updated_at)
        .ok()
        .map(|dt| dt.with_timezone(&Utc));
    let age_hours = parsed.map(|dt| {
        let secs = (now - dt).num_seconds().max(0) as f64;
        (secs / 3600.0 * 10.0).round() / 10.0
    });

    match profile {
        "conceptual" => FreshnessAssessment {
            profile: "conceptual".to_string(),
            window: "on-suspicion".to_string(),
            age_hours,
            freshness: "contextual".to_string(),
            use_posture: "normal".to_string(),
            guidance: "conceptual memories do not expire by age alone; use normally and correct only on contradiction".to_string(),
        },
        "code-env" => {
            let stale = age_hours.map(|h| h > 24.0).unwrap_or(true);
            FreshnessAssessment {
                profile: "code-env".to_string(),
                window: "24h".to_string(),
                age_hours,
                freshness: if stale { "stale" } else { "fresh" }.to_string(),
                use_posture: if stale { "skeptical" } else { "normal" }.to_string(),
                guidance: if stale {
                    "older than 24h; verify against live code or runtime before relying on it".to_string()
                } else {
                    "within 24h code-env window; spot-check if high stakes".to_string()
                },
            }
        }
        _ => {
            let stale = age_hours.map(|h| h > 168.0).unwrap_or(true);
            FreshnessAssessment {
                profile: "workflow".to_string(),
                window: "7d".to_string(),
                age_hours,
                freshness: if stale { "stale" } else { "fresh" }.to_string(),
                use_posture: if stale { "skeptical" } else { "normal" }.to_string(),
                guidance: if stale {
                    "older than 7d; use with skepticism and correct if current workflow disagrees".to_string()
                } else {
                    "within 7d workflow window; use normally".to_string()
                },
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEdge {
    pub src_id: String,
    pub kind: EdgeKind,
    pub dst_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryConflictBranch {
    pub op_id: String,
    pub replica_id: String,
    pub hlc_sort: String,
    pub base_op_id: String,
    pub updated_at: String,
    pub title: String,
    pub description: String,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryRecord {
    pub id: String,
    pub scope_id: String,
    pub key: String,
    pub name: String,
    pub title: String,
    pub layer: String,
    pub status: String,
    pub is_init: bool,
    pub freshness_profile: String,
    pub description: String,
    pub body: String,
    pub pattern_key: String,
    pub component: String,
    pub kind: String,
    pub stage: String,
    pub actionability: String,
    pub recurrence_count: i64,
    pub last_updated_at: String,
    pub last_confirmed_at: Option<String>,
    pub verification_status: String,
    pub provenance: Value,
    pub tags: Vec<String>,
    pub aliases: Vec<String>,
    pub related_files: Vec<String>,
    pub related_symbols: Vec<String>,
    pub source_learning_ids: Vec<String>,
    pub recent_confirmation_ids: Vec<String>,
    pub edges: Vec<MemoryEdge>,
    #[serde(default)]
    pub conflict_branches: Vec<MemoryConflictBranch>,
    pub revision: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearningRecord {
    pub id: String,
    pub scope_id: String,
    pub external_dl_id: Option<String>,
    pub timestamp: String,
    pub source_workstream_id: Option<String>,
    pub source_slug: String,
    pub source_sections: String,
    pub learning_type: String,
    pub pattern_key: String,
    pub summary: String,
    pub details: String,
    pub why_reusable: String,
    pub suggested_targets: Vec<String>,
    pub related_files: Vec<String>,
    pub see_also: String,
    pub status: String,
    pub promoted_memory_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineEvent {
    pub id: String,
    pub scope_id: String,
    pub timestamp: String,
    pub workstream_id: Option<String>,
    pub todo_id: Option<String>,
    pub kind: String,
    pub summary: String,
    pub details: String,
    pub files: Vec<String>,
    pub commit_sha: String,
    pub metadata: Value,
}
