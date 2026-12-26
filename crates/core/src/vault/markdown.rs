use super::{
    is_synthetic_export_tag, FrontmatterValue, MarkdownSignals, VAULT_LINKS_BEGIN, VAULT_LINKS_END,
};
use crate::models::EdgeKind;
use std::collections::{BTreeMap, HashSet};

fn unquote_yaml_scalar(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        return s[1..s.len() - 1].replace("''", "'");
    }
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        let inner = &s[1..s.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(c);
            }
        }
        return out;
    }
    s.to_string()
}

fn parse_inline_yaml_list(raw: &str) -> Vec<String> {
    let inner = raw.trim().trim_start_matches('[').trim_end_matches(']').trim();
    if inner.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in inner.chars() {
        match quote {
            Some(q) if ch == q => {
                cur.push(ch);
                quote = None;
            }
            Some(_) => cur.push(ch),
            None if ch == '\'' || ch == '"' => {
                cur.push(ch);
                quote = Some(ch);
            }
            None if ch == ',' => {
                let item = unquote_yaml_scalar(&cur);
                if !item.is_empty() {
                    out.push(item);
                }
                cur.clear();
            }
            None => cur.push(ch),
        }
    }
    let tail = unquote_yaml_scalar(&cur);
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

/// Parse leading YAML frontmatter (`--- ... ---`) and return `(properties, remaining_body)`.
pub fn parse_frontmatter(raw: &str) -> (BTreeMap<String, FrontmatterValue>, &str) {
    let cleaned = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let after_open = if let Some(rest) = cleaned.strip_prefix("---\r\n") {
        rest
    } else if let Some(rest) = cleaned.strip_prefix("---\n") {
        rest
    } else {
        return (BTreeMap::new(), cleaned);
    };

    let mut fm_end_offset: Option<(usize, usize)> = None;
    let mut offset = 0usize;
    for line in after_open.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed == "---" || trimmed == "..." {
            fm_end_offset = Some((offset, offset + line.len()));
            break;
        }
        offset += line.len();
    }
    let Some((yaml_end, body_start)) = fm_end_offset else {
        return (BTreeMap::new(), cleaned);
    };

    let yaml_block = &after_open[..yaml_end];
    let body = &after_open[body_start..];
    let mut map: BTreeMap<String, FrontmatterValue> = BTreeMap::new();
    let mut active_list_key: Option<String> = None;

    for raw_line in yaml_block.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(item_raw) = trimmed.strip_prefix("- ") {
            if let Some(FrontmatterValue::List(items)) = active_list_key
                .as_deref()
                .and_then(|k| map.get_mut(k))
            {
                let item = unquote_yaml_scalar(item_raw);
                if !item.is_empty() {
                    items.push(item);
                }
            }
            continue;
        }
        active_list_key = None;
        let Some((key_raw, val_raw)) = raw_line.split_once(':') else {
            continue;
        };
        let key = key_raw.trim().to_string();
        if key.is_empty() {
            continue;
        }
        let val = val_raw.trim();
        if val.is_empty() {
            map.insert(key.clone(), FrontmatterValue::List(Vec::new()));
            active_list_key = Some(key);
        } else if val.starts_with('[') && val.ends_with(']') {
            map.insert(key, FrontmatterValue::List(parse_inline_yaml_list(val)));
        } else {
            map.insert(key, FrontmatterValue::Scalar(unquote_yaml_scalar(val)));
        }
    }

    (map, body)
}

pub fn edge_kind_label(kind: EdgeKind) -> &'static str {
    match kind {
        EdgeKind::LoadNext => "Load Next",
        EdgeKind::Related => "Related",
        EdgeKind::Supersedes => "Supersedes",
        EdgeKind::Abstracts => "Abstracts",
        EdgeKind::SubsumedBy => "Subsumed By",
        EdgeKind::GovernsAsset => "Governs Asset",
        EdgeKind::RoutesSkill => "Routes Skill",
    }
}

fn parse_edge_kind_label(label: &str) -> Option<EdgeKind> {
    match label.trim().to_ascii_lowercase().as_str() {
        "load next" | "load_next" => Some(EdgeKind::LoadNext),
        "related" => Some(EdgeKind::Related),
        "supersedes" => Some(EdgeKind::Supersedes),
        "abstracts" => Some(EdgeKind::Abstracts),
        "subsumed by" | "subsumed_by" => Some(EdgeKind::SubsumedBy),
        "governs asset" | "governs_asset" => Some(EdgeKind::GovernsAsset),
        "routes skill" | "routes_skill" => Some(EdgeKind::RoutesSkill),
        _ => None,
    }
}

