use kernel_store::activation::{
    apply_activation_pulse, apply_recall_trace_activation, compute_activation_score,
    hlc_ms_to_rfc3339, load_activation_map, parse_ts_ms, upsert_activation_pulses,
};
use kernel_store::schema::configure_and_init;
use rusqlite::Connection;
use serde_json::json;

#[test]
fn commutative_two_component_decay_and_64d_bitmask_cover_all_branches() {
    let mut conn_ab = Connection::open_in_memory().unwrap();
    let mut conn_ba = Connection::open_in_memory().unwrap();
    configure_and_init(&conn_ab).unwrap();
    configure_and_init(&conn_ba).unwrap();

    // Empty target or bad timestamp is a clean no-op; missing ref_ts scores 0.0
    assert_eq!(compute_activation_score(1.0, 1.0, "not-a-ts", 0), 0.0);
    assert!(hlc_ms_to_rfc3339(1_768_788_800_000).starts_with("2026-"));
    {
        let tx = conn_ab.transaction().unwrap();
        apply_activation_pulse(&tx, "   ", "2026-01-20T00:00:00Z", None, 1.0, 1.0).unwrap();
        apply_activation_pulse(&tx, "k.noop", "bad-ts", None, 1.0, 1.0).unwrap();
        tx.commit().unwrap();
    }
    assert!(load_activation_map(&conn_ab).unwrap().is_empty());

    // Order A -> B -> C (write on Day 1, cite on Day 5, stale feedback on Day 3 out-of-order vs in-order)
    let events = [
        ("2025-12-28T10:00:00Z", None, 1.60, 0.25),
        ("2025-12-30T10:00:00Z", None, -0.80, -0.40),
        ("2026-01-01T10:00:00Z", Some("2026-01-01"), 1.00, 0.60),
    ];
    {
        let tx = conn_ab.transaction().unwrap();
        for (ts, day, df, ds) in events {
            apply_activation_pulse(&tx, "mem.alpha", ts, day, df, ds).unwrap();
        }
        tx.commit().unwrap();
    }
    {
        let tx = conn_ba.transaction().unwrap();
        // Reverse arrival order: Day 5 -> Day 1 -> Day 3!
        for (ts, day, df, ds) in [events[2], events[0], events[1]] {
            apply_activation_pulse(&tx, "mem.alpha", ts, day, df, ds).unwrap();
        }
        tx.commit().unwrap();
    }

    let map_ab = load_activation_map(&conn_ab).unwrap();
    let map_ba = load_activation_map(&conn_ba).unwrap();
    let row_ab = &map_ab["mem.alpha"];
    let row_ba = &map_ba["mem.alpha"];
    assert_eq!(row_ab.citation_days, 1);
    assert_eq!(row_ba.citation_days, 1);
    assert_eq!(row_ab.ref_ts, "2026-01-01T10:00:00Z");
    assert_eq!(row_ba.ref_ts, "2026-01-01T10:00:00Z");
    assert!((row_ab.fast_energy - row_ba.fast_energy).abs() < 1e-12);
    assert!((row_ab.slow_energy - row_ba.slow_energy).abs() < 1e-12);

    let now_ms = parse_ts_ms("2026-01-02T10:00:00Z").unwrap();
    assert_eq!(
        compute_activation_score(row_ab.fast_energy, row_ab.slow_energy, &row_ab.ref_ts, now_ms),
        compute_activation_score(row_ba.fast_energy, row_ba.slow_energy, &row_ba.ref_ts, now_ms)
    );

    // Negative net energy clamps cleanly to 0.0 at readout and does NOT bump last_touched_at
    {
        let tx = conn_ab.transaction().unwrap();
        apply_activation_pulse(&tx, "mem.neg", "2026-01-06T00:00:00Z", None, -2.0, -2.0).unwrap();
        tx.commit().unwrap();
    }
    let neg_row = &load_activation_map(&conn_ab).unwrap()["mem.neg"];
    assert_eq!(neg_row.last_touched_at, "");
    assert_eq!(
        compute_activation_score(neg_row.fast_energy, neg_row.slow_energy, &neg_row.ref_ts, now_ms),
        0.0
    );

    // 64-day sliding bitmask: same-day duplicate, +2d advance, -1d out-of-order, -1d duplicate,
    // +70d (>=64 reset), and -80d (>64d late offline replay)
    {
        let tx = conn_ab.transaction().unwrap();
        apply_activation_pulse(&tx, "mem.alpha", "2026-01-01T18:00:00Z", Some("2026-01-01"), 1.0, 0.6).unwrap();
        apply_activation_pulse(&tx, "mem.alpha", "2026-01-03T10:00:00Z", Some("2026-01-03"), 1.0, 0.6).unwrap();
        apply_activation_pulse(&tx, "mem.alpha", "2026-01-02T12:00:00Z", Some("2026-01-02"), 1.0, 0.6).unwrap();
        apply_activation_pulse(&tx, "mem.alpha", "2026-01-02T15:00:00Z", Some("2026-01-02"), 1.0, 0.6).unwrap();
        apply_activation_pulse(&tx, "mem.alpha", "2027-02-01T10:00:00Z", Some("2026-03-30"), 1.0, 0.6).unwrap();
        apply_activation_pulse(&tx, "mem.alpha", "2025-11-27T10:00:00Z", Some("2025-11-27"), 1.0, 0.6).unwrap();
        tx.commit().unwrap();
    }
    let after = &load_activation_map(&conn_ab).unwrap()["mem.alpha"];
    assert_eq!(after.citation_days, 5);

    // ULID -> canonical key resolution + apply_recall_trace_activation (get_batch, get, expand, locate, None, helpful, stale)
    conn_ab
        .execute(
            "INSERT INTO memories(id, scope_id, key, name, title, last_updated_at, revision, hlc_sort)
             VALUES ('mem_ulid_1', 'personal', 'canon.key', 'canon', 'Canon', '2026-01-16T00:00:00Z', 'r1', 'h1')",
            [],
        )
        .unwrap();
    {
        let tx = conn_ab.transaction().unwrap();
        let s_batch = json!({"kind": "get_batch", "day": "2026-01-17", "keys": ["mem_ulid_1", "  "]});
        let s_get = json!({"kind": "get", "key": "canon.key"});
        apply_recall_trace_activation(&tx, std::slice::from_ref(&s_batch), Some(&s_batch), None, "2026-01-17T01:00:00Z").unwrap();
        apply_recall_trace_activation(&tx, std::slice::from_ref(&s_get), Some(&s_get), None, "2026-01-18T01:00:00Z").unwrap();
        tx.commit().unwrap();
    }
    let before_helpful = load_activation_map(&conn_ab).unwrap().remove("canon.key").unwrap();
    assert_eq!(before_helpful.citation_days, 2);

    // Same-UTC-day `helpful` right after `get` MUST NOT be swallowed by `cited_days_mask`
    {
        let tx = conn_ab.transaction().unwrap();
        let s_get = json!({"kind": "get", "key": "canon.key"});
        let s_exp = json!({"kind": "navigate", "mode": "expand", "start_ids": ["canon.key"], "returned": ["canon.key"]});
        let s_batch = json!({"kind": "get_batch", "day": "2026-01-17", "keys": ["mem_ulid_1", "  "]});
        let s_loc = json!({"kind": "locate", "hits": ["canon.key", ""]});
        apply_recall_trace_activation(&tx, &[s_get, s_exp.clone()], Some(&s_exp), Some("helpful"), "2026-01-18T02:00:00Z").unwrap();
        tx.commit().unwrap();

        let after_helpful = load_activation_map(&conn_ab).unwrap().remove("canon.key").unwrap();
        assert_eq!(after_helpful.citation_days, 2);
        assert!(after_helpful.fast_energy > before_helpful.fast_energy + 1.40);
        assert!(after_helpful.slow_energy > before_helpful.slow_energy + 0.90);

        let tx = conn_ab.transaction().unwrap();
        apply_recall_trace_activation(&tx, std::slice::from_ref(&s_loc), Some(&s_loc), None, "2026-01-20T00:00:00Z").unwrap();
        apply_recall_trace_activation(&tx, &[s_batch, s_loc], None, Some("stale"), "2026-01-20T01:00:00Z").unwrap();
        tx.commit().unwrap();
    }
    let canon = &load_activation_map(&conn_ab).unwrap()["canon.key"];
    assert_eq!(canon.citation_days, 2);

    // Verify CRDT commutativity when same-UTC-day `get` and `helpful` replay in opposite orders
    let mut c1 = Connection::open_in_memory().unwrap();
    let mut c2 = Connection::open_in_memory().unwrap();
    configure_and_init(&c1).unwrap();
    configure_and_init(&c2).unwrap();
    let s_get_same = json!({"kind": "get", "key": "mem.same-day"});
    {
        let tx1 = c1.transaction().unwrap();
        apply_recall_trace_activation(&tx1, std::slice::from_ref(&s_get_same), Some(&s_get_same), None, "2026-01-21T05:00:00Z").unwrap();
        apply_recall_trace_activation(&tx1, std::slice::from_ref(&s_get_same), None, Some("helpful"), "2026-01-21T05:10:00Z").unwrap();
        tx1.commit().unwrap();

        let tx2 = c2.transaction().unwrap();
        apply_recall_trace_activation(&tx2, std::slice::from_ref(&s_get_same), None, Some("helpful"), "2026-01-21T05:10:00Z").unwrap();
        apply_recall_trace_activation(&tx2, std::slice::from_ref(&s_get_same), Some(&s_get_same), None, "2026-01-21T05:00:00Z").unwrap();
        tx2.commit().unwrap();
    }
    let r1 = &load_activation_map(&c1).unwrap()["mem.same-day"];
    let r2 = &load_activation_map(&c2).unwrap()["mem.same-day"];
    assert_eq!(r1.citation_days, 1);
    assert_eq!(r2.citation_days, 1);
    assert!((r1.fast_energy - r2.fast_energy).abs() < 1e-12);
    assert!((r1.slow_energy - r2.slow_energy).abs() < 1e-12);

    // Explicit `--key` (`target_keys`) feedback targets ONLY the named memory, leaving siblings untouched
    let mut c3 = Connection::open_in_memory().unwrap();
    configure_and_init(&c3).unwrap();
    let multi_loc = json!({"kind": "locate", "hits": ["mem.good", "mem.bad", "mem.bystander"]});
    {
        let tx = c3.transaction().unwrap();
        apply_activation_pulse(&tx, "mem.good", "2026-01-21T01:00:00Z", None, 1.0, 0.5).unwrap();
        apply_activation_pulse(&tx, "mem.bad", "2026-01-21T01:00:00Z", None, 1.0, 0.5).unwrap();
        apply_activation_pulse(&tx, "mem.bystander", "2026-01-21T01:00:00Z", None, 1.0, 0.5).unwrap();

        let target_helpful = json!({"kind": "feedback_target", "target_keys": ["mem.good"]});
        apply_recall_trace_activation(
            &tx,
            &[multi_loc.clone(), target_helpful.clone()],
            Some(&target_helpful),
            Some("helpful"),
            "2026-01-21T01:00:00Z",
        )
        .unwrap();

        let target_stale = json!({"kind": "feedback_target", "target_keys": ["mem.bad"]});
        apply_recall_trace_activation(
            &tx,
            &[multi_loc, target_stale.clone()],
            Some(&target_stale),
            Some("stale"),
            "2026-01-21T01:00:00Z",
        )
        .unwrap();
        tx.commit().unwrap();
    }
    let m3 = load_activation_map(&c3).unwrap();
    assert!((m3["mem.good"].fast_energy - 2.20).abs() < 1e-9);
    assert!((m3["mem.bad"].fast_energy - 0.20).abs() < 1e-9);
    assert!((m3["mem.bystander"].fast_energy - 1.00).abs() < 1e-9);

    // Verify source-weighted upsert activation pulses (importer vs dream/reflect vs interactive)
    assert_eq!(upsert_activation_pulses("importer", "cli", &json!({})), (0.0, 0.15));
    assert_eq!(upsert_activation_pulses("system", "importer", &json!({})), (0.0, 0.15));
    assert_eq!(upsert_activation_pulses("dream", "api", &json!({})), (0.25, 0.25));
    assert_eq!(upsert_activation_pulses("reflect", "api", &json!({})), (0.25, 0.25));
    assert_eq!(upsert_activation_pulses("agent", "dream", &json!({})), (0.25, 0.25));
    assert_eq!(
        upsert_activation_pulses("agent", "api", &json!({"reflection_proposal_id": "prp_1"})),
        (0.25, 0.25)
    );
    assert_eq!(upsert_activation_pulses("agent", "api", &json!({})), (1.60, 0.25));
}
