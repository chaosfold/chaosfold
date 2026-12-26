use kernel_core::config::SignalCuesConfig;

const ASSISTANT_RETRACTION_CUES: &[&str] = &[
    "i retract",
    "retract my earlier",
    "reversing my earlier",
    "correcting my earlier",
    "correcting my previous",
    "my earlier assessment was wrong",
];

const CORRECTION_CUES: &[&str] = &[
    "don't ",
    "do not ",
    "stop doing",
    "actually,",
    "that's wrong",
    "incorrect",
    "instead of",
];

const RULE_CUES: &[&str] = &[
    "always ",
    "never ",
    "from now on",
    "hard rule",
    "must always",
    "mandatory",
];

const DECISION_CUES: &[&str] = &[
    "let's go with",
    "decided to",
    "we will use",
    "go ahead with",
];

const PREF_CUES: &[&str] = &["i prefer", "i want ", "please always", "my preference"];

/// Detect substantive long-form assistant analysis (excluding raw compiler/stack-trace dumps)
/// so open-ended strategic/architectural discussions without explicit user correction keywords
/// still surface cleanly in Daily & `/chaosfold-dream`.
fn is_substantive_deep_discussion(content: &str) -> bool {
    let trimmed = content.trim();
    if trimmed.chars().count() < 1200 {
        return false;
    }
    let lines: Vec<&str> = trimmed.lines().collect();
    let noise_lines = lines
        .iter()
        .filter(|l| {
            let t = l.trim();
            t.starts_with("error[")
                || t.starts_with("Traceback ")
                || t.starts_with("--> ")
                || t.starts_with('|')
                || t.starts_with("at ")
        })
        .count();
    noise_lines * 3 < lines.len().max(1)
}

fn matches_any_cue(lower: &str, defaults: &[&str], custom: &[String]) -> bool {
    for cue in defaults {
        if lower.contains(cue) {
            return true;
        }
    }
    for cue in custom {
        let trimmed = cue.trim();
        if !trimmed.is_empty() && lower.contains(&trimmed.to_lowercase()) {
            return true;
        }
    }
    false
}

pub fn has_assistant_self_retraction(content: &str) -> bool {
    has_assistant_self_retraction_with_cues(content, &[])
}

pub fn has_assistant_self_retraction_with_cues(content: &str, custom_cues: &[String]) -> bool {
    let lower = content.to_lowercase();
    matches_any_cue(&lower, ASSISTANT_RETRACTION_CUES, custom_cues)
}

/// Deterministic zero-token signal tagger applied to conversation turns, supporting
/// optional user-configured `custom_signal_cues` for additional languages or phrases.
pub fn tag_turn_signals(role: &str, content: &str) -> Vec<String> {
    tag_turn_signals_with_cues(role, content, None)
}

pub fn tag_turn_signals_with_cues(
    role: &str,
    content: &str,
    custom: Option<&SignalCuesConfig>,
) -> Vec<String> {
    let empty: &[String] = &[];
    if role == "assistant" {
        let mut tags = Vec::new();
        if is_substantive_deep_discussion(content) {
            tags.push("deep_discussion".to_string());
        }
        let custom_retract = custom.map(|c| c.retraction.as_slice()).unwrap_or(empty);
        if has_assistant_self_retraction_with_cues(content, custom_retract) {
            tags.push("self_retraction".to_string());
        }
        return tags;
    }
    if role != "user" {
        return Vec::new();
    }
    let lower = content.to_lowercase();
    let rules: [(&str, &[&str], &[String]); 4] = [
        (
            "user_correction",
            CORRECTION_CUES,
            custom.map(|c| c.correction.as_slice()).unwrap_or(empty),
        ),
        (
            "durable_rule",
            RULE_CUES,
            custom.map(|c| c.durable_rule.as_slice()).unwrap_or(empty),
        ),
        (
            "decision",
            DECISION_CUES,
            custom.map(|c| c.decision.as_slice()).unwrap_or(empty),
        ),
        (
            "preference",
            PREF_CUES,
            custom.map(|c| c.preference.as_slice()).unwrap_or(empty),
        ),
    ];
    let mut tags = Vec::new();
    for (tag, defaults, extra) in rules {
        if matches_any_cue(&lower, defaults, extra) {
            tags.push(tag.to_string());
        }
    }
    tags
}
