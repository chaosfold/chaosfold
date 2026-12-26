use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub(crate) fn is_false(v: &bool) -> bool {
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
    SqlScalarAssert {
        sql: String,
        op: String,
        value: Value,
    },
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