fn extract_controlled_edge_targets(rest: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = rest.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'[' && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            if let Some(rel_end) = rest[i + 2..].find("]]") {
                let inner = &rest[i + 2..i + 2 + rel_end];
                let target = inner.split('|').next().unwrap_or("").trim();
                if !target.is_empty() {
                    out.push(target.to_string());
                }
                i += 4 + rel_end;
                continue;
            }
        }
        if bytes[i] == b'[' {
            if let Some(close_br) = rest[i + 1..].find("](") {
                let url_start = i + 1 + close_br + 2;
                if let Some(close_paren) = rest[url_start..].find(')') {
                    let href = rest[url_start..url_start + close_paren].trim();
                    let stem = href
                        .rsplit('/')
                        .next()
                        .unwrap_or(href)
                        .trim_end_matches(".md")
                        .trim();
                    if !stem.is_empty() {
                        out.push(stem.to_string());
                    }
                    i = url_start + close_paren + 1;
                    continue;
                }
            }
        }
        if bytes[i] == b'`' {
            if let Some(end_tick) = rest[i + 1..].find('`') {
                let val = rest[i + 1..i + 1 + end_tick].trim();
                if !val.is_empty() {
                    out.push(val.to_string());
                }
                i += 2 + end_tick;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Extract typed edges from a controlled `<!-- kernel:links:begin --> ... <!-- kernel:links:end -->`
/// block and return `(clean_body, parsed_edges)`.
pub fn parse_controlled_links_block(body: &str) -> (String, Vec<(EdgeKind, String)>) {
    let Some(start) = body.find(VAULT_LINKS_BEGIN) else {
        return (body.to_string(), Vec::new());
    };
    let search_from = start + VAULT_LINKS_BEGIN.len();
    let Some(rel_end) = body[search_from..].find(VAULT_LINKS_END) else {
        return (body.to_string(), Vec::new());
    };
    let block = &body[search_from..search_from + rel_end];
    let after_end = search_from + rel_end + VAULT_LINKS_END.len();

    let mut edges = Vec::new();
    for line in block.lines() {
        let t = line.trim();
        let Some(after_bullet) = t.strip_prefix("- **") else {
            continue;
        };
        let Some((label, rest)) = after_bullet.split_once("**:") else {
            continue;
        };
        if let Some(kind) = parse_edge_kind_label(label) {
            for target in extract_controlled_edge_targets(rest) {
                edges.push((kind, target));
            }
        }
    }

    let before = body[..start].trim_end();
    let after = body[after_end..].trim_start();
    let cleaned = match (before.is_empty(), after.is_empty()) {
        (true, true) => String::new(),
        (true, false) => after.to_string(),
        (false, true) => before.to_string(),
        (false, false) => format!("{}\n\n{}", before, after),
    };
    (cleaned, edges)
}

fn push_unique(vec: &mut Vec<String>, seen: &mut HashSet<String>, value: String) {
    if !value.is_empty() && seen.insert(value.clone()) {
        vec.push(value);
    }
}

fn normalize_wiki_target(raw: &str) -> String {
    let no_alias = raw.split('|').next().unwrap_or(raw);
    let no_anchor = no_alias.split('#').next().unwrap_or(no_alias);
    no_anchor.trim().to_string()
}

fn normalize_md_link_target(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with("data:")
    {
        return None;
    }
    let no_anchor = trimmed.split('#').next().unwrap_or(trimmed);
    let no_query = no_anchor.split('?').next().unwrap_or(no_anchor).trim();
    (!no_query.is_empty()).then(|| no_query.replace("%20", " "))
}

fn is_valid_inline_tag(tag: &str) -> bool {
    if tag.is_empty() || tag.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    if matches!(tag.len(), 3 | 6) && tag.chars().all(|c| c.is_ascii_hexdigit()) {
        return false;
    }
    tag.chars().any(|c| c.is_alphabetic())
}

#[derive(Default)]
struct SignalCollector {
    signals: MarkdownSignals,
    seen_wiki: HashSet<String>,
    seen_md: HashSet<String>,
    seen_embed: HashSet<String>,
    seen_tag: HashSet<String>,
}

fn try_scan_embed(line: &str, i: usize, col: &mut SignalCollector) -> Option<usize> {
    let bytes = line.as_bytes();
    if bytes[i] != b'!' || i + 1 >= bytes.len() || bytes[i + 1] != b'[' {
        return None;
    }
    if i + 2 < bytes.len() && bytes[i + 2] == b'[' {
        let end = line[i + 3..].find("]]")?;
        let target = normalize_wiki_target(&line[i + 3..i + 3 + end]);
        push_unique(&mut col.signals.embeds, &mut col.seen_embed, target);
        return Some(i + 5 + end);
    }
    let close_br = line[i + 2..].find("](")?;
    let url_start = i + 2 + close_br + 2;
    let close_paren = line[url_start..].find(')')?;
    if let Some(target) = normalize_md_link_target(&line[url_start..url_start + close_paren]) {
        push_unique(&mut col.signals.embeds, &mut col.seen_embed, target);
    }
    Some(url_start + close_paren + 1)
}

fn try_scan_link(line: &str, i: usize, col: &mut SignalCollector) -> Option<usize> {
    let bytes = line.as_bytes();
    if bytes[i] != b'[' {
        return None;
    }
    if i + 1 < bytes.len() && bytes[i + 1] == b'[' {
        let end = line[i + 2..].find("]]")?;
        let target = normalize_wiki_target(&line[i + 2..i + 2 + end]);
        push_unique(&mut col.signals.wikilinks, &mut col.seen_wiki, target);
        return Some(i + 4 + end);
    }
    let close_br = line[i + 1..].find("](")?;
    let url_start = i + 1 + close_br + 2;
    let close_paren = line[url_start..].find(')')?;
    if let Some(target) = normalize_md_link_target(&line[url_start..url_start + close_paren]) {
        push_unique(&mut col.signals.md_links, &mut col.seen_md, target);
    }
    Some(url_start + close_paren + 1)
}

fn scan_markdown_line(line: &str, col: &mut SignalCollector) {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            if let Some(end) = line[i + 1..].find('`') {
                i += end + 2;
                continue;
            }
            break;
        }
        if let Some(next_i) = try_scan_embed(line, i, col).or_else(|| try_scan_link(line, i, col)) {
            i = next_i;
            continue;
        }
        if bytes[i] == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
            let rest = &line[i + 1..];
            let mut tag_len = 0usize;
            for ch in rest.chars() {
                if ch.is_alphanumeric() || matches!(ch, '_' | '-' | '/') {
                    tag_len += ch.len_utf8();
                } else {
                    break;
                }
            }
            let raw_tag = rest[..tag_len].trim_matches('/');
            if is_valid_inline_tag(raw_tag) && !is_synthetic_export_tag(raw_tag) {
                push_unique(&mut col.signals.tags, &mut col.seen_tag, raw_tag.to_string());
            }
            i += 1 + tag_len;
            continue;
        }
        i += line[i..].chars().next().map_or(1, char::len_utf8);
    }
}

