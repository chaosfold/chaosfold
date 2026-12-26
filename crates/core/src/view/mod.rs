use crate::models::normalize_virtual_path;

mod assertions;
mod blocks;
mod chart;
mod field_parsers;
mod schema_doc;
mod types;
mod validate;

pub use schema_doc::view_v1_schema_doc;
pub use types::*;
pub use validate::{validate_view_spec_str, validate_view_spec_value};

use field_parsers::warn_diag;

pub const VIEW_TIER_V1: &str = "view_v1";
pub use crate::limits::MAX_VIEW_SPEC_BYTES;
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

fn parse_shared_view_uri(rest: &str, raw: &str) -> Result<ParsedViewUri, String> {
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
    Ok(ParsedViewUri {
        uri: format!("view://shared/{}/{}", norm_domain, clean_name),
        namespace: "shared".into(),
        owner_slug: norm_domain,
        name: clean_name,
        default_mount: ViewMount::Nav,
    })
}

fn build_ws_view_uri(ws_raw: &str, name_raw: &str) -> Result<ParsedViewUri, String> {
    let clean_ws = clean_view_segment(ws_raw)?;
    let clean_name = clean_view_segment(name_raw)?;
    Ok(ParsedViewUri {
        uri: format!("view://ws/{}/{}", clean_ws, clean_name),
        namespace: "ws".into(),
        owner_slug: clean_ws,
        name: clean_name,
        default_mount: ViewMount::Ws,
    })
}

pub fn parse_view_uri(raw: &str, bound_ws_slug: Option<&str>) -> Result<ParsedViewUri, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(
            "view target URI is required (e.g. `view://shared/<domain>/<name>` or `@ws/<name>`)"
                .into(),
        );
    }
    let without_frag = trimmed.split('#').next().unwrap_or(trimmed);

    if let Some(rest) = without_frag
        .strip_prefix("view://shared/")
        .or_else(|| without_frag.strip_prefix("@shared/"))
    {
        return parse_shared_view_uri(rest, raw);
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
        return build_ws_view_uri(ws, rest);
    }
    if let Some(rest) = without_frag
        .strip_prefix("view://ws/")
        .or_else(|| without_frag.strip_prefix("ws/"))
    {
        let (ws_part, name_part) = rest.split_once('/').ok_or_else(|| {
            format!("expected `view://ws/<workstream_slug>/<name>`, got '{}'", raw)
        })?;
        return build_ws_view_uri(ws_part, name_part);
    }
    if !without_frag.contains("://") && !without_frag.contains('/') {
        if let Some(ws) = bound_ws_slug.filter(|s| !s.trim().is_empty()) {
            return build_ws_view_uri(ws, without_frag);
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
    if !(first.is_ascii_alphabetic() || first == '_') || ident.eq_ignore_ascii_case("__result") {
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
            Some("Keep raw lookup/audit tables in `chaosfold data` (browsable via Workbench DataTableExplorer), or add charts, KPI strips, and analytical SQL aggregations for visual comprehension.".into()),
        ));
    }
    if charts == 0 && tables >= 3 {
        warnings.push(warn_diag(
            "VISUAL_NO_CHARTS_MULTI_TABLE",
            "$.blocks".into(),
            format!("This view renders {} data tables with 0 charts.", tables),
            Some("Add 1..=3 charts summarizing key trends, comparisons, or categorical distributions, and set `default_collapsed: true` on secondary detail tables.".into()),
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
