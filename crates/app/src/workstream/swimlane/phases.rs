//! Semantic phase labeling and noise-coalescing for historical milestone-derived spans.

use super::SwimlaneSpan;

const MAX_IMPLICIT_PHASES: usize = 10;
const MIN_IMPLICIT_PHASE_MS: i64 = 2 * 60 * 1000;

fn extract_numbered_phase(lower: &str, prefix: &str, display: &str) -> Option<String> {
    let mut rest = lower;
    while let Some(pos) = rest.find(prefix) {
        let after = &rest[pos + prefix.len()..];
        let trimmed = after.trim_start_matches([' ', '-', '_', '#']);
        let digits: String = trimmed
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '-' || *c == '–')
            .collect();
        let clean = digits.trim_matches(['-', '–']);
        if clean.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return Some(format!("{} {}", display, clean.replace('–', "-")));
        }
        rest = after;
    }
    None
}

fn match_domain_stage_keyword(lower: &str) -> Option<&'static str> {
    let rules: &[(&[&str], &str)] = &[
        (&["cutover", "migration", "migrate"], "Migration & Cutover"),
        (&["audit", "codex", "blind review", "code review"], "Audit & Review"),
        (&["discovery", "cartography", "architecture", "design", "plan"], "Design & Plan"),
        (&["verify", "verification", "coverage", "smoke", "gate", "test"], "Verification"),
        (&["release", "deploy", "merge", "publish", "ship"], "Release & Merge"),
        (&["purge", "cleanup", "legacy", "clean up"], "Cleanup & Purge"),
        (&["remediat", "hotfix", "fix ", "p0 ", "p1 "], "Bugfix & Hardening"),
    ];
    for &(keywords, label) in rules {
        if keywords.iter().any(|k| lower.contains(k)) {
            return Some(label);
        }
    }
    None
}

/// Infer a clean, scannable stage/phase label from an untagged historical milestone summary.
pub(super) fn infer_milestone_phase_label(summary: &str, idx: usize) -> String {
    let trimmed = summary.trim();
    if trimmed.is_empty() {
        return format!("Phase {}", idx + 1);
    }
    let lower = trimmed.to_lowercase();
    for (prefix, display) in [
        ("wave", "Wave"),
        ("phase", "Phase"),
        ("stage", "Stage"),
        ("step", "Step"),
    ] {
        if let Some(label) = extract_numbered_phase(&lower, prefix, display) {
            return label;
        }
    }
    if let Some(label) = match_domain_stage_keyword(&lower) {
        return label.to_string();
    }
    let short = trimmed
        .split([':', '—', '–', ';', '\n'])
        .next()
        .unwrap_or(trimmed)
        .trim();
    let chosen = if short.chars().count() >= 4 { short } else { trimmed };
    if chosen.chars().count() <= 26 {
        chosen.to_string()
    } else {
        format!("{}…", chosen.chars().take(25).collect::<String>())
    }
}

fn merge_two_spans(a: &mut SwimlaneSpan, b: SwimlaneSpan, keep_b_label: bool) {
    if keep_b_label {
        a.stage = b.stage;
        a.status = b.status;
    }
    a.ended_at = b.ended_at;
    a.ended_ms = b.ended_ms;
    a.wall_ms = a.ended_ms.saturating_sub(a.started_ms).max(0);
    a.active_ms = a.active_ms.saturating_add(b.active_ms).min(a.wall_ms);
    a.blocked_ms = if a.status == "blocked" { a.wall_ms } else { a.blocked_ms.saturating_add(b.blocked_ms) };
    a.ongoing = b.ongoing;
    a.event_count = a.event_count.saturating_add(b.event_count);
}

fn merge_adjacent_same_stage(spans: Vec<SwimlaneSpan>) -> Vec<SwimlaneSpan> {
    let mut out: Vec<SwimlaneSpan> = Vec::with_capacity(spans.len());
    for sp in spans {
        if let Some(last) = out.last_mut() {
            if last.stage == sp.stage && last.status == sp.status {
                merge_two_spans(last, sp, false);
                continue;
            }
        }
        out.push(sp);
    }
    out
}

/// Coalesce adjacent identical historical phases, swallow sub-2m noise shards, and cap count.
pub(super) fn coalesce_implicit_spans(raw: Vec<SwimlaneSpan>) -> Vec<SwimlaneSpan> {
    if raw.len() <= 1 {
        return raw;
    }
    let mut spans = merge_adjacent_same_stage(raw);

    // Swallow micro-shards (< 2 min) into their neighbor while preserving non-empty stages.
    let mut i = 0;
    while spans.len() > 1 && i < spans.len() {
        let is_micro = spans[i].wall_ms < MIN_IMPLICIT_PHASE_MS && !spans[i].ongoing;
        if !is_micro {
            i += 1;
            continue;
        }
        if i == 0 {
            let first = spans.remove(0);
            let next = spans.remove(0);
            let mut merged = first;
            merge_two_spans(&mut merged, next, true);
            spans.insert(0, merged);
        } else {
            let shard = spans.remove(i);
            merge_two_spans(&mut spans[i - 1], shard, false);
        }
    }

    spans = merge_adjacent_same_stage(spans);

    // Cap to MAX_IMPLICIT_PHASES by folding the shortest interior span into its predecessor.
    while spans.len() > MAX_IMPLICIT_PHASES {
        let shortest_idx = spans
            .iter()
            .enumerate()
            .skip(1)
            .min_by_key(|(_, s)| s.wall_ms)
            .map(|(idx, _)| idx)
            .unwrap_or(1);
        let victim = spans.remove(shortest_idx);
        merge_two_spans(&mut spans[shortest_idx - 1], victim, false);
    }
    spans
}
