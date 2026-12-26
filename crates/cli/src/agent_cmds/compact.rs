use serde_json::{json, Map, Value};

pub(super) fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn prune_map(map: Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, v) in map {
        if let Some(pv) = prune_empty_json(v) {
            out.insert(k, pv);
        }
    }
    out
}

pub(super) fn prune_empty_json(val: Value) -> Option<Value> {
    match val {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        Value::Array(arr) => {
            let kept: Vec<Value> = arr.into_iter().filter_map(prune_empty_json).collect();
            if kept.is_empty() {
                None
            } else {
                Some(Value::Array(kept))
            }
        }
        Value::Object(map) => {
            let out = prune_map(map);
            if out.is_empty() {
                None
            } else {
                Some(Value::Object(out))
            }
        }
        other => Some(other),
    }
}

fn compact_freshness_field(obj: &mut Map<String, Value>) {
    let Some(Value::Object(f)) = obj.remove("freshness") else {
        return;
    };
    let posture = f
        .get("use_posture")
        .and_then(Value::as_str)
        .unwrap_or("normal");
    if posture == "normal" {
        return;
    }
    let mut compact = Map::new();
    compact.insert("use_posture".into(), Value::String(posture.to_string()));
    if let Some(profile) = f.get("profile").cloned() {
        compact.insert("profile".into(), profile);
    }
    if let Some(guidance) = f.get("guidance").cloned() {
        compact.insert("guidance".into(), guidance);
    }
    obj.insert("freshness".into(), Value::Object(compact));
}

fn scope_attention_tier(scope_id: &str, active_scope: Option<&str>) -> u8 {
    if active_scope == Some(scope_id) {
        0
    } else if scope_id == "personal" {
        1
    } else {
        2
    }
}

fn compact_navigate_node(mut obj: Map<String, Value>, is_init_mode: bool, tier: u8) -> Value {
    for drop_key in [
        "id",
        "is_init",
        "depth",
        "citation_days",
        "last_touched_at",
        "reverse_load_next",
        "aliases",
    ] {
        obj.remove(drop_key);
    }
    if obj.get("status").and_then(Value::as_str) == Some("active") {
        obj.remove("status");
    }
    compact_freshness_field(&mut obj);
    if is_init_mode {
        if let Some(Value::Array(children)) = obj.remove("load_next") {
            let total = children.len();
            if tier == 2 {
                if total > 0 {
                    obj.insert("children_count".into(), json!(total));
                }
            } else if total > 6 {
                obj.insert(
                    "load_next".into(),
                    Value::Array(children.into_iter().take(6).collect()),
                );
                obj.insert("children_count".into(), json!(total));
            } else if total > 0 {
                obj.insert("load_next".into(), Value::Array(children));
            }
        }
        let desc_cap = if tier == 2 { 140 } else { 220 };
        if let Some(Value::String(desc)) = obj.get("description") {
            obj.insert(
                "description".into(),
                Value::String(truncate_chars(desc, desc_cap)),
            );
        }
        if tier == 2 {
            obj.remove("governing_routers");
            obj.remove("related");
            obj.remove("pattern_key");
        }
    }
    Value::Object(prune_map(obj))
}

