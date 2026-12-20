use crate::models::normalize_virtual_path;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const VIEW_TIER_V1: &str = "view_v1";
pub const MAX_VIEW_SPEC_BYTES: usize = 128 * 1024;
pub const MAX_VIEW_QUERIES: usize = 8;
pub const MAX_VIEW_BLOCKS: usize = 12;
pub const MAX_CHART_LAYERS: usize = 6;
pub const MAX_VIEW_SQL_CHARS: usize = 16 * 1024;
pub const MAX_VIEW_DISPLAY_ROWS: usize = 2_000;
pub const DEFAULT_VIEW_DISPLAY_ROWS: usize = 500;
pub const MAX_VIEW_CATEGORY_DEPTH: usize = 4;
pub const MAX_VIEW_CATEGORY_CHARS: usize = 120;

/// Normalize and validate a hierarchical View category path (e.g. `"Engineering/Benchmarks"`).
pub fn normalize_view_category(raw: &str) -> Result<String, String> {
    let norm = normalize_virtual_path(raw);
    if norm.is_empty() {
        return Err("View `category` must contain at least one non-empty path segment.".into());
    }
    if norm.chars().count() > MAX_VIEW_CATEGORY_CHARS {
        return Err(format!(
            "View `category` exceeds {} characters.",
            MAX_VIEW_CATEGORY_CHARS
        ));
    }
    let depth = norm.split('/').count();
    if depth > MAX_VIEW_CATEGORY_DEPTH {
        return Err(format!(
            "View `category` supports at most {} hierarchy levels (got {}: '{}').",
            MAX_VIEW_CATEGORY_DEPTH, depth, norm
        ));
    }
    Ok(norm)
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedViewUri {
    pub uri: String,
    pub namespace: String, // "shared" | "ws"
    pub owner_slug: String,
    pub name: String,
    pub default_mount: ViewMount,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewMount {
    Nav,
    Ws,
}

impl ViewMount {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Nav => "nav",
            Self::Ws => "ws",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewTone {
    Slate,
    Indigo,
    Emerald,
    Amber,
    Rose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssertionSeverity {
    Error,
    Warn,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewSpec {
    pub schema_v: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub mount: ViewMount,
    pub inputs: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
    pub queries: BTreeMap<String, QuerySpec>,
    pub blocks: Vec<ViewBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail_drawer: Option<DetailDrawerSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuerySpec {
    pub sql: String,
    pub max_rows: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_coverage: Option<BaseCoverageSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assertions: Vec<ViewAssertionSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaseCoverageSpec {
    pub input: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub where_eq: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewAssertionSpec {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub severity: AssertionSeverity,
    pub target: String,
    pub rule: ViewAssertionRule,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ViewAssertionRule {
    MinRows { value: usize },
    MaxNullRatio { column: String, max_ratio: f64 },
    UniqueKeys { columns: Vec<String> },
    SqlScalarAssert { sql: String, op: String, value: f64 },
    FreshnessMaxHours { column: String, max_hours: f64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ViewBlock {
    AssertionBanner {
        id: String,
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        span: Option<u8>,
    },
    KpiStrip {
        id: String,
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        span: Option<u8>,
        items: Vec<KpiItemSpec>,
    },
    DataTable {
        id: String,
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        span: Option<u8>,
        row_key: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default_sort: Option<SortSpec>,
        #[serde(default, skip_serializing_if = "is_false")]
        default_collapsed: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        filters: Vec<TableFilterSpec>,
        columns: Vec<TableColumnSpec>,
    },
    Chart {
        id: String,
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        span: Option<u8>,
        chart_type: ChartKind,
        x_field: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y_field: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tone: Option<ViewTone>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tone_column: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tone_rule: Option<ToneRuleSpec>,
        #[serde(default, skip_serializing_if = "is_false")]
        color_by_sign: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group_by: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group_label_column: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subtitle_column: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        layers: Vec<ChartLayerSpec>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ref_lines: Vec<ChartRefLineSpec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ref_lines_query: Option<ChartRefLinesQuerySpec>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        regions: Vec<ChartRegionSpec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        regions_query: Option<ChartRegionsQuerySpec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sub_pane: Option<ChartSubPaneSpec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        marginal_y: Option<ChartMarginalYSpec>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KpiAgg {
    Count,
    CountWhere,
    Sum,
    Avg,
    Min,
    Max,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KpiItemSpec {
    pub label: String,
    pub agg: KpiAgg,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eq: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<ViewTone>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortDir {
    Asc,
    Desc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortSpec {
    pub column: String,
    pub dir: SortDir,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterKind {
    Pills,
    Select,
    Search,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableFilterSpec {
    pub column: String,
    pub kind: FilterKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also_columns: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColumnAlign {
    Left,
    Right,
    Center,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToneRuleSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lt: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<ViewTone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gt: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone_hi: Option<ViewTone>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BadgeEntrySpec {
    pub label: String,
    pub tone: ViewTone,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableColumnSpec {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<ColumnAlign>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone_rule: Option<ToneRuleSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub badge_map: BTreeMap<String, BadgeEntrySpec>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChartKind {
    Bar,
    Hbar,
    Line,
    Area,
    Kpi,
    Composed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChartLineStyle {
    Solid,
    Dashed,
    Dotted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChartLayerKind {
    Bar,
    Line,
    Area,
    Ohlc,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartLayerSpec {
    pub kind: ChartLayerKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y_field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub high_field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close_field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<ViewTone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub up_tone: Option<ViewTone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub down_tone: Option<ViewTone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone_column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone_rule: Option<ToneRuleSpec>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub color_by_sign: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<ChartLineStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callout_column: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartRefLineSpec {
    pub value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<ViewTone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<ChartLineStyle>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChartRefLinesQuerySpec {
    pub query: String,
    pub value_field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone_field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style_field: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartRegionSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x_start: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x_end: Option<String>,
    pub y_min: f64,
    pub y_max: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<ViewTone>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChartRegionsQuerySpec {
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x_start_field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x_end_field: Option<String>,
    pub y_min_field: String,
    pub y_max_field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone_field: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartSubPaneSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub layers: Vec<ChartLayerSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ref_lines: Vec<ChartRefLineSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChartMarginalYSpec {
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub y_low_field: String,
    pub y_high_field: String,
    pub value_field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone_field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption_field: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefLinkSpec {
    pub workstream_column: String,
    pub ref_id_column: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionConditionSpec {
    pub column: String,
    pub eq: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DrawerActionSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<ActionConditionSpec>,
    pub kind: String, // "copy_prompt" in V1
    pub label: String,
    pub template: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetailDrawerSpec {
    pub query: String,
    pub title_column: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle_column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_link: Option<RefLinkSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_key_column: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<DrawerActionSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewDiagnostic {
    pub severity: String, // "error" | "warning"
    pub code: String,
    pub path: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_columns: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub did_you_mean: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub example: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewValidationReport {
    pub ok: bool,
    pub error: String,
    pub error_count: usize,
    pub diagnostics: Vec<ViewDiagnostic>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<ViewDiagnostic>,
    pub next_hint: String,
}

impl ViewValidationReport {
    pub fn from_issues(issues: Vec<ViewDiagnostic>) -> Self {
        let mut diagnostics = Vec::new();
        let mut warnings = Vec::new();
        for item in issues {
            if item.severity == "warning" {
                warnings.push(item);
            } else {
                diagnostics.push(item);
            }
        }
        let error_count = diagnostics.len();
        Self {
            ok: error_count == 0,
            error: if error_count == 0 {
                String::new()
            } else {
                "view_validation_failed".into()
            },
            error_count,
            diagnostics,
            warnings,
            next_hint: format!(
                "Fix all {} error(s) above and re-run `chaosfold view put`. Run `chaosfold view schema --example` to inspect the authoritative view_v1 spec.",
                error_count
            ),
        }
    }
}

fn clean_view_segment(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('\0')
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        || !trimmed.chars().any(|c| c.is_ascii_alphanumeric())
    {
        return Err(format!(
            "invalid view URI segment '{}': use ASCII letters, digits, '-', '_', or '.' (put non-ASCII or spaced display names in title)",
            raw
        ));
    }
    Ok(trimmed.to_string())
}

pub fn parse_view_uri(raw: &str, bound_ws_slug: Option<&str>) -> Result<ParsedViewUri, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("view target URI is required (e.g. `view://shared/<domain>/<name>` or `@ws/<name>`)".into());
    }
    let without_frag = trimmed.split('#').next().unwrap_or(trimmed);

    if let Some(rest) = without_frag
        .strip_prefix("view://shared/")
        .or_else(|| without_frag.strip_prefix("@shared/"))
    {
        let (domain_part, name_part) = rest.rsplit_once('/').ok_or_else(|| {
            format!(
                "expected `view://shared/<domain>/<name>` or `@shared/<domain>/<name>`, got '{}'",
                raw
            )
        })?;
        let norm_domain = normalize_virtual_path(domain_part);
        if norm_domain.is_empty() {
            return Err("shared view domain folder cannot be empty".into());
        }
        for seg in norm_domain.split('/') {
            clean_view_segment(seg)?;
        }
        let clean_name = clean_view_segment(name_part)?;
        return Ok(ParsedViewUri {
            uri: format!("view://shared/{}/{}", norm_domain, clean_name),
            namespace: "shared".into(),
            owner_slug: norm_domain,
            name: clean_name,
            default_mount: ViewMount::Nav,
        });
    }

    if let Some(rest) = without_frag.strip_prefix("@ws/") {
        let ws = bound_ws_slug.filter(|s| !s.trim().is_empty()).ok_or_else(|| {
            format!(
                "'@ws/{}' requires a bound Workstream (run `{} ws bind <slug>`, pass `--workstream <slug>`, or use `view://ws/<slug>/{}`)",
                rest,
                crate::branding::CLI_BIN,
                rest
            )
        })?;
        let clean_ws = clean_view_segment(ws)?;
        let clean_name = clean_view_segment(rest)?;
        return Ok(ParsedViewUri {
            uri: format!("view://ws/{}/{}", clean_ws, clean_name),
            namespace: "ws".into(),
            owner_slug: clean_ws,
            name: clean_name,
            default_mount: ViewMount::Ws,
        });
    }

    if let Some(rest) = without_frag
        .strip_prefix("view://ws/")
        .or_else(|| without_frag.strip_prefix("ws/"))
    {
        let (ws_part, name_part) = rest
            .split_once('/')
            .ok_or_else(|| format!("expected `view://ws/<workstream_slug>/<name>`, got '{}'", raw))?;
        let clean_ws = clean_view_segment(ws_part)?;
        let clean_name = clean_view_segment(name_part)?;
        return Ok(ParsedViewUri {
            uri: format!("view://ws/{}/{}", clean_ws, clean_name),
            namespace: "ws".into(),
            owner_slug: clean_ws,
            name: clean_name,
            default_mount: ViewMount::Ws,
        });
    }

    if !without_frag.contains("://") && !without_frag.contains('/') {
        if let Some(ws) = bound_ws_slug.filter(|s| !s.trim().is_empty()) {
            return parse_view_uri(&format!("@ws/{}", without_frag), Some(ws));
        }
    }

    Err(format!(
        "unsupported view URI '{}': use `@ws/<name>`, `view://ws/<slug>/<name>`, or `view://shared/<domain>/<name>`",
        raw
    ))
}

pub fn is_valid_sql_alias(ident: &str) -> bool {
    let mut chars = ident.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    if ident.eq_ignore_ascii_case("__result") {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn levenshtein_distance(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.to_ascii_lowercase().chars().collect();
    let b_chars: Vec<char> = b.to_ascii_lowercase().chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0usize; b_chars.len() + 1];
    for (i, ca) in a_chars.iter().enumerate() {
        curr[0] = i + 1;
        for (j, cb) in b_chars.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_chars.len()]
}

pub fn suggest_closest(raw: &str, candidates: &[&str]) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || candidates.is_empty() {
        return None;
    }
    let max_dist = (trimmed.len() / 2).clamp(2, 5);
    let mut best: Option<(usize, &str)> = None;
    for &cand in candidates {
        let dist = levenshtein_distance(trimmed, cand);
        if dist <= max_dist && best.map(|(d, _)| dist < d).unwrap_or(true) {
            best = Some((dist, cand));
        }
    }
    best.map(|(_, s)| s.to_string())
}

fn err_diag(
    code: &str,
    path: String,
    message: String,
    allowed: &[&str],
    did_you_mean: Option<String>,
    fix_hint: Option<String>,
    example: Option<Value>,
) -> ViewDiagnostic {
    ViewDiagnostic {
        severity: "error".into(),
        code: code.into(),
        path,
        message,
        allowed: allowed.iter().map(|s| (*s).to_string()).collect(),
        available_columns: Vec::new(),
        did_you_mean,
        fix_hint,
        example,
    }
}

fn warn_diag(
    code: &str,
    path: String,
    message: String,
    fix_hint: Option<String>,
) -> ViewDiagnostic {
    ViewDiagnostic {
        severity: "warning".into(),
        code: code.into(),
        path,
        message,
        allowed: Vec::new(),
        available_columns: Vec::new(),
        did_you_mean: None,
        fix_hint,
        example: None,
    }
}

fn is_raw_projection_sql(sql: &str) -> bool {
    let norm = sql
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_uppercase();
    let synthetic_prefix = format!(
        "SELECT ROW_NUMBER() OVER () AS {}, * FROM ",
        crate::protocol::VIEW_SYNTHETIC_ROW_ID.to_ascii_uppercase()
    );
    let starts_raw = norm.starts_with("SELECT * FROM ") || norm.starts_with(&synthetic_prefix);
    let has_analytics = norm.contains(" GROUP BY ")
        || norm.contains(" JOIN ")
        || norm.contains("SUM(")
        || norm.contains("AVG(")
        || norm.contains("COUNT(")
        || norm.contains("MIN(")
        || norm.contains("MAX(")
        || norm.contains("CASE ");
    starts_raw && !has_analytics
}

/// Non-blocking visual quality advisory lint for `chaosfold view put` and `chaosfold view check`.
/// Flags raw zero-chart table shells while emitting 0 warnings for visual dashboards and cockpits.
pub fn lint_view_visual_quality(spec: &ViewSpec) -> Vec<ViewDiagnostic> {
    let mut charts = 0usize;
    let mut kpis = 0usize;
    let mut tables = 0usize;
    for b in &spec.blocks {
        match b {
            ViewBlock::Chart { .. } => charts += 1,
            ViewBlock::KpiStrip { .. } => kpis += 1,
            ViewBlock::DataTable { .. } => tables += 1,
            ViewBlock::AssertionBanner { .. } => {}
        }
    }

    let mut warnings = Vec::new();
    let all_raw = !spec.queries.is_empty()
        && spec.queries.values().all(|q| is_raw_projection_sql(&q.sql));
    if charts == 0 && kpis == 0 && tables >= 1 && all_raw {
        warnings.push(warn_diag(
            "VISUAL_RAW_TABLE_SHELL",
            "$.blocks".into(),
            "This view has no charts or KPI strip and only projects raw table rows.".into(),
            Some(
                "Keep raw lookup/audit tables in `chaosfold data` (browsable via Workbench DataTableExplorer), or add charts, KPI strips, and analytical SQL aggregations for visual comprehension.".into(),
            ),
        ));
    }
    if charts == 0 && tables >= 3 {
        warnings.push(warn_diag(
            "VISUAL_NO_CHARTS_MULTI_TABLE",
            "$.blocks".into(),
            format!("This view renders {} data tables with 0 charts.", tables),
            Some(
                "Add 1..=3 charts summarizing key trends, comparisons, or categorical distributions, and set `default_collapsed: true` on secondary detail tables.".into(),
            ),
        ));
    }
    let title_trimmed = spec.title.as_deref().map(str::trim).unwrap_or("");
    let title_lower = title_trimmed.to_ascii_lowercase();
    if title_trimmed.is_empty()
        || title_lower.starts_with("auto-generated")
        || title_lower.ends_with("_view")
    {
        warnings.push(warn_diag(
            "VISUAL_DEFAULT_TITLE",
            "$.title".into(),
            "View title is missing or looks like an unedited scaffold placeholder.".into(),
            Some("Set a concise, decision-oriented `title` describing the insight or operational cockpit.".into()),
        ));
    }
    warnings
}

fn check_unknown_fields(
    obj: &Map<String, Value>,
    path: &str,
    context_name: &str,
    allowed: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) {
    for k in obj.keys() {
        if !allowed.contains(&k.as_str()) {
            let suggestion = suggest_closest(k, allowed);
            let hint = match &suggestion {
                Some(s) => format!("Rename '{}' to '{}', or remove it.", k, s),
                None => format!("Remove '{}' — allowed fields on {} are: {}.", k, context_name, allowed.join(", ")),
            };
            issues.push(err_diag(
                "UNKNOWN_FIELD",
                format!("{}.{}", path, k),
                format!("Unknown field '{}' on {}.", k, context_name),
                allowed,
                suggestion,
                Some(hint),
                None,
            ));
        }
    }
}

fn parse_tone(val: &Value, path: &str, issues: &mut Vec<ViewDiagnostic>) -> Option<ViewTone> {
    let allowed = ["slate", "indigo", "emerald", "amber", "rose"];
    let Some(s) = val.as_str() else {
        issues.push(err_diag(
            "INVALID_TYPE",
            path.to_string(),
            "Expected string tone.".into(),
            &allowed,
            None,
            Some("Use one of: slate, indigo, emerald, amber, rose.".into()),
            None,
        ));
        return None;
    };
    match s {
        "slate" => Some(ViewTone::Slate),
        "indigo" => Some(ViewTone::Indigo),
        "emerald" => Some(ViewTone::Emerald),
        "amber" => Some(ViewTone::Amber),
        "rose" => Some(ViewTone::Rose),
        _ => {
            let sug = suggest_closest(s, &allowed);
            issues.push(err_diag(
                "INVALID_ENUM",
                path.to_string(),
                format!("Invalid tone '{}'.", s),
                &allowed,
                sug,
                Some("Choose a supported Chaosfold design-system tone.".into()),
                None,
            ));
            None
        }
    }
}

pub fn is_valid_column_format(fmt: &str) -> bool {
    if matches!(fmt, "text" | "mono" | "date" | "datetime" | "badge") {
        return true;
    }
    if let Some(prec) = fmt.strip_prefix("number:") {
        return prec.parse::<u8>().map(|d| d <= 6).unwrap_or(false);
    }
    if let Some(prec) = fmt.strip_prefix("percent:") {
        return prec.parse::<u8>().map(|d| d <= 4).unwrap_or(false);
    }
    false
}

fn require_non_empty_str(
    obj: &Map<String, Value>,
    field: &str,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> String {
    match obj.get(field) {
        Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_string(),
        Some(Value::String(_)) => {
            issues.push(err_diag(
                "EMPTY_STRING",
                format!("{}.{}", path, field),
                format!("Field '{}' must not be empty.", field),
                &[],
                None,
                Some(format!("Provide a non-empty string for '{}'.", field)),
                None,
            ));
            String::new()
        }
        Some(_) => {
            issues.push(err_diag(
                "INVALID_TYPE",
                format!("{}.{}", path, field),
                format!("Field '{}' must be a string.", field),
                &[],
                None,
                Some(format!("Pass '{}' as a JSON string.", field)),
                None,
            ));
            String::new()
        }
        None => {
            issues.push(err_diag(
                "MISSING_FIELD",
                format!("{}.{}", path, field),
                format!("Missing required field '{}'.", field),
                &[],
                None,
                Some(format!("Add required string field '{}'.", field)),
                None,
            ));
            String::new()
        }
    }
}

fn opt_string(
    obj: &Map<String, Value>,
    field: &str,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<String> {
    match obj.get(field) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        Some(_) => {
            issues.push(err_diag(
                "INVALID_TYPE",
                format!("{}.{}", path, field),
                format!("Optional field '{}' must be a string.", field),
                &[],
                None,
                None,
                None,
            ));
            None
        }
    }
}

/// Parse and validate a raw JSON text into `ViewSpec`, collecting ALL structural errors in a single pass.
pub fn validate_view_spec_str(
    raw_json: &str,
    default_mount: ViewMount,
) -> Result<(ViewSpec, Vec<ViewDiagnostic>), ViewValidationReport> {
    if raw_json.len() > MAX_VIEW_SPEC_BYTES {
        return Err(ViewValidationReport::from_issues(vec![err_diag(
            "SPEC_TOO_LARGE",
            "$".into(),
            format!(
                "ViewSpec JSON exceeds {} bytes (got {} bytes).",
                MAX_VIEW_SPEC_BYTES,
                raw_json.len()
            ),
            &[],
            None,
            Some("Keep ViewSpec declarative; push data into `chaosfold data` Parquet tables.".into()),
            None,
        )]));
    }
    let val: Value = match serde_json::from_str(raw_json) {
        Ok(v) => v,
        Err(e) => {
            return Err(ViewValidationReport::from_issues(vec![err_diag(
                "INVALID_JSON",
                "$".into(),
                format!("Malformed JSON syntax: {}", e),
                &[],
                None,
                Some("Pass valid UTF-8 JSON matching `chaosfold view schema --example`.".into()),
                None,
            )]))
        }
    };
    validate_view_spec_value(&val, default_mount)
}

pub fn validate_view_spec_value(
    val: &Value,
    default_mount: ViewMount,
) -> Result<(ViewSpec, Vec<ViewDiagnostic>), ViewValidationReport> {
    let mut issues = Vec::new();
    let Some(root) = val.as_object() else {
        return Err(ViewValidationReport::from_issues(vec![err_diag(
            "INVALID_TYPE",
            "$".into(),
            "ViewSpec root must be a JSON object.".into(),
            &[],
            None,
            Some("Run `chaosfold view schema --example` for a valid root object.".into()),
            None,
        )]));
    };

    check_unknown_fields(
        root,
        "$",
        "ViewSpec",
        &[
            "schema_v",
            "title",
            "description",
            "category",
            "mount",
            "inputs",
            "params",
            "queries",
            "blocks",
            "detail_drawer",
        ],
        &mut issues,
    );

    let schema_v = match root.get("schema_v") {
        Some(Value::Number(n)) if n.as_u64() == Some(1) => 1u32,
        Some(_) => {
            issues.push(err_diag(
                "UNSUPPORTED_SCHEMA_VERSION",
                "$.schema_v".into(),
                "Unsupported `schema_v` (only `1` is supported in V1).".into(),
                &["1"],
                None,
                Some("Set `\"schema_v\": 1`.".into()),
                Some(json!(1)),
            ));
            1u32
        }
        None => {
            issues.push(err_diag(
                "MISSING_FIELD",
                "$.schema_v".into(),
                "Missing required field `schema_v`.".into(),
                &["1"],
                None,
                Some("Add `\"schema_v\": 1` at the root.".into()),
                Some(json!(1)),
            ));
            1u32
        }
    };

    let title = opt_string(root, "title", "$", &mut issues);
    let description = opt_string(root, "description", "$", &mut issues);
    let category = match opt_string(root, "category", "$", &mut issues) {
        Some(raw_cat) => match normalize_view_category(&raw_cat) {
            Ok(norm) => Some(norm),
            Err(msg) => {
                issues.push(err_diag(
                    "INVALID_CATEGORY",
                    "$.category".into(),
                    msg,
                    &[],
                    None,
                    Some("Use a 1..=4 level slash-separated category path like `\"Engineering/Benchmarks\"`.".into()),
                    None,
                ));
                None
            }
        },
        None => None,
    };

    let mount = match root.get("mount") {
        None | Some(Value::Null) => default_mount,
        Some(Value::String(s)) if s == "nav" => ViewMount::Nav,
        Some(Value::String(s)) if s == "ws" => ViewMount::Ws,
        Some(other) => {
            let allowed = ["nav", "ws"];
            let sug = other.as_str().and_then(|s| suggest_closest(s, &allowed));
            issues.push(err_diag(
                "INVALID_ENUM",
                "$.mount".into(),
                format!("Invalid `mount` value {} (expected 'nav' or 'ws').", other),
                &allowed,
                sug,
                Some("Use `\"nav\"` for top-bar Views or `\"ws\"` for Workstream sub-tab.".into()),
                None,
            ));
            default_mount
        }
    };

    // inputs
    let mut inputs = BTreeMap::new();
    match root.get("inputs") {
        Some(Value::Object(map)) if !map.is_empty() => {
            for (alias, uri_val) in map {
                let p = format!("$.inputs.{}", alias);
                if !is_valid_sql_alias(alias) {
                    issues.push(err_diag(
                        "INVALID_INPUT_ALIAS",
                        p.clone(),
                        format!(
                            "Invalid input alias '{}' (must match `[a-zA-Z_][a-zA-Z0-9_]*` and cannot be `__result`).",
                            alias
                        ),
                        &[],
                        None,
                        Some("Use a short SQL table alias such as `t`, `m`, or `deploys`.".into()),
                        None,
                    ));
                }
                match uri_val.as_str().map(str::trim) {
                    Some(u) if !u.is_empty() => {
                        inputs.insert(alias.clone(), u.to_string());
                    }
                    _ => {
                        issues.push(err_diag(
                            "INVALID_INPUT_URI",
                            p,
                            format!("Input '{}' must map to a non-empty dataset URI string.", alias),
                            &[],
                            None,
                            Some("Example: `\"t\": \"data://shared/ops/slo_targets\"`.".into()),
                            None,
                        ));
                    }
                }
            }
        }
        Some(Value::Object(_)) => {
            issues.push(err_diag(
                "EMPTY_INPUTS",
                "$.inputs".into(),
                "`inputs` must declare at least one dataset alias (`{ \"alias\": \"data://...\" }`).".into(),
                &[],
                None,
                Some("Declare every dataset queried by SQL in `inputs`.".into()),
                Some(json!({ "t": "data://shared/ops/slo_targets" })),
            ));
        }
        _ => {
            issues.push(err_diag(
                "MISSING_FIELD",
                "$.inputs".into(),
                "Missing or invalid `inputs` object.".into(),
                &[],
                None,
                Some("Add `\"inputs\": { \"v\": \"data://shared/<domain>/<table>\" }`.".into()),
                None,
            ));
        }
    }

    // params (reserved hook for V2; must be empty object if present in V1)
    let mut params = BTreeMap::new();
    match root.get("params") {
        None | Some(Value::Null) => {}
        Some(Value::Object(m)) if m.is_empty() => {}
        Some(Value::Object(m)) => {
            for (k, v) in m {
                params.insert(k.clone(), v.clone());
            }
            issues.push(err_diag(
                "UNSUPPORTED_V1_PARAMS",
                "$.params".into(),
                "Parameterized queries (`params`) are reserved for V2; leave `params` empty `{}` in V1.".into(),
                &[],
                None,
                Some("Use `data_table.filters` (`pills`, `select`, `search`) for interactive filtering in V1.".into()),
                Some(json!({})),
            ));
        }
        Some(_) => {
            issues.push(err_diag(
                "INVALID_TYPE",
                "$.params".into(),
                "`params` must be a JSON object.".into(),
                &[],
                None,
                Some("Set `\"params\": {}` or omit it.".into()),
                None,
            ));
        }
    }

    let input_aliases: Vec<&str> = inputs.keys().map(String::as_str).collect();

    // queries
    let mut queries = BTreeMap::new();
    match root.get("queries") {
        Some(Value::Object(qmap)) if !qmap.is_empty() => {
            if qmap.len() > MAX_VIEW_QUERIES {
                issues.push(err_diag(
                    "TOO_MANY_QUERIES",
                    "$.queries".into(),
                    format!("At most {} named queries are allowed in V1 (got {}).", MAX_VIEW_QUERIES, qmap.len()),
                    &[],
                    None,
                    Some(format!("Consolidate related projections into <= {} named queries.", MAX_VIEW_QUERIES)),
                    None,
                ));
            }
            for (qname, qval) in qmap {
                let qpath = format!("$.queries.{}", qname);
                if !is_valid_sql_alias(qname) {
                    issues.push(err_diag(
                        "INVALID_QUERY_NAME",
                        qpath.clone(),
                        format!("Invalid query name '{}'.", qname),
                        &[],
                        None,
                        Some("Use an identifier like `main` or `summary`.".into()),
                        None,
                    ));
                }
                let Some(qobj) = qval.as_object() else {
                    issues.push(err_diag(
                        "INVALID_TYPE",
                        qpath,
                        "Query entry must be a JSON object.".into(),
                        &[],
                        None,
                        None,
                        None,
                    ));
                    continue;
                };
                check_unknown_fields(
                    qobj,
                    &qpath,
                    "QuerySpec",
                    &["sql", "max_rows", "base_coverage", "assertions"],
                    &mut issues,
                );
                let sql = require_non_empty_str(qobj, "sql", &qpath, &mut issues);
                if sql.len() > MAX_VIEW_SQL_CHARS {
                    issues.push(err_diag(
                        "SQL_TOO_LONG",
                        format!("{}.sql", qpath),
                        format!("Query SQL exceeds {} chars.", MAX_VIEW_SQL_CHARS),
                        &[],
                        None,
                        None,
                        None,
                    ));
                }
                let max_rows = match qobj.get("max_rows") {
                    None | Some(Value::Null) => DEFAULT_VIEW_DISPLAY_ROWS,
                    Some(Value::Number(n)) => match n.as_u64() {
                        Some(v) if (1..=MAX_VIEW_DISPLAY_ROWS as u64).contains(&v) => v as usize,
                        _ => {
                            issues.push(err_diag(
                                "INVALID_RANGE",
                                format!("{}.max_rows", qpath),
                                format!("`max_rows` must be between 1 and {}.", MAX_VIEW_DISPLAY_ROWS),
                                &[],
                                None,
                                Some(format!("Set `max_rows` between 1 and {} (default {}).", MAX_VIEW_DISPLAY_ROWS, DEFAULT_VIEW_DISPLAY_ROWS)),
                                None,
                            ));
                            DEFAULT_VIEW_DISPLAY_ROWS
                        }
                    },
                    Some(_) => {
                        issues.push(err_diag(
                            "INVALID_TYPE",
                            format!("{}.max_rows", qpath),
                            "`max_rows` must be an integer.".into(),
                            &[],
                            None,
                            None,
                            None,
                        ));
                        DEFAULT_VIEW_DISPLAY_ROWS
                    }
                };

                let base_coverage = parse_base_coverage(qobj, &qpath, &input_aliases, &mut issues);
                let assertions = parse_assertions(qobj, &qpath, &input_aliases, &mut issues);

                queries.insert(
                    qname.clone(),
                    QuerySpec {
                        sql,
                        max_rows,
                        base_coverage,
                        assertions,
                    },
                );
            }
        }
        Some(Value::Object(_)) => {
            issues.push(err_diag(
                "EMPTY_QUERIES",
                "$.queries".into(),
                "`queries` must define at least one named query (e.g. `main`).".into(),
                &[],
                None,
                None,
                None,
            ));
        }
        _ => {
            issues.push(err_diag(
                "MISSING_FIELD",
                "$.queries".into(),
                "Missing or invalid `queries` object.".into(),
                &[],
                None,
                Some("Add `\"queries\": { \"main\": { \"sql\": \"SELECT ...\" } }`.".into()),
                None,
            ));
        }
    }

    let query_names: Vec<&str> = queries.keys().map(String::as_str).collect();
    let blocks = parse_blocks(root, &query_names, &mut issues);
    let detail_drawer = parse_detail_drawer(root, &query_names, &mut issues);

    let report = ViewValidationReport::from_issues(issues);
    if !report.ok {
        return Err(report);
    }

    Ok((
        ViewSpec {
            schema_v,
            title,
            description,
            category,
            mount,
            inputs,
            params,
            queries,
            blocks,
            detail_drawer,
        },
        report.warnings,
    ))
}

fn parse_base_coverage(
    qobj: &Map<String, Value>,
    qpath: &str,
    input_aliases: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<BaseCoverageSpec> {
    let raw = qobj.get("base_coverage")?;
    if raw.is_null() {
        return None;
    }
    let bpath = format!("{}.base_coverage", qpath);
    let Some(bobj) = raw.as_object() else {
        issues.push(err_diag(
            "INVALID_TYPE",
            bpath,
            "`base_coverage` must be an object `{ \"input\": \"<alias>\", \"where_eq\"?: {...} }`.".into(),
            &[],
            None,
            None,
            None,
        ));
        return None;
    };
    check_unknown_fields(bobj, &bpath, "BaseCoverageSpec", &["input", "where_eq"], issues);
    let input = require_non_empty_str(bobj, "input", &bpath, issues);
    if !input.is_empty() && !input_aliases.contains(&input.as_str()) {
        let sug = suggest_closest(&input, input_aliases);
        issues.push(err_diag(
            "UNKNOWN_INPUT_ALIAS",
            format!("{}.input", bpath),
            format!("`base_coverage.input` '{}' is not declared in `inputs`.", input),
            input_aliases,
            sug,
            Some("Reference one of the aliases declared in `inputs`.".into()),
            None,
        ));
    }
    let mut where_eq = BTreeMap::new();
    match bobj.get("where_eq") {
        None | Some(Value::Null) => {}
        Some(Value::Object(m)) => {
            for (col, val) in m {
                if !is_valid_sql_alias(col) {
                    issues.push(err_diag(
                        "INVALID_COLUMN_IDENT",
                        format!("{}.where_eq.{}", bpath, col),
                        format!("Invalid column identifier '{}' in `where_eq`.", col),
                        &[],
                        None,
                        None,
                        None,
                    ));
                } else if matches!(val, Value::String(_) | Value::Number(_) | Value::Bool(_) | Value::Null) {
                    where_eq.insert(col.clone(), val.clone());
                } else {
                    issues.push(err_diag(
                        "INVALID_TYPE",
                        format!("{}.where_eq.{}", bpath, col),
                        "`where_eq` filter values must be scalar (string, number, boolean, or null).".into(),
                        &[],
                        None,
                        None,
                        None,
                    ));
                }
            }
        }
        Some(_) => {
            issues.push(err_diag(
                "INVALID_TYPE",
                format!("{}.where_eq", bpath),
                "`where_eq` must be a JSON object mapping column names to scalar values.".into(),
                &[],
                None,
                None,
                None,
            ));
        }
    }
    Some(BaseCoverageSpec { input, where_eq })
}

fn parse_assertions(
    qobj: &Map<String, Value>,
    qpath: &str,
    input_aliases: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<ViewAssertionSpec> {
    let Some(raw) = qobj.get("assertions") else {
        return Vec::new();
    };
    if raw.is_null() {
        return Vec::new();
    }
    let apath = format!("{}.assertions", qpath);
    let Some(arr) = raw.as_array() else {
        issues.push(err_diag(
            "INVALID_TYPE",
            apath,
            "`assertions` must be an array.".into(),
            &[],
            None,
            None,
            None,
        ));
        return Vec::new();
    };
    let mut seen_ids = BTreeSet::new();
    let mut out = Vec::new();
    let mut allowed_targets: Vec<&str> = vec!["__result"];
    allowed_targets.extend_from_slice(input_aliases);

    for (idx, item) in arr.iter().enumerate() {
        let ipath = format!("{}[{}]", apath, idx);
        let Some(obj) = item.as_object() else {
            issues.push(err_diag(
                "INVALID_TYPE",
                ipath,
                "Assertion item must be an object.".into(),
                &[],
                None,
                None,
                None,
            ));
            continue;
        };
        check_unknown_fields(
            obj,
            &ipath,
            "ViewAssertionSpec",
            &["id", "label", "description", "severity", "target", "rule"],
            issues,
        );
        let id = require_non_empty_str(obj, "id", &ipath, issues);
        if !id.is_empty() && !seen_ids.insert(id.clone()) {
            issues.push(err_diag(
                "DUPLICATE_ASSERTION_ID",
                format!("{}.id", ipath),
                format!("Duplicate assertion id '{}'. Each assertion requires a unique stable id.", id),
                &[],
                None,
                None,
                None,
            ));
        }
        let label = opt_string(obj, "label", &ipath, issues);
        let description = opt_string(obj, "description", &ipath, issues);
        let severity = match obj.get("severity") {
            None | Some(Value::Null) => AssertionSeverity::Error,
            Some(Value::String(s)) if s == "error" => AssertionSeverity::Error,
            Some(Value::String(s)) if s == "warn" => AssertionSeverity::Warn,
            Some(other) => {
                let allowed = ["error", "warn"];
                let sug = other.as_str().and_then(|s| suggest_closest(s, &allowed));
                issues.push(err_diag(
                    "INVALID_ENUM",
                    format!("{}.severity", ipath),
                    format!("Invalid assertion severity {} (expected 'error' or 'warn').", other),
                    &allowed,
                    sug,
                    None,
                    None,
                ));
                AssertionSeverity::Error
            }
        };
        let target = match opt_string(obj, "target", &ipath, issues) {
            None => "__result".into(),
            Some(t) => {
                if !allowed_targets.contains(&t.as_str()) {
                    let sug = suggest_closest(&t, &allowed_targets);
                    issues.push(err_diag(
                        "UNKNOWN_ASSERTION_TARGET",
                        format!("{}.target", ipath),
                        format!("Assertion target '{}' must be '__result' or a declared input alias.", t),
                        &allowed_targets,
                        sug,
                        None,
                        None,
                    ));
                }
                t
            }
        };
        if let Some(rule) = parse_assertion_rule(obj.get("rule"), &format!("{}.rule", ipath), issues) {
            out.push(ViewAssertionSpec {
                id,
                label,
                description,
                severity,
                target,
                rule,
            });
        }
    }
    out
}

fn parse_assertion_rule(
    raw: Option<&Value>,
    rpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<ViewAssertionRule> {
    let allowed_types = [
        "min_rows",
        "max_null_ratio",
        "unique_keys",
        "sql_scalar_assert",
        "freshness_max_hours",
    ];
    let Some(Value::Object(robj)) = raw else {
        issues.push(err_diag(
            "MISSING_FIELD",
            rpath.to_string(),
            "Assertion requires a `rule` object with `type`.".into(),
            &allowed_types,
            None,
            Some("Example: `{ \"type\": \"min_rows\", \"value\": 1 }`.".into()),
            None,
        ));
        return None;
    };
    let rtype = require_non_empty_str(robj, "type", rpath, issues);
    match rtype.as_str() {
        "min_rows" => {
            check_unknown_fields(robj, rpath, "MinRowsRule", &["type", "value"], issues);
            let value = match robj.get("value").and_then(Value::as_u64) {
                Some(v) => v as usize,
                None => {
                    issues.push(err_diag(
                        "INVALID_TYPE",
                        format!("{}.value", rpath),
                        "`min_rows.value` must be a non-negative integer.".into(),
                        &[],
                        None,
                        None,
                        None,
                    ));
                    0
                }
            };
            Some(ViewAssertionRule::MinRows { value })
        }
        "max_null_ratio" => {
            check_unknown_fields(robj, rpath, "MaxNullRatioRule", &["type", "column", "max_ratio"], issues);
            let column = require_non_empty_str(robj, "column", rpath, issues);
            let max_ratio = match robj.get("max_ratio").and_then(Value::as_f64) {
                Some(v) if (0.0..=1.0).contains(&v) => v,
                _ => {
                    issues.push(err_diag(
                        "INVALID_RANGE",
                        format!("{}.max_ratio", rpath),
                        "`max_null_ratio.max_ratio` must be a number in `[0.0, 1.0]`.".into(),
                        &[],
                        None,
                        None,
                        None,
                    ));
                    0.0
                }
            };
            Some(ViewAssertionRule::MaxNullRatio { column, max_ratio })
        }
        "unique_keys" => {
            check_unknown_fields(robj, rpath, "UniqueKeysRule", &["type", "columns"], issues);
            let mut columns = Vec::new();
            match robj.get("columns").and_then(Value::as_array) {
                Some(arr) if !arr.is_empty() => {
                    for (i, c) in arr.iter().enumerate() {
                        match c.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                            Some(s) => columns.push(s.to_string()),
                            None => issues.push(err_diag(
                                "INVALID_TYPE",
                                format!("{}.columns[{}]", rpath, i),
                                "Column name must be a non-empty string.".into(),
                                &[],
                                None,
                                None,
                                None,
                            )),
                        }
                    }
                }
                _ => issues.push(err_diag(
                    "INVALID_TYPE",
                    format!("{}.columns", rpath),
                    "`unique_keys.columns` must be a non-empty array of column names.".into(),
                    &[],
                    None,
                    None,
                    None,
                )),
            }
            Some(ViewAssertionRule::UniqueKeys { columns })
        }
        "sql_scalar_assert" => {
            check_unknown_fields(robj, rpath, "SqlScalarAssertRule", &["type", "sql", "op", "value"], issues);
            let sql = require_non_empty_str(robj, "sql", rpath, issues);
            let op = require_non_empty_str(robj, "op", rpath, issues);
            let allowed_ops = ["==", "=", "!=", ">", ">=", "<", "<="];
            if !op.is_empty() && !allowed_ops.contains(&op.as_str()) {
                issues.push(err_diag(
                    "INVALID_ENUM",
                    format!("{}.op", rpath),
                    format!("Unsupported scalar operator '{}'.", op),
                    &allowed_ops,
                    None,
                    None,
                    None,
                ));
            }
            let value = match robj.get("value").and_then(Value::as_f64) {
                Some(v) if v.is_finite() => v,
                _ => {
                    issues.push(err_diag(
                        "INVALID_TYPE",
                        format!("{}.value", rpath),
                        "`sql_scalar_assert.value` must be a finite number.".into(),
                        &[],
                        None,
                        None,
                        None,
                    ));
                    0.0
                }
            };
            Some(ViewAssertionRule::SqlScalarAssert { sql, op, value })
        }
        "freshness_max_hours" => {
            check_unknown_fields(robj, rpath, "FreshnessMaxHoursRule", &["type", "column", "max_hours"], issues);
            let column = require_non_empty_str(robj, "column", rpath, issues);
            let max_hours = match robj.get("max_hours").and_then(Value::as_f64) {
                Some(v) if v.is_finite() && v > 0.0 => v,
                _ => {
                    issues.push(err_diag(
                        "INVALID_RANGE",
                        format!("{}.max_hours", rpath),
                        "`freshness_max_hours.max_hours` must be a positive number.".into(),
                        &[],
                        None,
                        None,
                        None,
                    ));
                    24.0
                }
            };
            Some(ViewAssertionRule::FreshnessMaxHours { column, max_hours })
        }
        _ => {
            if !rtype.is_empty() {
                let sug = suggest_closest(&rtype, &allowed_types);
                issues.push(err_diag(
                    "INVALID_ENUM",
                    format!("{}.type", rpath),
                    format!("Unknown assertion rule type '{}'.", rtype),
                    &allowed_types,
                    sug,
                    None,
                    None,
                ));
            }
            None
        }
    }
}

fn check_query_ref(
    qref: &str,
    path: &str,
    query_names: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) {
    if !qref.is_empty() && !query_names.contains(&qref) {
        let sug = suggest_closest(qref, query_names);
        issues.push(err_diag(
            "UNKNOWN_QUERY_REF",
            path.to_string(),
            format!("Referenced query '{}' is not defined in `queries`.", qref),
            query_names,
            sug,
            Some("Reference one of the query keys declared under `queries`.".into()),
            None,
        ));
    }
}

fn parse_blocks(
    root: &Map<String, Value>,
    query_names: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<ViewBlock> {
    let Some(Value::Array(arr)) = root.get("blocks") else {
        issues.push(err_diag(
            "MISSING_FIELD",
            "$.blocks".into(),
            "Missing or invalid `blocks` array.".into(),
            &[],
            None,
            Some("Add at least one block (`assertion_banner`, `kpi_strip`, `data_table`, or `chart`).".into()),
            None,
        ));
        return Vec::new();
    };
    if arr.is_empty() || arr.len() > MAX_VIEW_BLOCKS {
        issues.push(err_diag(
            "INVALID_RANGE",
            "$.blocks".into(),
            format!("`blocks` must contain 1..={} items (got {}).", MAX_VIEW_BLOCKS, arr.len()),
            &[],
            None,
            None,
            None,
        ));
    }
    let allowed_block_types = ["assertion_banner", "kpi_strip", "data_table", "chart"];
    let mut seen_ids = BTreeSet::new();
    let mut out = Vec::new();

    for (idx, bval) in arr.iter().enumerate() {
        let bpath = format!("$.blocks[{}]", idx);
        let Some(bobj) = bval.as_object() else {
            issues.push(err_diag(
                "INVALID_TYPE",
                bpath,
                "Block item must be a JSON object.".into(),
                &[],
                None,
                None,
                None,
            ));
            continue;
        };
        let id = require_non_empty_str(bobj, "id", &bpath, issues);
        if !id.is_empty() && !seen_ids.insert(id.clone()) {
            issues.push(err_diag(
                "DUPLICATE_BLOCK_ID",
                format!("{}.id", bpath),
                format!("Duplicate block id '{}'.", id),
                &[],
                None,
                None,
                None,
            ));
        }
        let btype = require_non_empty_str(bobj, "type", &bpath, issues);
        let query = require_non_empty_str(bobj, "query", &bpath, issues);
        check_query_ref(&query, &format!("{}.query", bpath), query_names, issues);

        match btype.as_str() {
            "assertion_banner" => {
                check_unknown_fields(
                    bobj,
                    &bpath,
                    "AssertionBannerBlock",
                    &["id", "type", "query", "title", "span"],
                    issues,
                );
                let title = opt_string(bobj, "title", &bpath, issues);
                let span = opt_span(bobj, &bpath, issues);
                out.push(ViewBlock::AssertionBanner {
                    id,
                    query,
                    title,
                    span,
                });
            }
            "kpi_strip" => {
                check_unknown_fields(
                    bobj,
                    &bpath,
                    "KpiStripBlock",
                    &["id", "type", "query", "span", "items"],
                    issues,
                );
                let span = opt_span(bobj, &bpath, issues);
                let items = parse_kpi_items(bobj, &bpath, issues);
                out.push(ViewBlock::KpiStrip {
                    id,
                    query,
                    span,
                    items,
                });
            }
            "data_table" => {
                check_unknown_fields(
                    bobj,
                    &bpath,
                    "DataTableBlock",
                    &[
                        "id",
                        "type",
                        "query",
                        "title",
                        "span",
                        "row_key",
                        "default_sort",
                        "default_collapsed",
                        "filters",
                        "columns",
                    ],
                    issues,
                );
                let title = opt_string(bobj, "title", &bpath, issues);
                let span = opt_span(bobj, &bpath, issues);
                let row_key = parse_row_key(bobj, &bpath, issues);
                let default_sort = parse_sort(bobj, &bpath, issues);
                let default_collapsed = opt_bool(bobj, "default_collapsed", &bpath, issues);
                let filters = parse_table_filters(bobj, &bpath, issues);
                let columns = parse_table_columns(bobj, &bpath, issues);
                out.push(ViewBlock::DataTable {
                    id,
                    query,
                    title,
                    span,
                    row_key,
                    default_sort,
                    default_collapsed,
                    filters,
                    columns,
                });
            }
            "chart" => {
                check_unknown_fields(
                    bobj,
                    &bpath,
                    "ChartBlock",
                    &[
                        "id",
                        "type",
                        "query",
                        "title",
                        "span",
                        "chart_type",
                        "x_field",
                        "y_field",
                        "tone",
                        "tone_column",
                        "tone_rule",
                        "color_by_sign",
                        "group_by",
                        "group_label_column",
                        "subtitle_column",
                        "layers",
                        "ref_lines",
                        "ref_lines_query",
                        "regions",
                        "regions_query",
                        "sub_pane",
                        "marginal_y",
                    ],
                    issues,
                );
                let title = opt_string(bobj, "title", &bpath, issues);
                let span = opt_span(bobj, &bpath, issues);
                let layers = parse_chart_layers(bobj, &bpath, false, issues);
                let has_layers = !layers.is_empty();
                let chart_type = parse_chart_kind(bobj, &bpath, has_layers, issues);
                let x_field = require_non_empty_str(bobj, "x_field", &bpath, issues);
                let y_field = if has_layers || chart_type == ChartKind::Composed {
                    opt_string(bobj, "y_field", &bpath, issues)
                } else {
                    let y = require_non_empty_str(bobj, "y_field", &bpath, issues);
                    if y.is_empty() {
                        None
                    } else {
                        Some(y)
                    }
                };
                if has_layers && matches!(chart_type, ChartKind::Kpi | ChartKind::Hbar) {
                    issues.push(err_diag(
                        "INVALID_COMBINATION",
                        format!("{}.chart_type", bpath),
                        "`layers` cannot be combined with `chart_type: 'kpi'` or `'hbar'`.".into(),
                        &["composed", "bar", "line", "area"],
                        None,
                        Some("Omit `chart_type` or set `chart_type: \"composed\"` when using `layers`.".into()),
                        None,
                    ));
                }
                if !has_layers && chart_type == ChartKind::Composed {
                    issues.push(err_diag(
                        "MISSING_FIELD",
                        format!("{}.layers", bpath),
                        "`chart_type: 'composed'` requires a non-empty `layers` array.".into(),
                        &[],
                        None,
                        Some("Add 1..=6 entries under `layers` (`bar`, `line`, `area`, or `ohlc`).".into()),
                        None,
                    ));
                }
                let tone = opt_tone(bobj, "tone", &bpath, issues);
                let tone_column = opt_string(bobj, "tone_column", &bpath, issues);
                let tone_rule = parse_tone_rule(bobj, &bpath, issues);
                let color_by_sign = opt_bool(bobj, "color_by_sign", &bpath, issues);
                let group_by = opt_string(bobj, "group_by", &bpath, issues);
                let group_label_column = opt_string(bobj, "group_label_column", &bpath, issues);
                let subtitle_column = opt_string(bobj, "subtitle_column", &bpath, issues);
                let ref_lines = parse_chart_ref_lines(bobj, &bpath, issues);
                let ref_lines_query = parse_chart_ref_lines_query(bobj, &bpath, query_names, issues);
                let regions = parse_chart_regions(bobj, &bpath, issues);
                let regions_query = parse_chart_regions_query(bobj, &bpath, query_names, issues);
                let sub_pane = parse_chart_sub_pane(bobj, &bpath, issues);
                let marginal_y = parse_chart_marginal_y(bobj, &bpath, query_names, issues);
                out.push(ViewBlock::Chart {
                    id,
                    query,
                    title,
                    span,
                    chart_type,
                    x_field,
                    y_field,
                    tone,
                    tone_column,
                    tone_rule,
                    color_by_sign,
                    group_by,
                    group_label_column,
                    subtitle_column,
                    layers,
                    ref_lines,
                    ref_lines_query,
                    regions,
                    regions_query,
                    sub_pane,
                    marginal_y,
                });
            }
            _ => {
                if !btype.is_empty() {
                    let sug = suggest_closest(&btype, &allowed_block_types);
                    issues.push(err_diag(
                        "INVALID_ENUM",
                        format!("{}.type", bpath),
                        format!("Unsupported V1 block type '{}'.", btype),
                        &allowed_block_types,
                        sug,
                        Some("Supported V1 block types: assertion_banner, kpi_strip, data_table, chart.".into()),
                        None,
                    ));
                }
            }
        }
    }
    out
}

fn parse_kpi_items(
    bobj: &Map<String, Value>,
    bpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<KpiItemSpec> {
    let ipath = format!("{}.items", bpath);
    let Some(Value::Array(arr)) = bobj.get("items") else {
        issues.push(err_diag(
            "MISSING_FIELD",
            ipath,
            "`kpi_strip` requires a non-empty `items` array.".into(),
            &[],
            None,
            None,
            None,
        ));
        return Vec::new();
    };
    if arr.is_empty() || arr.len() > 8 {
        issues.push(err_diag(
            "INVALID_RANGE",
            ipath.clone(),
            format!("`kpi_strip.items` must contain 1..=8 items (got {}).", arr.len()),
            &[],
            None,
            None,
            None,
        ));
    }
    let allowed_aggs = ["count", "count_where", "sum", "avg", "min", "max"];
    let mut out = Vec::new();
    for (idx, val) in arr.iter().enumerate() {
        let p = format!("{}[{}]", ipath, idx);
        let Some(obj) = val.as_object() else {
            issues.push(err_diag("INVALID_TYPE", p, "KPI item must be an object.".into(), &[], None, None, None));
            continue;
        };
        check_unknown_fields(obj, &p, "KpiItemSpec", &["label", "agg", "column", "eq", "format", "tone"], issues);
        let label = require_non_empty_str(obj, "label", &p, issues);
        let agg_str = require_non_empty_str(obj, "agg", &p, issues);
        let agg = match agg_str.as_str() {
            "count" => KpiAgg::Count,
            "count_where" => KpiAgg::CountWhere,
            "sum" => KpiAgg::Sum,
            "avg" => KpiAgg::Avg,
            "min" => KpiAgg::Min,
            "max" => KpiAgg::Max,
            _ => {
                if !agg_str.is_empty() {
                    let sug = suggest_closest(&agg_str, &allowed_aggs);
                    issues.push(err_diag(
                        "INVALID_ENUM",
                        format!("{}.agg", p),
                        format!("Invalid KPI agg '{}'.", agg_str),
                        &allowed_aggs,
                        sug,
                        None,
                        None,
                    ));
                }
                KpiAgg::Count
            }
        };
        let column = opt_string(obj, "column", &p, issues);
        if agg != KpiAgg::Count && column.is_none() {
            issues.push(err_diag(
                "MISSING_FIELD",
                format!("{}.column", p),
                format!("KPI agg '{}' requires `column`.", agg_str),
                &[],
                None,
                None,
                None,
            ));
        }
        let eq = obj.get("eq").cloned();
        if agg == KpiAgg::CountWhere && eq.is_none() {
            issues.push(err_diag(
                "MISSING_FIELD",
                format!("{}.eq", p),
                "KPI agg `count_where` requires `eq` match value.".into(),
                &[],
                None,
                None,
                None,
            ));
        }
        let format = opt_string(obj, "format", &p, issues);
        if let Some(ref f) = format {
            if !is_valid_column_format(f) {
                issues.push(err_diag(
                    "INVALID_FORMAT",
                    format!("{}.format", p),
                    format!("Unsupported format '{}'.", f),
                    &["text", "mono", "date", "datetime", "number:0..6", "percent:0..4"],
                    None,
                    None,
                    None,
                ));
            }
        }
        let tone = obj
            .get("tone")
            .filter(|v| !v.is_null())
            .and_then(|v| parse_tone(v, &format!("{}.tone", p), issues));
        out.push(KpiItemSpec {
            label,
            agg,
            column,
            eq,
            format,
            tone,
        });
    }
    out
}

fn parse_row_key(
    bobj: &Map<String, Value>,
    bpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<String> {
    let p = format!("{}.row_key", bpath);
    match bobj.get("row_key") {
        Some(Value::String(s)) if !s.trim().is_empty() => vec![s.trim().to_string()],
        Some(Value::Array(arr)) if !arr.is_empty() => {
            let mut cols = Vec::new();
            for (i, item) in arr.iter().enumerate() {
                match item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(s) => cols.push(s.to_string()),
                    None => issues.push(err_diag(
                        "INVALID_TYPE",
                        format!("{}[{}]", p, i),
                        "`row_key` elements must be non-empty column strings.".into(),
                        &[],
                        None,
                        None,
                        None,
                    )),
                }
            }
            cols
        }
        _ => {
            issues.push(err_diag(
                "MISSING_FIELD",
                p,
                "`data_table.row_key` is required (string column name or non-empty array of key columns).".into(),
                &[],
                None,
                Some("Example: `\"row_key\": \"service\"` or `[\"sku\", \"warehouse\"]`.".into()),
                None,
            ));
            Vec::new()
        }
    }
}

fn parse_sort(
    bobj: &Map<String, Value>,
    bpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<SortSpec> {
    let raw = bobj.get("default_sort")?;
    if raw.is_null() {
        return None;
    }
    let spath = format!("{}.default_sort", bpath);
    let Some(sobj) = raw.as_object() else {
        issues.push(err_diag("INVALID_TYPE", spath, "`default_sort` must be an object.".into(), &[], None, None, None));
        return None;
    };
    check_unknown_fields(sobj, &spath, "SortSpec", &["column", "dir"], issues);
    let column = require_non_empty_str(sobj, "column", &spath, issues);
    let dir = match sobj.get("dir") {
        None | Some(Value::Null) => SortDir::Asc,
        Some(Value::String(s)) if s == "asc" => SortDir::Asc,
        Some(Value::String(s)) if s == "desc" => SortDir::Desc,
        Some(other) => {
            issues.push(err_diag(
                "INVALID_ENUM",
                format!("{}.dir", spath),
                format!("Invalid sort direction {} (expected 'asc' or 'desc').", other),
                &["asc", "desc"],
                None,
                None,
                None,
            ));
            SortDir::Asc
        }
    };
    Some(SortSpec { column, dir })
}

fn parse_table_filters(
    bobj: &Map<String, Value>,
    bpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<TableFilterSpec> {
    let Some(raw) = bobj.get("filters") else {
        return Vec::new();
    };
    if raw.is_null() {
        return Vec::new();
    }
    let fpath = format!("{}.filters", bpath);
    let Some(arr) = raw.as_array() else {
        issues.push(err_diag("INVALID_TYPE", fpath, "`filters` must be an array.".into(), &[], None, None, None));
        return Vec::new();
    };
    let allowed_kinds = ["pills", "select", "search"];
    let mut out = Vec::new();
    for (idx, val) in arr.iter().enumerate() {
        let p = format!("{}[{}]", fpath, idx);
        let Some(obj) = val.as_object() else {
            issues.push(err_diag("INVALID_TYPE", p, "Filter item must be an object.".into(), &[], None, None, None));
            continue;
        };
        check_unknown_fields(obj, &p, "TableFilterSpec", &["column", "kind", "label", "also_columns"], issues);
        let column = require_non_empty_str(obj, "column", &p, issues);
        let kstr = require_non_empty_str(obj, "kind", &p, issues);
        let kind = match kstr.as_str() {
            "pills" => FilterKind::Pills,
            "select" => FilterKind::Select,
            "search" => FilterKind::Search,
            _ => {
                if !kstr.is_empty() {
                    let sug = suggest_closest(&kstr, &allowed_kinds);
                    issues.push(err_diag(
                        "INVALID_ENUM",
                        format!("{}.kind", p),
                        format!("Invalid filter kind '{}'.", kstr),
                        &allowed_kinds,
                        sug,
                        None,
                        None,
                    ));
                }
                FilterKind::Search
            }
        };
        let label = opt_string(obj, "label", &p, issues);
        let mut also_columns = Vec::new();
        if let Some(ac_val) = obj.get("also_columns").filter(|v| !v.is_null()) {
            match ac_val.as_array() {
                Some(ac_arr) => {
                    for (j, item) in ac_arr.iter().enumerate() {
                        match item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                            Some(s) => also_columns.push(s.to_string()),
                            None => issues.push(err_diag(
                                "INVALID_TYPE",
                                format!("{}.also_columns[{}]", p, j),
                                "`also_columns` entries must be non-empty strings.".into(),
                                &[],
                                None,
                                None,
                                None,
                            )),
                        }
                    }
                }
                None => issues.push(err_diag(
                    "INVALID_TYPE",
                    format!("{}.also_columns", p),
                    "`also_columns` must be an array of column names.".into(),
                    &[],
                    None,
                    None,
                    None,
                )),
            }
        }
        out.push(TableFilterSpec {
            column,
            kind,
            label,
            also_columns,
        });
    }
    out
}

fn parse_table_columns(
    bobj: &Map<String, Value>,
    bpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<TableColumnSpec> {
    let cpath = format!("{}.columns", bpath);
    let Some(Value::Array(arr)) = bobj.get("columns") else {
        issues.push(err_diag(
            "MISSING_FIELD",
            cpath,
            "`data_table` requires a non-empty `columns` array.".into(),
            &[],
            None,
            None,
            None,
        ));
        return Vec::new();
    };
    if arr.is_empty() {
        issues.push(err_diag(
            "INVALID_RANGE",
            cpath.clone(),
            "`data_table.columns` must not be empty.".into(),
            &[],
            None,
            None,
            None,
        ));
    }
    let mut out = Vec::new();
    for (idx, val) in arr.iter().enumerate() {
        let p = format!("{}[{}]", cpath, idx);
        let Some(obj) = val.as_object() else {
            issues.push(err_diag("INVALID_TYPE", p, "Column item must be an object.".into(), &[], None, None, None));
            continue;
        };
        check_unknown_fields(
            obj,
            &p,
            "TableColumnSpec",
            &["key", "label", "format", "align", "tone_rule", "badge_map"],
            issues,
        );
        let key = require_non_empty_str(obj, "key", &p, issues);
        let label = require_non_empty_str(obj, "label", &p, issues);
        let format = opt_string(obj, "format", &p, issues);
        if let Some(ref f) = format {
            if !is_valid_column_format(f) {
                issues.push(err_diag(
                    "INVALID_FORMAT",
                    format!("{}.format", p),
                    format!("Unsupported column format '{}'.", f),
                    &["text", "mono", "date", "datetime", "number:0..6", "percent:0..4", "badge"],
                    None,
                    Some("Examples: `\"number:2\"`, `\"percent:1\"`, `\"badge\"`, `\"mono\"`, `\"date\"`.".into()),
                    None,
                ));
            }
        }
        let align = match obj.get("align") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s == "left" => Some(ColumnAlign::Left),
            Some(Value::String(s)) if s == "right" => Some(ColumnAlign::Right),
            Some(Value::String(s)) if s == "center" => Some(ColumnAlign::Center),
            Some(other) => {
                issues.push(err_diag(
                    "INVALID_ENUM",
                    format!("{}.align", p),
                    format!("Invalid column align {}.", other),
                    &["left", "right", "center"],
                    None,
                    None,
                    None,
                ));
                None
            }
        };
        let tone_rule = parse_tone_rule(obj, &p, issues);
        let badge_map = parse_badge_map(obj, &p, issues);
        out.push(TableColumnSpec {
            key,
            label,
            format,
            align,
            tone_rule,
            badge_map,
        });
    }
    out
}

fn parse_tone_rule(
    obj: &Map<String, Value>,
    cpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<ToneRuleSpec> {
    let raw = obj.get("tone_rule")?;
    if raw.is_null() {
        return None;
    }
    let tpath = format!("{}.tone_rule", cpath);
    let Some(tobj) = raw.as_object() else {
        issues.push(err_diag("INVALID_TYPE", tpath, "`tone_rule` must be an object.".into(), &[], None, None, None));
        return None;
    };
    check_unknown_fields(tobj, &tpath, "ToneRuleSpec", &["lt", "tone", "gt", "tone_hi"], issues);
    let lt = match tobj.get("lt") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_f64().filter(|n| n.is_finite()) {
            Some(n) => Some(n),
            None => {
                issues.push(err_diag("INVALID_TYPE", format!("{}.lt", tpath), "`lt` must be a finite number.".into(), &[], None, None, None));
                None
            }
        },
    };
    let gt = match tobj.get("gt") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_f64().filter(|n| n.is_finite()) {
            Some(n) => Some(n),
            None => {
                issues.push(err_diag("INVALID_TYPE", format!("{}.gt", tpath), "`gt` must be a finite number.".into(), &[], None, None, None));
                None
            }
        },
    };
    if lt.is_none() && gt.is_none() {
        issues.push(err_diag(
            "MISSING_FIELD",
            tpath.clone(),
            "`tone_rule` requires at least `lt` or `gt`.".into(),
            &["lt", "gt"],
            None,
            None,
            Some(json!({ "lt": 0.0, "tone": "emerald", "gt": 0.3, "tone_hi": "rose" })),
        ));
    }
    let tone = tobj
        .get("tone")
        .filter(|v| !v.is_null())
        .and_then(|v| parse_tone(v, &format!("{}.tone", tpath), issues));
    let tone_hi = tobj
        .get("tone_hi")
        .filter(|v| !v.is_null())
        .and_then(|v| parse_tone(v, &format!("{}.tone_hi", tpath), issues));
    Some(ToneRuleSpec {
        lt,
        tone,
        gt,
        tone_hi,
    })
}

fn parse_badge_map(
    obj: &Map<String, Value>,
    cpath: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> BTreeMap<String, BadgeEntrySpec> {
    let mut out = BTreeMap::new();
    let Some(raw) = obj.get("badge_map") else {
        return out;
    };
    if raw.is_null() {
        return out;
    }
    let bpath = format!("{}.badge_map", cpath);
    let Some(map) = raw.as_object() else {
        issues.push(err_diag("INVALID_TYPE", bpath, "`badge_map` must be an object.".into(), &[], None, None, None));
        return out;
    };
    for (k, v) in map {
        let ep = format!("{}.{}", bpath, k);
        let Some(eobj) = v.as_object() else {
            issues.push(err_diag("INVALID_TYPE", ep, "Badge entry must be `{ \"label\", \"tone\" }`.".into(), &[], None, None, None));
            continue;
        };
        check_unknown_fields(eobj, &ep, "BadgeEntrySpec", &["label", "tone"], issues);
        let label = require_non_empty_str(eobj, "label", &ep, issues);
        let tone = match eobj.get("tone") {
            Some(tv) => parse_tone(tv, &format!("{}.tone", ep), issues).unwrap_or(ViewTone::Slate),
            None => {
                issues.push(err_diag("MISSING_FIELD", format!("{}.tone", ep), "Missing `tone` on badge entry.".into(), &["slate", "indigo", "emerald", "amber", "rose"], None, None, None));
                ViewTone::Slate
            }
        };
        out.insert(k.clone(), BadgeEntrySpec { label, tone });
    }
    out
}

fn opt_span(obj: &Map<String, Value>, path: &str, issues: &mut Vec<ViewDiagnostic>) -> Option<u8> {
    match obj.get("span") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) if matches!(n.as_u64(), Some(1 | 2)) => {
            Some(n.as_u64().unwrap() as u8)
        }
        Some(_) => {
            issues.push(err_diag(
                "INVALID_RANGE",
                format!("{}.span", path),
                "`span` must be `1` (half-width on desktop) or `2` (full-width).".into(),
                &["1", "2"],
                None,
                None,
                None,
            ));
            None
        }
    }
}

fn opt_bool(
    obj: &Map<String, Value>,
    field: &str,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> bool {
    match obj.get(field) {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            issues.push(err_diag(
                "INVALID_TYPE",
                format!("{}.{}", path, field),
                format!("Optional field '{}' must be a boolean.", field),
                &[],
                None,
                None,
                None,
            ));
            false
        }
    }
}

fn opt_tone(
    obj: &Map<String, Value>,
    field: &str,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<ViewTone> {
    obj.get(field)
        .filter(|v| !v.is_null())
        .and_then(|v| parse_tone(v, &format!("{}.{}", path, field), issues))
}

fn opt_line_style(
    obj: &Map<String, Value>,
    field: &str,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<ChartLineStyle> {
    let allowed = ["solid", "dashed", "dotted"];
    match obj.get(field) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => match s.as_str() {
            "solid" => Some(ChartLineStyle::Solid),
            "dashed" => Some(ChartLineStyle::Dashed),
            "dotted" => Some(ChartLineStyle::Dotted),
            _ => {
                let sug = suggest_closest(s, &allowed);
                issues.push(err_diag(
                    "INVALID_ENUM",
                    format!("{}.{}", path, field),
                    format!("Invalid line style '{}'.", s),
                    &allowed,
                    sug,
                    None,
                    None,
                ));
                None
            }
        },
        Some(_) => {
            issues.push(err_diag(
                "INVALID_TYPE",
                format!("{}.{}", path, field),
                format!("Optional field '{}' must be a string ('solid', 'dashed', or 'dotted').", field),
                &allowed,
                None,
                None,
                None,
            ));
            None
        }
    }
}

fn require_finite_f64(
    obj: &Map<String, Value>,
    field: &str,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> f64 {
    match obj.get(field).and_then(Value::as_f64) {
        Some(v) if v.is_finite() => v,
        _ => {
            issues.push(err_diag(
                "INVALID_TYPE",
                format!("{}.{}", path, field),
                format!("Field '{}' must be a finite number.", field),
                &[],
                None,
                None,
                None,
            ));
            0.0
        }
    }
}

fn parse_chart_kind(
    bobj: &Map<String, Value>,
    bpath: &str,
    has_layers: bool,
    issues: &mut Vec<ViewDiagnostic>,
) -> ChartKind {
    let allowed = ["bar", "hbar", "line", "area", "kpi", "composed"];
    if has_layers && matches!(bobj.get("chart_type"), None | Some(Value::Null)) {
        return ChartKind::Composed;
    }
    let cstr = require_non_empty_str(bobj, "chart_type", bpath, issues);
    match cstr.as_str() {
        "bar" => ChartKind::Bar,
        "hbar" => ChartKind::Hbar,
        "line" => ChartKind::Line,
        "area" => ChartKind::Area,
        "kpi" => ChartKind::Kpi,
        "composed" => ChartKind::Composed,
        _ => {
            if !cstr.is_empty() {
                let sug = suggest_closest(&cstr, &allowed);
                issues.push(err_diag(
                    "INVALID_ENUM",
                    format!("{}.chart_type", bpath),
                    format!("Invalid chart_type '{}'.", cstr),
                    &allowed,
                    sug,
                    None,
                    None,
                ));
            }
            ChartKind::Bar
        }
    }
}

fn parse_chart_layers(
    obj: &Map<String, Value>,
    path: &str,
    required: bool,
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<ChartLayerSpec> {
    let lpath = format!("{}.layers", path);
    let raw = match obj.get("layers") {
        None | Some(Value::Null) => {
            if required {
                issues.push(err_diag(
                    "MISSING_FIELD",
                    lpath,
                    "`layers` must be a non-empty array.".into(),
                    &[],
                    None,
                    None,
                    None,
                ));
            }
            return Vec::new();
        }
        Some(v) => v,
    };
    let Some(arr) = raw.as_array() else {
        issues.push(err_diag(
            "INVALID_TYPE",
            lpath,
            "`layers` must be an array of layer objects.".into(),
            &[],
            None,
            None,
            None,
        ));
        return Vec::new();
    };
    if arr.is_empty() || arr.len() > MAX_CHART_LAYERS {
        issues.push(err_diag(
            "INVALID_RANGE",
            lpath.clone(),
            format!("`layers` must contain 1..={} items (got {}).", MAX_CHART_LAYERS, arr.len()),
            &[],
            None,
            None,
            None,
        ));
    }
    let allowed_kinds = ["bar", "line", "area", "ohlc"];
    let mut out = Vec::new();
    for (idx, item) in arr.iter().enumerate() {
        let p = format!("{}[{}]", lpath, idx);
        let Some(lobj) = item.as_object() else {
            issues.push(err_diag("INVALID_TYPE", p, "Chart layer must be an object.".into(), &[], None, None, None));
            continue;
        };
        let kind_str = require_non_empty_str(lobj, "kind", &p, issues);
        let kind = match kind_str.as_str() {
            "bar" => ChartLayerKind::Bar,
            "line" => ChartLayerKind::Line,
            "area" => ChartLayerKind::Area,
            "ohlc" => ChartLayerKind::Ohlc,
            _ => {
                if !kind_str.is_empty() {
                    let sug = suggest_closest(&kind_str, &allowed_kinds);
                    issues.push(err_diag(
                        "INVALID_ENUM",
                        format!("{}.kind", p),
                        format!("Invalid chart layer kind '{}'.", kind_str),
                        &allowed_kinds,
                        sug,
                        None,
                        None,
                    ));
                }
                continue;
            }
        };
        if kind == ChartLayerKind::Ohlc {
            check_unknown_fields(
                lobj,
                &p,
                "OhlcChartLayerSpec",
                &[
                    "kind",
                    "label",
                    "open_field",
                    "high_field",
                    "low_field",
                    "close_field",
                    "up_tone",
                    "down_tone",
                    "tone_column",
                    "callout_column",
                ],
                issues,
            );
            let open = require_non_empty_str(lobj, "open_field", &p, issues);
            let high = require_non_empty_str(lobj, "high_field", &p, issues);
            let low = require_non_empty_str(lobj, "low_field", &p, issues);
            let close = require_non_empty_str(lobj, "close_field", &p, issues);
            out.push(ChartLayerSpec {
                kind,
                label: opt_string(lobj, "label", &p, issues),
                y_field: None,
                open_field: Some(open),
                high_field: Some(high),
                low_field: Some(low),
                close_field: Some(close),
                tone: None,
                up_tone: opt_tone(lobj, "up_tone", &p, issues),
                down_tone: opt_tone(lobj, "down_tone", &p, issues),
                tone_column: opt_string(lobj, "tone_column", &p, issues),
                tone_rule: None,
                color_by_sign: false,
                style: None,
                callout_column: opt_string(lobj, "callout_column", &p, issues),
            });
        } else {
            check_unknown_fields(
                lobj,
                &p,
                "ChartLayerSpec",
                &[
                    "kind",
                    "label",
                    "y_field",
                    "tone",
                    "tone_column",
                    "tone_rule",
                    "color_by_sign",
                    "style",
                    "callout_column",
                ],
                issues,
            );
            let y = require_non_empty_str(lobj, "y_field", &p, issues);
            out.push(ChartLayerSpec {
                kind,
                label: opt_string(lobj, "label", &p, issues),
                y_field: Some(y),
                open_field: None,
                high_field: None,
                low_field: None,
                close_field: None,
                tone: opt_tone(lobj, "tone", &p, issues),
                up_tone: None,
                down_tone: None,
                tone_column: opt_string(lobj, "tone_column", &p, issues),
                tone_rule: parse_tone_rule(lobj, &p, issues),
                color_by_sign: opt_bool(lobj, "color_by_sign", &p, issues),
                style: opt_line_style(lobj, "style", &p, issues),
                callout_column: opt_string(lobj, "callout_column", &p, issues),
            });
        }
    }
    out
}

fn parse_chart_ref_lines(
    obj: &Map<String, Value>,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<ChartRefLineSpec> {
    let Some(raw) = obj.get("ref_lines").filter(|v| !v.is_null()) else {
        return Vec::new();
    };
    let rpath = format!("{}.ref_lines", path);
    let Some(arr) = raw.as_array() else {
        issues.push(err_diag("INVALID_TYPE", rpath, "`ref_lines` must be an array.".into(), &[], None, None, None));
        return Vec::new();
    };
    let mut out = Vec::new();
    for (idx, item) in arr.iter().enumerate() {
        let p = format!("{}[{}]", rpath, idx);
        let Some(robj) = item.as_object() else {
            issues.push(err_diag("INVALID_TYPE", p, "Reference line item must be an object.".into(), &[], None, None, None));
            continue;
        };
        check_unknown_fields(robj, &p, "ChartRefLineSpec", &["value", "label", "tone", "style"], issues);
        out.push(ChartRefLineSpec {
            value: require_finite_f64(robj, "value", &p, issues),
            label: opt_string(robj, "label", &p, issues),
            tone: opt_tone(robj, "tone", &p, issues),
            style: opt_line_style(robj, "style", &p, issues),
        });
    }
    out
}

fn parse_chart_ref_lines_query(
    obj: &Map<String, Value>,
    path: &str,
    query_names: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<ChartRefLinesQuerySpec> {
    let raw = obj.get("ref_lines_query").filter(|v| !v.is_null())?;
    let rpath = format!("{}.ref_lines_query", path);
    let Some(robj) = raw.as_object() else {
        issues.push(err_diag("INVALID_TYPE", rpath, "`ref_lines_query` must be an object.".into(), &[], None, None, None));
        return None;
    };
    check_unknown_fields(
        robj,
        &rpath,
        "ChartRefLinesQuerySpec",
        &["query", "value_field", "label_field", "tone_field", "style_field"],
        issues,
    );
    let query = require_non_empty_str(robj, "query", &rpath, issues);
    check_query_ref(&query, &format!("{}.query", rpath), query_names, issues);
    Some(ChartRefLinesQuerySpec {
        query,
        value_field: require_non_empty_str(robj, "value_field", &rpath, issues),
        label_field: opt_string(robj, "label_field", &rpath, issues),
        tone_field: opt_string(robj, "tone_field", &rpath, issues),
        style_field: opt_string(robj, "style_field", &rpath, issues),
    })
}

fn parse_chart_regions(
    obj: &Map<String, Value>,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Vec<ChartRegionSpec> {
    let Some(raw) = obj.get("regions").filter(|v| !v.is_null()) else {
        return Vec::new();
    };
    let rpath = format!("{}.regions", path);
    let Some(arr) = raw.as_array() else {
        issues.push(err_diag("INVALID_TYPE", rpath, "`regions` must be an array.".into(), &[], None, None, None));
        return Vec::new();
    };
    let mut out = Vec::new();
    for (idx, item) in arr.iter().enumerate() {
        let p = format!("{}[{}]", rpath, idx);
        let Some(robj) = item.as_object() else {
            issues.push(err_diag("INVALID_TYPE", p, "Region item must be an object.".into(), &[], None, None, None));
            continue;
        };
        check_unknown_fields(
            robj,
            &p,
            "ChartRegionSpec",
            &["x_start", "x_end", "y_min", "y_max", "label", "tone"],
            issues,
        );
        out.push(ChartRegionSpec {
            x_start: opt_string(robj, "x_start", &p, issues),
            x_end: opt_string(robj, "x_end", &p, issues),
            y_min: require_finite_f64(robj, "y_min", &p, issues),
            y_max: require_finite_f64(robj, "y_max", &p, issues),
            label: opt_string(robj, "label", &p, issues),
            tone: opt_tone(robj, "tone", &p, issues),
        });
    }
    out
}

fn parse_chart_regions_query(
    obj: &Map<String, Value>,
    path: &str,
    query_names: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<ChartRegionsQuerySpec> {
    let raw = obj.get("regions_query").filter(|v| !v.is_null())?;
    let rpath = format!("{}.regions_query", path);
    let Some(robj) = raw.as_object() else {
        issues.push(err_diag("INVALID_TYPE", rpath, "`regions_query` must be an object.".into(), &[], None, None, None));
        return None;
    };
    check_unknown_fields(
        robj,
        &rpath,
        "ChartRegionsQuerySpec",
        &[
            "query",
            "x_start_field",
            "x_end_field",
            "y_min_field",
            "y_max_field",
            "label_field",
            "tone_field",
        ],
        issues,
    );
    let query = require_non_empty_str(robj, "query", &rpath, issues);
    check_query_ref(&query, &format!("{}.query", rpath), query_names, issues);
    Some(ChartRegionsQuerySpec {
        query,
        x_start_field: opt_string(robj, "x_start_field", &rpath, issues),
        x_end_field: opt_string(robj, "x_end_field", &rpath, issues),
        y_min_field: require_non_empty_str(robj, "y_min_field", &rpath, issues),
        y_max_field: require_non_empty_str(robj, "y_max_field", &rpath, issues),
        label_field: opt_string(robj, "label_field", &rpath, issues),
        tone_field: opt_string(robj, "tone_field", &rpath, issues),
    })
}

fn parse_chart_sub_pane(
    obj: &Map<String, Value>,
    path: &str,
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<ChartSubPaneSpec> {
    let raw = obj.get("sub_pane").filter(|v| !v.is_null())?;
    let spath = format!("{}.sub_pane", path);
    let Some(sobj) = raw.as_object() else {
        issues.push(err_diag("INVALID_TYPE", spath, "`sub_pane` must be an object.".into(), &[], None, None, None));
        return None;
    };
    check_unknown_fields(sobj, &spath, "ChartSubPaneSpec", &["title", "layers", "ref_lines"], issues);
    Some(ChartSubPaneSpec {
        title: opt_string(sobj, "title", &spath, issues),
        layers: parse_chart_layers(sobj, &spath, true, issues),
        ref_lines: parse_chart_ref_lines(sobj, &spath, issues),
    })
}

fn parse_chart_marginal_y(
    obj: &Map<String, Value>,
    path: &str,
    query_names: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<ChartMarginalYSpec> {
    let raw = obj.get("marginal_y").filter(|v| !v.is_null())?;
    let mpath = format!("{}.marginal_y", path);
    let Some(mobj) = raw.as_object() else {
        issues.push(err_diag("INVALID_TYPE", mpath, "`marginal_y` must be an object.".into(), &[], None, None, None));
        return None;
    };
    check_unknown_fields(
        mobj,
        &mpath,
        "ChartMarginalYSpec",
        &[
            "query",
            "title",
            "y_low_field",
            "y_high_field",
            "value_field",
            "tone_field",
            "caption_field",
        ],
        issues,
    );
    let query = require_non_empty_str(mobj, "query", &mpath, issues);
    check_query_ref(&query, &format!("{}.query", mpath), query_names, issues);
    Some(ChartMarginalYSpec {
        query,
        title: opt_string(mobj, "title", &mpath, issues),
        y_low_field: require_non_empty_str(mobj, "y_low_field", &mpath, issues),
        y_high_field: require_non_empty_str(mobj, "y_high_field", &mpath, issues),
        value_field: require_non_empty_str(mobj, "value_field", &mpath, issues),
        tone_field: opt_string(mobj, "tone_field", &mpath, issues),
        caption_field: opt_string(mobj, "caption_field", &mpath, issues),
    })
}

fn parse_detail_drawer(
    root: &Map<String, Value>,
    query_names: &[&str],
    issues: &mut Vec<ViewDiagnostic>,
) -> Option<DetailDrawerSpec> {
    let raw = root.get("detail_drawer")?;
    if raw.is_null() {
        return None;
    }
    let dpath = "$.detail_drawer";
    let Some(dobj) = raw.as_object() else {
        issues.push(err_diag("INVALID_TYPE", dpath.into(), "`detail_drawer` must be an object.".into(), &[], None, None, None));
        return None;
    };
    check_unknown_fields(
        dobj,
        dpath,
        "DetailDrawerSpec",
        &["query", "title_column", "subtitle_column", "ref_link", "memory_key_column", "actions"],
        issues,
    );
    let query = require_non_empty_str(dobj, "query", dpath, issues);
    check_query_ref(&query, "$.detail_drawer.query", query_names, issues);
    let title_column = require_non_empty_str(dobj, "title_column", dpath, issues);
    let subtitle_column = opt_string(dobj, "subtitle_column", dpath, issues);
    let memory_key_column = opt_string(dobj, "memory_key_column", dpath, issues);

    let ref_link = match dobj.get("ref_link") {
        None | Some(Value::Null) => None,
        Some(Value::Object(robj)) => {
            let rpath = "$.detail_drawer.ref_link";
            check_unknown_fields(robj, rpath, "RefLinkSpec", &["workstream_column", "ref_id_column"], issues);
            let workstream_column = require_non_empty_str(robj, "workstream_column", rpath, issues);
            let ref_id_column = require_non_empty_str(robj, "ref_id_column", rpath, issues);
            Some(RefLinkSpec {
                workstream_column,
                ref_id_column,
            })
        }
        Some(_) => {
            issues.push(err_diag("INVALID_TYPE", "$.detail_drawer.ref_link".into(), "`ref_link` must be an object.".into(), &[], None, None, None));
            None
        }
    };

    let mut actions = Vec::new();
    if let Some(aval) = dobj.get("actions").filter(|v| !v.is_null()) {
        match aval.as_array() {
            Some(arr) => {
                for (i, item) in arr.iter().enumerate() {
                    let ap = format!("$.detail_drawer.actions[{}]", i);
                    let Some(aobj) = item.as_object() else {
                        issues.push(err_diag("INVALID_TYPE", ap, "Drawer action must be an object.".into(), &[], None, None, None));
                        continue;
                    };
                    check_unknown_fields(aobj, &ap, "DrawerActionSpec", &["when", "kind", "label", "template"], issues);
                    let kind = require_non_empty_str(aobj, "kind", &ap, issues);
                    if !kind.is_empty() && kind != "copy_prompt" {
                        let sug = suggest_closest(&kind, &["copy_prompt"]);
                        issues.push(err_diag(
                            "INVALID_ENUM",
                            format!("{}.kind", ap),
                            format!("Unsupported V1 drawer action kind '{}' (only 'copy_prompt' is supported in V1).", kind),
                            &["copy_prompt"],
                            sug,
                            None,
                            None,
                        ));
                    }
                    let label = require_non_empty_str(aobj, "label", &ap, issues);
                    let template = require_non_empty_str(aobj, "template", &ap, issues);
                    let when = match aobj.get("when") {
                        None | Some(Value::Null) => None,
                        Some(Value::Object(wobj)) => {
                            let wp = format!("{}.when", ap);
                            check_unknown_fields(wobj, &wp, "ActionConditionSpec", &["column", "eq"], issues);
                            let column = require_non_empty_str(wobj, "column", &wp, issues);
                            let eq = match wobj.get("eq") {
                                Some(v) => v.clone(),
                                None => {
                                    issues.push(err_diag("MISSING_FIELD", format!("{}.eq", wp), "Missing `eq` in `when`.".into(), &[], None, None, None));
                                    Value::Null
                                }
                            };
                            Some(ActionConditionSpec { column, eq })
                        }
                        Some(_) => {
                            issues.push(err_diag("INVALID_TYPE", format!("{}.when", ap), "`when` must be an object.".into(), &[], None, None, None));
                            None
                        }
                    };
                    actions.push(DrawerActionSpec {
                        when,
                        kind,
                        label,
                        template,
                    });
                }
            }
            None => issues.push(err_diag("INVALID_TYPE", "$.detail_drawer.actions".into(), "`actions` must be an array.".into(), &[], None, None, None)),
        }
    }

    Some(DetailDrawerSpec {
        query,
        title_column,
        subtitle_column,
        ref_link,
        memory_key_column,
        actions,
    })
}

pub fn view_v1_schema_doc(include_example: bool) -> Value {
    let mut doc = json!({
        "tier": VIEW_TIER_V1,
        "schema_v": 1,
        "uri_formats": [
            "view://shared/<domain>/<name>",
            "@shared/<domain>/<name>",
            "view://ws/<workstream_slug>/<name>",
            "@ws/<name>"
        ],
        "root_fields": {
            "schema_v": "1 (required)",
            "title": "optional string",
            "description": "optional string",
            "category": "optional hierarchical category path (e.g. 'Engineering/Benchmarks', 1..=4 levels) for the Workbench Views Smart Categories tree",
            "mount": "'nav' (top-bar Views) | 'ws' (Workstream sub-tab)",
            "inputs": "{ <sql_alias>: 'data://shared/<domain>/<table>' | 'data://ws/<slug>/<table>[@vN]' } (required, non-empty)",
            "queries": "{ <query_name>: { sql, max_rows?: 1..2000, base_coverage?: { input, where_eq? }, assertions?: [{ id, label?, description?, severity?: 'error'|'warn', target?: '__result'|<input_alias>, rule }] } } (1..8 queries)",
            "blocks": "[ assertion_banner | kpi_strip | data_table | chart ] (1..12 blocks; each supports optional span: 1|2 for responsive 2-col desktop grid; data_table supports optional default_collapsed: bool)",
            "chart_block": "chart supports chart_type: 'bar'|'hbar'|'line'|'area'|'kpi'|'composed', tone/tone_column/tone_rule/color_by_sign, group_by/group_label_column/subtitle_column, layers (1..6 of bar|line|area|ohlc), ref_lines / ref_lines_query, regions / regions_query, shared-X sub_pane, and shared-Y marginal_y histogram",
            "detail_drawer": "optional { query, title_column, subtitle_column?, ref_link?: { workstream_column, ref_id_column }, memory_key_column?, actions?: [{ when?: { column, eq }, kind: 'copy_prompt', label, template }] }"
        },
        "assertion_rules": [
            { "type": "min_rows", "value": 1 },
            { "type": "max_null_ratio", "column": "<col>", "max_ratio": 0.0 },
            { "type": "unique_keys", "columns": ["<col>"] },
            { "type": "sql_scalar_assert", "sql": "SELECT COUNT(*) FROM __result WHERE ...", "op": "==", "value": 0 },
            { "type": "freshness_max_hours", "column": "<rfc3339_col>", "max_hours": 24.0 }
        ],
        "column_formats": ["text", "mono", "date", "datetime", "number:0..6", "percent:0..4", "badge"],
        "tones": ["slate", "indigo", "emerald", "amber", "rose"],
        "scaffold_tip": "Run `chaosfold view scaffold <data_uri...> --mount ws|nav` to generate a visual-first draft view_v1 spec, then refine its title, SQL aggregations, and charts before `chaosfold view put`."
    });
    if include_example {
        doc.as_object_mut().expect("schema object").insert(
            "example".into(),
            json!({
                "schema_v": 1,
                "title": "Service Latency Monitor",
                "mount": "nav",
                "inputs": {
                    "t": "data://shared/ops/slo_targets",
                    "d": "data://shared/ops/deploys",
                    "m": "data://shared/ops/latency_samples"
                },
                "queries": {
                    "main": {
                        "sql": "WITH agg_d AS (SELECT service, SUM(instances) AS instances FROM d GROUP BY service) SELECT t.service, t.owner, m.p99_ms, t.slo_low_ms, t.slo_high_ms, ROUND((m.p99_ms - t.slo_low_ms) / NULLIF(t.slo_low_ms, 0), 4) AS vs_slo_pct, COALESCE(agg_d.instances, 0) AS instances, CASE WHEN m.p99_ms IS NULL THEN 'MISSING_SAMPLE' WHEN m.p99_ms < t.slo_low_ms AND COALESCE(agg_d.instances, 0) = 0 THEN 'IDLE_FAST' WHEN m.p99_ms > t.slo_high_ms AND COALESCE(agg_d.instances, 0) > 0 THEN 'SLO_BREACH' ELSE 'HEALTHY_ZONE' END AS health_signal, m.sampled_ts, t.workstream_slug, t.ref_id, t.memory_key FROM t LEFT JOIN agg_d ON t.service = agg_d.service LEFT JOIN m ON t.service = m.service",
                        "max_rows": 500,
                        "base_coverage": { "input": "t" },
                        "assertions": [
                            { "id": "non_empty", "label": "Service Catalog Non-Empty", "severity": "error", "rule": { "type": "min_rows", "value": 1 } },
                            { "id": "sample_freshness", "label": "Telemetry Freshness Watch", "description": "Latency samples should refresh within 24h for active services.", "severity": "warn", "rule": { "type": "freshness_max_hours", "column": "sampled_ts", "max_hours": 24.0 } }
                        ]
                    }
                },
                "blocks": [
                    { "id": "health", "type": "assertion_banner", "query": "main" },
                    { "id": "kpis", "type": "kpi_strip", "query": "main", "items": [
                        { "label": "Idle Fast", "agg": "count_where", "column": "health_signal", "eq": "IDLE_FAST", "tone": "emerald" },
                        { "label": "SLO Breach", "agg": "count_where", "column": "health_signal", "eq": "SLO_BREACH", "tone": "rose" }
                    ]},
                    { "id": "grid", "type": "data_table", "query": "main", "row_key": "service", "default_sort": { "column": "vs_slo_pct", "dir": "asc" }, "filters": [
                        { "column": "health_signal", "kind": "pills", "label": "Status" },
                        { "column": "service", "kind": "search", "label": "Search", "also_columns": ["owner"] }
                    ], "columns": [
                        { "key": "service", "label": "Service", "format": "mono" },
                        { "key": "owner", "label": "Team" },
                        { "key": "p99_ms", "label": "p99 (ms)", "format": "number:2" },
                        { "key": "vs_slo_pct", "label": "Vs SLO", "format": "percent:1", "tone_rule": { "lt": 0.0, "tone": "emerald", "gt": 0.3, "tone_hi": "rose" } },
                        { "key": "health_signal", "label": "Status", "format": "badge", "badge_map": {
                            "IDLE_FAST": { "label": "Idle · Fast", "tone": "emerald" },
                            "SLO_BREACH": { "label": "SLO · Breach", "tone": "rose" },
                            "HEALTHY_ZONE": { "label": "Healthy Zone", "tone": "slate" },
                            "MISSING_SAMPLE": { "label": "Missing Sample", "tone": "amber" }
                        }}
                    ]},
                    { "id": "latency_gap_chart", "type": "chart", "query": "main", "title": "Latency Gap vs SLO Target", "chart_type": "bar", "x_field": "service", "y_field": "vs_slo_pct", "color_by_sign": true, "ref_lines": [{ "value": 0.0, "label": "SLO Target", "tone": "slate", "style": "dashed" }] }
                ],
                "detail_drawer": {
                    "query": "main",
                    "title_column": "owner",
                    "subtitle_column": "service",
                    "ref_link": { "workstream_column": "workstream_slug", "ref_id_column": "ref_id" },
                    "memory_key_column": "memory_key",
                    "actions": [
                        { "when": { "column": "health_signal", "eq": "SLO_BREACH" }, "kind": "copy_prompt", "label": "Copy Investigation Prompt", "template": "Investigate {{service}} ({{owner}}) at p99 {{p99_ms}}ms vs slo_high_ms {{slo_high_ms}}ms." }
                    ]
                }
            }),
        );
    }
    doc
}
