pub(crate) mod db;
pub(crate) mod merge;
pub(crate) mod step_merge;

use kernel_core::branding::DEFAULT_SCOPE_ID;
use kernel_core::scope::ScopeFilter;
use serde_json::{json, Value};

pub const MAX_LOCAL_TRACE_STEPS: usize = 16;
pub const MAX_LOCAL_TRACE_STEP_BYTES: usize = 4 * 1024;
pub const MAX_LOCAL_TRACE_TARGETS: usize = 128;
pub const MAX_LOCAL_TRACE_TARGET_LEN: usize = 256;
pub const MAX_LOCAL_TRACE_ROW_BYTES: usize = 64 * 1024;
pub const MAX_LOCAL_TELEMETRY_ROWS: usize = 2_000;
pub const MAX_LOCAL_TELEMETRY_TOTAL_BYTES: usize = 16 * 1024 * 1024;
pub const LOCAL_TELEMETRY_TTL_DAYS: i64 = 30;
pub const MAX_TRACE_ID_LEN: usize = 128;
pub const MAX_SESSION_ID_LEN: usize = 128;

/// Immutable capture-time provenance governing conservative diagnostic trace visibility.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraceProvenance {
    Personal,
    ExactProject(String),
    Layered(String),
    AllOrUnknown,
}

impl TraceProvenance {
    pub fn from_scope_filter(filter: &ScopeFilter) -> Self {
        match filter {
            ScopeFilter::All => Self::AllOrUnknown,
            ScopeFilter::Exact { scope_id } => {
                let s = scope_id.trim();
                if s.is_empty() || s == DEFAULT_SCOPE_ID {
                    Self::Personal
                } else {
                    Self::ExactProject(s.to_string())
                }
            }
            ScopeFilter::Layered { project } => {
                let p = project.trim();
                if p.is_empty() || p == DEFAULT_SCOPE_ID {
                    Self::Personal
                } else {
                    Self::Layered(p.to_string())
                }
            }
        }
    }

    pub fn to_db_cols(&self) -> (&'static str, &str) {
        match self {
            Self::Personal => ("personal", DEFAULT_SCOPE_ID),
            Self::ExactProject(p) => ("exact_project", p.as_str()),
            Self::Layered(p) => ("layered", p.as_str()),
            Self::AllOrUnknown => ("all", ""),
        }
    }

    pub fn from_db_cols(kind: &str, raw_scope_id: &str) -> Self {
        let raw = raw_scope_id.trim();
        match kind.trim() {
            "personal" => Self::Personal,
            "exact_project" if !raw.is_empty() && raw != DEFAULT_SCOPE_ID => {
                Self::ExactProject(raw.to_string())
            }
            "layered" if !raw.is_empty() && raw != DEFAULT_SCOPE_ID => {
                Self::Layered(raw.to_string())
            }
            _ => Self::AllOrUnknown,
        }
    }

    pub fn to_json_value(&self) -> Value {
        let (kind, scope_id) = self.to_db_cols();
        if scope_id.is_empty() {
            json!({ "kind": kind })
        } else {
            json!({ "kind": kind, "scope_id": scope_id })
        }
    }

    pub fn from_json_value(val: &Value) -> Self {
        let Some(obj) = val.as_object() else {
            return Self::AllOrUnknown;
        };
        let kind = obj.get("kind").and_then(Value::as_str).unwrap_or("");
        let scope_id = obj.get("scope_id").and_then(Value::as_str).unwrap_or("");
        Self::from_db_cols(kind, scope_id)
    }

    pub fn resolved(&self, resolve: &dyn Fn(&str) -> String) -> Self {
        match self {
            Self::Personal => Self::Personal,
            Self::ExactProject(raw) => {
                let c = resolve(raw);
                if c.is_empty() || c == DEFAULT_SCOPE_ID {
                    Self::Personal
                } else {
                    Self::ExactProject(c)
                }
            }
            Self::Layered(raw) => {
                let c = resolve(raw);
                if c.is_empty() || c == DEFAULT_SCOPE_ID {
                    Self::Personal
                } else {
                    Self::Layered(c)
                }
            }
            Self::AllOrUnknown => Self::AllOrUnknown,
        }
    }

