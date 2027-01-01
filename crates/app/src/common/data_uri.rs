//! Canonical managed-dataset URI parser (`@ws/...`, `data://ws/...`, `data://shared/...`,
//! `dataset://crystallized/...`), shared downward across `dataset` and `recipe` without cycles.

use anyhow::{anyhow, Result};
use kernel_core::models::normalize_virtual_path;
use kernel_data::sanitize_sql_table_name;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDataUri {
    pub base_uri: String,
    pub namespace: String, // "ws" | "shared" | "crystallized"
    pub owner_slug: String,
    pub name: String,
    pub version: Option<String>,
    pub virtual_path: String,
    pub default_sql_table: String,
}

fn clean_segment(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('\0')
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        || !trimmed.chars().any(|c| c.is_ascii_alphanumeric())
    {
        return Err(anyhow!(
            "invalid data path segment '{}': use ASCII letters, digits, '-', '_', or '.' (put non-ASCII or spaced display names in --title)",
            raw
        ));
    }
    Ok(trimmed.to_string())
}

fn ws_sql_table_name(clean_ws: &str, clean_name: &str) -> String {
    let raw = format!("ws_{}_{}", clean_ws, clean_name);
    let base = sanitize_sql_table_name(&raw);
    if base.len() <= 56 {
        return base;
    }
    let suffix = &blake3::hash(raw.as_bytes()).to_hex()[..8];
    format!("{}_{}", &base[..47], suffix)
}

fn split_version_suffix(raw: &str) -> (&str, Option<String>) {
    let (base, sel) = kernel_core::models::split_data_uri_selector(raw);
    (base, sel.as_raw_string())
}

fn build_ws_parsed_uri(
    ws_part: &str,
    name_part: &str,
    version: Option<String>,
) -> Result<ParsedDataUri> {
    let clean_ws = clean_segment(ws_part)?;
    let clean_name = clean_segment(name_part)?;
    let sql_tbl = ws_sql_table_name(&clean_ws, &clean_name);
    Ok(ParsedDataUri {
        base_uri: format!("data://ws/{}/{}", clean_ws, clean_name),
        namespace: "ws".into(),
        owner_slug: clean_ws.clone(),
        name: clean_name,
        version,
        virtual_path: format!("Workstreams/{}", clean_ws),
        default_sql_table: sql_tbl,
    })
}

fn parse_shared_data_uri(
    rest: &str,
    raw: &str,
    version: Option<String>,
) -> Result<ParsedDataUri> {
    let (domain_part, name_part) = rest
        .rsplit_once('/')
        .ok_or_else(|| anyhow!("expected data://shared/<domain>/<name>, got '{}'", raw))?;
    let norm_domain = normalize_virtual_path(domain_part);
    if norm_domain.is_empty() {
        return Err(anyhow!("shared domain folder cannot be empty"));
    }
    for seg in norm_domain.split('/') {
        clean_segment(seg)?;
    }
    let clean_name = clean_segment(name_part)?;
    let sql_tbl = sanitize_sql_table_name(&format!("shared_{}_{}", norm_domain, clean_name));
    Ok(ParsedDataUri {
        base_uri: format!("data://shared/{}/{}", norm_domain, clean_name),
        namespace: "shared".into(),
        owner_slug: norm_domain.clone(),
        name: clean_name,
        version,
        virtual_path: format!("Shared/{}", norm_domain),
        default_sql_table: sql_tbl,
    })
}

pub fn parse_data_uri(raw: &str, bound_ws_slug: Option<&str>) -> Result<ParsedDataUri> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("target URI or @ws/<name> path is required"));
    }
    let (without_ver, version) = split_version_suffix(trimmed);

    if let Some(rest) = without_ver.strip_prefix("@ws/") {
        let ws = bound_ws_slug.filter(|s| !s.is_empty()).ok_or_else(|| {
            anyhow!(
                "'@ws/{}' requires a bound Workstream (run `chaosfold ws bind <slug>`, pass `--workstream <slug>`, or use `data://ws/<slug>/{}`)",
                rest,
                rest
            )
        })?;
        return build_ws_parsed_uri(ws, rest, version);
    }

    if let Some(rest) = without_ver
        .strip_prefix("data://ws/")
        .or_else(|| without_ver.strip_prefix("ws/"))
    {
        let (ws_part, name_part) = rest
            .split_once('/')
            .ok_or_else(|| anyhow!("expected data://ws/<workstream_slug>/<name>, got '{}'", raw))?;
        return build_ws_parsed_uri(ws_part, name_part, version);
    }

    if let Some(rest) = without_ver
        .strip_prefix("data://shared/")
        .or_else(|| without_ver.strip_prefix("@shared/"))
    {
        return parse_shared_data_uri(rest, raw, version);
    }

    if let Some(rest) = without_ver.strip_prefix("dataset://crystallized/") {
        let clean_slug = clean_segment(rest)?;
        let sql_tbl = sanitize_sql_table_name(&clean_slug);
        return Ok(ParsedDataUri {
            base_uri: format!("dataset://crystallized/{}", clean_slug),
            namespace: "crystallized".into(),
            owner_slug: "crystallized".into(),
            name: clean_slug,
            version,
            virtual_path: "Crystallized/Parquet".into(),
            default_sql_table: sql_tbl,
        });
    }

    if !without_ver.contains("://") && !without_ver.contains('/') {
        if let Some(ws) = bound_ws_slug.filter(|s| !s.is_empty()) {
            return parse_data_uri(&format!("@ws/{}", trimmed), Some(ws));
        }
    }

    Err(anyhow!(
        "unsupported data URI '{}': use `@ws/<name>`, `data://ws/<slug>/<name>`, or `data://shared/<domain>/<name>`",
        raw
    ))
}
