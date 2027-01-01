use kernel_core::redact::SecretGuard;
use kernel_core::redact_ops::{
    sanitize_recall_trace_fields, sanitize_recall_trace_str, validate_trace_token,
};
use serde_json::json;

#[test]
fn validate_trace_token_enforces_empty_length_and_control_char_bounds() {
    assert_eq!(validate_trace_token("trace_id", "  trc_demo_01  ", 64, false).unwrap(), "trc_demo_01");
    assert_eq!(validate_trace_token("session_id", "   ", 64, true).unwrap(), "");

    let empty_err = validate_trace_token("trace_id", "   ", 64, false).unwrap_err();
    assert!(empty_err.to_string().contains("must not be empty"));

    let len_err = validate_trace_token("trace_id", &"a".repeat(65), 64, false).unwrap_err();
    assert!(len_err.to_string().contains("exceeds maximum length"));

    let ctrl_err = validate_trace_token("trace_id", "trc_\nnewline", 64, false).unwrap_err();
    assert!(ctrl_err.to_string().contains("control characters"));

    let del_err = validate_trace_token("trace_id", "trc_\x7fdel", 64, false).unwrap_err();
    assert!(del_err.to_string().contains("control characters"));
}

#[test]
fn sanitize_recall_trace_helpers_force_mask_secrets_private_tags_and_key_collisions() {
    let guard = SecretGuard::default();
    let secret = format!("ghp_{}", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8");

    assert_eq!(sanitize_recall_trace_str("", &guard).unwrap(), "");
    let masked = sanitize_recall_trace_str(
        &format!("check <private>secret_note</private> and {secret}"),
        &guard,
    )
    .unwrap();
    assert!(!masked.contains("secret_note"));
    assert!(!masked.contains(&secret));

    let mut question = format!("locate <private>hidden</private> {secret}");
    let mut step = Some(json!({
        "kind": "locate",
        "query": format!("query {secret}"),
        "nested": { "detail": "<private>inner</private>" }
    }));
    let mut notes = Some(format!("note {secret}"));
    let mut missing = Some("<private>missing_key</private>".to_string());
    sanitize_recall_trace_fields(&mut question, &mut step, &mut notes, &mut missing, &guard)
        .unwrap();
    assert!(!question.contains("hidden") && !question.contains(&secret));
    let step_str = step.unwrap().to_string();
    assert!(!step_str.contains(&secret) && !step_str.contains("inner"));
    assert!(!notes.unwrap().contains(&secret));
    assert!(!missing.unwrap().contains("missing_key"));

    let mut empty_q = String::new();
    let mut colliding = Some(json!({
        "k": "v1",
        "k<private>dup</private>": "v2"
    }));
    let mut no_notes = None;
    let mut no_missing = None;
    let err = sanitize_recall_trace_fields(
        &mut empty_q,
        &mut colliding,
        &mut no_notes,
        &mut no_missing,
        &guard,
    )
    .unwrap_err();
    assert!(err.to_string().contains("key collision"));
}
