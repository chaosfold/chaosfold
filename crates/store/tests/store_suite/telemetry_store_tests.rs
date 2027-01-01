use chrono::{Duration, SecondsFormat, Utc};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::ActorRef;
use kernel_core::scope::ScopeFilter;
use kernel_store::telemetry::{
    LocalRecallTraceInput, TraceProvenance, MAX_LOCAL_TELEMETRY_ROWS, MAX_LOCAL_TRACE_ROW_BYTES,
    MAX_LOCAL_TRACE_TARGETS,
};
use kernel_store::{MonotonicOp, Store};
use serde_json::json;
use tempfile::TempDir;

#[test]
fn telemetry_lazy_open_zero_wal_isolation_and_doctor_independence() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();
    let store_a = Store::open(dir_a.path()).unwrap();
    let store_b = Store::open(dir_b.path()).unwrap();

    // Pure open + diagnostic read must not create cache/telemetry.db on disk.
    assert!(!store_a.local_telemetry_db_path().exists());
    assert!(store_a
        .list_diagnostic_recall_traces(20, &ScopeFilter::All)
        .unwrap()
        .is_empty());
    assert!(!store_a.local_telemetry_db_path().exists());

    let now = now_utc_rfc3339();
    store_a
        .record_local_recall_trace(LocalRecallTraceInput {
            trace_id: "trc_shared_id",
            provenance: TraceProvenance::Layered("project:demo-alpha".into()),
            session_id: Some("ses_a"),
            question: "alpha latency budget",
            step: json!({
                "kind": "locate",
                "query": "alpha latency budget",
                "hits": ["alpha.latency", "alpha.slo"]
            }),
            timestamp: &now,
        })
        .unwrap();
    store_b
        .record_local_recall_trace(LocalRecallTraceInput {
            trace_id: "trc_shared_id",
            provenance: TraceProvenance::Layered("project:demo-beta".into()),
            session_id: Some("ses_b"),
            question: "beta deployment guide",
            step: json!({
                "kind": "locate",
                "query": "beta deployment guide",
                "hits": ["beta.deploy"]
            }),
            timestamp: &now,
        })
        .unwrap();

    assert!(store_a.local_telemetry_db_path().exists());
    // Authoritative Control Plane trace API stays strictly empty (zero WAL / Control Plane bloat).
    assert!(store_a.list_recall_traces(50).unwrap().is_empty());
    assert_eq!(store_a.wal_op_count(), 0);
    assert!(!store_a.has_control_plane_recall_targets("trc_shared_id").unwrap());
    assert!(store_a.doctor_verify().unwrap().ok);

    // Space isolation: identical trace_id in store_a and store_b stay completely independent.
    let rec_a = store_a.get_local_recall_trace("trc_shared_id").unwrap().unwrap();
    let rec_b = store_b.get_local_recall_trace("trc_shared_id").unwrap().unwrap();
    assert_eq!(rec_a.question, "alpha latency budget");
    assert_eq!(rec_b.question, "beta deployment guide");
    assert_eq!(rec_a.target_keys, vec!["alpha.latency", "alpha.slo"]);
    assert_eq!(rec_b.target_keys, vec!["beta.deploy"]);

    // Removing cache/telemetry.db after closing Store never breaks doctor_verify.
    let telem_path = store_a.local_telemetry_db_path();
    drop(store_a);
    let _ = std::fs::remove_file(&telem_path);
    let _ = std::fs::remove_file(format!("{}-wal", telem_path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", telem_path.display()));
    let reopened = Store::open(dir_a.path()).unwrap();
    assert!(reopened.doctor_verify().unwrap().ok);
    assert!(reopened.get_local_recall_trace("trc_shared_id").unwrap().is_none());
}

#[test]
fn telemetry_enforces_redaction_pre_truncation_targets_row_budget_and_ttl() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let now = now_utc_rfc3339();
    let secret = format!("ghp_{}", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8");

    // Control characters in trace_id are rejected at ingress.
    assert!(store
        .record_local_recall_trace(LocalRecallTraceInput {
            trace_id: "trc_bad\nid",
            provenance: TraceProvenance::Personal,
            session_id: None,
            question: "ok",
            step: json!({ "kind": "locate" }),
            timestamp: &now,
        })
        .is_err());

    // Oversized locate step (> 4 KiB) with secrets, <private> tags, and > 128 target keys:
    // targets are captured BEFORE diagnostic preview truncation, and secrets are always masked.
    let hits: Vec<String> = (0..140).map(|i| format!("mem.target.{i:03}")).collect();
    let big_blob = format!(
        "prefix <private>hidden_payload</private> {secret} {}",
        "x".repeat(6000)
    );
    store
        .record_local_recall_trace(LocalRecallTraceInput {
            trace_id: "trc_big",
            provenance: TraceProvenance::ExactProject("project:demo-alpha".into()),
            session_id: Some("ses_big"),
            question: &format!("find <private>secret_q</private> {secret}"),
            step: json!({
                "kind": "locate",
                "query": big_blob,
                "hits": hits
            }),
            timestamp: &now,
        })
        .unwrap();

    let rec = store.get_local_recall_trace("trc_big").unwrap().unwrap();
    assert!(!rec.question.contains("secret_q"));
    assert!(!rec.question.contains(&secret));
    let steps_str = serde_json::to_string(&rec.steps).unwrap();
    assert!(!steps_str.contains("hidden_payload"));
    assert!(!steps_str.contains(&secret));
    assert!(steps_str.contains("\"_truncated\":true"));
    assert_eq!(rec.target_keys.len(), MAX_LOCAL_TRACE_TARGETS);
    assert!(rec.targets_truncated);
    assert_eq!(rec.latest_locate_seq, 1);

    // Chronological latest_locate_seq advances on a second locate even without timestamps in step JSON.
    store
        .record_local_recall_trace(LocalRecallTraceInput {
            trace_id: "trc_big",
            provenance: TraceProvenance::ExactProject("project:demo-alpha".into()),
            session_id: Some("ses_big"),
            question: "second query",
            step: json!({
                "kind": "locate",
                "query": "second_locate_query",
                "hits": ["mem.target.000"]
            }),
            timestamp: &now,
        })
        .unwrap();
    let rec2 = store.get_local_recall_trace("trc_big").unwrap().unwrap();
    assert_eq!(rec2.latest_locate_seq, 2);
    assert_eq!(
        rec2.latest_locate_step.as_ref().unwrap()["query"].as_str(),
        Some("second_locate_query")
    );

    // Logical TTL: a 31-day-old trace is invisible on read even with zero subsequent writes.
    let old_ts = (Utc::now() - Duration::days(31)).to_rfc3339_opts(SecondsFormat::Millis, true);
    store
        .record_local_recall_trace(LocalRecallTraceInput {
            trace_id: "trc_expired",
            provenance: TraceProvenance::Personal,
            session_id: None,
            question: "stale local trace",
            step: json!({ "kind": "locate", "hits": ["mem.old"] }),
            timestamp: &old_ts,
        })
        .unwrap();
    assert!(store.get_local_recall_trace("trc_expired").unwrap().is_none());
    let diag = store
        .list_diagnostic_recall_traces(50, &ScopeFilter::All)
        .unwrap();
    assert!(!diag.iter().any(|t| t.trace_id == "trc_expired"));

    // Per-row 64 KiB cap holds even with an enormous question string.
    let huge_q = "q".repeat(MAX_LOCAL_TRACE_ROW_BYTES + 8192);
    store
        .record_local_recall_trace(LocalRecallTraceInput {
            trace_id: "trc_huge_q",
            provenance: TraceProvenance::Personal,
            session_id: None,
            question: &huge_q,
            step: json!({ "kind": "locate", "hits": ["mem.k"] }),
            timestamp: &now,
        })
        .unwrap();
    let huge_rec = store.get_local_recall_trace("trc_huge_q").unwrap().unwrap();
    assert!(huge_rec.question.len() <= MAX_LOCAL_TRACE_ROW_BYTES);
    let stats = store.local_telemetry_stats().unwrap();
    assert!(stats.row_count <= MAX_LOCAL_TELEMETRY_ROWS);
}

#[test]
fn trace_provenance_lattice_exhaustive_laws_and_conservative_diagnostic_merge() {
    let resolve = |raw: &str| {
        if raw == "project:legacy-alpha" {
            "project:demo-alpha".to_string()
        } else {
            raw.to_string()
        }
    };
    let domain = vec![
        TraceProvenance::Personal,
        TraceProvenance::ExactProject("project:demo-alpha".into()),
        TraceProvenance::ExactProject("project:demo-beta".into()),
        TraceProvenance::ExactProject("project:legacy-alpha".into()),
        TraceProvenance::Layered("project:demo-alpha".into()),
        TraceProvenance::Layered("project:demo-beta".into()),
        TraceProvenance::AllOrUnknown,
    ];
    for a in &domain {
        assert_eq!(a.join(a, &resolve), a.resolved(&resolve));
        for b in &domain {
            assert_eq!(a.join(b, &resolve), b.join(a, &resolve));
            for c in &domain {
                assert_eq!(
                    a.join(b, &resolve).join(c, &resolve),
                    a.join(&b.join(c, &resolve), &resolve)
                );
            }
        }
    }

    // Exercise conservative visibility, outcome overlay, pagination order, and tombstone suppression.
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let t1 = (Utc::now() - Duration::minutes(10)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let t2 = (Utc::now() - Duration::minutes(5)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let t3 = (Utc::now() - Duration::minutes(1)).to_rfc3339_opts(SecondsFormat::Millis, true);

    // 1. Alpha 0-hit local trace must NEVER leak into layered beta.
    store
        .record_local_recall_trace(LocalRecallTraceInput {
            trace_id: "trc_alpha_zero",
            provenance: TraceProvenance::Layered("project:demo-alpha".into()),
            session_id: None,
            question: "alpha secret query",
            step: json!({ "kind": "locate", "query": "alpha secret query", "hits": [] }),
            timestamp: &t3,
        })
        .unwrap();

    // 2. Beta local trace at t3 (pending) + Control Plane outcome at t1 (stale):
    //    authoritative stale outcome overlays pending and shifts effective updated_at to t1,
    //    so pagination with limit=1 must return the newer pending beta trace at t2!
    store
        .record_local_recall_trace(LocalRecallTraceInput {
            trace_id: "trc_beta_overlaid",
            provenance: TraceProvenance::Layered("project:demo-beta".into()),
            session_id: None,
            question: "beta overlaid",
            step: json!({ "kind": "locate", "hits": ["beta.k1"] }),
            timestamp: &t3,
        })
        .unwrap();
    store
        .record_local_recall_trace(LocalRecallTraceInput {
            trace_id: "trc_beta_newest",
            provenance: TraceProvenance::Layered("project:demo-beta".into()),
            session_id: None,
            question: "beta newest",
            step: json!({ "kind": "locate", "hits": ["beta.k2"] }),
            timestamp: &t2,
        })
        .unwrap();
    store
        .append_monotonic_ops(
            ActorRef::default(),
            Some("project:demo-beta"),
            vec![
                MonotonicOp::RecallTraceUpsert {
                    trace_id: "trc_beta_overlaid".into(),
                    session_id: None,
                    question: String::new(),
                    step: Some(json!({
                        "kind": "promoted_targets",
                        "keys": ["beta.k1"],
                        "origin_provenance": TraceProvenance::Layered("project:demo-beta".into()).to_json_value()
                    })),
                    outcome: Some("stale".into()),
                    notes: Some("outdated".into()),
                    missing_target: None,
                    timestamp: t1.clone(),
                },
                // 3. Legacy unlabelled Control Plane trace (no origin_provenance) -> visible ONLY to All!
                MonotonicOp::RecallTraceUpsert {
                    trace_id: "trc_legacy_v021".into(),
                    session_id: None,
                    question: "legacy alpha question".into(),
                    step: Some(json!({ "kind": "get_batch", "keys": ["alpha.k", "beta.k"] })),
                    outcome: Some("pending".into()),
                    notes: None,
                    missing_target: None,
                    timestamp: t3.clone(),
                },
            ],
        )
        .unwrap();

    // 4. Cross-scope trace_id reuse: local beta + local alpha degrades to AllOrUnknown (hidden from beta).
    store
        .record_local_recall_trace(LocalRecallTraceInput {
            trace_id: "trc_collision",
            provenance: TraceProvenance::ExactProject("project:demo-beta".into()),
            session_id: None,
            question: "beta q",
            step: json!({ "kind": "locate", "hits": ["beta.k"] }),
            timestamp: &t2,
        })
        .unwrap();
    store
        .record_local_recall_trace(LocalRecallTraceInput {
            trace_id: "trc_collision",
            provenance: TraceProvenance::ExactProject("project:demo-alpha".into()),
            session_id: None,
            question: "alpha q",
            step: json!({ "kind": "locate", "hits": ["alpha.k"] }),
            timestamp: &t3,
        })
        .unwrap();

    let beta_filter = ScopeFilter::Layered {
        project: "project:demo-beta".into(),
    };
    let beta_traces = store.list_diagnostic_recall_traces(20, &beta_filter).unwrap();
    let beta_ids: Vec<&str> = beta_traces.iter().map(|t| t.trace_id.as_str()).collect();
    assert_eq!(beta_ids, vec!["trc_beta_newest", "trc_beta_overlaid"]);
    assert_eq!(beta_traces[1].outcome, "stale");
    assert_eq!(beta_traces[1].notes, "outdated");

    // Pagination limit=1 picks trc_beta_newest (t2) over trc_beta_overlaid (overlaid outcome at t1)!
    let top_one = store.list_diagnostic_recall_traces(1, &beta_filter).unwrap();
    assert_eq!(top_one.len(), 1);
    assert_eq!(top_one[0].trace_id, "trc_beta_newest");

    // ScopeFilter::All sees everything including legacy v0.2.1 trace, alpha 0-hit, and collision trace.
    let all_traces = store
        .list_diagnostic_recall_traces(20, &ScopeFilter::All)
        .unwrap();
    let all_ids: Vec<&str> = all_traces.iter().map(|t| t.trace_id.as_str()).collect();
    assert!(all_ids.contains(&"trc_alpha_zero"));
    assert!(all_ids.contains(&"trc_legacy_v021"));
    assert!(all_ids.contains(&"trc_collision"));
    assert!(all_ids.contains(&"trc_beta_overlaid"));
}

#[test]
fn telemetry_hard_row_budget_order_independence_byte_eviction_and_cp_overlay_pagination() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let now = Utc::now();
    let ts_offset = (now - Duration::seconds(30))
        .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
        .to_rfc3339();
    let ts_utc = now.to_rfc3339_opts(SecondsFormat::Millis, true);

    // 1. Oversized step (>8 KiB) preserves origin_provenance inside `_truncated` envelope,
    //    quote-heavy target keys stay strictly <= 64 KiB, and offset timestamps normalize to UTC millis.
    let huge_payload = "x".repeat(12_000);
    let quote_targets: Vec<String> = (0..MAX_LOCAL_TRACE_TARGETS)
        .map(|i| format!("k{i}_{}", "\"".repeat(220)))
        .collect();
    store
        .record_local_recall_trace(LocalRecallTraceInput {
            trace_id: "trc_huge_step",
            provenance: TraceProvenance::ExactProject("project:demo-alpha".into()),
            session_id: Some("ses_huge"),
            question: &"q".repeat(10_000),
            step: json!({
                "kind": "locate",
                "hits": quote_targets,
                "blob": huge_payload,
                "origin_provenance": TraceProvenance::ExactProject("project:demo-alpha".into()).to_json_value()
            }),
            timestamp: &ts_offset,
        })
        .unwrap();
    let huge_rec = store.get_local_recall_trace("trc_huge_step").unwrap().unwrap();
    assert!(huge_rec.updated_at.ends_with('Z'), "timestamp must normalize to UTC: {}", huge_rec.updated_at);
    assert_eq!(
        huge_rec.steps[0].get("origin_provenance"),
        Some(&TraceProvenance::ExactProject("project:demo-alpha".into()).to_json_value())
    );
    let stats_one = store.local_telemetry_stats().unwrap();
    assert!(
        stats_one.total_approx_bytes <= MAX_LOCAL_TRACE_ROW_BYTES,
        "quote-heavy oversized row must stay <= 64 KiB, got {}",
        stats_one.total_approx_bytes
    );

    // 2. Order-independent step retention across 65 KiB question vs short question (A then B == B then A).
    let dir_ab = TempDir::new().unwrap();
    let dir_ba = TempDir::new().unwrap();
    let store_ab = Store::open(dir_ab.path()).unwrap();
    let store_ba = Store::open(dir_ba.path()).unwrap();
    let big_q = "z".repeat(65_536);
    let step_a = json!({ "kind": "get_batch", "keys": ["alpha.a"] });
    let step_b = json!({ "kind": "get_batch", "keys": ["alpha.b"] });

    for (s, first_big) in [(&store_ab, true), (&store_ba, false)] {
        if first_big {
            s.record_local_recall_trace(LocalRecallTraceInput {
                trace_id: "trc_order",
                provenance: TraceProvenance::Personal,
                session_id: None,
                question: &big_q,
                step: step_a.clone(),
                timestamp: &ts_utc,
            })
            .unwrap();
            s.record_local_recall_trace(LocalRecallTraceInput {
                trace_id: "trc_order",
                provenance: TraceProvenance::Personal,
                session_id: None,
                question: "a",
                step: step_b.clone(),
                timestamp: &ts_utc,
            })
            .unwrap();
        } else {
            s.record_local_recall_trace(LocalRecallTraceInput {
                trace_id: "trc_order",
                provenance: TraceProvenance::Personal,
                session_id: None,
                question: "a",
                step: step_b.clone(),
                timestamp: &ts_utc,
            })
            .unwrap();
            s.record_local_recall_trace(LocalRecallTraceInput {
                trace_id: "trc_order",
                provenance: TraceProvenance::Personal,
                session_id: None,
                question: &big_q,
                step: step_a.clone(),
                timestamp: &ts_utc,
            })
            .unwrap();
        }
    }
    let rec_ab = store_ab.get_local_recall_trace("trc_order").unwrap().unwrap();
    let rec_ba = store_ba.get_local_recall_trace("trc_order").unwrap().unwrap();
    assert_eq!(rec_ab.question, "a");
    assert_eq!(rec_ba.question, "a");
    assert_eq!(rec_ab.steps, rec_ba.steps);
    assert_eq!(rec_ab.target_keys, rec_ba.target_keys);

    // 3. >256 Control Plane traces pagination overlay deduplication:
    //    local trace `trc_overlaid_deep` has a CP counterpart ranked past row #256;
    //    diagnostic listing MUST still overlay the CP outcome instead of returning stale local pending!
    let dir_ov = TempDir::new().unwrap();
    let store_ov = Store::open(dir_ov.path()).unwrap();
    let old_cp_ts = (now - Duration::hours(2)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let mut cp_ops = vec![MonotonicOp::RecallTraceUpsert {
        trace_id: "trc_overlaid_deep".into(),
        session_id: None,
        question: "deep overlaid".into(),
        step: Some(json!({
            "kind": "promoted_targets",
            "keys": ["alpha.k"],
            "origin_provenance": TraceProvenance::Personal.to_json_value()
        })),
        outcome: Some("stale".into()),
        notes: Some("cp authoritative".into()),
        missing_target: None,
        timestamp: old_cp_ts,
    }];
    for i in 0..270usize {
        let ts = (now - Duration::seconds((270 - i) as i64))
            .to_rfc3339_opts(SecondsFormat::Millis, true);
        cp_ops.push(MonotonicOp::RecallTraceUpsert {
            trace_id: format!("trc_cp_filler_{i:04}"),
            session_id: None,
            question: format!("filler {i}"),
            step: Some(json!({
                "kind": "promoted_targets",
                "keys": ["alpha.k"],
                "origin_provenance": TraceProvenance::Personal.to_json_value()
            })),
            outcome: Some("helpful".into()),
            notes: None,
            missing_target: None,
            timestamp: ts,
        });
    }
    store_ov
        .append_monotonic_ops(ActorRef::default(), Some("personal"), cp_ops)
        .unwrap();
    store_ov
        .record_local_recall_trace(LocalRecallTraceInput {
            trace_id: "trc_overlaid_deep",
            provenance: TraceProvenance::Personal,
            session_id: None,
            question: "deep overlaid",
            step: json!({ "kind": "locate", "hits": ["alpha.k"] }),
            timestamp: &ts_utc,
        })
        .unwrap();
    let diag = store_ov
        .list_diagnostic_recall_traces(10, &ScopeFilter::All)
        .unwrap();
    assert!(
        !diag
            .iter()
            .any(|t| t.trace_id == "trc_overlaid_deep" && t.outcome == "pending"),
        "deep CP counterpart (>256 rows down) must overlay local pending row"
    );

    // 4. Cumulative byte-deficit eviction handles 1,700 tiny + 350 large rows within 16 MiB and 2,000 rows!
    let dir_ev = TempDir::new().unwrap();
    let store_ev = Store::open(dir_ev.path()).unwrap();
    for i in 0..1_700usize {
        let ts = (now - Duration::seconds((2_500 - i) as i64))
            .to_rfc3339_opts(SecondsFormat::Millis, true);
        store_ev
            .record_local_recall_trace(LocalRecallTraceInput {
                trace_id: &format!("trc_tiny_{i:04}"),
                provenance: TraceProvenance::Personal,
                session_id: None,
                question: "q",
                step: json!({ "kind": "locate", "hits": ["k"] }),
                timestamp: &ts,
            })
            .unwrap();
    }
    let large_q = "m".repeat(4_000);
    let large_note = "b".repeat(3_500);
    for i in 0..350usize {
        let ts = (now - Duration::seconds((500 - i) as i64))
            .to_rfc3339_opts(SecondsFormat::Millis, true);
        for s_idx in 0..8usize {
            store_ev
                .record_local_recall_trace(LocalRecallTraceInput {
                    trace_id: &format!("trc_big_{i:04}"),
                    provenance: TraceProvenance::Personal,
                    session_id: None,
                    question: &large_q,
                    step: json!({ "kind": "get_batch", "keys": [format!("k_{s_idx}")], "detail": large_note }),
                    timestamp: &ts,
                })
                .unwrap();
        }
    }
    let ev_stats = store_ev.local_telemetry_stats().unwrap();
    assert!(ev_stats.row_count <= MAX_LOCAL_TELEMETRY_ROWS);
    assert!(
        ev_stats.total_approx_bytes <= kernel_store::telemetry::MAX_LOCAL_TELEMETRY_TOTAL_BYTES,
        "byte cap exceeded after mixed tiny+large workload: {} bytes across {} rows",
        ev_stats.total_approx_bytes,
        ev_stats.row_count
    );
}

#[test]
fn telemetry_cold_reopen_redirects_utf8_truncation_and_provenance_edge_cases() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // Fresh store with no telemetry.db yet: stats/get/list succeed cleanly without creating DB.
    assert_eq!(store.local_telemetry_stats().unwrap().row_count, 0);
    assert!(store.get_local_recall_trace("").unwrap().is_none());
    assert!(store.get_local_recall_trace("trc_absent").unwrap().is_none());
    assert!(!store.has_control_plane_recall_targets("").unwrap());
    assert!(!store.has_control_plane_recall_targets("trc_absent").unwrap());

    // TraceProvenance edge conversions and visibility matrix.
    let id_res = |s: &str| s.to_string();
    let to_personal = |s: &str| {
        if s == "project:collapsed" {
            "personal".to_string()
        } else {
            s.to_string()
        }
    };
    assert_eq!(
        TraceProvenance::from_scope_filter(&ScopeFilter::Exact {
            scope_id: "personal".into()
        }),
        TraceProvenance::Personal
    );
    assert_eq!(
        TraceProvenance::from_scope_filter(&ScopeFilter::Layered {
            project: "personal".into()
        }),
        TraceProvenance::Personal
    );
    assert_eq!(
        TraceProvenance::from_json_value(&json!(42)),
        TraceProvenance::AllOrUnknown
    );
    assert_eq!(
        TraceProvenance::ExactProject("project:collapsed".into()).resolved(&to_personal),
        TraceProvenance::Personal
    );
    assert_eq!(
        TraceProvenance::Layered("project:collapsed".into()).resolved(&to_personal),
        TraceProvenance::Personal
    );
    assert_eq!(
        TraceProvenance::from_control_plane_steps(&[], &id_res),
        TraceProvenance::AllOrUnknown
    );
    assert_eq!(
        TraceProvenance::from_control_plane_steps(&[json!({"kind": "locate"})], &id_res),
        TraceProvenance::AllOrUnknown
    );
    assert!(TraceProvenance::Personal.is_visible_under(
        &ScopeFilter::Exact {
            scope_id: "personal".into()
        },
        &id_res
    ));
    assert!(!TraceProvenance::Personal.is_visible_under(
        &ScopeFilter::Exact {
            scope_id: "project:demo-alpha".into()
        },
        &id_res
    ));
    assert!(!TraceProvenance::Layered("project:demo-alpha".into()).is_visible_under(
        &ScopeFilter::Exact {
            scope_id: "project:demo-alpha".into()
        },
        &id_res
    ));
    assert!(!TraceProvenance::AllOrUnknown.is_visible_under(
        &ScopeFilter::Layered {
            project: "project:demo-alpha".into()
        },
        &id_res
    ));

    // Multi-byte UTF-8 question > 4 KiB + non-RFC3339 timestamp fallback + multi-hop scope redirect.
    let utf8_question = "é€Ω".repeat(1_000); // 7,000 bytes > 4 KiB (2+3+2 byte chars)
    store
        .record_local_recall_trace(LocalRecallTraceInput {
            trace_id: "trc_hop_utf8",
            provenance: TraceProvenance::ExactProject("project:hop-1".into()),
            session_id: Some("ses_hop"),
            question: &utf8_question,
            step: json!({ "kind": "locate", "hits": ["alpha.k"] }),
            timestamp: "not-a-timestamp",
        })
        .unwrap();
    store
        .merge_scope("project:hop-1", "project:hop-2", ActorRef::default())
        .unwrap();
    store
        .merge_scope("project:hop-2", "project:hop-final", ActorRef::default())
        .unwrap();

    // Cold reopen exercises `ensure_conn_if_present` on pre-existing telemetry.db before any write.
    drop(store);
    let reopened = Store::open(dir.path()).unwrap();
    let rec = reopened
        .get_local_recall_trace("trc_hop_utf8")
        .unwrap()
        .expect("trace survives cold reopen");
    assert!(rec.question.len() <= 4 * 1024);
    assert!(rec.question.is_char_boundary(rec.question.len()));
    assert_eq!(reopened.local_telemetry_stats().unwrap().row_count, 1);

    let diag_final = reopened
        .list_diagnostic_recall_traces(
            10,
            &ScopeFilter::Exact {
                scope_id: "project:hop-final".into(),
            },
        )
        .unwrap();
    assert!(
        diag_final.iter().any(|t| t.trace_id == "trc_hop_utf8"),
        "multi-hop scope redirect must make trace visible in canonical target scope"
    );
}

#[test]
fn telemetry_preserves_5kib_locate_step_bounds_oversized_provenance_and_paginates_deep_cp_matches() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let now = Utc::now();
    let ts_now = now.to_rfc3339_opts(SecondsFormat::Millis, true);

    // 1. A 5 KiB locate step exceeds the 4 KiB generic step cap (so `steps[0]` truncates while
    //    preserving `"timestamp"`), yet stays within the 6 KiB `latest_locate_step` budget so
    //    `term_doc_freq` remains structured and readable!
    let pad = "p".repeat(4_700);
    store
        .record_local_recall_trace(LocalRecallTraceInput {
            trace_id: "trc_locate_5k",
            provenance: TraceProvenance::ExactProject("project:demo-alpha".into()),
            session_id: Some("ses_5k"),
            question: "find missed term",
            step: json!({
                "kind": "locate",
                "timestamp": ts_now,
                "query": "missingterm",
                "term_doc_freq": { "missingterm": 0 },
                "hits": ["alpha.k1"],
                "detail": pad
            }),
            timestamp: &ts_now,
        })
        .unwrap();
    let rec_5k = store.get_local_recall_trace("trc_locate_5k").unwrap().unwrap();
    assert_eq!(rec_5k.steps[0].get("_truncated"), Some(&json!(true)));
    assert_eq!(
        rec_5k.steps[0].get("ts").and_then(|v| v.as_str()),
        Some(ts_now.as_str())
    );
    assert_eq!(
        rec_5k
            .latest_locate_step
            .as_ref()
            .and_then(|s| s.get("term_doc_freq"))
            .and_then(|m| m.get("missingterm"))
            .and_then(|v| v.as_u64()),
        Some(0),
        "latest_locate_step must preserve structured term_doc_freq up to 6 KiB"
    );

    // 2. Oversized 20 KiB provenance scope degrades cleanly to AllOrUnknown without blowing row cap.
    let huge_scope = format!("project:{}", "s".repeat(20_000));
    store
        .record_local_recall_trace(LocalRecallTraceInput {
            trace_id: "trc_huge_prov",
            provenance: TraceProvenance::ExactProject(huge_scope),
            session_id: None,
            question: "oversized provenance",
            step: json!({ "kind": "locate", "hits": [] }),
            timestamp: &ts_now,
        })
        .unwrap();
    let rec_prov = store.get_local_recall_trace("trc_huge_prov").unwrap().unwrap();
    assert_eq!(rec_prov.provenance, TraceProvenance::AllOrUnknown);
    assert!(store.local_telemetry_stats().unwrap().total_approx_bytes <= 2 * MAX_LOCAL_TRACE_ROW_BYTES);

    // 3. Diagnostic pagination: 256 newer non-matching CP rows + 1 matching CP row at rank 257
    //    (yesterday) + 1 older matching local trace (2 days ago). Listing limit=1 for beta MUST
    //    keep expanding the CP window and return the matching CP row from yesterday!
    let dir_pg = TempDir::new().unwrap();
    let store_pg = Store::open(dir_pg.path()).unwrap();
    let ts_yesterday = (now - Duration::days(1)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let ts_two_days = (now - Duration::days(2)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let mut cp_ops = Vec::with_capacity(257);
    for i in 0..256usize {
        let ts = (now - Duration::seconds((260 - i) as i64))
            .to_rfc3339_opts(SecondsFormat::Millis, true);
        cp_ops.push(MonotonicOp::RecallTraceUpsert {
            trace_id: format!("trc_alpha_top_{i:04}"),
            session_id: None,
            question: format!("alpha top {i}"),
            step: Some(json!({
                "kind": "promoted_targets",
                "keys": ["alpha.k"],
                "origin_provenance": TraceProvenance::ExactProject("project:demo-alpha".into()).to_json_value()
            })),
            outcome: Some("helpful".into()),
            notes: None,
            missing_target: None,
            timestamp: ts,
        });
    }
    cp_ops.push(MonotonicOp::RecallTraceUpsert {
        trace_id: "trc_beta_cp_257".into(),
        session_id: None,
        question: "beta yesterday cp".into(),
        step: Some(json!({
            "kind": "promoted_targets",
            "keys": ["beta.k"],
            "origin_provenance": TraceProvenance::ExactProject("project:demo-beta".into()).to_json_value()
        })),
        outcome: Some("helpful".into()),
        notes: None,
        missing_target: None,
        timestamp: ts_yesterday,
    });
    store_pg
        .append_monotonic_ops(ActorRef::default(), Some("project:demo-alpha"), cp_ops)
        .unwrap();
    store_pg
        .record_local_recall_trace(LocalRecallTraceInput {
            trace_id: "trc_beta_local_older",
            provenance: TraceProvenance::ExactProject("project:demo-beta".into()),
            session_id: None,
            question: "beta two days ago local",
            step: json!({ "kind": "locate", "hits": ["beta.k"] }),
            timestamp: &ts_two_days,
        })
        .unwrap();

    let beta_top1 = store_pg
        .list_diagnostic_recall_traces(
            1,
            &ScopeFilter::Exact {
                scope_id: "project:demo-beta".into(),
            },
        )
        .unwrap();
    assert_eq!(beta_top1.len(), 1);
    assert_eq!(
        beta_top1[0].trace_id, "trc_beta_cp_257",
        "CP window must expand past 256 non-matching rows when older local row has lower updated_at"
    );
}
