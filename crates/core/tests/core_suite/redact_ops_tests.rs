use kernel_core::config::{matches_exclude_path, Config, RedactMode};
use kernel_core::models::{EdgeKind, MemorySetField, TodoAttachment};
use kernel_core::ops::OpPayload;
use kernel_core::redact::SecretGuard;
use kernel_core::redact_ops::{guard_json_value, sanitize_op_payload};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

fn unique_temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "cf_core_test_{}_{}",
        tag,
        kernel_core::models::new_ulid()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn sample_secret() -> String {
    format!("{}1234567890abcdef1234567890abcdef1234", "ghp_")
}

fn sample_guarded_payloads(secret: &str) -> Vec<OpPayload> {
    let ts = "2026-02-12T00:00:00Z".to_string();
    vec![
        OpPayload::WorkstreamUpsert {
            id: "ws_1".into(),
            slug: "demo-ws".into(),
            title: format!("Title {}", secret),
            status: "active".into(),
            goal: format!("Goal {}", secret),
            current_state: format!("State {}", secret),
            cautions: vec![format!("Caution {}", secret)],
            decisions: vec![format!("Decision {}", secret)],
            blockers: vec![format!("Blocker {}", secret)],
            open_questions: vec![format!("Question {}", secret)],
            next_steps: vec![format!("Next {}", secret)],
            touched_files: vec![format!("file-{}", secret)],
            provenance: json!({"nested": [secret, true, 42, null]}),
            repo_refs: vec![],
            canvas_layout: json!({}),
            timestamp: ts.clone(),
        },
        OpPayload::WorkstreamAddRef {
            ref_id: "ref_1".into(),
            workstream_id: "ws_1".into(),
            name: format!("doc-{}.md", secret),
            description: format!("Desc {}", secret),
            kind: "reference".into(),
            content_md: format!("Body {}", secret),
            metadata: json!({"token": secret}),
            timestamp: ts.clone(),
        },
        OpPayload::TodoUpsert {
            id: "tod_1".into(),
            workstream_id: Some("ws_1".into()),
            title: format!("Todo {}", secret),
            description: format!("Desc {}", secret),
            status: "inbox".into(),
            priority: 2,
            due_at: None,
            source: "user".into(),
            blocker_reason: format!("Reason {}", secret),
            tags: vec![format!("tag-{}", secret)],
            attachments: vec![TodoAttachment {
                blob_file: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef.png".into(),
                filename: format!("capture-{}.png", secret),
                mime_type: "image/png".into(),
                byte_size: 128,
                local_path: "/Users/demo/.chaosfold/store/blobs/images/local.png".into(),
            }],
            timestamp: ts.clone(),
        },
        OpPayload::MemoryUpsert {
            id: "mem_1".into(),
            key: "demo.key".into(),
            name: "demo-key".into(),
            title: format!("Mem {}", secret),
            layer: "detailed".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: format!("Desc {}", secret),
            body: format!("Body {}", secret),
            base_op_id: String::new(),
            causality: None,
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            last_updated_at: ts.clone(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({"k": secret}),
        },
        OpPayload::MemorySetAdd {
            memory_id: "mem_1".into(),
            field: MemorySetField::Aliases,
            value: format!("alias-{}", secret),
        },
        OpPayload::LearningCapture {
            id: "lrn_1".into(),
            external_dl_id: None,
            timestamp: ts.clone(),
            source_workstream_id: None,
            source_slug: String::new(),
            source_sections: String::new(),
            learning_type: "correction".into(),
            pattern_key: String::new(),
            summary: format!("Sum {}", secret),
            details: format!("Det {}", secret),
            why_reusable: format!("Why {}", secret),
            suggested_targets: vec![format!("tgt-{}", secret)],
            related_files: vec![format!("src/{}", secret)],
            see_also: format!("see-{}", secret),
            status: "inbox".into(),
            promoted_memory_ids: vec![],
        },
        OpPayload::TimelineAppend {
            id: "tml_1".into(),
            timestamp: ts.clone(),
            workstream_id: None,
            todo_id: None,
            kind: "note".into(),
            summary: format!("Sum {}", secret),
            details: format!("Det {}", secret),
            files: vec![format!("f-{}", secret)],
            commit_sha: String::new(),
            metadata: json!({"m": secret}),
        },
        OpPayload::AssetUpsert {
            id: "ast_1".into(),
            uri: "asset://workspace/demo".into(),
            title: format!("Asset {}", secret),
            description: format!("Desc {}", secret),
            kind: "dataset".into(),
            storage_mode: "managed".into(),
            source_url: String::new(),
            mount_name: String::new(),
            remote_prefix: String::new(),
            local_blob_sha256: String::new(),
            mime_type: String::new(),
            byte_size: 0,
            object_count: 1,
            etag: String::new(),
            schema: json!({}),
            descriptor: Default::default(),
            current_version: "v1".into(),
            tags: vec![format!("t-{}", secret)],
            derived_from: vec![],
            provenance: json!({"p": secret}),
            verification_status: "draft".into(),
            timestamp: ts.clone(),
        },
        OpPayload::RecipeUpsert {
            id: "rcp_1".into(),
            uri: "view://workspace/demo".into(),
            title: format!("View {}", secret),
            description: format!("Desc {}", secret),
            tier: "view".into(),
            version: 1,
            body: format!("{{\"q\": \"{}\"}}", secret),
            input_assets: vec![],
            output_asset: String::new(),
            assertions: json!([]),
            provenance: json!({"p": secret}),
            verification_status: "draft".into(),
            timestamp: ts.clone(),
        },
        OpPayload::EvalCaseUpsert {
            id: "ev_1".into(),
            case_id: "CASE-1".into(),
            suite: "memory-behavior".into(),
            case_type: "behavior".into(),
            status: "draft".into(),
            description: format!("Desc {}", secret),
            question: format!("Q {}", secret),
            active_answer_id: "a1".into(),
            current_answer: json!({"a": secret}),
            answer_history: json!([secret]),
            evidence: json!({"e": secret}),
            diagnostics: json!({"d": secret}),
            tags: vec![format!("tag-{}", secret)],
            timestamp: ts.clone(),
        },
        OpPayload::EvalRunAppend {
            run_id: "run_1".into(),
            case_id: "CASE-1".into(),
            verdict: "pass".into(),
            trace_id: String::new(),
            summary: json!({"s": secret}),
            ran_at: ts.clone(),
        },
        OpPayload::ReflectionProposalUpsert {
            id: "prp_1".into(),
            kind: "add_alias".into(),
            status: "pending".into(),
            title: format!("Prop {}", secret),
            rationale: format!("Rat {}", secret),
            target_memory_key: "demo.key".into(),
            payload: json!({"v": secret}),
            source_trace_ids: vec![],
            source_learning_ids: vec![],
            source_turn_refs: vec![],
            dream_run_id: None,
            timestamp: ts.clone(),
        },
        OpPayload::DreamRunUpsert {
            run_id: "drm_1".into(),
            mode: "host_agent".into(),
            status: "completed".into(),
            executor: "host".into(),
            lease_expires_at: ts.clone(),
            sessions_covered: vec![],
            session_watermarks: BTreeMap::new(),
            turns_scanned: 1,
            proposals_created: 0,
            notes: format!("Dream {}", secret),
            started_at: ts.clone(),
            completed_at: None,
        },
        OpPayload::MemorySetRemove {
            memory_id: "mem_1".into(),
            field: MemorySetField::Aliases,
            value: format!("rm-{}", secret),
        },
        OpPayload::DailyNoteUpsert {
            date: "2026-02-12".into(),
            headline: format!("Head {}", secret),
            summary: format!("Sum {}", secret),
            user_notes: format!("Notes {}", secret),
            highlights: vec![format!("Hi {}", secret)],
            tags: vec![format!("tag-{}", secret)],
            timestamp: ts,
        },
    ]
}

fn sample_structural_payloads() -> Vec<OpPayload> {
    let ts = "2026-02-12T00:00:00Z".to_string();
    vec![
        OpPayload::WorkstreamDelete { id: "ws_1".into(), timestamp: ts.clone() },
        OpPayload::TodoDelete { id: "tod_1".into(), timestamp: ts.clone() },
        OpPayload::EdgeAdd { src_id: "a".into(), kind: EdgeKind::LoadNext, dst_id: "b".into() },
        OpPayload::EdgeRemove { src_id: "a".into(), kind: EdgeKind::LoadNext, dst_id: "b".into() },
        OpPayload::LearningUpdateStatus {
            id: "lrn_1".into(),
            status: "promoted".into(),
            promoted_memory_ids: vec!["mem_1".into()],
        },
        OpPayload::AssetDelete { id: "ast_1".into(), timestamp: ts.clone() },
        OpPayload::ReflectionProposalResolve {
            id: "prp_1".into(),
            status: "applied".into(),
            timestamp: ts.clone(),
        },
        OpPayload::TranscriptChunkRecorded {
            chunk_id: "chk_1".into(),
            session_id: "ses_1".into(),
            host: "generic".into(),
            workstream_id: None,
            cwd: "/Users/demo".into(),
            repo_root: "/Users/demo".into(),
            blob_rel_path: "blobs/transcripts/ses_1/000001.jsonl.zst".into(),
            blake3_hash: "abc".into(),
            start_turn_index: 0,
            end_turn_index: 0,
            turn_count: 1,
            user_turn_count: 1,
            signal_count: 0,
            user_turn_bitmap: String::new(),
            signal_turn_bitmap: String::new(),
            first_ts: ts.clone(),
            last_ts: ts.clone(),
            timestamp: ts.clone(),
        },
        OpPayload::TranscriptSessionPurged { session_id: "ses_1".into(), timestamp: ts.clone() },
        OpPayload::TranscriptRemoteObjectRecorded {
            session_id: "ses_1".into(),
            chunk_id: "chk_1".into(),
            destination_id: "dest".into(),
            remote_key: "k".into(),
            blake3_hash: "h".into(),
            encrypted: true,
            state: None,
            key_fingerprint: None,
            timestamp: ts.clone(),
        },
        OpPayload::TranscriptRemoteObjectDeleted {
            destination_id: "dest".into(),
            remote_key: "k".into(),
            state: None,
            timestamp: ts.clone(),
        },
        OpPayload::ScopeMerged {
            from_scope: "project:a".into(),
            to_scope: "project:b".into(),
            timestamp: ts,
        },
    ]
}

#[test]
fn sanitize_op_payload_covers_every_variant_and_mode() {
    let guard = SecretGuard::default();
    let secret = sample_secret();

    // Off mode passes secrets untouched
    let mut off_payload = OpPayload::DreamRunUpsert {
        run_id: "drm_off".into(),
        mode: "host_agent".into(),
        status: "running".into(),
        executor: "host".into(),
        lease_expires_at: "2026-02-12T00:00:00Z".into(),
        sessions_covered: vec![],
        session_watermarks: BTreeMap::new(),
        turns_scanned: 0,
        proposals_created: 0,
        notes: secret.clone(),
        started_at: "2026-02-12T00:00:00Z".into(),
        completed_at: None,
    };
    sanitize_op_payload(&mut off_payload, &guard, &RedactMode::Off).unwrap();
    assert!(serde_json::to_string(&off_payload).unwrap().contains(&secret));

    // Off mode passes secrets untouched, but MUST still strip machine-local Todo attachment paths
    let mut off_todo = OpPayload::TodoUpsert {
        id: "tod_off".into(),
        workstream_id: None,
        title: "Attach".into(),
        description: String::new(),
        status: "inbox".into(),
        priority: 2,
        due_at: None,
        source: "user".into(),
        blocker_reason: String::new(),
        tags: vec![],
        attachments: vec![TodoAttachment {
            blob_file: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.png".into(),
            filename: "diagram.png".into(),
            mime_type: "image/png".into(),
            byte_size: 42,
            local_path: "/Users/demo/private/diagram.png".into(),
        }],
        timestamp: "2026-02-12T00:00:00Z".into(),
    };
    sanitize_op_payload(&mut off_todo, &guard, &RedactMode::Off).unwrap();
    assert!(!serde_json::to_string(&off_todo).unwrap().contains("/Users/demo"));

    // Todo attachment filename secret is rejected even when other Todo fields are clean
    let mut att_secret_todo = OpPayload::TodoUpsert {
        id: "tod_att".into(),
        workstream_id: None,
        title: "Clean title".into(),
        description: String::new(),
        status: "inbox".into(),
        priority: 2,
        due_at: None,
        source: "user".into(),
        blocker_reason: String::new(),
        tags: vec![],
        attachments: vec![TodoAttachment {
            blob_file: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb.png".into(),
            filename: format!("leak-{}.png", secret),
            mime_type: "image/png".into(),
            byte_size: 42,
            local_path: "/Users/demo/private/leak.png".into(),
        }],
        timestamp: "2026-02-12T00:00:00Z".into(),
    };
    assert!(sanitize_op_payload(&mut att_secret_todo, &guard, &RedactMode::Block).is_err());
    sanitize_op_payload(&mut att_secret_todo, &guard, &RedactMode::Mask).unwrap();
    let att_json = serde_json::to_string(&att_secret_todo).unwrap();
    assert!(!att_json.contains(&secret));
    assert!(!att_json.contains("/Users/demo"));
    assert!(att_json.contains("[REDACTED:"));

    // All user-authored payloads: Block rejects and Mask redacts every field
    for payload in sample_guarded_payloads(&secret) {
        let mut blocked = payload.clone();
        assert!(sanitize_op_payload(&mut blocked, &guard, &RedactMode::Block).is_err());

        let mut masked = payload;
        sanitize_op_payload(&mut masked, &guard, &RedactMode::Mask).unwrap();
        let serialized = serde_json::to_string(&masked).unwrap();
        assert!(!serialized.contains(&secret), "secret leaked in {}", serialized);
        assert!(serialized.contains("[REDACTED:"));
    }

    // Empty string + nested JSON error branches
    let mut empty_notes = OpPayload::DreamRunUpsert {
        run_id: "drm_empty".into(),
        mode: "host_agent".into(),
        status: "running".into(),
        executor: "host".into(),
        lease_expires_at: "2026-02-12T00:00:00Z".into(),
        sessions_covered: vec![],
        session_watermarks: BTreeMap::new(),
        turns_scanned: 0,
        proposals_created: 0,
        notes: String::new(),
        started_at: "2026-02-12T00:00:00Z".into(),
        completed_at: None,
    };
    sanitize_op_payload(&mut empty_notes, &guard, &RedactMode::Block).unwrap();

    let mut arr_val = json!([1, true, null, secret]);
    assert!(guard_json_value(&mut arr_val, &guard, &RedactMode::Block).is_err());
    let mut obj_val = json!({"a": {"b": secret}});
    assert!(guard_json_value(&mut obj_val, &guard, &RedactMode::Block).is_err());

    // P1-07: JSON object keys carrying secrets or <private> tags must be guarded too
    let mut obj_key_secret = json!({ format!("key-{}", secret): 1 });
    assert!(guard_json_value(&mut obj_key_secret, &guard, &RedactMode::Block).is_err());
    guard_json_value(&mut obj_key_secret, &guard, &RedactMode::Mask).unwrap();
    let masked_key_json = serde_json::to_string(&obj_key_secret).unwrap();
    assert!(!masked_key_json.contains(&secret));
    assert!(masked_key_json.contains("[REDACTED:"));

    let mut obj_key_private = json!({ "<private>secret_term</private>": 4 });
    guard_json_value(&mut obj_key_private, &guard, &RedactMode::Mask).unwrap();
    let masked_priv_json = serde_json::to_string(&obj_key_private).unwrap();
    assert!(!masked_priv_json.contains("secret_term"));

    // P1-07: AssetUpsert schema & descriptor fields + RecipeUpsert assertions must be guarded
    let asset_cases: Vec<OpPayload> = vec![
        OpPayload::AssetUpsert {
            id: "ast_sec_schema".into(),
            uri: "asset://demo-lab/schema".into(),
            title: "Clean".into(),
            description: "Clean".into(),
            kind: "dataset".into(),
            storage_mode: "managed".into(),
            source_url: String::new(),
            mount_name: String::new(),
            remote_prefix: String::new(),
            local_blob_sha256: String::new(),
            mime_type: String::new(),
            byte_size: 0,
            object_count: 1,
            etag: String::new(),
            schema: json!({ format!("col-{}", secret): secret }),
            descriptor: Default::default(),
            current_version: "v1".into(),
            tags: vec![],
            derived_from: vec![],
            provenance: json!({}),
            verification_status: "verified".into(),
            timestamp: "2026-02-12T00:00:00Z".into(),
        },
        OpPayload::AssetUpsert {
            id: "ast_sec_desc".into(),
            uri: "asset://demo-lab/desc".into(),
            title: "Clean".into(),
            description: "Clean".into(),
            kind: "dataset".into(),
            storage_mode: "managed".into(),
            source_url: String::new(),
            mount_name: String::new(),
            remote_prefix: String::new(),
            local_blob_sha256: String::new(),
            mime_type: String::new(),
            byte_size: 0,
            object_count: 1,
            etag: String::new(),
            schema: json!({}),
            descriptor: kernel_core::models::AssetDescriptor {
                when_to_use: format!("when {}", secret),
                not_for: format!("not {}", secret),
                aliases: vec![format!("alias-{}", secret)],
                entities: vec![format!("ent-{}", secret)],
                access_recipe: format!("SELECT '{}'", secret),
                coverage: format!("cov {}", secret),
                virtual_path: format!("Analytics/{}", secret),
                ..Default::default()
            },
            current_version: "v1".into(),
            tags: vec![],
            derived_from: vec![],
            provenance: json!({}),
            verification_status: "verified".into(),
            timestamp: "2026-02-12T00:00:00Z".into(),
        },
        OpPayload::RecipeUpsert {
            id: "rcp_sec_assert".into(),
            uri: "view://demo-lab/assert".into(),
            title: "Clean".into(),
            description: "Clean".into(),
            tier: "view".into(),
            version: 1,
            body: "clean".into(),
            input_assets: vec![],
            output_asset: String::new(),
            assertions: json!([{ "note": secret }]),
            provenance: json!({}),
            verification_status: "draft".into(),
            timestamp: "2026-02-12T00:00:00Z".into(),
        },
    ];
    for p in asset_cases {
        let mut blk = p.clone();
        assert!(sanitize_op_payload(&mut blk, &guard, &RedactMode::Block).is_err());
        let mut msk = p;
        sanitize_op_payload(&mut msk, &guard, &RedactMode::Mask).unwrap();
        let s = serde_json::to_string(&msk).unwrap();
        assert!(!s.contains(&secret), "secret leaked in {}", s);
        assert!(s.contains("[REDACTED:"));
    }

    // RecallTraceUpsert masks even under Block mode (both Some and None optional fields)
    let mut trace_some = OpPayload::RecallTraceUpsert {
        trace_id: "trc_1".into(),
        session_id: None,
        question: format!("find {}", secret),
        step: Some(json!({"query": secret})),
        outcome: None,
        notes: Some(format!("note {}", secret)),
        missing_target: Some(format!("missing {}", secret)),
        timestamp: "2026-02-12T00:00:00Z".into(),
    };
    sanitize_op_payload(&mut trace_some, &guard, &RedactMode::Block).unwrap();
    let trace_json = serde_json::to_string(&trace_some).unwrap();
    assert!(!trace_json.contains(&secret));
    assert!(trace_json.contains("[REDACTED:"));

    // Mandatory masking on RecallTraceUpsert MUST hold even when redact_mode = Off.
    let mut trace_off = OpPayload::RecallTraceUpsert {
        trace_id: "trc_off".into(),
        session_id: None,
        question: format!("find {}", secret),
        step: Some(json!({"query": secret})),
        outcome: Some("missed".into()),
        notes: Some(format!("note {}", secret)),
        missing_target: Some(format!("missing {}", secret)),
        timestamp: "2026-02-12T00:00:00Z".into(),
    };
    sanitize_op_payload(&mut trace_off, &guard, &RedactMode::Off).unwrap();
    let trace_off_json = serde_json::to_string(&trace_off).unwrap();
    assert!(!trace_off_json.contains(&secret));
    assert!(trace_off_json.contains("[REDACTED:"));

    let mut trace_none = OpPayload::RecallTraceUpsert {
        trace_id: "trc_2".into(),
        session_id: None,
        question: "clean query".into(),
        step: None,
        outcome: None,
        notes: None,
        missing_target: None,
        timestamp: "2026-02-12T00:00:00Z".into(),
    };
    sanitize_op_payload(&mut trace_none, &guard, &RedactMode::Block).unwrap();

    // Structural / ID-only ops always succeed
    for mut p in sample_structural_payloads() {
        sanitize_op_payload(&mut p, &guard, &RedactMode::Block).unwrap();
    }
}

#[test]
fn p1_08_canvas_layout_guarded_and_presigned_asset_urls_stripped() {
    let guard = SecretGuard::default();
    let secret = sample_secret();
    let ts = "2026-02-12T00:00:00Z".to_string();

    // 1. WorkstreamUpsert.canvas_layout note cards must be guarded in Block & Mask modes
    let ws_canvas = OpPayload::WorkstreamUpsert {
        id: "ws_canvas".into(),
        slug: "demo-canvas".into(),
        title: "Clean title".into(),
        status: "active".into(),
        goal: "Clean goal".into(),
        current_state: "Clean state".into(),
        cautions: vec![],
        decisions: vec![],
        blockers: vec![],
        open_questions: vec![],
        next_steps: vec![],
        touched_files: vec![],
        provenance: json!({}),
        repo_refs: vec![],
        canvas_layout: json!({
            "version": 1,
            "nodes": [
                { "id": "note_1", "kind": "note", "text": format!("token={}", secret) }
            ]
        }),
        timestamp: ts.clone(),
    };
    let mut blk_ws = ws_canvas.clone();
    assert!(sanitize_op_payload(&mut blk_ws, &guard, &RedactMode::Block).is_err());
    let mut mask_ws = ws_canvas;
    sanitize_op_payload(&mut mask_ws, &guard, &RedactMode::Mask).unwrap();
    let ws_json = serde_json::to_string(&mask_ws).unwrap();
    assert!(!ws_json.contains(&secret));
    assert!(ws_json.contains("[REDACTED:"));

    // 2. AssetUpsert strips presigned/credential query params & embedded userinfo even under RedactMode::Off
    let mut asset_presigned = OpPayload::AssetUpsert {
        id: "ast_presigned".into(),
        uri: "asset://demo-lab/presigned".into(),
        title: "Presigned Asset".into(),
        description: "Clean".into(),
        kind: "external_file".into(),
        storage_mode: "external".into(),
        source_url: "https://user:secretpass@example.com/files/report.csv?X-Amz-Signature=deadbeef&token=abc&page=2#top".into(),
        mount_name: "http".into(),
        remote_prefix: "https://example.com/prefix/?sig=xyz&sv=2024".into(),
        local_blob_sha256: String::new(),
        mime_type: "text/csv".into(),
        byte_size: 100,
        object_count: 1,
        etag: String::new(),
        schema: json!({}),
        descriptor: Default::default(),
        current_version: "v1".into(),
        tags: vec![],
        derived_from: vec![],
        provenance: json!({
            "source_url": "https://example.com/files/report.csv?Signature=abc123&X-Amz-Credential=cred"
        }),
        verification_status: "verified".into(),
        timestamp: ts.clone(),
    };
    sanitize_op_payload(&mut asset_presigned, &guard, &RedactMode::Off).unwrap();
    let OpPayload::AssetUpsert {
        source_url,
        remote_prefix,
        provenance,
        ..
    } = asset_presigned
    else {
        unreachable!()
    };
    assert_eq!(source_url, "https://example.com/files/report.csv#top");
    assert_eq!(remote_prefix, "https://example.com/prefix/");
    assert_eq!(
        provenance["source_url"],
        "https://example.com/files/report.csv"
    );

    // 3. Secret embedded in AssetUpsert source_url / remote_prefix path is still guarded
    let mut asset_path_secret = OpPayload::AssetUpsert {
        id: "ast_path_sec".into(),
        uri: "asset://demo-lab/path-sec".into(),
        title: "Clean".into(),
        description: "Clean".into(),
        kind: "external_file".into(),
        storage_mode: "external".into(),
        source_url: format!("https://example.com/files/{}/data.csv", secret),
        mount_name: "http".into(),
        remote_prefix: format!("https://example.com/prefix/{}", secret),
        local_blob_sha256: String::new(),
        mime_type: "text/csv".into(),
        byte_size: 10,
        object_count: 1,
        etag: String::new(),
        schema: json!({}),
        descriptor: Default::default(),
        current_version: "v1".into(),
        tags: vec![],
        derived_from: vec![],
        provenance: json!({}),
        verification_status: "verified".into(),
        timestamp: ts,
    };
    assert!(sanitize_op_payload(&mut asset_path_secret, &guard, &RedactMode::Block).is_err());

    // 4. Direct unit checks on strip_presigned_url_query & derive_asset_uri (P1-05)
    use kernel_core::url_parser::{derive_asset_uri, parse_external_url, strip_presigned_url_query};
    assert_eq!(strip_presigned_url_query("s3://demo-bucket/a.parquet"), "s3://demo-bucket/a.parquet");
    assert_eq!(strip_presigned_url_query("https://example.com/a.csv?page=2"), "https://example.com/a.csv?page=2");
    assert_eq!(strip_presigned_url_query("https://user@example.com/a.csv?api_key=k1&ok=1"), "https://example.com/a.csv");
    assert_eq!(strip_presigned_url_query("http://u:p@example.com/a.csv#frag"), "http://example.com/a.csv#frag");

    let parsed_plain = parse_external_url("https://example.com/files/metrics.csv").unwrap();
    let parsed_presigned = parse_external_url(
        "https://user:pw@example.com/files/metrics.csv?token=demosecret123&X-Amz-Signature=deadbeef",
    )
    .unwrap();
    assert_eq!(
        derive_asset_uri(&parsed_presigned),
        "asset://example.com/files-metrics.csv"
    );
    assert_eq!(
        derive_asset_uri(&parsed_presigned),
        derive_asset_uri(&parsed_plain)
    );

    // 5. Secret directly embedded in AssetUpsert.uri is blocked at the compile-time choke-point
    let mut asset_uri_secret = OpPayload::AssetUpsert {
        id: "ast_uri_sec".into(),
        uri: format!("asset://demo-lab/{}", secret),
        title: "Clean".into(),
        description: "Clean".into(),
        kind: "external_file".into(),
        storage_mode: "external".into(),
        source_url: String::new(),
        mount_name: String::new(),
        remote_prefix: String::new(),
        local_blob_sha256: String::new(),
        mime_type: String::new(),
        byte_size: 0,
        object_count: 1,
        etag: String::new(),
        schema: json!({}),
        descriptor: Default::default(),
        current_version: "v1".into(),
        tags: vec![],
        derived_from: vec![],
        provenance: json!({}),
        verification_status: "verified".into(),
        timestamp: "2026-02-12T00:00:00Z".into(),
    };
    assert!(sanitize_op_payload(&mut asset_uri_secret, &guard, &RedactMode::Block).is_err());
}

#[test]
fn exclude_paths_glob_and_prefix_matrix_and_config_load_strict() {
    assert!(!matches_exclude_path("", "**/secrets/**"));
    assert!(!matches_exclude_path("/Users/demo/a", "   "));
    // Prefix rule (backward compatible)
    assert!(matches_exclude_path("/Users/demo/private/a.txt", "/Users/demo/private"));
    assert!(!matches_exclude_path("/Users/demo/public/a.txt", "/Users/demo/private"));
    // Windows backslash normalization + `**/secrets/**`
    assert!(matches_exclude_path("C:\\work\\secrets\\key.env", "**/secrets/**"));
    assert!(matches_exclude_path("/Users/demo/repo/secrets/token.json", "**/secrets/**"));
    assert!(matches_exclude_path("/Users/demo/repo/secrets", "**/secrets/**"));
    assert!(matches_exclude_path("secrets/token.json", "**/secrets/**"));
    assert!(!matches_exclude_path("/Users/demo/repo/mysecrets/token.json", "**/secrets/**"));
    assert!(!matches_exclude_path("/Users/demo/repo/secrets2/token.json", "**/secrets/**"));
    // Middle `**/` and single-segment `*` / `?`
    assert!(matches_exclude_path("foo/bar", "foo/**/bar"));
    assert!(matches_exclude_path("foo/a/b/bar", "foo/**/bar"));
    assert!(!matches_exclude_path("foo/xbar", "foo/**/bar"));
    assert!(matches_exclude_path("/Users/demo/.env.local", "/Users/demo/.env.*"));
    assert!(!matches_exclude_path("/Users/demo/sub/.env.local", "/Users/demo/.env.*"));
    assert!(matches_exclude_path("/Users/demo/k1.pem", "/Users/demo/k?.pem"));
    assert!(!matches_exclude_path("/Users/demo/k/.pem", "/Users/demo/k?.pem"));
    assert!(matches_exclude_path("/Users/demo/a/b/c.key", "/Users/demo/**.key"));

    // Config::load_strict fail-closed semantics
    let tmp = unique_temp_dir("cfg_strict");
    assert_eq!(Config::load_strict(&tmp).unwrap().redact_mode, RedactMode::Block);
    fs::write(tmp.join("config.toml"), "redact_mode = \"mask\"\n").unwrap();
    assert_eq!(Config::load_strict(&tmp).unwrap().redact_mode, RedactMode::Mask);
    fs::write(tmp.join("config.toml"), "redact_mode = [invalid toml").unwrap();
    let err = Config::load_strict(&tmp).unwrap_err().to_string();
    assert!(err.contains("invalid TOML"), "unexpected error: {}", err);
    let _ = fs::remove_dir_all(&tmp);

    let dir_cfg = unique_temp_dir("cfg_dir");
    fs::create_dir_all(dir_cfg.join("config.toml")).unwrap();
    let read_err = Config::load_strict(&dir_cfg).unwrap_err().to_string();
    assert!(read_err.contains("failed to read"), "unexpected error: {}", read_err);
    let _ = fs::remove_dir_all(&dir_cfg);
}

#[test]
fn p1_10_and_p2_25_free_text_metadata_redaction_and_json_key_collision_guard() {
    let guard = SecretGuard::from_known_secrets(&[]);
    let secret = ["sk-", "live-1234567890abcdef1234567890"].concat();

    // P1-10: MemoryUpsert metadata fields (pattern_key, freshness_profile, etc.) must NOT bypass SecretGuard.
    let mut mem_meta_secret = OpPayload::MemoryUpsert {
        id: "mem_p110".into(),
        key: "demo.p110".into(),
        name: "demo-p110".into(),
        title: "Clean".into(),
        layer: "detailed".into(),
        status: "active".into(),
        is_init: false,
        freshness_profile: format!("workflow <private>{}</private>", secret),
        description: "Clean".into(),
        body: "Clean".into(),
        base_op_id: String::new(),
        causality: None,
        pattern_key: format!("pat:{}", secret),
        component: String::new(),
        kind: String::new(),
        stage: String::new(),
        actionability: String::new(),
        recurrence_count: 1,
        last_updated_at: "2026-02-12T00:00:00Z".into(),
        last_confirmed_at: None,
        verification_status: "verified".into(),
        provenance: json!({}),
    };
    assert!(sanitize_op_payload(&mut mem_meta_secret, &guard, &RedactMode::Block).is_err());
    sanitize_op_payload(&mut mem_meta_secret, &guard, &RedactMode::Mask).unwrap();
    if let OpPayload::MemoryUpsert {
        freshness_profile,
        pattern_key,
        ..
    } = &mem_meta_secret
    {
        assert!(!freshness_profile.contains(&secret));
        assert!(!pattern_key.contains(&secret));
    }

    // P1-10: LearningCapture pattern_key / source_slug / source_sections must NOT bypass SecretGuard.
    let mut lrn_meta_secret = OpPayload::LearningCapture {
        id: "lrn_p110".into(),
        external_dl_id: None,
        timestamp: "2026-02-12T00:00:00Z".into(),
        source_workstream_id: None,
        source_slug: "demo-lab".into(),
        source_sections: String::new(),
        learning_type: "correction".into(),
        pattern_key: format!("lrn.{}", secret),
        summary: "Clean summary".into(),
        details: String::new(),
        why_reusable: String::new(),
        suggested_targets: vec![],
        related_files: vec![],
        see_also: String::new(),
        status: "inbox".into(),
        promoted_memory_ids: vec![],
    };
    assert!(sanitize_op_payload(&mut lrn_meta_secret, &guard, &RedactMode::Block).is_err());
    sanitize_op_payload(&mut lrn_meta_secret, &guard, &RedactMode::Mask).unwrap();
    if let OpPayload::LearningCapture { pattern_key, .. } = &lrn_meta_secret {
        assert!(!pattern_key.contains(&secret));
    }

    // P2-25: Two distinct JSON keys that collapse to the same key after redaction must return an error
    // instead of silently overwriting the earlier entry.
    let mut colliding = json!({
        "owner": "first",
        "owner<private>hidden</private>": "second"
    });
    let err = guard_json_value(&mut colliding, &guard, &RedactMode::Mask).unwrap_err();
    assert!(err.to_string().contains("key collision"), "unexpected error: {err}");
}
