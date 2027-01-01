use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::ActorRef;
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouteClass {
    ScopedRead,
    ScopedEntityRead,
    MixedManage,
    ContentAddressedBlobExempt,
    SpaceGlobalExempt,
    WriteEndpoint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DispatcherActionClass {
    ScopedRead,
    ScopedEntityRead,
    ScopedWrite,
    SpaceGlobalControl,
}

/// Fail-closed structural parser over `crates/daemon/src/router.rs`:
/// extracts every `(Method, Path)` registration under `/api/v1/` across TCP & UDS routers
/// and rejects unsupported router composition primitives (`.nest`, `.route_service`, `.nest_service`).
fn parse_router_api_v1_routes(src: &str) -> BTreeSet<(String, String)> {
    for forbidden in [".nest(", ".nest_service(", ".route_service("] {
        assert!(
            !src.contains(forbidden),
            "router.rs contains unsupported registration pattern '{forbidden}'; update Suite 1 parser"
        );
    }
    let bytes = src.as_bytes();
    let mut found = BTreeSet::new();
    let mut idx = 0usize;
    while let Some(rel) = src[idx..].find(".route(") {
        let start = idx + rel + ".route(".len();
        let mut depth = 1usize;
        let mut in_str = false;
        let mut esc = false;
        let mut pos = start;
        while pos < bytes.len() && depth > 0 {
            let b = bytes[pos];
            if in_str {
                if esc {
                    esc = false;
                } else if b == b'\\' {
                    esc = true;
                } else if b == b'"' {
                    in_str = false;
                }
            } else {
                match b {
                    b'"' => in_str = true,
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    _ => {}
                }
            }
            pos += 1;
        }
        let call = &src[start..pos.saturating_sub(1)];
        idx = pos;
        let Some(q1) = call.find('"') else { continue };
        let Some(q2_rel) = call[q1 + 1..].find('"') else { continue };
        let path = &call[q1 + 1..q1 + 1 + q2_rel];
        if !path.starts_with("/api/v1/") {
            continue;
        }
        let handler_expr = &call[q1 + 1 + q2_rel + 1..];
        let mut matched_verb = false;
        for (verb_fn, method) in [
            ("get(", "GET"),
            ("post(", "POST"),
            ("put(", "PUT"),
            ("delete(", "DELETE"),
            ("patch(", "PATCH"),
        ] {
            let mut search_from = 0usize;
            while let Some(v_rel) = handler_expr[search_from..].find(verb_fn) {
                let abs = search_from + v_rel;
                let prev_ok = abs == 0
                    || !(handler_expr.as_bytes()[abs - 1].is_ascii_alphanumeric()
                        || handler_expr.as_bytes()[abs - 1] == b'_');
                if prev_ok {
                    found.insert((method.to_string(), path.to_string()));
                    matched_verb = true;
                    break;
                }
                search_from = abs + verb_fn.len();
            }
        }
        assert!(
            matched_verb,
            "router.rs route '{path}' has unrecognized method handler expression: {handler_expr}"
        );
    }
    found
}

fn authoritative_route_registry() -> BTreeMap<(String, String), RouteClass> {
    use RouteClass::*;
    let entries: &[(&str, &str, RouteClass)] = &[
        // --- Scoped collection/search/analytical reads (21 direct routes) ---
        ("GET", "/api/v1/activity", ScopedRead),
        ("GET", "/api/v1/daily", ScopedRead),
        ("GET", "/api/v1/daily/{date}", ScopedRead),
        ("GET", "/api/v1/graph/overview", ScopedRead),
        ("POST", "/api/v1/memories/navigate", ScopedRead),
        ("POST", "/api/v1/memories/locate", ScopedRead),
        ("GET", "/api/v1/memories/orphans", ScopedRead),
        ("GET", "/api/v1/traces", ScopedRead),
        ("GET", "/api/v1/reflections", ScopedRead),
        ("GET", "/api/v1/learnings", ScopedRead),
        ("GET", "/api/v1/workstreams", ScopedRead),
        ("GET", "/api/v1/todos", ScopedRead),
        ("GET", "/api/v1/timeline", ScopedRead),
        ("GET", "/api/v1/assets", ScopedRead),
        ("GET", "/api/v1/assets/tree", ScopedRead),
        ("GET", "/api/v1/assets/candidates", ScopedRead),
        ("GET", "/api/v1/views/run", ScopedRead),
        ("GET", "/api/v1/views/{id}/run", ScopedRead),
        ("GET", "/api/v1/query/catalog", ScopedRead),
        ("GET", "/api/v1/evals", ScopedRead),
        ("GET", "/api/v1/transcripts", ScopedRead),
        ("POST", "/api/v1/transcripts/search", ScopedRead),
        // --- Mixed read+write `/manage` endpoints (10 routes; read actions tested explicitly!) ---
        ("POST", "/api/v1/reflections/manage", MixedManage),
        ("POST", "/api/v1/workstreams/manage", MixedManage),
        ("POST", "/api/v1/todos/manage", MixedManage),
        ("POST", "/api/v1/assets/manage", MixedManage),
        ("POST", "/api/v1/skills/manage", MixedManage),
        ("POST", "/api/v1/data/manage", MixedManage),
        ("POST", "/api/v1/views/manage", MixedManage),
        ("POST", "/api/v1/query", MixedManage),
        ("POST", "/api/v1/evals/manage", MixedManage),
        ("POST", "/api/v1/dream/manage", MixedManage),
        // --- Tightened single-entity GET reads (11 routes; enforce CallerScopeCap) ---
        ("GET", "/api/v1/history/{entity_id}", ScopedEntityRead),
        ("GET", "/api/v1/memories/{id_or_key}", ScopedEntityRead),
        ("GET", "/api/v1/learnings/{id}", ScopedEntityRead),
        ("GET", "/api/v1/workstreams/{id_or_slug}", ScopedEntityRead),
        ("GET", "/api/v1/workstreams/{id_or_slug}/dag", ScopedEntityRead),
        ("GET", "/api/v1/workstreams/{id_or_slug}/refs", ScopedEntityRead),
        ("GET", "/api/v1/workstreams/{id_or_slug}/refs/{ref_id}", ScopedEntityRead),
        ("GET", "/api/v1/assets/{id}/content", ScopedEntityRead),
        ("GET", "/api/v1/assets/{id}/objects", ScopedEntityRead),
        ("GET", "/api/v1/evals/{case_id}", ScopedEntityRead),
        ("GET", "/api/v1/transcripts/{session_id}", ScopedEntityRead),
        // --- Content-addressed immutable blob exemption (1 route) ---
        ("GET", "/api/v1/todos/images/{blob_file}", ContentAddressedBlobExempt),
        // --- Space-global metadata / control read exemptions (10 routes) ---
        ("GET", "/api/v1/status", SpaceGlobalExempt),
        ("GET", "/api/v1/spaces", SpaceGlobalExempt),
        ("GET", "/api/v1/scopes", SpaceGlobalExempt),
        ("GET", "/api/v1/sync/status", SpaceGlobalExempt),
        ("GET", "/api/v1/cache/status", SpaceGlobalExempt),
        ("GET", "/api/v1/data-plane/status", SpaceGlobalExempt),
        ("GET", "/api/v1/events", SpaceGlobalExempt),
        ("GET", "/api/v1/sessions", SpaceGlobalExempt),
        ("GET", "/api/v1/dream/status", SpaceGlobalExempt),
        // --- Pure write / mutation endpoints (34 routes, including UDS shutdown) ---
        ("POST", "/api/v1/auth/pair", WriteEndpoint),
        ("POST", "/api/v1/scopes/merge", WriteEndpoint),
        ("POST", "/api/v1/doctor", WriteEndpoint),
        ("POST", "/api/v1/vault/export", WriteEndpoint),
        ("POST", "/api/v1/vault/import", WriteEndpoint),
        ("POST", "/api/v1/sync/now", WriteEndpoint),
        ("POST", "/api/v1/sync/compact", WriteEndpoint),
        ("POST", "/api/v1/cache/pin", WriteEndpoint),
        ("POST", "/api/v1/cache/prune", WriteEndpoint),
        ("POST", "/api/v1/data-plane/sync", WriteEndpoint),
        ("PUT", "/api/v1/daily/{date}", WriteEndpoint),
        ("POST", "/api/v1/sessions/register", WriteEndpoint),
        ("POST", "/api/v1/sessions/ack", WriteEndpoint),
        ("DELETE", "/api/v1/sessions/{id}", WriteEndpoint),
        ("POST", "/api/v1/memories/feedback", WriteEndpoint),
        ("POST", "/api/v1/memories/rebalance", WriteEndpoint),
        ("POST", "/api/v1/reflections", WriteEndpoint),
        ("POST", "/api/v1/reflections/scan", WriteEndpoint),
        ("POST", "/api/v1/reflections/{id}/apply", WriteEndpoint),
        ("POST", "/api/v1/reflections/{id}/reject", WriteEndpoint),
        ("PUT", "/api/v1/memories/{id_or_key}", WriteEndpoint),
        ("POST", "/api/v1/learnings", WriteEndpoint),
        ("POST", "/api/v1/learnings/archive-batch", WriteEndpoint),
        ("POST", "/api/v1/learnings/{id}/status", WriteEndpoint),
        ("POST", "/api/v1/todos/images", WriteEndpoint),
        ("POST", "/api/v1/timeline", WriteEndpoint),
        ("POST", "/api/v1/assets/classify", WriteEndpoint),
        ("POST", "/api/v1/assets/candidates/dismiss", WriteEndpoint),
        ("POST", "/api/v1/assets/register", WriteEndpoint),
        ("POST", "/api/v1/transcripts/ingest", WriteEndpoint),
        ("POST", "/api/v1/transcripts/sync-local", WriteEndpoint),
        ("DELETE", "/api/v1/transcripts/{session_id}", WriteEndpoint),
        ("POST", "/api/v1/hooks", WriteEndpoint),
        ("POST", "/api/v1/admin/shutdown", WriteEndpoint),
    ];
    let mut map = BTreeMap::new();
    for (m, p, cls) in entries {
        let prev = map.insert(((*m).to_string(), (*p).to_string()), *cls);
        assert!(prev.is_none(), "duplicate registry entry: {m} {p}");
    }
    map
}

#[test]
fn router_auto_discovery_bijection_covers_every_api_v1_route_and_verb() {
    let router_src = include_str!("../../src/router.rs");
    let discovered = parse_router_api_v1_routes(router_src);
    let registry = authoritative_route_registry();
    let expected: BTreeSet<(String, String)> = registry.keys().cloned().collect();

    assert_eq!(
        discovered.len(),
        87,
        "verified baseline is 87 explicit /api/v1/ method+path registrations; update registry if routes changed"
    );
    let unclassified: Vec<_> = discovered.difference(&expected).collect();
    let stale: Vec<_> = expected.difference(&discovered).collect();
    assert!(
        unclassified.is_empty(),
        "unclassified /api/v1/ route(s) in router.rs: {unclassified:?}"
    );
    assert!(
        stale.is_empty(),
        "stale registry route(s) missing from router.rs: {stale:?}"
    );
    let blob_exempt: Vec<_> = registry
        .iter()
        .filter(|(_, cls)| **cls == RouteClass::ContentAddressedBlobExempt)
        .map(|(k, _)| k.clone())
        .collect();
    assert_eq!(
        blob_exempt,
        vec![("GET".to_string(), "/api/v1/todos/images/{blob_file}".to_string())],
        "only content-addressed todo image blobs may remain read-exempt"
    );
}

/// Fail-closed static parser over a mixed `/manage` or `/query` dispatcher source file:
/// locates the single `match (req|self).action.as_str() { ... }` block, extracts every top-level
/// string-literal arm pattern before `=>`, and asserts a catch-all arm exists.
fn parse_dispatcher_action_arms(src: &str, file_label: &str) -> BTreeSet<String> {
    let mut match_starts = Vec::new();
    for needle in ["match req.action.as_str()", "match self.action.as_str()"] {
        let mut off = 0usize;
        while let Some(rel) = src[off..].find(needle) {
            let abs = off + rel;
            match_starts.push(abs + needle.len());
            off = abs + needle.len();
        }
    }
    assert_eq!(
        match_starts.len(),
        1,
        "{file_label}: expected exactly 1 `match (req|self).action.as_str()` block, found {}",
        match_starts.len()
    );
    let after_head = &src[match_starts[0]..];
    let open_brace_rel = after_head
        .find('{')
        .unwrap_or_else(|| panic!("{file_label}: missing opening '{{' for action match"));
    let body = &after_head[open_brace_rel + 1..];
    let bytes = body.as_bytes();
    let mut actions = BTreeSet::new();
    let mut found_catchall = false;
    let mut pos = 0usize;
    let mut brace_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut in_pattern = true;
    let mut arm_pat = String::new();

    while pos < bytes.len() {
        let b = bytes[pos];
        // Skip line comments
        if b == b'/' && bytes.get(pos + 1) == Some(&b'/') {
            while pos < bytes.len() && bytes[pos] != b'\n' {
                pos += 1;
            }
            continue;
        }
        // Handle string literals intact
        if b == b'"' {
            let start = pos;
            pos += 1;
            while pos < bytes.len() {
                if bytes[pos] == b'\\' {
                    pos += 2;
                    continue;
                }
                if bytes[pos] == b'"' {
                    pos += 1;
                    break;
                }
                pos += 1;
            }
            if in_pattern && brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 {
                arm_pat.push_str(&body[start..pos]);
            }
            continue;
        }
        if in_pattern && brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 {
            if b == b'}' {
                break;
            }
            if b == b'=' && bytes.get(pos + 1) == Some(&b'>') {
                let pat_trimmed = arm_pat.trim();
                let mut extracted_any = false;
                let mut p_idx = 0usize;
                let p_bytes = pat_trimmed.as_bytes();
                while p_idx < p_bytes.len() {
                    if p_bytes[p_idx] == b'"' {
                        let s_start = p_idx + 1;
                        p_idx += 1;
                        while p_idx < p_bytes.len() && p_bytes[p_idx] != b'"' {
                            p_idx += 1;
                        }
                        let lit = &pat_trimmed[s_start..p_idx];
                        assert!(
                            actions.insert(lit.to_string()),
                            "{file_label}: duplicate action arm '{lit}'"
                        );
                        extracted_any = true;
                    }
                    p_idx += 1;
                }
                if !extracted_any && !pat_trimmed.is_empty() {
                    found_catchall = true;
                }
                arm_pat.clear();
                in_pattern = false;
                pos += 2;
                continue;
            }
            arm_pat.push(b as char);
            pos += 1;
            continue;
        }
        match b {
            b'{' => brace_depth += 1,
            b'}' => {
                if brace_depth == 0 {
                    break;
                }
                brace_depth -= 1;
                if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 {
                    in_pattern = true;
                }
            }
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b',' if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 => {
                in_pattern = true;
            }
            _ => {}
        }
        pos += 1;
    }
    assert!(
        found_catchall,
        "{file_label}: action match must have a fail-closed catch-all arm"
    );
    assert!(
        !actions.is_empty(),
        "{file_label}: failed to parse any action arms"
    );
    actions
}

fn authoritative_dispatcher_action_registry() -> BTreeMap<(&'static str, &'static str), DispatcherActionClass> {
    use DispatcherActionClass::*;
    let entries: &[(&str, &str, DispatcherActionClass)] = &[
        // 1. /api/v1/reflections/manage
        ("/api/v1/reflections/manage", "list", ScopedRead),
        ("/api/v1/reflections/manage", "scan", SpaceGlobalControl),
        ("/api/v1/reflections/manage", "propose", ScopedWrite),
        ("/api/v1/reflections/manage", "apply", ScopedWrite),
        ("/api/v1/reflections/manage", "reject", ScopedWrite),
        // 2. /api/v1/workstreams/manage
        ("/api/v1/workstreams/manage", "list", ScopedRead),
        ("/api/v1/workstreams/manage", "get", ScopedEntityRead),
        ("/api/v1/workstreams/manage", "dag", ScopedEntityRead),
        ("/api/v1/workstreams/manage", "status", ScopedEntityRead),
        ("/api/v1/workstreams/manage", "search_refs", ScopedEntityRead),
        ("/api/v1/workstreams/manage", "get_ref", ScopedEntityRead),
        ("/api/v1/workstreams/manage", "bind", ScopedWrite),
        ("/api/v1/workstreams/manage", "create", ScopedWrite),
        ("/api/v1/workstreams/manage", "update", ScopedWrite),
        ("/api/v1/workstreams/manage", "pin", ScopedWrite),
        ("/api/v1/workstreams/manage", "unpin", ScopedWrite),
        ("/api/v1/workstreams/manage", "add_ref", ScopedWrite),
        ("/api/v1/workstreams/manage", "compact", ScopedWrite),
        // 3. /api/v1/todos/manage
        ("/api/v1/todos/manage", "list", ScopedRead),
        ("/api/v1/todos/manage", "get", ScopedEntityRead),
        ("/api/v1/todos/manage", "create", ScopedWrite),
        ("/api/v1/todos/manage", "update", ScopedWrite),
        ("/api/v1/todos/manage", "delete", ScopedWrite),
        // 4. /api/v1/assets/manage
        ("/api/v1/assets/manage", "discover", ScopedRead),
        ("/api/v1/assets/manage", "tree", ScopedRead),
        ("/api/v1/assets/manage", "candidates", ScopedRead),
        ("/api/v1/assets/manage", "access", ScopedEntityRead),
        ("/api/v1/assets/manage", "list_objects", ScopedEntityRead),
        ("/api/v1/assets/manage", "register", ScopedWrite),
        ("/api/v1/assets/manage", "describe", ScopedWrite),
        ("/api/v1/assets/manage", "classify", ScopedWrite),
        ("/api/v1/assets/manage", "dismiss_candidate", ScopedWrite),
        ("/api/v1/assets/manage", "refresh", ScopedWrite),
        ("/api/v1/assets/manage", "disable", ScopedWrite),
        ("/api/v1/assets/manage", "enable", ScopedWrite),
        ("/api/v1/assets/manage", "deprecate", ScopedWrite),
        // 5. /api/v1/skills/manage
        ("/api/v1/skills/manage", "list", ScopedRead),
        ("/api/v1/skills/manage", "inspect", ScopedEntityRead),
        ("/api/v1/skills/manage", "use", ScopedEntityRead),
        ("/api/v1/skills/manage", "save", ScopedWrite),
        ("/api/v1/skills/manage", "push", ScopedWrite),
        ("/api/v1/skills/manage", "disable", ScopedWrite),
        ("/api/v1/skills/manage", "enable", ScopedWrite),
        ("/api/v1/skills/manage", "deprecate", ScopedWrite),
        // 6. /api/v1/data/manage
        ("/api/v1/data/manage", "ls", ScopedRead),
        ("/api/v1/data/manage", "list", ScopedRead),
        ("/api/v1/data/manage", "stat", ScopedEntityRead),
        ("/api/v1/data/manage", "head", ScopedEntityRead),
        ("/api/v1/data/manage", "get", ScopedEntityRead),
        ("/api/v1/data/manage", "materialize", ScopedEntityRead),
        ("/api/v1/data/manage", "diff", ScopedEntityRead),
        ("/api/v1/data/manage", "put", ScopedWrite),
        ("/api/v1/data/manage", "put_batch", ScopedWrite),
        ("/api/v1/data/manage", "resolve", ScopedWrite),
        // 7. /api/v1/views/manage
        ("/api/v1/views/manage", "schema", SpaceGlobalControl),
        ("/api/v1/views/manage", "ls", ScopedRead),
        ("/api/v1/views/manage", "list", ScopedRead),
        ("/api/v1/views/manage", "get", ScopedEntityRead),
        ("/api/v1/views/manage", "inspect", ScopedEntityRead),
        ("/api/v1/views/manage", "check", ScopedEntityRead),
        ("/api/v1/views/manage", "scaffold", ScopedEntityRead),
        ("/api/v1/views/manage", "put", ScopedWrite),
        ("/api/v1/views/manage", "classify", ScopedWrite),
        ("/api/v1/views/manage", "disable", ScopedWrite),
        ("/api/v1/views/manage", "enable", ScopedWrite),
        ("/api/v1/views/manage", "deprecate", ScopedWrite),
        ("/api/v1/views/manage", "archive_broken", ScopedWrite),
        // 8. /api/v1/query
        ("/api/v1/query", "list_catalog", ScopedRead),
        ("/api/v1/query", "list_recipes", ScopedRead),
        ("/api/v1/query", "query_sql", ScopedRead),
        ("/api/v1/query", "run_assertions", ScopedRead),
        ("/api/v1/query", "materialize", ScopedWrite),
        ("/api/v1/query", "save_recipe", ScopedWrite),
        // 9. /api/v1/evals/manage
        ("/api/v1/evals/manage", "list", ScopedRead),
        ("/api/v1/evals/manage", "get", ScopedEntityRead),
        ("/api/v1/evals/manage", "record", ScopedWrite),
        ("/api/v1/evals/manage", "update", ScopedWrite),
        // 10. /api/v1/dream/manage
        ("/api/v1/dream/manage", "status", SpaceGlobalControl),
        ("/api/v1/dream/manage", "probe", SpaceGlobalControl),
        ("/api/v1/dream/manage", "prepare", SpaceGlobalControl),
        ("/api/v1/dream/manage", "complete", SpaceGlobalControl),
        ("/api/v1/dream/manage", "abort", SpaceGlobalControl),
        ("/api/v1/dream/manage", "read_transcript", ScopedEntityRead),
        ("/api/v1/dream/manage", "search_transcripts", ScopedRead),
    ];
    let mut map = BTreeMap::new();
    for (route, action, cls) in entries {
        let prev = map.insert((*route, *action), *cls);
        assert!(prev.is_none(), "duplicate dispatcher action entry: {route}::{action}");
    }
    map
}

#[test]
fn dispatcher_action_bijection_covers_every_manage_and_query_action() {
    let sources: &[(&str, &str, &str)] = &[
        ("/api/v1/reflections/manage", "handlers/reflections.rs", include_str!("../../src/handlers/reflections.rs")),
        ("/api/v1/workstreams/manage", "handlers/workstream_manage.rs", include_str!("../../src/handlers/workstream_manage.rs")),
        ("/api/v1/todos/manage", "handlers/todos.rs", include_str!("../../src/handlers/todos.rs")),
        ("/api/v1/assets/manage", "handlers/asset_commands.rs", include_str!("../../src/handlers/asset_commands.rs")),
        ("/api/v1/skills/manage", "skill_handlers/commands.rs", include_str!("../../src/skill_handlers/commands.rs")),
        ("/api/v1/data/manage", "data_handlers/mod.rs", include_str!("../../src/data_handlers/mod.rs")),
        ("/api/v1/views/manage", "view_handlers/commands.rs", include_str!("../../src/view_handlers/commands.rs")),
        ("/api/v1/query", "handlers/query.rs", include_str!("../../src/handlers/query.rs")),
        ("/api/v1/evals/manage", "handlers/evals.rs", include_str!("../../src/handlers/evals.rs")),
        ("/api/v1/dream/manage", "handlers/transcripts_dream.rs", include_str!("../../src/handlers/transcripts_dream.rs")),
    ];

    // 1. Exact bijection between the 10 dispatcher sources and `RouteClass::MixedManage` in the 87-route registry
    let mixed_from_routes: BTreeSet<String> = authoritative_route_registry()
        .into_iter()
        .filter(|(_, cls)| *cls == RouteClass::MixedManage)
        .map(|((_, path), _)| path)
        .collect();
    let mixed_from_sources: BTreeSet<String> =
        sources.iter().map(|(path, _, _)| (*path).to_string()).collect();
    assert_eq!(
        mixed_from_sources, mixed_from_routes,
        "10-dispatcher source table must exactly match RouteClass::MixedManage in authoritative_route_registry"
    );

    // 2. Exact bijection between every discovered (route, action) arm and authoritative_dispatcher_action_registry
    let mut discovered: BTreeSet<(String, String)> = BTreeSet::new();
    for (route, label, src) in sources {
        for act in parse_dispatcher_action_arms(src, label) {
            discovered.insert(((*route).to_string(), act));
        }
    }
    let expected: BTreeSet<(String, String)> = authoritative_dispatcher_action_registry()
        .keys()
        .map(|(r, a)| ((*r).to_string(), (*a).to_string()))
        .collect();
    let unclassified: Vec<_> = discovered.difference(&expected).collect();
    let stale: Vec<_> = expected.difference(&discovered).collect();
    assert!(
        unclassified.is_empty(),
        "unclassified dispatcher action arm(s) in daemon handlers: {unclassified:?}"
    );
    assert!(
        stale.is_empty(),
        "stale dispatcher action entry/entries missing from handlers: {stale:?}"
    );
}

async fn call_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = if let Some(val) = body {
        builder
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&val).unwrap()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    if status == StatusCode::OK {
        assert!(
            ct.contains("application/json"),
            "expected JSON (not UI fallback) for {uri}, got content-type='{ct}'"
        );
    }
    let json_val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json_val)
}

