use kernel_app::common::{
    canonicalize_existing_cwd, commit_with_implicit_cas, count_numeric_markdown_table_rows,
    guard_fields_mut, guard_json_value, guard_mut, guard_opt_mut, guard_opt_vec_mut, guard_text,
    guard_vec_mut, resolve_effective_session_id, resolve_optional_workstream_id,
    CallerScopeCap, ScopePreset, session_bound_workstream_id, validate_safe_path_segment,
    workstream_matches_cwd, ControlPlaneError, GuardError, RequestFacts,
};
use kernel_core::models::Workstream;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::{RevisionConflictError, Store};
use serde_json::json;
use tempfile::TempDir;

fn open_test_store() -> (TempDir, Store) {
    let tmp = TempDir::new().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    (tmp, store)
}

#[test]
fn implicit_cas_retries_when_unpinned_and_fails_fast_when_explicit() {
    let mut explicit_calls = 0usize;
    let err = commit_with_implicit_cas::<(), _>(Some("rev_expected"), |exp| {
        explicit_calls += 1;
        assert_eq!(exp, Some("rev_expected"));
        Err(RevisionConflictError {
            target: "workstream:ws_1".into(),
            expected: "rev_expected".into(),
            actual: "rev_live".into(),
        }
        .into())
    })
    .unwrap_err();
    assert_eq!(explicit_calls, 1);
    assert!(err.downcast_ref::<RevisionConflictError>().is_some());

    let mut implicit_calls = 0usize;
    let ok_val = commit_with_implicit_cas(None, |exp| {
        assert_eq!(exp, None);
        implicit_calls += 1;
        if implicit_calls < 3 {
            Err(RevisionConflictError {
                target: "workstream:ws_1".into(),
                expected: format!("r{implicit_calls}"),
                actual: "r_live".into(),
            }
            .into())
        } else {
            Ok("committed")
        }
    })
    .unwrap();
    assert_eq!(ok_val, "committed");
    assert_eq!(implicit_calls, 3);

    let mut exhausted_calls = 0usize;
    let exhausted = commit_with_implicit_cas::<(), _>(None, |_| {
        exhausted_calls += 1;
        Err(RevisionConflictError {
            target: "workstream:ws_1".into(),
            expected: "r1".into(),
            actual: "r2".into(),
        }
        .into())
    })
    .unwrap_err();
    assert_eq!(exhausted_calls, 6);
    assert!(exhausted.downcast_ref::<RevisionConflictError>().is_some());

    let mut non_conflict_calls = 0usize;
    let non_conflict = commit_with_implicit_cas::<(), _>(None, |_| {
        non_conflict_calls += 1;
        Err(anyhow::anyhow!("boom"))
    })
    .unwrap_err();
    assert_eq!(non_conflict_calls, 1);
    assert_eq!(non_conflict.to_string(), "boom");
}

#[test]
fn control_plane_error_conversions_and_display_cover_all_variants() {
    let rev_err: anyhow::Error = RevisionConflictError {
        target: "workstream:ws_1".into(),
        expected: "rev_a".into(),
        actual: "rev_b".into(),
    }
    .into();
    let mapped = ControlPlaneError::from_revision_or_internal(rev_err, json!({"id": "ws_1"}));
    assert!(matches!(
        mapped,
        ControlPlaneError::RevisionConflict { ref expected, ref actual, .. }
            if expected == "rev_a" && actual == "rev_b"
    ));
    assert_eq!(
        mapped.to_string(),
        "revision conflict: expected 'rev_a', actual 'rev_b'"
    );

    let internal = ControlPlaneError::from_revision_or_internal(anyhow::anyhow!("io err"), json!(null));
    assert!(matches!(internal, ControlPlaneError::Internal(ref m) if m == "io err"));
    assert_eq!(internal.to_string(), "io err");

    let from_secret = ControlPlaneError::from(GuardError::SecretDetected(vec!["github".into()]));
    assert_eq!(from_secret.to_string(), "secret_detected: github");
    let from_unproc = ControlPlaneError::from(GuardError::Unprocessable("bad key".into()));
    assert_eq!(from_unproc.to_string(), "bad key");
    let from_int = ControlPlaneError::from(GuardError::Internal("regex fail".into()));
    assert_eq!(from_int.to_string(), "regex fail");

    assert_eq!(ControlPlaneError::BadRequest("bad".into()).to_string(), "bad");
    assert_eq!(ControlPlaneError::NotFound("nf".into()).to_string(), "nf");
    assert_eq!(ControlPlaneError::ConflictMessage("cf".into()).to_string(), "cf");
}