/// Produce attention-prioritized compact JSON for `chaosfold navigate` while preserving
/// cross-project root visibility (Tier 0 = active project, Tier 1 = personal, Tier 2 = other projects).
pub fn compact_navigate_value(val: Value, active_scope: Option<&str>) -> Value {
    let Value::Object(mut map) = val else {
        return val;
    };
    let is_init_mode = map.get("mode").and_then(Value::as_str) == Some("init_set");
    if map.get("depth").and_then(Value::as_u64) == Some(0) {
        map.remove("depth");
    }
    if map.get("folded_cold_count").and_then(Value::as_u64) == Some(0) {
        map.remove("folded_cold_count");
    }
    if is_init_mode {
        map.insert(
            "next_hint".into(),
            Value::String(
                "Expand a root: chaosfold navigate <key> (use --full for verbose JSON)".into(),
            ),
        );
    }
    let nodes = match map.remove("nodes") {
        Some(Value::Array(items)) => {
            let mut indexed: Vec<(u8, usize, Map<String, Value>)> = items
                .into_iter()
                .enumerate()
                .filter_map(|(idx, item)| match item {
                    Value::Object(obj) => {
                        let scope_id = obj.get("scope_id").and_then(Value::as_str).unwrap_or("");
                        let tier = if is_init_mode {
                            scope_attention_tier(scope_id, active_scope)
                        } else {
                            0
                        };
                        Some((tier, idx, obj))
                    }
                    _ => None,
                })
                .collect();
            if is_init_mode {
                indexed.sort_by_key(|(tier, idx, _)| (*tier, *idx));
            }
            indexed
                .into_iter()
                .map(|(tier, _, obj)| compact_navigate_node(obj, is_init_mode, tier))
                .collect()
        }
        _ => Vec::new(),
    };
    let mut out = prune_map(map);
    out.insert("nodes".into(), Value::Array(nodes));
    Value::Object(out)
}

/// Produce compact JSON for `chaosfold locate` (retaining hits, match reasons, diagnostics, and evidence).
pub fn compact_locate_value(val: Value) -> Value {
    let Value::Object(mut map) = val else {
        return val;
    };
    let hits = match map.remove("hits") {
        Some(Value::Array(items)) => items
            .into_iter()
            .filter_map(|item| match item {
                Value::Object(mut obj) => {
                    for drop_key in ["id", "citation_days", "last_touched_at"] {
                        obj.remove(drop_key);
                    }
                    if obj.get("status").and_then(Value::as_str) == Some("active") {
                        obj.remove("status");
                    }
                    compact_freshness_field(&mut obj);
                    if let Some(Value::String(desc)) = obj.get("description") {
                        obj.insert(
                            "description".into(),
                            Value::String(truncate_chars(desc, 200)),
                        );
                    }
                    Some(Value::Object(prune_map(obj)))
                }
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    if let Some(Value::Object(diag)) = map.get_mut("diagnostics") {
        if diag.get("fallback_used").and_then(Value::as_bool) == Some(false) {
            diag.remove("fallback_used");
        }
    }
    let mut out = prune_map(map);
    out.insert("hits".into(), Value::Array(hits));
    Value::Object(out)
}

fn strip_ws_noise(val: &mut Value) {
    if let Some(obj) = val.as_object_mut() {
        for drop_key in [
            "canvas_layout",
            "provenance",
            "created_at",
            "updated_at",
            "revision",
            "repo_refs",
        ] {
            obj.remove(drop_key);
        }
    }
}

/// Produce compact JSON for `chaosfold ws status` (deduplicating `cwd_hint` when identical to `bound_workstream` and pruning empty boilerplate).
pub fn compact_ws_status_value(val: Value) -> Value {
    let Value::Object(mut map) = val else {
        return val;
    };
    let bound_id = map
        .get("bound_workstream")
        .and_then(|v| v.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let hint_id = map
        .get("cwd_hint")
        .and_then(|v| v.get("id"))
        .and_then(Value::as_str);
    if bound_id.is_some() && bound_id.as_deref() == hint_id {
        map.remove("cwd_hint");
    }
    for ws_key in ["bound_workstream", "cwd_hint", "parent_workstream"] {
        if let Some(v) = map.get_mut(ws_key) {
            strip_ws_noise(v);
        }
    }
    if let Some(Value::Array(todos)) = map.get_mut("open_todos") {
        for todo in todos {
            if let Some(obj) = todo.as_object_mut() {
                for drop_key in [
                    "created_at",
                    "updated_at",
                    "revision",
                    "source",
                    "scope_id",
                    "workstream_id",
                ] {
                    obj.remove(drop_key);
                }
            }
        }
    }
    if map.get("refs_total").and_then(Value::as_u64) == Some(0) {
        map.remove("refs_total");
    }
    Value::Object(prune_map(map))
}