    /// Monotonic lattice join: combining two provenances yields the smallest provenance
    /// covering both, degrading cross-project collisions conservatively to `AllOrUnknown`.
    pub fn join(&self, other: &Self, resolve: &dyn Fn(&str) -> String) -> Self {
        let a = self.resolved(resolve);
        let b = other.resolved(resolve);
        match (a, b) {
            (Self::AllOrUnknown, _) | (_, Self::AllOrUnknown) => Self::AllOrUnknown,
            (Self::Personal, Self::Personal) => Self::Personal,
            (Self::Personal, Self::ExactProject(p))
            | (Self::ExactProject(p), Self::Personal)
            | (Self::Personal, Self::Layered(p))
            | (Self::Layered(p), Self::Personal) => Self::Layered(p),
            (Self::ExactProject(p1), Self::ExactProject(p2)) => {
                if p1 == p2 {
                    Self::ExactProject(p1)
                } else {
                    Self::AllOrUnknown
                }
            }
            (Self::ExactProject(p1), Self::Layered(p2))
            | (Self::Layered(p1), Self::ExactProject(p2))
            | (Self::Layered(p1), Self::Layered(p2)) => {
                if p1 == p2 {
                    Self::Layered(p1)
                } else {
                    Self::AllOrUnknown
                }
            }
        }
    }

    /// Conservative subset visibility: visible iff `scopes(self) ⊆ scopes(filter)`.
    pub fn is_visible_under(
        &self,
        filter: &ScopeFilter,
        resolve: &dyn Fn(&str) -> String,
    ) -> bool {
        if matches!(filter, ScopeFilter::All) {
            return true;
        }
        let prov = self.resolved(resolve);
        match (prov, filter) {
            (Self::AllOrUnknown, _) => false,
            (Self::Personal, ScopeFilter::Exact { scope_id }) => {
                resolve(scope_id) == DEFAULT_SCOPE_ID
            }
            (Self::Personal, ScopeFilter::Layered { .. }) => true,
            (Self::ExactProject(p), ScopeFilter::Exact { scope_id }) => p == resolve(scope_id),
            (Self::ExactProject(p), ScopeFilter::Layered { project }) => {
                let target = resolve(project);
                target != DEFAULT_SCOPE_ID && p == target
            }
            (Self::Layered(_), ScopeFilter::Exact { .. }) => false,
            (Self::Layered(p), ScopeFilter::Layered { project }) => {
                let target = resolve(project);
                target != DEFAULT_SCOPE_ID && p == target
            }
            (_, ScopeFilter::All) => true,
        }
    }

    /// Derive conservative provenance from Control Plane `recall_traces.steps`.
    /// Any empty step list or step lacking `origin_provenance` (including legacy traces
    /// and multi-project `trc_cite_*` batches) resolves strictly to `AllOrUnknown`.
    pub fn from_control_plane_steps(steps: &[Value], resolve: &dyn Fn(&str) -> String) -> Self {
        if steps.is_empty() {
            return Self::AllOrUnknown;
        }
        let mut acc: Option<Self> = None;
        for step in steps {
            let Some(raw_prov) = step.get("origin_provenance") else {
                return Self::AllOrUnknown;
            };
            let parsed = Self::from_json_value(raw_prov);
            acc = Some(match acc {
                None => parsed.resolved(resolve),
                Some(prev) => prev.join(&parsed, resolve),
            });
        }
        acc.unwrap_or(Self::AllOrUnknown)
    }
}

#[derive(Debug, Clone)]
pub struct LocalRecallTraceInput<'a> {
    pub trace_id: &'a str,
    pub provenance: TraceProvenance,
    pub session_id: Option<&'a str>,
    pub question: &'a str,
    pub step: Value,
    pub timestamp: &'a str,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LocalRecallTraceRecord {
    pub trace_id: String,
    pub provenance: TraceProvenance,
    pub session_id: Option<String>,
    pub question: String,
    pub steps: Vec<Value>,
    pub target_keys: Vec<String>,
    pub targets_truncated: bool,
    pub latest_locate_step: Option<Value>,
    pub latest_locate_seq: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TelemetryStats {
    pub row_count: usize,
    pub total_approx_bytes: usize,
}
