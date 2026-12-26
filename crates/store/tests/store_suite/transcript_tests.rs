use kernel_core::ops::ActorRef;
use kernel_core::config::SignalCuesConfig;
use kernel_store::transcript_parser::{
    cap_utf8_chars, has_assistant_self_retraction,
    parse_transcript_lines, tag_turn_signals, tag_turn_signals_with_cues, ParseTranscriptInput,
    TranscriptHostFormat,
};
use kernel_store::Store;
use serde_json::json;
use std::fs::{self};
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
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tx_path, host_hint: "generic", session_id_override: Some("ses_known_secret"), workstream_id: None, cwd: "/tmp/ws", repo_root: "/tmp/ws", actor: ActorRef::default() })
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