/// Extract `[[wikilinks]]`, relative Markdown links, `![[embeds]]`/`![](img)`, and inline `#tags`
/// while skipping fenced code blocks (` ``` ` / `~~~`) and inline backtick code spans.
pub fn extract_markdown_signals(body: &str) -> MarkdownSignals {
    let mut col = SignalCollector::default();
    let mut in_fence: Option<char> = None;

    for line in body.lines() {
        let trimmed = line.trim_start();
        if let Some(fence_ch) = in_fence {
            if (fence_ch == '`' && trimmed.starts_with("```"))
                || (fence_ch == '~' && trimmed.starts_with("~~~"))
            {
                in_fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") {
            in_fence = Some('`');
            continue;
        }
        if trimmed.starts_with("~~~") {
            in_fence = Some('~');
            continue;
        }
        scan_markdown_line(line, &mut col);
    }

    col.signals
}

/// Extract the first Markdown `# H1` title from body text.
pub fn first_heading_title(body: &str) -> Option<String> {
    let mut in_fence = false;
    for line in body.lines() {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some(h1) = t.strip_prefix("# ") {
            let clean = h1.trim().trim_end_matches('#').trim();
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
    }
    None
}

/// Extract a concise single-line description from the first non-heading prose paragraph.
pub fn summarize_body_description(body: &str, max_chars: usize) -> String {
    let mut in_fence = false;
    let mut para: Vec<&str> = Vec::new();
    for line in body.lines() {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if t.is_empty() || t.starts_with('#') || t.starts_with("---") || t.starts_with("<!--") {
            if !para.is_empty() {
                break;
            }
            continue;
        }
        para.push(t.trim_start_matches(['>', '-', '*', ' ']).trim());
    }
    let joined = para
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if joined.chars().count() <= max_chars {
        joined
    } else {
        let prefix: String = joined.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", prefix.trim_end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_yaml_unquote_and_edge_label_helpers_cover_edges() {
        assert_eq!(unquote_yaml_scalar("\"slash\\"), "\"slash\\");
        assert_eq!(unquote_yaml_scalar("\"tail\\\""), "tail\\");
        assert_eq!(unquote_yaml_scalar("\"\\\""), "\\");
        for kind in [
            EdgeKind::LoadNext,
            EdgeKind::Related,
            EdgeKind::Supersedes,
            EdgeKind::Abstracts,
            EdgeKind::SubsumedBy,
            EdgeKind::GovernsAsset,
            EdgeKind::RoutesSkill,
        ] {
            assert_eq!(parse_edge_kind_label(edge_kind_label(kind)), Some(kind));
        }
        assert_eq!(parse_edge_kind_label("unknown"), None);
    }
}
