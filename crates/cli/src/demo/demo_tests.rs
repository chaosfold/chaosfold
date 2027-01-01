use chrono::{TimeZone, Utc};
use kernel_core::scope::ScopeFilter;
use kernel_store::Store;

use super::{resolve_demo_url, seed_demo_workspace_at};

#[test]
fn resolve_demo_url_prefers_pair_code_and_falls_back_to_auth_token() {
    let tmp = tempfile::tempdir().unwrap();
    let paired = resolve_demo_url(tmp.path(), 56010, Some("pair_demo_111"));
    assert_eq!(paired, "http://127.0.0.1:56010/?pair=pair_demo_111");

    std::fs::create_dir_all(tmp.path().join("run")).unwrap();
    std::fs::write(tmp.path().join("run/auth.token"), "fallback_tok_abc\n").unwrap();
    let fallback = resolve_demo_url(tmp.path(), 56010, None);
    assert_eq!(fallback, "http://127.0.0.1:56010/?token=fallback_tok_abc");
}

#[tokio::test]
async fn seed_demo_workspace_at_uses_injectable_clock_and_preserves_counts() {
    let tmp = tempfile::tempdir().unwrap();
    let fixed_now = Utc.with_ymd_and_hms(2026, 1, 15, 10, 0, 0).unwrap();
    let summary = seed_demo_workspace_at(tmp.path(), fixed_now).await.unwrap();

    assert_eq!(summary.workstreams, 8);
    assert_eq!(summary.memories, 134);
    assert_eq!(summary.edges, 209);
    assert_eq!(summary.todos, 20);
    assert_eq!(summary.datasets, 3);
    assert_eq!(summary.views, 3);
    assert_eq!(summary.learnings, 4);
    assert_eq!(summary.reflections, 2);
    assert_eq!(summary.evals, 3);
    assert_eq!(summary.skills, 2);

    let store = Store::open(tmp.path()).unwrap();
    let daily = store.get_daily_note("2026-01-15").unwrap();
    assert!(daily.is_some());
    let daily_d3 = store.get_daily_note("2026-01-12").unwrap();
    assert!(daily_d3.is_some());

    // Verify timeline events and synthetic multi-agent sessions for demo Activity Summary
    let chk_events = store
        .list_timeline(Some("ws_demo_checkout_v2"), 100, &ScopeFilter::All)
        .unwrap();
    assert!(!chk_events.is_empty(), "expected non-empty timeline events on checkout-latency-v2");
    // Non-vacuous check via unfiltered raw export query
    let all_raw_events = store.list_all_timeline_in_scope(&ScopeFilter::All).unwrap();
    assert!(
        all_raw_events.iter().all(|e| e.kind != "stage_transition"),
        "demo workspace must not emit stage_transition events"
    );
    let (sessions, total_sessions) = store
        .list_transcript_sessions(None, Some("ws_demo_checkout_v2"), false, 50, 0)
        .unwrap();
    assert_eq!(total_sessions, 6);
    assert_eq!(sessions.len(), 6);
    let cache_ws = store
        .list_workstreams(None, &ScopeFilter::All)
        .unwrap()
        .into_iter()
        .find(|w| w.slug == "checkout-cache-warming")
        .unwrap();
    assert!(
        cache_ws.created_at < cache_ws.updated_at,
        "child workstreams must span a real non-zero duration"
    );
}
