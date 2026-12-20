use kernel_core::hlc::Hlc;
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::apply::{
    apply_ops_batch_in_tx_with_store, reindex_transcript_turn_fts,
};
use kernel_store::schema::configure_and_init;
use kernel_core::config::SignalCuesConfig;
use kernel_store::transcript_parser::{
    cap_utf8_chars, has_assistant_self_retraction, inspect_transcript_dialogue_delta,
    inspect_transcript_dialogue_delta_with_cues, measure_transcript_dialogue_delta,
    parse_transcript_lines, tag_turn_signals, tag_turn_signals_with_cues, ParseTranscriptInput,
    TranscriptHostFormat,
};
use kernel_store::Store;
use rusqlite::Connection;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use tempfile::tempdir;

#[test]
fn host_format_and_signal_tagger_cover_all_variants() {
    assert_eq!(
        TranscriptHostFormat::parse("antigravity"),
        TranscriptHostFormat::Antigravity
    );
    assert_eq!(
        TranscriptHostFormat::parse("agy"),
        TranscriptHostFormat::Antigravity
    );
    assert_eq!(
        TranscriptHostFormat::parse("codex-cli"),
        TranscriptHostFormat::Codex
    );
    assert_eq!(
        TranscriptHostFormat::parse("claude-code"),
        TranscriptHostFormat::Claude
    );
    assert_eq!(
        TranscriptHostFormat::parse("cursor"),
        TranscriptHostFormat::Cursor
    );
    assert_eq!(
        TranscriptHostFormat::parse("cursor-ide"),
        TranscriptHostFormat::Cursor
    );
    assert_eq!(
        TranscriptHostFormat::parse("generic"),
        TranscriptHostFormat::Generic
    );
    assert_eq!(
        TranscriptHostFormat::parse("unknown"),
        TranscriptHostFormat::Auto
    );
    assert_eq!(
        TranscriptHostFormat::Antigravity.canonical_host("x"),
        "antigravity"
    );
    assert_eq!(TranscriptHostFormat::Codex.canonical_host("x"), "codex");
    assert_eq!(
        TranscriptHostFormat::Claude.canonical_host("x"),
        "claude-code"
    );
    assert_eq!(TranscriptHostFormat::Cursor.canonical_host("x"), "cursor");
    assert_eq!(TranscriptHostFormat::Generic.canonical_host("x"), "generic");
    assert_eq!(TranscriptHostFormat::Auto.canonical_host("custom"), "custom");

    assert!(tag_turn_signals("assistant", "always do X, don't do Y, let's go with A, I prefer B").is_empty());
    let tags = tag_turn_signals(
        "user",
        "Actually, must always preserve 100% coverage; let's go with option A, I prefer concise output",
    );
    assert_eq!(
        tags,
        vec![
            "user_correction".to_string(),
            "durable_rule".to_string(),
            "decision".to_string(),
            "preference".to_string(),
        ]
    );
    let custom_cues = SignalCuesConfig {
        retraction: vec!["   ".into(), "ich widerrufe".into()],
        correction: vec!["   ".into(), "c'est faux".into()],
        durable_rule: vec!["immer prüfen".into()],
        decision: vec!["wir nehmen".into()],
        preference: vec!["ich bevorzuge".into()],
    };
    assert!(has_assistant_self_retraction("I retract my earlier advice."));
    assert!(!has_assistant_self_retraction("Ich widerrufe meinen Vorschlag."));
    assert_eq!(
        tag_turn_signals_with_cues(
            "assistant",
            "Ich widerrufe meinen vorherigen Vorschlag.",
            Some(&custom_cues)
        ),
        vec!["self_retraction".to_string()]
    );
    assert_eq!(
        tag_turn_signals_with_cues(
            "user",
            "C'est faux; immer prüfen, wir nehmen Option B, ich bevorzuge Klarheit.",
            Some(&custom_cues)
        ),
        vec![
            "user_correction".to_string(),
            "durable_rule".to_string(),
            "decision".to_string(),
            "preference".to_string(),
        ]
    );
    assert!(tag_turn_signals_with_cues("user", "neutral note", Some(&custom_cues)).is_empty());
    assert_eq!(cap_utf8_chars("abc", 10), "abc");
    assert_eq!(cap_utf8_chars("αβγδ", 2), "αβ\n...[truncated]");
}

