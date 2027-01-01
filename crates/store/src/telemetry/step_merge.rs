use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Hard upper bound on steps retained in a single Control Plane `recall_traces.steps_json` row,
/// preserving join-semilattice associativity via deterministic `top_K` truncation while
/// guaranteeing a single row can never exceed the 4 MiB snapshot chunk budget.
pub const MAX_RECALL_TRACE_STEPS: usize = 64;
pub const MAX_RECALL_TRACE_STEP_BYTES: usize = 8 * 1024;

fn cap_chars_bounded(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

pub(crate) fn canonicalize_json_value(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut sorted = BTreeMap::new();
            for (k, val) in map {
                sorted.insert(k.clone(), canonicalize_json_value(val));
            }
            let mut out = serde_json::Map::new();
            for (k, val) in sorted {
                out.insert(k, val);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(canonicalize_json_value).collect()),
        other => other.clone(),
    }
}

pub(crate) fn normalize_recall_step_bounded(
    step: Value,
    max_step_bytes: usize,
) -> (String, String, Value) {
    let canon = canonicalize_json_value(&step);
    let raw = serde_json::to_string(&canon).unwrap_or_default();
    let bounded = if raw.len() <= max_step_bytes {
        canon
    } else {
        let kind = cap_chars_bounded(
            canon.get("kind").and_then(Value::as_str).unwrap_or("step"),
            64,
        );
        let ts = cap_chars_bounded(
            canon
                .get("ts")
                .or_else(|| canon.get("timestamp"))
                .and_then(Value::as_str)
                .unwrap_or(""),
            64,
        );
        let preview = cap_chars_bounded(&raw, 512).to_string();
        let hash = blake3::hash(raw.as_bytes()).to_hex()[..16].to_string();
        let mut env = serde_json::Map::new();
        env.insert("_truncated".into(), json!(true));
        env.insert("blake3_16".into(), json!(hash));
        env.insert("kind".into(), json!(kind));
        if let Some(prov) = canon.get("origin_provenance") {
            let prov_json = serde_json::to_string(prov).unwrap_or_default();
            if prov_json.len() <= 512 {
                env.insert("origin_provenance".into(), prov.clone());
            }
        }
        env.insert("preview".into(), json!(preview));
        env.insert("ts".into(), json!(ts));
        Value::Object(env)
    };
    let ts_key = bounded
        .get("ts")
        .or_else(|| bounded.get("timestamp"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let canon_key = serde_json::to_string(&bounded).unwrap_or_default();
    (ts_key, canon_key, bounded)
}

pub(crate) fn merge_recall_steps_bounded(
    cur: Vec<Value>,
    inc: Vec<Value>,
    max_steps: usize,
    max_step_bytes: usize,
) -> Vec<Value> {
    let mut ordered: BTreeMap<(String, String), Value> = BTreeMap::new();
    for step in cur.into_iter().chain(inc) {
        let (ts_key, canon_key, val) = normalize_recall_step_bounded(step, max_step_bytes);
        ordered.insert((ts_key, canon_key), val);
    }
    let total = ordered.len();
    let skip = total.saturating_sub(max_steps);
    ordered.into_values().skip(skip).collect()
}

pub(crate) fn merge_non_empty_min(a: &str, b: &str) -> String {
    match (a.is_empty(), b.is_empty()) {
        (true, _) => b.to_string(),
        (_, true) => a.to_string(),
        (false, false) => a.min(b).to_string(),
    }
}

pub(crate) fn merge_opt_non_empty_min(a: Option<&str>, b: Option<&str>) -> Option<String> {
    let na = a.map(str::trim).filter(|s| !s.is_empty());
    let nb = b.map(str::trim).filter(|s| !s.is_empty());
    match (na, nb) {
        (None, x) | (x, None) => x.map(ToString::to_string),
        (Some(x), Some(y)) => Some(x.min(y).to_string()),
    }
}

pub(crate) fn recall_outcome_wins(
    inc: (&str, &str, &str, &str),
    cur: (&str, &str, &str, &str),
) -> bool {
    let (inc_out, inc_upd, inc_notes, inc_miss) = inc;
    let (cur_out, cur_upd, cur_notes, cur_miss) = cur;
    (u8::from(inc_out != "pending"), inc_upd, inc_out, inc_notes, inc_miss)
        >= (u8::from(cur_out != "pending"), cur_upd, cur_out, cur_notes, cur_miss)
}