#[test]
fn guard_helpers_block_redact_and_reject_secret_json_keys() {
    let (_tmp, store) = open_test_store();
    let secret = format!("ghp_{}", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8");

    assert!(matches!(
        guard_text(&store, &format!("token={secret}")),
        Err(GuardError::SecretDetected(_))
    ));

    let mut clean_s = "hello <private>secret</private> world".to_string();
    guard_mut(&store, &mut clean_s).unwrap();
    assert!(!clean_s.contains("secret"));

    let mut f1 = "a <private>x</private>".to_string();
    let mut f2 = "b <private>y</private>".to_string();
    guard_fields_mut(&store, &mut [&mut f1, &mut f2]).unwrap();
    assert!(!f1.contains('x') && !f2.contains('y'));

    let mut opt = Some("v <private>z</private>".to_string());
    guard_opt_mut(&store, &mut opt).unwrap();
    assert!(!opt.unwrap().contains('z'));
    let mut none_opt: Option<String> = None;
    guard_opt_mut(&store, &mut none_opt).unwrap();

    let mut vec_vals = vec!["one <private>p</private>".to_string()];
    guard_vec_mut(&store, &mut vec_vals).unwrap();
    assert!(!vec_vals[0].contains('p'));

    let mut opt_vec = Some(vec!["two <private>q</private>".to_string()]);
    guard_opt_vec_mut(&store, &mut opt_vec).unwrap();
    assert!(!opt_vec.unwrap()[0].contains('q'));

    let mut jv = json!({
        "ok": ["item <private>r</private>", 42],
        "nested": { "msg": "clean" }
    });
    guard_json_value(&store, &mut jv).unwrap();
    assert!(!jv["ok"][0].as_str().unwrap().contains('r'));

    let mut bad_key = json!({ "<private>k</private>": "v" });
    assert!(matches!(
        guard_json_value(&store, &mut bad_key),
        Err(GuardError::Unprocessable(_))
    ));
}

#[test]
fn request_helpers_validate_paths_tables_scopes_and_bindings() {
    let (tmp, store) = open_test_store();

    assert!(validate_safe_path_segment("slug", "demo-lab").is_ok());
    for bad in ["", " ", ".", "..", "a/b", "a\\b", "bad\0seg"] {
        assert!(matches!(
            validate_safe_path_segment("slug", bad),
            Err(ControlPlaneError::BadRequest(_))
        ));
    }

    let md = "| metric | latency_ms |\n| --- | ---: |\n| api | 12 |\n| db | 34 |\n| text | none |";
    assert_eq!(count_numeric_markdown_table_rows(md), 2);

    let canon = canonicalize_existing_cwd(tmp.path().to_str().unwrap());
    assert!(!canon.is_empty());
    assert_eq!(
        canonicalize_existing_cwd("  /nonexistent/demo-lab/path  "),
        "/nonexistent/demo-lab/path"
    );

    let empty_facts = RequestFacts::default();
    let cap_all =
        CallerScopeCap::derive(&store, &empty_facts, ScopePreset::CollectionRead, None).unwrap();
    assert_eq!(cap_all.active_scope(), "personal");
    assert_eq!(cap_all.read_filter(), &ScopeFilter::All);

    let scoped_facts = RequestFacts {
        header_scope: Some("project:demo-lab".into()),
        ..Default::default()
    };
    let cap_scoped =
        CallerScopeCap::derive(&store, &scoped_facts, ScopePreset::CollectionRead, None).unwrap();
    assert_eq!(cap_scoped.active_scope(), "project:demo-lab");
    assert!(cap_scoped.read_filter().matches("project:demo-lab"));

    let (sid, explicit) = resolve_effective_session_id(&store, Some("sess_1"), None, "personal");
    assert_eq!((sid.as_str(), explicit), ("sess_1", true));
    let (sid_default, explicit_default) = resolve_effective_session_id(&store, None, None, " ");
    assert_eq!((sid_default.as_str(), explicit_default), ("default:personal", false));

    let ws_id = "ws_01TESTCOMMON00000000000001";
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![OpPayload::WorkstreamUpsert {
                id: ws_id.into(),
                slug: "demo-lab-ws".into(),
                title: "Demo Lab".into(),
                status: "active".into(),
                goal: "Test".into(),
                current_state: "Init".into(),
                cautions: vec![],
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                provenance: json!({}),
                repo_refs: vec!["/workspace/demo-lab".into()],
                canvas_layout: json!({}),
                timestamp: "2026-01-01T00:00:00Z".into(),
            }],
        )
        .unwrap();

    let ws: Workstream = store
        .get_workstream_by_id_or_slug("demo-lab-ws")
        .unwrap()
        .unwrap();
    assert!(workstream_matches_cwd(&ws, Some("/workspace/demo-lab/sub")));
    assert!(!workstream_matches_cwd(&ws, Some("/workspace/other")));
    assert!(workstream_matches_cwd(&ws, None));

    store
        .bind_session_workstream("sess_1", ws_id, Some("/workspace/demo-lab"))
        .unwrap();
    assert_eq!(
        session_bound_workstream_id(
            &store,
            "sess_1",
            false,
            Some("/workspace/demo-lab"),
            cap_scoped.read_cap()
        ),
        Some(ws_id.to_string())
    );
    assert_eq!(
        session_bound_workstream_id(
            &store,
            "sess_1",
            false,
            Some("/workspace/other"),
            cap_scoped.read_cap()
        ),
        None
    );
    assert_eq!(
        session_bound_workstream_id(
            &store,
            "sess_1",
            true,
            Some("/workspace/other"),
            cap_scoped.read_cap()
        ),
        Some(ws_id.to_string())
    );
    // Out-of-scope caller cannot read a bound workstream even with explicit session_id
    let other_scope_cap = CallerScopeCap::derive(
        &store,
        &RequestFacts {
            header_scope: Some("project:other-team".into()),
            ..Default::default()
        },
        ScopePreset::ScopedAction,
        None,
    )
    .unwrap();
    assert_eq!(
        session_bound_workstream_id(
            &store,
            "sess_1",
            true,
            Some("/workspace/demo-lab"),
            other_scope_cap.read_cap()
        ),
        None
    );

    assert_eq!(resolve_optional_workstream_id(&store, None).unwrap(), None);
    assert_eq!(
        resolve_optional_workstream_id(&store, Some("demo-lab-ws")).unwrap(),
        Some(ws_id.to_string())
    );
    assert!(matches!(
        resolve_optional_workstream_id(&store, Some("missing-ws")),
        Err(ControlPlaneError::NotFound(_))
    ));
}