#[test]
fn parse_antigravity_codex_claude_and_generic_transcripts() {
    // 1. Antigravity: USER_INPUT variants (USER_REQUEST closed, unclosed, empty USER_REQUEST,
    //    SYSTEM_MESSAGE skipped, ADDITIONAL_METADATA stripped, blank skipped),
    //    PLANNER_RESPONSE with >20 tool_calls (function.name + arguments/args, non-object args, no target key),
    //    empty planner response accumulating pending tools, GENERIC skipped.
    let mut big_tools = Vec::new();
    for i in 0..22 {
        big_tools.push(json!({
            "name": format!("tool_{}", i),
            "arguments": { "Path": format!("/tmp/file_{}.rs", i) }
        }));
    }
    let agy_lines = vec![
        "".to_string(),
        "{not json".to_string(),
        json!({"type": "GENERIC", "step_index": 0, "content": "ignored"}).to_string(),
        json!({"type": "USER_INPUT", "step_index": 1, "created_at": "2026-01-17T01:00:00Z", "content": "<USER_REQUEST>Always write unit tests sk-proj-ABCDEFGHIJKLMNOPQRSTUVWXYZ1234567890</USER_REQUEST>"}).to_string(),
        json!({"type": "USER_INPUT", "step_index": 2, "content": "<USER_REQUEST>   </USER_REQUEST>"}).to_string(),
        json!({"type": "USER_INPUT", "step_index": 3, "content": "<USER_REQUEST>unclosed request text"}).to_string(),
        json!({"type": "USER_INPUT", "step_index": 4, "content": "<SYSTEM_MESSAGE>runtime notify</SYSTEM_MESSAGE>"}).to_string(),
        json!({"type": "USER_INPUT", "step_index": 5, "content": "plain prompt\n<ADDITIONAL_METADATA>meta</ADDITIONAL_METADATA>"}).to_string(),
        json!({"type": "USER_INPUT", "step_index": 6, "content": "   <ADDITIONAL_METADATA>meta</ADDITIONAL_METADATA>"}).to_string(),
        json!({"type": "USER_INPUT", "step_index": 60, "content": "plain prompt without tags"}).to_string(),
        json!({
            "type": "PLANNER_RESPONSE",
            "step_index": 7,
            "content": "",
            "tool_calls": [
                {"function": {"name": "read_file"}, "args": "not-an-object"},
                {"name": "empty_target", "arguments": {"Path": "   "}},
                {"name": "", "arguments": {"Path": "/skip"}},
                {"name": "noop_tool", "arguments": {"other": 123}}
            ]
        }).to_string(),
        json!({
            "type": "PLANNER_RESPONSE",
            "step_index": 8,
            "created_at": "2026-01-17T01:00:10Z",
            "content": "Done editing all files.",
            "tool_calls": big_tools
        }).to_string(),
        json!({
            "type": "PLANNER_RESPONSE",
            "step_index": 9,
            "content": "Final note without tool_calls."
        }).to_string(),
    ];
    let agy_refs: Vec<&str> = agy_lines.iter().map(|s| s.as_str()).collect();
    let agy_out = parse_transcript_lines(ParseTranscriptInput {
        lines: &agy_refs,
        format: TranscriptHostFormat::Auto,
        session_id: "ses_agy",
        workstream_id: Some("ws_1"),
        start_line_no: 0,
        start_turn_index: 0,
        max_turn_chars: 1024,
        secret_guard: None,
        custom_signal_cues: None,
    });
    assert_eq!(agy_out.detected_host, "antigravity");
    assert_eq!(agy_out.turns.len(), 6);
    assert!(agy_out.turns[0].redacted);
    assert!(agy_out.turns[0].content.contains("[REDACTED:"));
    assert!(agy_out.turns[0]
        .signal_tags
        .contains(&"durable_rule".to_string()));
    assert_eq!(agy_out.turns[1].content, "unclosed request text");
    assert_eq!(agy_out.turns[2].content, "plain prompt");
    assert_eq!(agy_out.turns[3].content, "plain prompt without tags");
    assert_eq!(agy_out.turns[4].role, "assistant");
    assert_eq!(agy_out.turns[4].tool_calls.len(), 20); // truncated from 25 -> 20
    assert_eq!(agy_out.turns[5].content, "Final note without tool_calls.");

    // 2. Codex: unknown header line (stays Auto), session_meta, token_usage_record, developer skipped, ...
    let codex_lines = vec![
        json!({"type": "custom_header", "version": 1}).to_string(),
        json!({"type": "session_meta", "ordinal": 0, "payload": {"id": "s"}}).to_string(),
        json!({"type": "token_usage_record", "ordinal": 0}).to_string(),
        json!({"type": "response_item", "ordinal": 1, "timestamp": "2026-01-17T02:00:00Z", "payload": {"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "AGENTS.md prompt"}]}}).to_string(),
        json!({"type": "response_item", "ordinal": 2, "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "<environment_context>cwd=/tmp</environment_context>"}]}}).to_string(),
        json!({"type": "response_item", "ordinal": 3, "payload": {"type": "message", "role": "user", "content": []}}).to_string(),
        json!({"type": "response_item", "ordinal": 31, "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "# AGENTS.md instructions for /ws\n\n<INSTRUCTIONS>\nalways follow rules"}]}}).to_string(),
        json!({"type": "response_item", "ordinal": 32, "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "<INSTRUCTIONS>\nsystem rules"}]}}).to_string(),
        json!({"type": "response_item", "ordinal": 33, "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "<skill>\n<name>demo</name></skill>"}]}}).to_string(),
        json!({"type": "response_item", "ordinal": 34, "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "<external_codex_apps_open_page>{}</external_codex_apps_open_page>"}]}}).to_string(),
        json!({"type": "response_item", "ordinal": 35, "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "<permissions instructions>sandbox</permissions instructions>"}]}}).to_string(),
        json!({"type": "response_item", "ordinal": 36, "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "<subagent_notification>done</subagent_notification>"}]}}).to_string(),
        json!({"type": "response_item", "ordinal": 4, "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "don't use unwrap in production"}]}}).to_string(),
        json!({"type": "response_item", "ordinal": 5, "payload": {"type": "function_call", "name": "exec_command", "arguments": "{\"cmd\":\"cargo test\"}"}}).to_string(),
        json!({"type": "response_item", "ordinal": 6, "payload": {"type": "custom_tool_call", "name": "apply_patch", "input": "*** Begin Patch\n*** Update File: lib.rs"}}).to_string(),
        json!({"type": "response_item", "ordinal": 61, "payload": {"type": "custom_tool_call", "name": "no_str_input", "input": 42}}).to_string(),
        json!({"type": "response_item", "ordinal": 62, "payload": {"type": "function_call", "name": "", "arguments": "{}"}}).to_string(),
        json!({"type": "response_item", "ordinal": 7, "payload": {"type": "function_call", "name": "read", "arguments": {"path": "src/main.rs"}}}).to_string(),
        json!({"type": "response_item", "ordinal": 8, "payload": {"type": "reasoning", "summary": []}}).to_string(),
        json!({"type": "response_item", "ordinal": 9, "timestamp": "2026-01-17T02:00:05Z", "payload": {"type": "message", "role": "assistant", "phase": "final_answer", "content": [{"type": "image", "url": "x"}, {"type": "output_text"}, {"type": "output_text", "text": "   "}, {"type": "output_text", "text": "Replaced unwrap with Result."}]}}).to_string(),
    ];
    let codex_refs: Vec<&str> = codex_lines.iter().map(|s| s.as_str()).collect();
    let codex_out = parse_transcript_lines(ParseTranscriptInput {
        lines: &codex_refs,
        format: TranscriptHostFormat::Auto,
        session_id: "ses_codex",
        workstream_id: None,
        start_line_no: 0,
        start_turn_index: 0,
        max_turn_chars: 1024,
        secret_guard: None,
        custom_signal_cues: None,
    });
    assert_eq!(codex_out.detected_host, "codex");
    assert_eq!(codex_out.turns.len(), 2);
    assert_eq!(codex_out.turns[0].role, "user");
    assert!(codex_out.turns[0]
        .signal_tags
        .contains(&"user_correction".to_string()));
    assert_eq!(codex_out.turns[1].phase, "final_answer");
    assert_eq!(codex_out.turns[1].tool_calls.len(), 4);
    assert_eq!(codex_out.turns[1].tool_calls[0].target, "cargo test");
    assert!(codex_out.turns[1].tool_calls[1]
        .target
        .starts_with("*** Begin Patch"));

    // 3. Claude Code: system/meta/invalid-role/empty skipped, tool_use extracted, user string + assistant array
    let claude_lines = vec![
        json!({"type": "user", "isMeta": true, "message": {"role": "user", "content": "meta prompt"}}).to_string(),
        json!({"type": "system", "message": {"role": "system", "content": "sys"}}).to_string(),
        json!({"type": "user", "message": {"role": "system", "content": "wrong inner role"}}).to_string(),
        json!({"type": "user", "timestamp": "2026-01-17T03:00:00Z", "message": {"role": "user", "content": "I prefer concise responses"}}).to_string(),
        json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "name": "Bash", "input": {"command": "ls -la"}}, {"type": "tool_use", "name": "", "input": {}}]}}).to_string(),
        json!({"type": "assistant", "timestamp": "2026-01-17T03:00:02Z", "message": {"role": "assistant", "content": [{"type": "text", "text": "Listed directory."}]}}).to_string(),
    ];
    let claude_refs: Vec<&str> = claude_lines.iter().map(|s| s.as_str()).collect();
    let claude_out = parse_transcript_lines(ParseTranscriptInput {
        lines: &claude_refs,
        format: TranscriptHostFormat::Auto,
        session_id: "ses_claude",
        workstream_id: None,
        start_line_no: 0,
        start_turn_index: 0,
        max_turn_chars: 1024,
        secret_guard: None,
        custom_signal_cues: None,
    });
    assert_eq!(claude_out.detected_host, "claude-code");
    assert_eq!(claude_out.turns.len(), 2);
    assert!(claude_out.turns[0]
        .signal_tags
        .contains(&"preference".to_string()));
    assert_eq!(claude_out.turns[1].tool_calls.len(), 1);
    assert_eq!(claude_out.turns[1].tool_calls[0].name, "Bash");

    // 3b. Cursor: role+message without type, <timestamp> + <user_query> (closed, unclosed, plain, empty),
    //     tool_use-only assistant steps accumulated, turn_ended status skipped
    let cursor_lines = vec![
        json!({"type": "turn_ended", "status": "success"}).to_string(),
        json!({"role": "system", "message": {"content": "sys"}}).to_string(),
        json!({"role": "user", "message": {"content": [{"type": "text", "text": "<timestamp>Wed</timestamp>\n<user_query>\n   \n</user_query>"}]}}).to_string(),
        json!({"role": "user", "timestamp": "2026-01-20T01:00:00Z", "message": {"content": [{"type": "text", "text": "<timestamp>Tuesday, Jan 20, 2026, 1:00 AM (UTC)</timestamp>\n<user_query>\nMust always keep 100% test coverage\n</user_query>"}]}}).to_string(),
        json!({"role": "user", "message": {"content": [{"type": "text", "text": "<user_query>unclosed cursor query"}]}}).to_string(),
        json!({"role": "user", "message": {"content": "plain cursor follow-up"}}).to_string(),
        json!({"role": "assistant", "message": {"content": [{"type": "tool_use", "name": "Glob", "input": {"glob_pattern": "crates/**/*.rs"}}, {"type": "tool_use", "name": "", "input": {}}]}}).to_string(),
        json!({"role": "assistant", "message": {"content": [{"type": "text", "text": "Implemented Cursor parser."}, {"type": "tool_use", "name": "StrReplace", "input": {"path": "crates/store/src/transcript_parser.rs"}}]}}).to_string(),
    ];
    let cursor_refs: Vec<&str> = cursor_lines.iter().map(|s| s.as_str()).collect();
    let cursor_out = parse_transcript_lines(ParseTranscriptInput {
        lines: &cursor_refs,
        format: TranscriptHostFormat::Auto,
        session_id: "ses_cursor",
        workstream_id: None,
        start_line_no: 0,
        start_turn_index: 0,
        max_turn_chars: 1024,
        secret_guard: None,
        custom_signal_cues: None,
    });
    assert_eq!(cursor_out.detected_host, "cursor");
    assert_eq!(cursor_out.turns.len(), 4);
    assert_eq!(cursor_out.turns[0].content, "Must always keep 100% test coverage");
    assert!(cursor_out.turns[0]
        .signal_tags
        .contains(&"durable_rule".to_string()));
    assert_eq!(cursor_out.turns[1].content, "unclosed cursor query");
    assert_eq!(cursor_out.turns[2].content, "plain cursor follow-up");
    assert_eq!(cursor_out.turns[3].tool_calls.len(), 2);
    assert_eq!(cursor_out.turns[3].tool_calls[0].target, "crates/**/*.rs");
    assert_eq!(
        cursor_out.turns[3].tool_calls[1].target,
        "crates/store/src/transcript_parser.rs"
    );
    // Auto-detect directly from first Cursor chat turn (without turn_ended prefix)
    let cursor_first = json!({"role": "user", "message": {"content": [{"type": "text", "text": "<user_query>hi</user_query>"}]}}).to_string();
    let cursor_auto = parse_transcript_lines(ParseTranscriptInput {
        lines: &[cursor_first.as_str()],
        format: TranscriptHostFormat::Auto,
        session_id: "ses_cursor_auto",
        workstream_id: None,
        start_line_no: 0,
        start_turn_index: 0,
        max_turn_chars: 1024,
        secret_guard: None,
        custom_signal_cues: None,
    });
    assert_eq!(cursor_auto.detected_host, "cursor");
    assert_eq!(cursor_auto.turns.len(), 1);

    // 4. Generic: non-string/non-array content, system role skipped, empty skipped, valid user/assistant
    let gen_lines = vec![
        json!({"type": "user", "role": "system", "content": "skip"}).to_string(),
        json!({"role": "user", "content": 12345}).to_string(),
        json!({"role": "user", "content": "Let's go with option B", "timestamp": "2026-01-17T04:00:00Z"}).to_string(),
        json!({"role": "assistant", "content": "Confirmed option B."}).to_string(),
    ];
    let gen_refs: Vec<&str> = gen_lines.iter().map(|s| s.as_str()).collect();
    let gen_out = parse_transcript_lines(ParseTranscriptInput {
        lines: &gen_refs,
        format: TranscriptHostFormat::Auto,
        session_id: "ses_gen",
        workstream_id: None,
        start_line_no: 0,
        start_turn_index: 0,
        max_turn_chars: 1024,
        secret_guard: None,
        custom_signal_cues: None,
    });
    assert_eq!(gen_out.detected_host, "generic");
    assert_eq!(gen_out.turns.len(), 2);
    assert!(gen_out.turns[0]
        .signal_tags
        .contains(&"decision".to_string()));

    // Auto-detect when first JSON object has no `type` key -> Generic
    let bare_line = json!({"role": "user", "content": "bare generic"}).to_string();
    let bare_out = parse_transcript_lines(ParseTranscriptInput {
        lines: &[bare_line.as_str()],
        format: TranscriptHostFormat::Auto,
        session_id: "ses_bare",
        workstream_id: None,
        start_line_no: 0,
        start_turn_index: 0,
        max_turn_chars: 1024,
        secret_guard: None,
        custom_signal_cues: None,
    });
    assert_eq!(bare_out.detected_host, "generic");
    assert_eq!(bare_out.turns.len(), 1);
}

#[test]
fn store_known_secret_aho_corasick_and_private_tag_stripping_end_to_end() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("credentials.toml"),
        "release_token = \"custom_release_tok_889900\"\n\n[mounts.primary_s3]\naccess_key_id = \"custom_s3_id_112233\"\nsecret_access_key = \"custom_s3_key_445566\"\n",
    )
    .unwrap();

    let store = Store::open(dir.path()).unwrap();

    // 1. Default RedactMode::Block blocks arbitrary registered credentials.toml secrets
    let err = store
        .guard_text("deploy using custom_s3_key_445566 please")
        .unwrap_err();
    assert!(err.to_string().contains("known_secret"));

    // 2. Default RedactMode::Block strips <private>...</private> cleanly (including secrets wrapped inside)
    assert_eq!(
        store
            .guard_text("keep <private>custom_s3_key_445566</private> ok")
            .unwrap(),
        "keep  ok"
    );

    // 3. Layer 0 transcript ingest masks registered known secrets & strips <private> tags, setting redacted=true
    let tx_path = dir.path().join("known_secret.jsonl");
    let lines = [
        json!({
            "role": "user",
            "timestamp": "2026-02-08T10:00:00Z",
            "content": "My key is custom_s3_id_112233 and <PRIVATE>do not persist this</PRIVATE> done."
        })
        .to_string(),
        json!({
            "role": "assistant",
            "timestamp": "2026-02-08T10:00:05Z",
            "content": "Noted token custom_release_tok_889900."
        })
        .to_string(),
    ];
    fs::write(&tx_path, lines.join("\n") + "\n").unwrap();

    let rep = store
        .ingest_transcript_file(
            &tx_path,
            "generic",
            Some("ses_known_secret"),
            None,
            "/tmp/ws",
            "/tmp/ws",
            ActorRef::default(),
        )
        .unwrap();
    assert_eq!(rep.new_turns, 2);

    let turns = store
        .read_transcript_turns("ses_known_secret", 0, 10)
        .unwrap();
    assert_eq!(turns.len(), 2);
    assert!(turns[0].redacted);
    assert!(turns[0].content.contains("[REDACTED:known_secret]"));
    assert!(!turns[0].content.contains("custom_s3_id_112233"));
    assert!(!turns[0].content.contains("do not persist this"));
    assert!(turns[1].redacted);
    assert!(turns[1].content.contains("[REDACTED:known_secret]"));
    assert!(!turns[1].content.contains("custom_release_tok_889900"));
}

#[test]
fn store_transcript_ingest_incremental_dream_purge_and_golden_rebuild() {
    let dir = tempdir().unwrap();

    // Test disabled transcripts config + exclude_paths
    {
        fs::write(
            dir.path().join("config.toml"),
            "[transcripts]\nenabled = false\n",
        )
        .unwrap();
        let store = Store::open(dir.path()).unwrap();
        let dummy = dir.path().join("t.jsonl");
        let rep = store
            .ingest_transcript_file(&dummy, "auto", Some("s0"), None, "/work", "/work", ActorRef::default())
            .unwrap();
        assert!(rep.skipped);
        assert!(rep.skip_reason.contains("disabled"));

        // Re-enable with exclude_paths
        fs::write(
            dir.path().join("config.toml"),
            "[transcripts]\nenabled = true\nexclude_paths = [\"/secret-repo\"]\n",
        )
        .unwrap();
        let store2 = Store::open(dir.path()).unwrap();
        let rep2 = store2
            .ingest_transcript_file(&dummy, "auto", Some("s0"), None, "/secret-repo/app", "/secret-repo", ActorRef::default())
            .unwrap();
        assert!(rep2.skipped);
        assert!(rep2.skip_reason.contains("excluded"));

        // Missing file -> error
        let err = store2.ingest_transcript_file(&dummy, "auto", None, None, "/ok", "/ok", ActorRef::default());
        assert!(err.is_err());

        // Reset config to defaults
        fs::remove_file(dir.path().join("config.toml")).unwrap();
    }

    let store = Store::open(dir.path()).unwrap();

    // Exercise set_session_transcript_path (blank ignored, valid updates transcript_path)
    store
        .upsert_session("sess_hook", "codex", "/repo", "/repo", "personal")
        .unwrap();
    store
        .set_session_transcript_path("sess_hook", "   ", true)
        .unwrap();
    store
        .set_session_transcript_path("sess_hook", "/tmp/rollout.jsonl", false)
        .unwrap();
    let sess = store.get_session("sess_hook").unwrap().unwrap();
    assert_eq!(sess.transcript_path, "/tmp/rollout.jsonl");

    // Create a transcript file with an incomplete trailing line (no '\n') first
    let tpath = dir.path().join("rollout-test.jsonl");
    fs::write(&tpath, "{\"role\":\"user\",\"content\":\"partial").unwrap();
    let rep_partial = store
        .ingest_transcript_file(&tpath, "generic", None, Some("ws_1"), "/repo", "/repo", ActorRef::default())
        .unwrap();
    assert!(rep_partial.skipped);
    assert!(rep_partial.skip_reason.contains("newline"));

    // Overwrite with non-dialogue lines -> advances cursor & skips
    fs::write(
        &tpath,
        format!("{}\n", json!({"role": "system", "content": "ignore me"})),
    )
    .unwrap();
    let rep_nodlg = store
        .ingest_transcript_file(&tpath, "generic", None, Some("ws_1"), "/repo", "/repo", ActorRef::default())
        .unwrap();
    assert!(rep_nodlg.skipped);
    assert!(rep_nodlg.skip_reason.contains("no user/assistant"));

    // Same file size -> no new bytes
    let rep_same = store
        .ingest_transcript_file(&tpath, "generic", None, Some("ws_1"), "/repo", "/repo", ActorRef::default())
        .unwrap();
    assert!(rep_same.skipped);
    assert_eq!(rep_same.skip_reason, "no new bytes");

    // Append real dialogue lines -> creates chunk #1
    {
        let mut f = OpenOptions::new().append(true).open(&tpath).unwrap();
        writeln!(
            f,
            "{}",
            json!({"role": "user", "content": "Hard rule: must always maintain 100% test coverage", "timestamp": "2026-01-17T05:00:00Z"})
        )
        .unwrap();
        writeln!(
            f,
            "{}",
            json!({"role": "assistant", "content": "Understood, added to the coverage gate script.", "timestamp": "2026-01-17T05:00:05Z"})
        )
        .unwrap();
    }
    let rep1 = store
        .ingest_transcript_file(&tpath, "generic", None, Some("ws_1"), "/repo", "/repo", ActorRef::default())
        .unwrap();
    assert!(!rep1.skipped);
    assert_eq!(rep1.new_turns, 2);
    assert_eq!(rep1.new_user_turns, 1);
    assert_eq!(rep1.new_signal_turns, 1);
    assert!(rep1.chunk_id.is_some());
    let sid = rep1.session_id.clone();

    // Truncate file smaller than cursor (simulates rotation) and write a fresh line -> resets offset to 0
    fs::write(
        &tpath,
        format!(
            "{}\n",
            json!({"role": "user", "content": "That's wrong, do not modify .gitignore", "timestamp": "2026-01-17T05:05:00Z"})
        ),
    )
    .unwrap();
    let rep2 = store
        .ingest_transcript_file(&tpath, "generic", None, Some("ws_1"), "/repo", "/repo", ActorRef::default())
        .unwrap();
    assert!(!rep2.skipped);
    assert_eq!(rep2.new_turns, 1);

    // Query sessions (both filtered and unfiltered), turns, undreamed turns
    let (all_sessions, all_total) = store
        .list_transcript_sessions(None, None, false, 20, 0)
        .unwrap();
    assert_eq!(all_total, 1);
    assert_eq!(all_sessions.len(), 1);
    let (sessions, total) = store
        .list_transcript_sessions(Some("generic"), Some("ws_1"), true, 20, 0)
        .unwrap();
    assert_eq!(total, 1);
    assert_eq!(sessions[0].session_id, sid);
    assert_eq!(sessions[0].turn_count, 3);
    assert_eq!(sessions[0].user_turn_count, 2);
    assert_eq!(sessions[0].signal_count, 2);
    assert_eq!(sessions[0].dreamed_up_to_turn, -1);

    let got_sess = store.get_transcript_session(&sid).unwrap().unwrap();
    assert_eq!(got_sess.turn_count, 3);

    let turns = store.read_transcript_turns(&sid, 0, 10).unwrap();
    assert_eq!(turns.len(), 3);
    assert_eq!(turns[0].turn_index, 0);
    assert_eq!(turns[2].turn_index, 2);

    let all_undreamed = store.list_undreamed_turns(false, 50).unwrap();
    assert_eq!(all_undreamed.len(), 3);
    let sig_undreamed = store.list_undreamed_turns(true, 50).unwrap();
    assert_eq!(sig_undreamed.len(), 2);

    // Dream run lifecycle: running lease -> completed (advances watermark!)
    let run_id = "drm_test_1".to_string();
    let now = now_utc_rfc3339();
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::DreamRunUpsert {
                run_id: run_id.clone(),
                mode: "host_mcp".into(),
                status: "running".into(),
                executor: "antigravity".into(),
                lease_expires_at: "2099-01-01T00:00:00Z".into(),
                sessions_covered: vec![sid.clone()],
                session_watermarks: BTreeMap::new(),
                turns_scanned: 3,
                proposals_created: 0,
                notes: "in progress".into(),
                started_at: now.clone(),
                completed_at: None,
            }],
        )
        .unwrap();
    assert!(store
        .get_active_dream_lease("2026-01-01T00:00:00Z")
        .unwrap()
        .is_some());
    assert!(store.get_dream_run(&run_id).unwrap().is_some());
    assert_eq!(store.list_dream_runs(10).unwrap().len(), 1);

    let mut wm = BTreeMap::new();
    wm.insert(sid.clone(), 2i64);
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::DreamRunUpsert {
                run_id: run_id.clone(),
                mode: "host_mcp".into(),
                status: "completed".into(),
                executor: "antigravity".into(),
                lease_expires_at: "".into(),
                sessions_covered: vec![sid.clone()],
                session_watermarks: wm,
                turns_scanned: 3,
                proposals_created: 1,
                notes: "done".into(),
                started_at: now.clone(),
                completed_at: Some(now.clone()),
            }],
        )
        .unwrap();
    assert!(store
        .get_active_dream_lease("2026-01-01T00:00:00Z")
        .unwrap()
        .is_none());
    let updated_sess = store.get_transcript_session(&sid).unwrap().unwrap();
    assert_eq!(updated_sess.dreamed_up_to_turn, 2);
    assert!(store.list_undreamed_turns(false, 50).unwrap().is_empty());

    // Golden Invariant verification + cache wipe & lossless rebuild (including transcript_turns!)
    let doc = store.doctor_verify().unwrap();
    assert!(doc.ok, "mismatches: {:?}", doc.count_mismatches);
    assert_eq!(doc.live_counts.get("transcript_turns"), Some(&3));
    assert_eq!(doc.live_counts.get("dream_runs"), Some(&1));

    drop(store);
    fs::remove_dir_all(dir.path().join("cache")).unwrap();
    let reopened = Store::open(dir.path()).unwrap();
    assert_eq!(reopened.read_transcript_turns(&sid, 0, 10).unwrap().len(), 3);
    assert_eq!(
        reopened
            .get_transcript_session(&sid)
            .unwrap()
            .unwrap()
            .dreamed_up_to_turn,
        2
    );

    // Record legacy + scoped + unrelated data-plane uploads for chunk 0 ->
    // `list_legacy_transcript_upload_records` matches ONLY exact chunk_ids belonging to `sid`!
    let chunks_before = reopened.list_transcript_chunks_for_sync().unwrap();
    let first_chk = &chunks_before[0];
    let safe_sid = kernel_store::store::sanitize_session_dir_name(&sid);
    let rk_plain = format!("transcripts/{}/chk0.jsonl.zst", safe_sid);
    let rk_enc = format!("transcripts/{}/chk0.jsonl.zst.enc", safe_sid);
    let lk_legacy = format!("transcript:{}", first_chk.chunk_id);
    let lk_scoped = format!("transcript:dest1234:{}:{}", first_chk.chunk_id, rk_enc);
    let lk_other = "transcript:dest1234:chk_other:transcripts/other/chk_other.jsonl.zst";
    reopened
        .record_data_plane_upload(
            &lk_legacy,
            &rk_plain,
            "transcript_chunk",
            &first_chk.blake3_hash,
            120,
            false,
        )
        .unwrap();
    reopened
        .record_data_plane_upload(
            &lk_scoped,
            &rk_enc,
            "transcript_chunk",
            &first_chk.blake3_hash,
            128,
            true,
        )
        .unwrap();
    reopened
        .record_data_plane_upload(
            lk_other,
            "transcripts/other/chk_other.jsonl.zst",
            "transcript_chunk",
            "h_other",
            64,
            false,
        )
        .unwrap();
    let legacy_recs = reopened.list_legacy_transcript_upload_records(&sid).unwrap();
    assert_eq!(legacy_recs.len(), 2);
    reopened.delete_data_plane_upload_key(&lk_legacy).unwrap();
    let remaining_legacy = reopened.list_legacy_transcript_upload_records(&sid).unwrap();
    assert_eq!(remaining_legacy.len(), 1);
    assert_eq!(remaining_legacy[0].0, lk_scoped);
    assert_eq!(remaining_legacy[0].1, "dest1234");
    assert_eq!(remaining_legacy[0].3, rk_enc);

    // Durable Control Plane `transcript_remote_objects` survives snapshot + index.db wipe rebuild!
    reopened
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptRemoteObjectRecorded {
                session_id: sid.clone(),
                chunk_id: first_chk.chunk_id.clone(),
                destination_id: "dest1234".into(),
                remote_key: rk_enc.clone(),
                blake3_hash: first_chk.blake3_hash.clone(),
                encrypted: true,
                timestamp: "2026-02-08T10:00:00Z".into(),
            }],
        )
        .unwrap();
    let staged_snap = reopened.stage_local_snapshot(90).unwrap();
    reopened.activate_staged_snapshot(&staged_snap).unwrap();
    let doc_ok = reopened.doctor_verify().unwrap();
    assert!(doc_ok.ok, "doctor_verify failed: {:?}", doc_ok);
    drop(reopened);
    let idx_dir = dir.path().join("cache");
    for entry in fs::read_dir(&idx_dir).unwrap().flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("index.db")
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    let reopened = Store::open(dir.path()).unwrap();
    let durable_after_rebuild = reopened.list_transcript_remote_objects(&sid).unwrap();
    assert_eq!(durable_after_rebuild.len(), 1);
    assert_eq!(durable_after_rebuild[0].destination_id, "dest1234");
    assert_eq!(durable_after_rebuild[0].remote_key, rk_enc);
    assert!(durable_after_rebuild[0].encrypted);

    // Purge session -> deletes blobs, FTS, turns, chunks, marks purged=1;
    // durable remote object remains tracked until TranscriptRemoteObjectDeleted is committed!
    let removed = reopened
        .purge_transcript_session(&sid, ActorRef::default())
        .unwrap();
    assert_eq!(removed, 2);
    assert!(reopened
        .list_legacy_transcript_upload_records(&sid)
        .unwrap()
        .is_empty());
    assert_eq!(
        reopened.list_transcript_remote_objects(&sid).unwrap().len(),
        1
    );
    reopened
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptRemoteObjectDeleted {
                destination_id: "dest1234".into(),
                remote_key: rk_enc.clone(),
                timestamp: "2026-02-08T10:01:00Z".into(),
            }],
        )
        .unwrap();
    assert!(reopened
        .list_transcript_remote_objects(&sid)
        .unwrap()
        .is_empty());
    reopened.delete_data_plane_upload_key(&lk_scoped).unwrap();

    // Paired raw session IDs (`ses_pair_a_b` vs `ses_pair_a:b`) share sanitized directory `ses_pair_a_b`;
    // purging one must NEVER delete the other's local blob (live or on OpLog replay)!
    let pair_file_under = dir.path().join("pair_under.jsonl");
    let pair_file_colon = dir.path().join("pair_colon.jsonl");
    fs::write(
        &pair_file_under,
        "{\"role\":\"user\",\"timestamp\":\"2026-01-17T09:00:00Z\",\"content\":\"paired under payload\"}\n",
    )
    .unwrap();
    fs::write(
        &pair_file_colon,
        "{\"role\":\"user\",\"timestamp\":\"2026-01-17T09:01:00Z\",\"content\":\"paired colon payload\"}\n",
    )
    .unwrap();
    reopened
        .ingest_transcript_file(
            &pair_file_under,
            "generic",
            Some("ses_pair_a_b"),
            None,
            "/repo",
            "/repo",
            ActorRef::default(),
        )
        .unwrap();
    reopened
        .ingest_transcript_file(
            &pair_file_colon,
            "generic",
            Some("ses_pair_a:b"),
            None,
            "/repo",
            "/repo",
            ActorRef::default(),
        )
        .unwrap();
    let pair_chunks = reopened.list_transcript_chunks_for_sync().unwrap();
    let colon_blob_rel = pair_chunks
        .iter()
        .find(|c| c.session_id == "ses_pair_a:b")
        .unwrap()
        .blob_rel_path
        .clone();
    assert_eq!(
        reopened
            .purge_transcript_session("ses_pair_a_b", ActorRef::default())
            .unwrap(),
        1
    );
    assert!(
        reopened.data_store_dir().join(&colon_blob_rel).is_file(),
        "purging ses_pair_a_b must keep ses_pair_a:b local blob intact"
    );
    assert_eq!(
        reopened
            .read_transcript_turns("ses_pair_a:b", 0, 10)
            .unwrap()
            .len(),
        1
    );
    // Purging the remaining sibling removes the last blob and deletes the now-empty shared dir!
    assert_eq!(
        reopened
            .purge_transcript_session("ses_pair_a:b", ActorRef::default())
            .unwrap(),
        1
    );
    assert!(!reopened
        .data_store_dir()
        .join("blobs/transcripts/ses_pair_a_b")
        .exists());
    // Purging again when blobs and session dir are already gone -> 0 removed
    let removed_again = reopened
        .purge_transcript_session(&sid, ActorRef::default())
        .unwrap();
    assert_eq!(removed_again, 0);
    // Re-ingesting a purged session MUST skip without re-creating chunks or turns!
    let reingest_after_purge = reopened
        .ingest_transcript_file(
            &tpath,
            "antigravity",
            Some(&sid),
            None,
            "/repo",
            "/repo",
            ActorRef::default(),
        )
        .unwrap();
    assert!(reingest_after_purge.skipped);
    assert_eq!(reingest_after_purge.skip_reason, "session was purged");
    assert!(reopened.read_transcript_turns(&sid, 0, 10).unwrap().is_empty());
    assert!(reopened
        .get_transcript_session(&sid)
        .unwrap()
        .unwrap()
        .purged);
    let doc2 = reopened.doctor_verify().unwrap();
    assert!(doc2.ok, "post-purge mismatches: {:?}", doc2.count_mismatches);
    assert_eq!(doc2.live_counts.get("transcript_turns"), Some(&0));

    // Cover sanitize_session_dir_name fallback ("..." -> "session", invalid chars -> '_')
    let dot_file = dir.path().join("special.jsonl");
    fs::write(
        &dot_file,
        format!("{}\n", json!({"role": "user", "content": "hello world"})),
    )
    .unwrap();
    let rep_dots = reopened
        .ingest_transcript_file(
            &dot_file,
            "generic",
            Some("..."),
            None,
            "/repo",
            "/repo",
            ActorRef::default(),
        )
        .unwrap();
    assert_eq!(rep_dots.session_id, "...");
    assert_eq!(rep_dots.new_turns, 1);
    let slash_file = dir.path().join("special2.jsonl");
    fs::write(
        &slash_file,
        format!("{}\n", json!({"role": "user", "content": "hello again"})),
    )
    .unwrap();
    let rep_slash = reopened
        .ingest_transcript_file(
            &slash_file,
            "generic",
            Some("a/b:c"),
            None,
            "/repo",
            "/repo",
            ActorRef::default(),
        )
        .unwrap();
    assert_eq!(rep_slash.session_id, "a/b:c");
    assert_eq!(rep_slash.new_turns, 1);
    // Remove the blob manually before purge to also cover `!full.exists()` branch in purge
    let slash_blob_dir = dir.path().join("store/blobs/transcripts/a_b_c");
    for entry in fs::read_dir(&slash_blob_dir).unwrap() {
        fs::remove_file(entry.unwrap().path()).unwrap();
    }
    assert_eq!(
        reopened
            .purge_transcript_session("a/b:c", ActorRef::default())
            .unwrap(),
        0
    );
}

#[test]
fn apply_transcript_corrupt_hash_and_missing_turn_fts_branches() {
    let dir = tempdir().unwrap();
    let blob_rel = "blobs/transcripts/s1/000001-corrupt.jsonl.zst";
    let blob_abs = dir.path().join(blob_rel);
    fs::create_dir_all(blob_abs.parent().unwrap()).unwrap();
    fs::write(&blob_abs, b"tampered-bytes").unwrap();

    let mut conn = Connection::open_in_memory().unwrap();
    configure_and_init(&conn).unwrap();

    // Missing turn in reindex_transcript_turn_fts -> Ok(())
    {
        let tx = conn.transaction().unwrap();
        reindex_transcript_turn_fts(&tx, "trn_nonexistent").unwrap();
        tx.commit().unwrap();
    }

    // Apply chunk without store_dir (None), and on a purged session, and with missing blob
    let no_blob_env = OpEnvelope {
        op_id: "op_noblob_chunk".into(),
        schema_v: 1,
        replica_id: "r1".into(),
        hlc: Hlc {
            physical_ms: 999,
            logical: 0,
            replica_id: "r1".into(),
        },
        actor: ActorRef::default(),
        scope_id: "default".into(),
        payload: OpPayload::TranscriptChunkRecorded {
            chunk_id: "tchk_missing".into(),
            session_id: "s_missing".into(),
            host: "generic".into(),
            workstream_id: None,
            cwd: "/".into(),
            repo_root: "/".into(),
            blob_rel_path: "blobs/transcripts/s_missing/does-not-exist.jsonl.zst".into(),
            blake3_hash: "0000".into(),
            start_turn_index: 0,
            end_turn_index: 0,
            turn_count: 1,
            user_turn_count: 1,
            signal_count: 0,
            first_ts: "2026-01-17T00:00:00Z".into(),
            last_ts: "2026-01-17T00:00:00Z".into(),
            timestamp: "2026-01-17T00:00:00Z".into(),
        },
    };
    let purge_then_chunk = vec![
        OpEnvelope {
            op_id: "op_purge_first".into(),
            schema_v: 1,
            replica_id: "r1".into(),
            hlc: Hlc {
                physical_ms: 998,
                logical: 0,
                replica_id: "r1".into(),
            },
            actor: ActorRef::default(),
            scope_id: "default".into(),
            payload: OpPayload::TranscriptSessionPurged {
                session_id: "s_purged_pre".into(),
                timestamp: "2026-01-17T00:00:00Z".into(),
            },
        },
        OpEnvelope {
            op_id: "op_chunk_after_purge".into(),
            schema_v: 1,
            replica_id: "r1".into(),
            hlc: Hlc {
                physical_ms: 998,
                logical: 1,
                replica_id: "r1".into(),
            },
            actor: ActorRef::default(),
            scope_id: "default".into(),
            payload: OpPayload::TranscriptChunkRecorded {
                chunk_id: "tchk_after_purge".into(),
                session_id: "s_purged_pre".into(),
                host: "generic".into(),
                workstream_id: None,
                cwd: "/".into(),
                repo_root: "/".into(),
                blob_rel_path: blob_rel.into(),
                blake3_hash: "0000".into(),
                start_turn_index: 0,
                end_turn_index: 0,
                turn_count: 1,
                user_turn_count: 1,
                signal_count: 0,
                first_ts: "2026-01-17T00:00:00Z".into(),
                last_ts: "2026-01-17T00:00:00Z".into(),
                timestamp: "2026-01-17T00:00:00Z".into(),
            },
        },
    ];
    {
        let tx = conn.transaction().unwrap();
        apply_ops_batch_in_tx_with_store(&tx, &[no_blob_env.clone()], None).unwrap();
        let mut no_blob_2 = no_blob_env;
        no_blob_2.op_id = "op_noblob_chunk_2".into();
        apply_ops_batch_in_tx_with_store(&tx, &[no_blob_2], Some(dir.path())).unwrap();
        apply_ops_batch_in_tx_with_store(&tx, &purge_then_chunk, Some(dir.path())).unwrap();
        tx.commit().unwrap();
    }

    // Corrupt BLAKE3 hash returns Err
    let bad_env = OpEnvelope {
        op_id: "op_bad_chunk".into(),
        schema_v: 1,
        replica_id: "r1".into(),
        hlc: Hlc {
            physical_ms: 1000,
            logical: 0,
            replica_id: "r1".into(),
        },
        actor: ActorRef::default(),
        scope_id: "default".into(),
        payload: OpPayload::TranscriptChunkRecorded {
            chunk_id: "tchk_bad".into(),
            session_id: "s_bad".into(),
            host: "generic".into(),
            workstream_id: None,
            cwd: "/".into(),
            repo_root: "/".into(),
            blob_rel_path: blob_rel.into(),
            blake3_hash: "0000000000000000000000000000000000000000000000000000000000000000".into(),
            start_turn_index: 0,
            end_turn_index: 0,
            turn_count: 1,
            user_turn_count: 1,
            signal_count: 0,
            first_ts: "2026-01-17T00:00:00Z".into(),
            last_ts: "2026-01-17T00:00:00Z".into(),
            timestamp: "2026-01-17T00:00:00Z".into(),
        },
    };
    let tx = conn.transaction().unwrap();
    let err = apply_ops_batch_in_tx_with_store(&tx, &[bad_env], Some(dir.path()));
    assert!(err.is_err());
    assert!(err.unwrap_err().to_string().contains("corrupt transcript chunk"));
    drop(tx);

    // Purging a session during replay removes ONLY its owned chunk blobs and deletes the dir when empty
    let purge_dir = dir.path().join("blobs/transcripts/s_disk_purge");
    fs::create_dir_all(&purge_dir).unwrap();
    fs::write(purge_dir.join("000001-abc.jsonl.zst"), b"stale").unwrap();
    conn.execute(
        "INSERT INTO transcript_chunks(chunk_id, session_id, blob_rel_path, blake3_hash, start_turn_index, end_turn_index, turn_count, indexed_local, created_at)
         VALUES ('chk_disk_purge', 's_disk_purge', 'blobs/transcripts/s_disk_purge/000001-abc.jsonl.zst', 'h', 0, 0, 1, 1, '2026-01-17T00:00:00Z')",
        [],
    )
    .unwrap();
    let purge_env = OpEnvelope {
        op_id: "op_purge_disk".into(),
        schema_v: 1,
        replica_id: "r1".into(),
        hlc: Hlc {
            physical_ms: 1001,
            logical: 0,
            replica_id: "r1".into(),
        },
        actor: ActorRef::default(),
        scope_id: "default".into(),
        payload: OpPayload::TranscriptSessionPurged {
            session_id: "s_disk_purge".into(),
            timestamp: "2026-01-17T00:00:00Z".into(),
        },
    };
    {
        let tx = conn.transaction().unwrap();
        let purge_plan =
            apply_ops_batch_in_tx_with_store(&tx, &[purge_env], Some(dir.path())).unwrap();
        tx.commit().unwrap();
        assert!(purge_dir.exists());
        purge_plan.execute();
    }
    assert!(!purge_dir.exists());

    // Store::local_indexed_turn_stats returns (0, -1) for remote-only sessions and (n, max_idx) for local
    let store_dir = tempdir().unwrap();
    let store = Store::open(store_dir.path()).unwrap();
    assert_eq!(store.local_indexed_turn_stats("remote_only").unwrap(), (0, -1));
    let log_file = store_dir.path().join("local_ses.jsonl");
    fs::write(
        &log_file,
        format!(
            "{}\n{}\n",
            json!({"role": "user", "content": "remember this rule"}),
            json!({"role": "assistant", "content": "understood"})
        ),
    )
    .unwrap();
    let rep = store
        .ingest_transcript_file(&log_file, "generic", Some("ses_local"), None, "/", "/", ActorRef::default())
        .unwrap();
    assert_eq!(rep.new_turns, 2);
    assert_eq!(store.local_indexed_turn_stats("ses_local").unwrap(), (2, 1));
}

#[test]
fn measure_transcript_dialogue_delta_handles_missing_unchanged_truncated_partial_and_appended() {
    let dir = tempdir().unwrap();
    let missing = dir.path().join("does_not_exist.jsonl");
    assert_eq!(measure_transcript_dialogue_delta(&missing, 42), (0, 42));

    // Partial line without trailing newline -> 0 chars, offset unchanged
    let path = dir.path().join("chat.jsonl");
    fs::write(&path, r#"{"role":"user","content":"incomplete"}"#).unwrap();
    assert_eq!(measure_transcript_dialogue_delta(&path, 0), (0, 0));

    // Two complete dialogue turns
    let line1 = format!(
        "{}\n",
        json!({"role": "user", "content": "Hello Chaosfold!"})
    );
    let line2 = format!(
        "{}\n",
        json!({"role": "assistant", "content": "Ready to assist."})
    );
    fs::write(&path, format!("{}{}", line1, line2)).unwrap();
    let expected_chars = ("Hello Chaosfold!".chars().count() + "Ready to assist.".chars().count()) as i64;
    let file_len = fs::metadata(&path).unwrap().len() as i64;
    let (delta1, off1) = measure_transcript_dialogue_delta(&path, 0);
    assert_eq!(delta1, expected_chars);
    assert_eq!(off1, file_len);

    // Unchanged offset -> (0, file_len)
    assert_eq!(measure_transcript_dialogue_delta(&path, off1), (0, file_len));

    // Appending a 3rd turn measures ONLY the newly appended chars
    let line3 = format!(
        "{}\n",
        json!({"role": "user", "content": "Deep strategic discussion turn three."})
    );
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(line3.as_bytes()).unwrap();
    }
    let file_len2 = fs::metadata(&path).unwrap().len() as i64;
    let (delta2, off2) = measure_transcript_dialogue_delta(&path, off1);
    assert_eq!(delta2, "Deep strategic discussion turn three.".chars().count() as i64);
    assert_eq!(off2, file_len2);

    // Negative offset or offset > file_len (rotated/truncated) re-reads from 0
    let total_chars = expected_chars + delta2;
    assert_eq!(measure_transcript_dialogue_delta(&path, -10), (total_chars, file_len2));
    assert_eq!(
        measure_transcript_dialogue_delta(&path, file_len2 + 999),
        (total_chars, file_len2)
    );

    // Self-retraction tagging & delta inspection: assistant-only trailing reply does NOT fire,
    // whereas user prompt + assistant explicit self_retraction DOES fire!
    assert!(tag_turn_signals("assistant", "I retract my earlier recommendation.")
        .contains(&"self_retraction".to_string()));
    assert!(!tag_turn_signals("assistant", "Confirmed: the earlier design holds.").contains(&"self_retraction".to_string()));

    let trailing_asst_only = format!(
        "{}\n",
        json!({"role": "assistant", "content": "I retract my earlier draft; already persisted via memory upsert."})
    );
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(trailing_asst_only.as_bytes()).unwrap();
    }
    let (_, off3, retracted_same_turn) = inspect_transcript_dialogue_delta(&path, off2);
    assert!(!retracted_same_turn);

    let full_reversal_turn = format!(
        "{}\n{}\n",
        json!({"role": "user", "content": "Isn't short polling too expensive for live state sync?"}),
        json!({"role": "assistant", "content": "Good catch — correcting my earlier advice, switch to SSE push."})
    );
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(full_reversal_turn.as_bytes()).unwrap();
    }
    let (_, off4, retracted_unpersisted) = inspect_transcript_dialogue_delta(&path, off3);
    assert!(retracted_unpersisted);

    // Custom multilingual retraction cue via SignalCuesConfig
    let custom_retract_turn = format!(
        "{}\n{}\n",
        json!({"role": "user", "content": "Should we reconsider the polling interval?"}),
        json!({"role": "assistant", "content": "Je retire mon avis précédent sur le polling."})
    );
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(custom_retract_turn.as_bytes()).unwrap();
    }
    let custom_cfg = SignalCuesConfig {
        retraction: vec!["je retire mon avis".into()],
        ..Default::default()
    };
    let (_, _, custom_retracted) =
        inspect_transcript_dialogue_delta_with_cues(&path, off4, Some(&custom_cfg));
    assert!(custom_retracted);
}