const ALPHA_SCOPE: &str = "project:example.com/demo/alpha";
const BETA_SCOPE: &str = "project:example.com/demo/beta";

fn init_temp_git_repo(path: &std::path::Path, remote_url: &str) -> String {
    std::fs::create_dir_all(path).unwrap();
    let status_init = std::process::Command::new("git")
        .current_dir(path)
        .arg("init")
        .output()
        .unwrap();
    assert!(status_init.status.success(), "git init failed: {status_init:?}");
    let status_remote = std::process::Command::new("git")
        .current_dir(path)
        .args(["remote", "add", "origin", remote_url])
        .output()
        .unwrap();
    assert!(status_remote.status.success(), "git remote add failed: {status_remote:?}");
    std::fs::canonicalize(path)
        .unwrap()
        .to_string_lossy()
        .to_string()
}

struct SeededScopeUniverse {
    alpha_repo: String,
    beta_repo: String,
    alpha_table: String,
    beta_table: String,
    alpha_view_id: String,
    beta_view_id: String,
    alpha_mixed_view_id: String,
    alpha_ref_id: String,
    beta_ref_id: String,
}

async fn seed_two_project_universe(
    app: &axum::Router,
    store: &Store,
    dir: &std::path::Path,
) -> SeededScopeUniverse {
    let alpha_repo = init_temp_git_repo(
        &dir.join("repo_alpha"),
        "https://example.com/demo/alpha.git",
    );
    let beta_repo = init_temp_git_repo(
        &dir.join("repo_beta"),
        "https://example.com/demo/beta.git",
    );
    let now = now_utc_rfc3339();
    let mut alpha_ref_id = String::new();
    let mut beta_ref_id = String::new();
    for (tag, scope) in [("alpha", ALPHA_SCOPE), ("beta", BETA_SCOPE)] {
        let hdr = [("X-Kernel-Scope", scope)];
        let (st, _) = call_json(
            app,
            Method::PUT,
            &format!("/api/v1/memories/{tag}.router"),
            Some(json!({
                "title": format!("SENTINEL_{tag}_ROUTER"),
                "layer": "abstract",
                "is_init": true,
                "status": "active",
                "description": format!("shared_token SENTINEL_{tag}_MEM"),
                "body": format!("Router body SENTINEL_{tag}_MEM"),
                "scope_id": scope
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            app,
            Method::PUT,
            &format!("/api/v1/memories/{tag}.orphan"),
            Some(json!({
                "title": format!("SENTINEL_{tag}_ORPHAN"),
                "layer": "principle",
                "is_init": false,
                "status": "active",
                "description": format!("orphan_token SENTINEL_{tag}_ORPHAN"),
                "body": format!("Orphan body SENTINEL_{tag}_ORPHAN"),
                "scope_id": scope
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        // Local recall trace captured under each project scope
        let (st, _) = call_json(
            app,
            Method::POST,
            "/api/v1/memories/locate",
            Some(json!({ "query": format!("SENTINEL_{tag}_MEM"), "scope": scope })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        // Workstream, Ref, Todo, Timeline, Learning, Reflection, Eval, Recipe
        let (st, ws_v) = call_json(
            app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({
                "action": "create",
                "slug": format!("ws-{tag}-sentinel"),
                "title": format!("SENTINEL_{tag}_WS"),
                "goal": format!("Goal SENTINEL_{tag}_WS"),
                "scope_id": scope
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "ws create {tag}: {ws_v}");
        let ws_id = ws_v["workstream"]["id"].as_str().unwrap().to_string();

        let (st, ref_v) = call_json(
            app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({
                "action": "add_ref",
                "slug": format!("ws-{tag}-sentinel"),
                "ref_name": format!("{tag}_spec.md"),
                "ref_description": format!("SENTINEL_{tag}_REF"),
                "ref_content": format!("Body SENTINEL_{tag}_REF")
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "ws add_ref {tag}: {ref_v}");
        let rid = ref_v["refs"][0]["id"].as_str().unwrap().to_string();
        if tag == "alpha" {
            alpha_ref_id = rid;
        } else {
            beta_ref_id = rid;
        }

        let (st, _) = call_json(
            app,
            Method::POST,
            "/api/v1/todos/manage",
            Some(json!({
                "action": "create",
                "title": format!("SENTINEL_{tag}_TODO"),
                "workstream_id": ws_id,
                "scope": scope
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            app,
            Method::POST,
            "/api/v1/timeline",
            Some(json!({
                "kind": "note",
                "summary": format!("SENTINEL_{tag}_TIMELINE"),
                "workstream_id": ws_id,
                "scope_id": scope
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            app,
            Method::POST,
            "/api/v1/learnings",
            Some(json!({
                "summary": format!("SENTINEL_{tag}_LEARNING"),
                "details": format!("Details SENTINEL_{tag}_LEARNING"),
                "workstream_id": ws_id,
                "scope_id": scope
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            app,
            Method::POST,
            "/api/v1/reflections",
            Some(json!({
                "kind": "add_alias",
                "title": format!("SENTINEL_{tag}_REFLECTION"),
                "target_memory_key": format!("{tag}.router")
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            app,
            Method::POST,
            "/api/v1/evals/manage",
            Some(json!({
                "action": "record",
                "case_id": format!("eval_{tag}_sentinel"),
                "suite": "contract",
                "question": format!("SENTINEL_{tag}_EVAL"),
                "description": format!("Eval SENTINEL_{tag}_EVAL"),
                "scope": scope
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            app,
            Method::POST,
            "/api/v1/query",
            Some(json!({
                "action": "save_recipe",
                "uri": format!("recipe://{tag}/sentinel_rcp"),
                "title": format!("SENTINEL_{tag}_RECIPE"),
                "body": "SELECT 1 AS v"
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        // Seed local ephemeral asset candidate so GET /api/v1/assets/candidates and
        // POST /api/v1/assets/manage (candidates) return non-empty candidates alongside
        // scope-filtered `existing_folders` (`SENTINEL_{tag}_FOLDER` set on `ast_skill_{tag}`).
        store
            .record_asset_candidate(&kernel_store::AssetCandidateInput {
                path: &format!("/data/local_{tag}_cand.csv"),
                kind_hint: "file",
                ext: "csv",
                byte_size: 128,
                session_id: &format!("ses_{tag}_sentinel"),
                cwd: if tag == "alpha" { &alpha_repo } else { &beta_repo },
                suggested_virtual_path: "Data",
            })
            .unwrap();

        // Ingest one scoped transcript session
        let tr_path = dir.join(format!("transcript_{tag}.jsonl"));
        std::fs::write(
            &tr_path,
            format!(
                "{{\"type\":\"user\",\"timestamp\":\"{now}\",\"message\":{{\"content\":\"shared_transcript SENTINEL_{tag}_TRANSCRIPT\"}}}}\n{{\"type\":\"assistant\",\"timestamp\":\"{now}\",\"message\":{{\"content\":\"ack SENTINEL_{tag}_TRANSCRIPT\"}}}}\n"
            ),
        )
        .unwrap();
        let (st, tr_v) = call_json(
            app,
            Method::POST,
            "/api/v1/transcripts/ingest",
            Some(json!({
                "path": tr_path.to_string_lossy(),
                "host": "claude_code",
                "session_id": format!("ses_{tag}_sentinel"),
                "workstream_id": ws_id
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "transcript ingest {tag}: {tr_v}");

        // Seed a skill bundle in each scope via direct op (shared slug across alpha & beta
        // tests CWD-only scope-first disambiguation on `skills/manage` inspect/use!)
        store
            .commit_ops(
                ActorRef::default(),
                Some(scope),
                vec![kernel_core::ops::OpPayload::AssetUpsert {
                    id: format!("ast_skill_{tag}"),
                    uri: format!("skill://{tag}/shared-sentinel-skill"),
                    title: format!("SENTINEL_{tag}_SKILL"),
                    description: format!("Skill SENTINEL_{tag}_SKILL"),
                    kind: "skill".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: "a".repeat(64),
                    mime_type: "application/json".into(),
                    byte_size: 64,
                    object_count: 1,
                    etag: "a".repeat(16),
                    schema: json!({
                        "files": { "SKILL.md": format!("# SENTINEL_{tag}_SKILL\n") }
                    }),
                    descriptor: kernel_core::models::AssetDescriptor {
                        virtual_path: format!("SENTINEL_{tag}_FOLDER"),
                        ..Default::default()
                    },
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now.clone(),
                }],
            )
            .unwrap();
    }

    let (st, alpha_put) = call_json(
        app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/alpha/alpha_metrics",
            "scope": ALPHA_SCOPE,
            "format": "csv",
            "content": "svc,p99_ms\nSENTINEL_alpha_DATA,42\n"
        })),
        &[("X-Kernel-Scope", ALPHA_SCOPE)],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let alpha_table = alpha_put["sql_table"].as_str().unwrap().to_string();

    let (st, beta_put) = call_json(
        app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/beta/beta_metrics",
            "scope": BETA_SCOPE,
            "format": "csv",
            "content": "svc,p99_ms\nSENTINEL_beta_DATA,17\n"
        })),
        &[("X-Kernel-Scope", BETA_SCOPE)],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let beta_table = beta_put["sql_table"].as_str().unwrap().to_string();

    // Seed a personal shared dataset for monotonic view-input intersection testing
    let (st, _) = call_json(
        app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/common/personal_ref",
            "scope": "personal",
            "format": "csv",
            "content": "svc,tier\nSENTINEL_alpha_DATA,gold\n"
        })),
        &[("X-Kernel-Scope", "personal")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let make_view = |tag: &str| {
        json!({
            "schema_v": 1,
            "title": format!("SENTINEL_{tag}_VIEW"),
            "mount": "nav",
            "inputs": { "m": format!("data://shared/{tag}/{tag}_metrics") },
            "queries": { "q": { "sql": "SELECT svc, p99_ms FROM m" } },
            "blocks": [{
                "id": "tbl_1",
                "type": "data_table",
                "title": "Metrics",
                "query": "q",
                "row_key": "svc",
                "columns": [
                    { "key": "svc", "label": "Service" },
                    { "key": "p99_ms", "label": "P99" }
                ]
            }]
        })
    };
    let (st, v_alpha) = call_json(
        app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/alpha/alpha_view",
            "scope": ALPHA_SCOPE,
            "content": make_view("alpha").to_string()
        })),
        &[("X-Kernel-Scope", ALPHA_SCOPE)],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "alpha view put: {v_alpha}");

    let mixed_view = json!({
        "schema_v": 1,
        "title": "SENTINEL_alpha_MIXED_VIEW",
        "mount": "nav",
        "inputs": {
            "m": "data://shared/alpha/alpha_metrics",
            "r": "data://shared/common/personal_ref"
        },
        "queries": { "q": { "sql": "SELECT m.svc, m.p99_ms, r.tier FROM m JOIN r ON m.svc = r.svc" } },
        "blocks": [{
            "id": "tbl_mix",
            "type": "data_table",
            "title": "Mixed",
            "query": "q",
            "row_key": "svc",
            "columns": [
                { "key": "svc", "label": "Service" },
                { "key": "p99_ms", "label": "P99" },
                { "key": "tier", "label": "Tier" }
            ]
        }]
    });
    let (st, v_mixed) = call_json(
        app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/alpha/alpha_mixed_view",
            "scope": ALPHA_SCOPE,
            "content": mixed_view.to_string()
        })),
        &[("X-Kernel-Scope", ALPHA_SCOPE)],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "alpha mixed view put: {v_mixed}");

    let (st, v_beta) = call_json(
        app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/beta/beta_view",
            "scope": BETA_SCOPE,
            "content": make_view("beta").to_string()
        })),
        &[("X-Kernel-Scope", BETA_SCOPE)],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "beta view put: {v_beta}");

    SeededScopeUniverse {
        alpha_repo,
        beta_repo,
        alpha_table,
        beta_table,
        alpha_view_id: v_alpha["view"]["id"].as_str().unwrap().to_string(),
        beta_view_id: v_beta["view"]["id"].as_str().unwrap().to_string(),
        alpha_mixed_view_id: v_mixed["view"]["id"].as_str().unwrap().to_string(),
        alpha_ref_id,
        beta_ref_id,
    }
}

#[tokio::test]
async fn scoped_read_matrix_isolates_beta_from_alpha_and_exposes_both_under_all() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);
    let seeded = seed_two_project_universe(&app, &store, dir.path()).await;
    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();

    // Collection GET + POST scoped reads and `/manage` read actions tested across 4 dimensions:
    // (1) explicit `?scope=<BETA_SCOPE>` / body `scope`
    // (2) header-only `X-Kernel-Scope: <BETA_SCOPE>`
    // (3) CWD-only `X-Kernel-Cwd: <beta_repo>` AND `<alpha_repo>` (real git repos, zero scope header)
    // (4) `scope=all` (must include BOTH alpha and beta)
    struct MatrixCase {
        name: &'static str,
        method: Method,
        beta_uri: String,
        all_uri: String,
        beta_body: Option<Value>,
        header_only_uri: String,
        header_only_body: Option<Value>,
        all_body: Option<Value>,
        alpha_needle: &'static str,
        beta_needle: &'static str,
    }

    let cases = vec![
        MatrixCase {
            name: "GET /api/v1/activity",
            method: Method::GET,
            beta_uri: format!("/api/v1/activity?scope={BETA_SCOPE}"),
            all_uri: "/api/v1/activity?scope=all".into(),
            beta_body: None,
            header_only_uri: "/api/v1/activity".into(),
            header_only_body: None,
            all_body: None,
            alpha_needle: "SENTINEL_alpha_TIMELINE",
            beta_needle: "SENTINEL_beta_TIMELINE",
        },
        MatrixCase {
            name: "GET /api/v1/daily",
            method: Method::GET,
            beta_uri: format!("/api/v1/daily?scope={BETA_SCOPE}&days=7&tz_offset=0"),
            all_uri: "/api/v1/daily?scope=all&days=7&tz_offset=0".into(),
            beta_body: None,
            header_only_uri: "/api/v1/daily?days=7&tz_offset=0".into(),
            header_only_body: None,
            all_body: None,
            alpha_needle: "ws-alpha-sentinel",
            beta_needle: "ws-beta-sentinel",
        },
        MatrixCase {
            name: "GET /api/v1/daily/{date}",
            method: Method::GET,
            beta_uri: format!("/api/v1/daily/{today}?scope={BETA_SCOPE}&tz_offset=0"),
            all_uri: format!("/api/v1/daily/{today}?scope=all&tz_offset=0"),
            beta_body: None,
            header_only_uri: format!("/api/v1/daily/{today}?tz_offset=0"),
            header_only_body: None,
            all_body: None,
            alpha_needle: "SENTINEL_alpha_TIMELINE",
            beta_needle: "SENTINEL_beta_TIMELINE",
        },
        MatrixCase {
            name: "GET /api/v1/graph/overview",
            method: Method::GET,
            beta_uri: format!("/api/v1/graph/overview?scope={BETA_SCOPE}"),
            all_uri: "/api/v1/graph/overview?scope=all".into(),
            beta_body: None,
            header_only_uri: "/api/v1/graph/overview".into(),
            header_only_body: None,
            all_body: None,
            alpha_needle: "alpha.router",
            beta_needle: "beta.router",
        },
        MatrixCase {
            name: "POST /api/v1/memories/navigate",
            method: Method::POST,
            beta_uri: "/api/v1/memories/navigate".into(),
            all_uri: "/api/v1/memories/navigate".into(),
            beta_body: Some(json!({ "start_ids": [], "scope": BETA_SCOPE })),
            header_only_uri: "/api/v1/memories/navigate".into(),
            header_only_body: Some(json!({ "start_ids": [] })),
            all_body: Some(json!({ "start_ids": [], "scope": "all" })),
            alpha_needle: "alpha.router",
            beta_needle: "beta.router",
        },
        MatrixCase {
            name: "GET /api/v1/memories/orphans",
            method: Method::GET,
            beta_uri: format!("/api/v1/memories/orphans?scope={BETA_SCOPE}"),
            all_uri: "/api/v1/memories/orphans?scope=all".into(),
            beta_body: None,
            header_only_uri: "/api/v1/memories/orphans".into(),
            header_only_body: None,
            all_body: None,
            alpha_needle: "alpha.orphan",
            beta_needle: "beta.orphan",
        },
        MatrixCase {
            name: "GET /api/v1/traces",
            method: Method::GET,
            beta_uri: format!("/api/v1/traces?scope={BETA_SCOPE}"),
            all_uri: "/api/v1/traces?scope=all".into(),
            beta_body: None,
            header_only_uri: "/api/v1/traces".into(),
            header_only_body: None,
            all_body: None,
            alpha_needle: "SENTINEL_alpha_MEM",
            beta_needle: "SENTINEL_beta_MEM",
        },
        MatrixCase {
            name: "GET /api/v1/reflections",
            method: Method::GET,
            beta_uri: format!("/api/v1/reflections?scope={BETA_SCOPE}"),
            all_uri: "/api/v1/reflections?scope=all".into(),
            beta_body: None,
            header_only_uri: "/api/v1/reflections".into(),
            header_only_body: None,
            all_body: None,
            alpha_needle: "SENTINEL_alpha_REFLECTION",
            beta_needle: "SENTINEL_beta_REFLECTION",
        },
        MatrixCase {
            name: "GET /api/v1/learnings",
            method: Method::GET,
            beta_uri: format!("/api/v1/learnings?scope={BETA_SCOPE}"),
            all_uri: "/api/v1/learnings?scope=all".into(),
            beta_body: None,
            header_only_uri: "/api/v1/learnings".into(),
            header_only_body: None,
            all_body: None,
            alpha_needle: "SENTINEL_alpha_LEARNING",
            beta_needle: "SENTINEL_beta_LEARNING",
        },
        MatrixCase {
            name: "GET /api/v1/workstreams",
            method: Method::GET,
            beta_uri: format!("/api/v1/workstreams?scope={BETA_SCOPE}"),
            all_uri: "/api/v1/workstreams?scope=all".into(),
            beta_body: None,
            header_only_uri: "/api/v1/workstreams".into(),
            header_only_body: None,
            all_body: None,
            alpha_needle: "SENTINEL_alpha_WS",
            beta_needle: "SENTINEL_beta_WS",
        },
        MatrixCase {
            name: "GET /api/v1/todos",
            method: Method::GET,
            beta_uri: format!("/api/v1/todos?scope={BETA_SCOPE}"),
            all_uri: "/api/v1/todos?scope=all".into(),
            beta_body: None,
            header_only_uri: "/api/v1/todos".into(),
            header_only_body: None,
            all_body: None,
            alpha_needle: "SENTINEL_alpha_TODO",
            beta_needle: "SENTINEL_beta_TODO",
        },
        MatrixCase {
            name: "GET /api/v1/timeline",
            method: Method::GET,
            beta_uri: format!("/api/v1/timeline?scope={BETA_SCOPE}"),
            all_uri: "/api/v1/timeline?scope=all".into(),
            beta_body: None,
            header_only_uri: "/api/v1/timeline".into(),
            header_only_body: None,
            all_body: None,
            alpha_needle: "SENTINEL_alpha_TIMELINE",
            beta_needle: "SENTINEL_beta_TIMELINE",
        },
        MatrixCase {
            name: "GET /api/v1/assets",
            method: Method::GET,
            beta_uri: format!("/api/v1/assets?scope={BETA_SCOPE}"),
            all_uri: "/api/v1/assets?scope=all".into(),
            beta_body: None,
            header_only_uri: "/api/v1/assets".into(),
            header_only_body: None,
            all_body: None,
            alpha_needle: "alpha_metrics",
            beta_needle: "beta_metrics",
        },
        MatrixCase {
            name: "GET /api/v1/assets/tree",
            method: Method::GET,
            beta_uri: format!("/api/v1/assets/tree?scope={BETA_SCOPE}"),
            all_uri: "/api/v1/assets/tree?scope=all".into(),
            beta_body: None,
            header_only_uri: "/api/v1/assets/tree".into(),
            header_only_body: None,
            all_body: None,
            alpha_needle: "alpha_metrics",
            beta_needle: "beta_metrics",
        },
        MatrixCase {
            name: "GET /api/v1/assets/candidates",
            method: Method::GET,
            beta_uri: format!("/api/v1/assets/candidates?scope={BETA_SCOPE}"),
            all_uri: "/api/v1/assets/candidates?scope=all".into(),
            beta_body: None,
            header_only_uri: "/api/v1/assets/candidates".into(),
            header_only_body: None,
            all_body: None,
            alpha_needle: "SENTINEL_alpha_FOLDER",
            beta_needle: "SENTINEL_beta_FOLDER",
        },
        MatrixCase {
            name: "GET /api/v1/query/catalog",
            method: Method::GET,
            beta_uri: format!("/api/v1/query/catalog?scope={BETA_SCOPE}"),
            all_uri: "/api/v1/query/catalog?scope=all".into(),
            beta_body: None,
            header_only_uri: "/api/v1/query/catalog".into(),
            header_only_body: None,
            all_body: None,
            alpha_needle: "alpha_metrics",
            beta_needle: "beta_metrics",
        },
        MatrixCase {
            name: "GET /api/v1/evals",
            method: Method::GET,
            beta_uri: format!("/api/v1/evals?scope={BETA_SCOPE}"),
            all_uri: "/api/v1/evals?scope=all".into(),
            beta_body: None,
            header_only_uri: "/api/v1/evals".into(),
            header_only_body: None,
            all_body: None,
            alpha_needle: "SENTINEL_alpha_EVAL",
            beta_needle: "SENTINEL_beta_EVAL",
        },
        MatrixCase {
            name: "GET /api/v1/transcripts",
            method: Method::GET,
            beta_uri: format!("/api/v1/transcripts?scope={BETA_SCOPE}"),
            all_uri: "/api/v1/transcripts?scope=all".into(),
            beta_body: None,
            header_only_uri: "/api/v1/transcripts".into(),
            header_only_body: None,
            all_body: None,
            alpha_needle: "ses_alpha_sentinel",
            beta_needle: "ses_beta_sentinel",
        },
        MatrixCase {
            name: "POST /api/v1/transcripts/search",
            method: Method::POST,
            beta_uri: "/api/v1/transcripts/search".into(),
            all_uri: "/api/v1/transcripts/search".into(),
            beta_body: Some(json!({ "query": "shared_transcript", "scope": BETA_SCOPE })),
            header_only_uri: "/api/v1/transcripts/search".into(),
            header_only_body: Some(json!({ "query": "shared_transcript" })),
            all_body: Some(json!({ "query": "shared_transcript", "scope": "all" })),
            alpha_needle: "SENTINEL_alpha_TRANSCRIPT",
            beta_needle: "SENTINEL_beta_TRANSCRIPT",
        },
        // --- Mixed `/manage` read actions ---
        MatrixCase {
            name: "POST /api/v1/workstreams/manage (list)",
            method: Method::POST,
            beta_uri: "/api/v1/workstreams/manage".into(),
            all_uri: "/api/v1/workstreams/manage".into(),
            beta_body: Some(json!({ "action": "list", "scope": BETA_SCOPE })),
            header_only_uri: "/api/v1/workstreams/manage".into(),
            header_only_body: Some(json!({ "action": "list" })),
            all_body: Some(json!({ "action": "list", "scope": "all" })),
            alpha_needle: "SENTINEL_alpha_WS",
            beta_needle: "SENTINEL_beta_WS",
        },
        MatrixCase {
            name: "POST /api/v1/todos/manage (list)",
            method: Method::POST,
            beta_uri: "/api/v1/todos/manage".into(),
            all_uri: "/api/v1/todos/manage".into(),
            beta_body: Some(json!({ "action": "list", "scope": BETA_SCOPE })),
            header_only_uri: "/api/v1/todos/manage".into(),
            header_only_body: Some(json!({ "action": "list" })),
            all_body: Some(json!({ "action": "list", "scope": "all" })),
            alpha_needle: "SENTINEL_alpha_TODO",
            beta_needle: "SENTINEL_beta_TODO",
        },
        MatrixCase {
            name: "POST /api/v1/reflections/manage (list)",
            method: Method::POST,
            beta_uri: "/api/v1/reflections/manage".into(),
            all_uri: "/api/v1/reflections/manage".into(),
            beta_body: Some(json!({ "action": "list", "scope": BETA_SCOPE })),
            header_only_uri: "/api/v1/reflections/manage".into(),
            header_only_body: Some(json!({ "action": "list" })),
            all_body: Some(json!({ "action": "list", "scope": "all" })),
            alpha_needle: "SENTINEL_alpha_REFLECTION",
            beta_needle: "SENTINEL_beta_REFLECTION",
        },
        MatrixCase {
            name: "POST /api/v1/assets/manage (discover)",
            method: Method::POST,
            beta_uri: "/api/v1/assets/manage".into(),
            all_uri: "/api/v1/assets/manage".into(),
            beta_body: Some(json!({ "action": "discover", "scope": BETA_SCOPE })),
            header_only_uri: "/api/v1/assets/manage".into(),
            header_only_body: Some(json!({ "action": "discover" })),
            all_body: Some(json!({ "action": "discover", "scope": "all" })),
            alpha_needle: "alpha_metrics",
            beta_needle: "beta_metrics",
        },
        MatrixCase {
            name: "POST /api/v1/assets/manage (tree)",
            method: Method::POST,
            beta_uri: "/api/v1/assets/manage".into(),
            all_uri: "/api/v1/assets/manage".into(),
            beta_body: Some(json!({ "action": "tree", "scope": BETA_SCOPE })),
            header_only_uri: "/api/v1/assets/manage".into(),
            header_only_body: Some(json!({ "action": "tree" })),
            all_body: Some(json!({ "action": "tree", "scope": "all" })),
            alpha_needle: "alpha_metrics",
            beta_needle: "beta_metrics",
        },
        MatrixCase {
            name: "POST /api/v1/assets/manage (candidates)",
            method: Method::POST,
            beta_uri: "/api/v1/assets/manage".into(),
            all_uri: "/api/v1/assets/manage".into(),
            beta_body: Some(json!({ "action": "candidates", "scope": BETA_SCOPE })),
            header_only_uri: "/api/v1/assets/manage".into(),
            header_only_body: Some(json!({ "action": "candidates" })),
            all_body: Some(json!({ "action": "candidates", "scope": "all" })),
            alpha_needle: "SENTINEL_alpha_FOLDER",
            beta_needle: "SENTINEL_beta_FOLDER",
        },
        MatrixCase {
            name: "POST /api/v1/skills/manage (list)",
            method: Method::POST,
            beta_uri: "/api/v1/skills/manage".into(),
            all_uri: "/api/v1/skills/manage".into(),
            beta_body: Some(json!({ "action": "list", "scope": BETA_SCOPE })),
            header_only_uri: "/api/v1/skills/manage".into(),
            header_only_body: Some(json!({ "action": "list" })),
            all_body: Some(json!({ "action": "list", "scope": "all" })),
            alpha_needle: "SENTINEL_alpha_SKILL",
            beta_needle: "SENTINEL_beta_SKILL",
        },
        MatrixCase {
            name: "POST /api/v1/data/manage (ls)",
            method: Method::POST,
            beta_uri: "/api/v1/data/manage".into(),
            all_uri: "/api/v1/data/manage".into(),
            beta_body: Some(json!({ "action": "ls", "target": "data://shared/", "scope": BETA_SCOPE })),
            header_only_uri: "/api/v1/data/manage".into(),
            header_only_body: Some(json!({ "action": "ls", "target": "data://shared/" })),
            all_body: Some(json!({ "action": "ls", "target": "data://shared/", "scope": "all" })),
            alpha_needle: "alpha_metrics",
            beta_needle: "beta_metrics",
        },
        MatrixCase {
            name: "POST /api/v1/views/manage (list)",
            method: Method::POST,
            beta_uri: "/api/v1/views/manage".into(),
            all_uri: "/api/v1/views/manage".into(),
            beta_body: Some(json!({ "action": "list", "scope": BETA_SCOPE })),
            header_only_uri: "/api/v1/views/manage".into(),
            header_only_body: Some(json!({ "action": "list" })),
            all_body: Some(json!({ "action": "list", "scope": "all" })),
            alpha_needle: "SENTINEL_alpha_VIEW",
            beta_needle: "SENTINEL_beta_VIEW",
        },
        MatrixCase {
            name: "POST /api/v1/query (list_catalog)",
            method: Method::POST,
            beta_uri: "/api/v1/query".into(),
            all_uri: "/api/v1/query".into(),
            beta_body: Some(json!({ "action": "list_catalog", "scope": BETA_SCOPE })),
            header_only_uri: "/api/v1/query".into(),
            header_only_body: Some(json!({ "action": "list_catalog" })),
            all_body: Some(json!({ "action": "list_catalog", "scope": "all" })),
            alpha_needle: "alpha_metrics",
            beta_needle: "beta_metrics",
        },
        MatrixCase {
            name: "POST /api/v1/query (list_recipes)",
            method: Method::POST,
            beta_uri: "/api/v1/query".into(),
            all_uri: "/api/v1/query".into(),
            beta_body: Some(json!({ "action": "list_recipes", "scope": BETA_SCOPE })),
            header_only_uri: "/api/v1/query".into(),
            header_only_body: Some(json!({ "action": "list_recipes" })),
            all_body: Some(json!({ "action": "list_recipes", "scope": "all" })),
            alpha_needle: "SENTINEL_alpha_RECIPE",
            beta_needle: "SENTINEL_beta_RECIPE",
        },
        MatrixCase {
            name: "POST /api/v1/evals/manage (list)",
            method: Method::POST,
            beta_uri: "/api/v1/evals/manage".into(),
            all_uri: "/api/v1/evals/manage".into(),
            beta_body: Some(json!({ "action": "list", "scope": BETA_SCOPE })),
            header_only_uri: "/api/v1/evals/manage".into(),
            header_only_body: Some(json!({ "action": "list" })),
            all_body: Some(json!({ "action": "list", "scope": "all" })),
            alpha_needle: "SENTINEL_alpha_EVAL",
            beta_needle: "SENTINEL_beta_EVAL",
        },
    ];

    for tc in &cases {
        // 1. Explicit query/body scope = BETA_SCOPE
        let (st, v_beta) = call_json(&app, tc.method.clone(), &tc.beta_uri, tc.beta_body.clone(), &[]).await;
        assert_eq!(st, StatusCode::OK, "{} [explicit beta] status failed: {v_beta}", tc.name);
        let s_beta = v_beta.to_string();
        assert!(s_beta.contains(tc.beta_needle), "{} [explicit beta] missing beta sentinel '{}': {s_beta}", tc.name, tc.beta_needle);
        assert!(!s_beta.contains(tc.alpha_needle), "{} [explicit beta] LEAKED alpha sentinel '{}': {s_beta}", tc.name, tc.alpha_needle);

        // 2. Header-only X-Kernel-Scope: BETA_SCOPE
        let (st, v_hdr) = call_json(
            &app,
            tc.method.clone(),
            &tc.header_only_uri,
            tc.header_only_body.clone(),
            &[("X-Kernel-Scope", BETA_SCOPE)],
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{} [header beta] status failed: {v_hdr}", tc.name);
        let s_hdr = v_hdr.to_string();
        assert!(s_hdr.contains(tc.beta_needle), "{} [header beta] missing beta sentinel '{}': {s_hdr}", tc.name, tc.beta_needle);
        assert!(!s_hdr.contains(tc.alpha_needle), "{} [header beta] LEAKED alpha sentinel '{}': {s_hdr}", tc.name, tc.alpha_needle);

        // 3a. CWD-only X-Kernel-Cwd: beta_repo (NO X-Kernel-Scope!)
        let (st, v_cwd_b) = call_json(
            &app,
            tc.method.clone(),
            &tc.header_only_uri,
            tc.header_only_body.clone(),
            &[("X-Kernel-Cwd", seeded.beta_repo.as_str())],
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{} [cwd-only beta] status failed: {v_cwd_b}", tc.name);
        let s_cwd_b = v_cwd_b.to_string();
        assert!(s_cwd_b.contains(tc.beta_needle), "{} [cwd-only beta] missing beta sentinel '{}': {s_cwd_b}", tc.name, tc.beta_needle);
        assert!(!s_cwd_b.contains(tc.alpha_needle), "{} [cwd-only beta] LEAKED alpha sentinel '{}': {s_cwd_b}", tc.name, tc.alpha_needle);

        // 3b. CWD-only X-Kernel-Cwd: alpha_repo (symmetric bidirectional verification!)
        let (st, v_cwd_a) = call_json(
            &app,
            tc.method.clone(),
            &tc.header_only_uri,
            tc.header_only_body.clone(),
            &[("X-Kernel-Cwd", seeded.alpha_repo.as_str())],
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{} [cwd-only alpha] status failed: {v_cwd_a}", tc.name);
        let s_cwd_a = v_cwd_a.to_string();
        assert!(s_cwd_a.contains(tc.alpha_needle), "{} [cwd-only alpha] missing alpha sentinel '{}': {s_cwd_a}", tc.name, tc.alpha_needle);
        assert!(!s_cwd_a.contains(tc.beta_needle), "{} [cwd-only alpha] LEAKED beta sentinel '{}': {s_cwd_a}", tc.name, tc.beta_needle);

        // 4. Explicit scope=all MUST return BOTH alpha and beta sentinels
        let (st, v_all) = call_json(&app, tc.method.clone(), &tc.all_uri, tc.all_body.clone(), &[]).await;
        assert_eq!(st, StatusCode::OK, "{} [all] status failed: {v_all}", tc.name);
        let s_all = v_all.to_string();
        assert!(s_all.contains(tc.alpha_needle), "{} [all] missing alpha sentinel '{}': {s_all}", tc.name, tc.alpha_needle);
        assert!(s_all.contains(tc.beta_needle), "{} [all] missing beta sentinel '{}': {s_all}", tc.name, tc.beta_needle);
    }

    // Field-level policy check for POST /api/v1/memories/locate (both explicit scope and CWD-only)
    for (label, body, hdrs) in [
        (
            "explicit beta",
            json!({ "query": "shared_token", "scope": BETA_SCOPE }),
            Vec::<(&str, &str)>::new(),
        ),
        (
            "cwd-only beta",
            json!({ "query": "shared_token" }),
            vec![("X-Kernel-Cwd", seeded.beta_repo.as_str())],
        ),
    ] {
        let (st, loc_beta) =
            call_json(&app, Method::POST, "/api/v1/memories/locate", Some(body), &hdrs).await;
        assert_eq!(st, StatusCode::OK, "locate [{label}] failed: {loc_beta}");
        let hits_str = loc_beta["hits"].to_string();
        assert!(hits_str.contains("beta.router"), "locate [{label}] missing beta: {loc_beta}");
        assert!(!hits_str.contains("alpha.router"), "locate [{label}] leaked alpha: {loc_beta}");
    }

    // 4D per-action MixedManage isolation under CWD-only (`X-Kernel-Cwd: beta_repo`)
    let beta_cwd_hdr = [("X-Kernel-Cwd", seeded.beta_repo.as_str())];
    for (label, uri, body, expected) in [
        // workstreams/manage actions
        ("ws get alpha", "/api/v1/workstreams/manage", json!({ "action": "get", "slug": "ws-alpha-sentinel" }), StatusCode::FORBIDDEN),
        ("ws get beta", "/api/v1/workstreams/manage", json!({ "action": "get", "slug": "ws-beta-sentinel" }), StatusCode::OK),
        ("ws dag alpha", "/api/v1/workstreams/manage", json!({ "action": "dag", "slug": "ws-alpha-sentinel" }), StatusCode::FORBIDDEN),
        ("ws status slug alpha", "/api/v1/workstreams/manage", json!({ "action": "status", "slug": "ws-alpha-sentinel" }), StatusCode::FORBIDDEN),
        ("ws bind alpha", "/api/v1/workstreams/manage", json!({ "action": "bind", "slug": "ws-alpha-sentinel" }), StatusCode::FORBIDDEN),
        ("ws search_refs alpha", "/api/v1/workstreams/manage", json!({ "action": "search_refs", "slug": "ws-alpha-sentinel" }), StatusCode::FORBIDDEN),
        ("ws get_ref by id alpha", "/api/v1/workstreams/manage", json!({ "action": "get_ref", "ref_name": seeded.alpha_ref_id }), StatusCode::FORBIDDEN),
        ("ws get_ref by id beta", "/api/v1/workstreams/manage", json!({ "action": "get_ref", "ref_name": seeded.beta_ref_id }), StatusCode::OK),
        // data/manage actions
        ("data stat alpha", "/api/v1/data/manage", json!({ "action": "stat", "target": "@shared/alpha/alpha_metrics" }), StatusCode::FORBIDDEN),
        ("data stat beta", "/api/v1/data/manage", json!({ "action": "stat", "target": "@shared/beta/beta_metrics" }), StatusCode::OK),
        ("data head alpha", "/api/v1/data/manage", json!({ "action": "head", "target": "@shared/alpha/alpha_metrics" }), StatusCode::FORBIDDEN),
        ("data get alpha", "/api/v1/data/manage", json!({ "action": "get", "target": "@shared/alpha/alpha_metrics" }), StatusCode::FORBIDDEN),
        // views/manage actions
        ("views get alpha", "/api/v1/views/manage", json!({ "action": "get", "target": "@shared/alpha/alpha_view" }), StatusCode::FORBIDDEN),
        ("views get beta", "/api/v1/views/manage", json!({ "action": "get", "target": "@shared/beta/beta_view" }), StatusCode::OK),
        ("views check saved alpha", "/api/v1/views/manage", json!({ "action": "check", "target": "@shared/alpha/alpha_view" }), StatusCode::FORBIDDEN),
        ("views scaffold alpha", "/api/v1/views/manage", json!({ "action": "scaffold", "target": "@shared/alpha/alpha_metrics" }), StatusCode::FORBIDDEN),
        // query actions (SQL + assertions)
        ("query sql beta", "/api/v1/query", json!({ "action": "query_sql", "sql": format!("SELECT svc FROM {}", seeded.beta_table) }), StatusCode::OK),
        ("query sql alpha", "/api/v1/query", json!({ "action": "query_sql", "sql": format!("SELECT svc FROM {}", seeded.alpha_table) }), StatusCode::BAD_REQUEST),
        ("query assertions alpha recipe", "/api/v1/query", json!({ "action": "run_assertions", "recipe_uri": "recipe://alpha/sentinel_rcp", "sql": "SELECT 1 AS v" }), StatusCode::FORBIDDEN),
    ] {
        let (st, resp) = call_json(&app, Method::POST, uri, Some(body), &beta_cwd_hdr).await;
        assert_eq!(st, expected, "4D CWD-only action [{label}] unexpected status: {resp}");
    }

    // `skills/manage` CWD-only scope-first slug disambiguation (`inspect` & `use` resolve the
    // caller's CWD scope first when the same slug exists in alpha & beta; `scope=all` -> 409)
    let (st, sk_beta) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "inspect", "target": "shared-sentinel-skill" })),
        &beta_cwd_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "skills inspect beta cwd: {sk_beta}");
    assert_eq!(sk_beta["uri"], "skill://beta/shared-sentinel-skill");

    let (st, sk_use_beta) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "shared-sentinel-skill" })),
        &beta_cwd_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "skills use beta cwd: {sk_use_beta}");
    assert_eq!(sk_use_beta["uri"], "skill://beta/shared-sentinel-skill");

    let (st, sk_alpha) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "inspect", "target": "shared-sentinel-skill" })),
        &[("X-Kernel-Cwd", seeded.alpha_repo.as_str())],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "skills inspect alpha cwd: {sk_alpha}");
    assert_eq!(sk_alpha["uri"], "skill://alpha/shared-sentinel-skill");

    let (st, sk_ambig) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "inspect", "target": "shared-sentinel-skill", "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "skills inspect all ambiguous: {sk_ambig}");

    // Saved View execution + monotonic `CallerReadCap ∩ view_owner_filter` intersection contracts:
    // 1. CWD-only beta can run beta view (200) and is forbidden from alpha view (403)
    let (st, _) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/views/{}/run", seeded.beta_view_id),
        None,
        &beta_cwd_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/views/{}/run", seeded.alpha_view_id),
        None,
        &beta_cwd_hdr,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 2. Mixed alpha view (`alpha_metrics` [alpha] + `personal_ref` [personal]):
    //    - `X-Kernel-Cwd: alpha_repo` (`Layered(alpha)`) -> `Layered(alpha) ∩ Layered(alpha) = Layered(alpha)` -> 200 OK
    let (st, ok_mix) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/views/{}/run", seeded.alpha_mixed_view_id),
        None,
        &[("X-Kernel-Cwd", seeded.alpha_repo.as_str())],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "Layered(alpha) must run mixed alpha+personal view: {ok_mix}");

    //    - Explicit `?scope=ALPHA_SCOPE` (`Exact(alpha)`) -> `Exact(alpha) ∩ Layered(alpha) = Exact(alpha)`:
    //      MUST NOT widen to `Layered(alpha)` and MUST reject `personal_ref` with INPUT_SCOPE_FORBIDDEN (422)!
    let (st, exact_mix) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/views/{}/run?scope={ALPHA_SCOPE}", seeded.alpha_mixed_view_id),
        None,
        &[],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::UNPROCESSABLE_ENTITY,
        "Exact(alpha) caller must NOT widen to Layered(alpha) on personal input dataset: {exact_mix}"
    );
    assert!(
        exact_mix.to_string().contains("INPUT_SCOPE_FORBIDDEN"),
        "expected INPUT_SCOPE_FORBIDDEN diagnostic, got: {exact_mix}"
    );
}
