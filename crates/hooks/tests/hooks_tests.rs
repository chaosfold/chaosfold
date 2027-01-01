use kernel_hooks::*;
use serde_json::json;

#[test]
fn parses_all_three_host_payloads() {
    let claude = parse_host_hook_stdin(
        HostKind::Claude,
        HookEventKind::PostToolUse,
        r#"{"session_id":"c-1","cwd":"/ws/a","tool_name":"Edit","tool_input":{"file_path":"src/main.rs"}}"#,
    );
    assert_eq!(claude.session_id, "c-1");
    assert_eq!(claude.touched_target.as_deref(), Some("src/main.rs"));

    let codex = parse_host_hook_stdin(
        HostKind::Codex,
        HookEventKind::Stop,
        r#"{"thread-id":"t-9","cwd":"/ws/b","stop_hook_active":true}"#,
    );
    assert_eq!(codex.session_id, "t-9");
    assert_eq!(codex.cwd, "/ws/b");
    assert!(codex.suppress_stop_nudge);

    let agy_start = parse_host_hook_stdin(
        HostKind::Antigravity,
        HookEventKind::SessionStart,
        r#"{"conversationId":"agy-42","workspacePaths":["/ws/c"],"transcriptPath":"/tmp/t.jsonl"}"#,
    );
    assert_eq!(agy_start.session_id, "agy-42");
    assert_eq!(agy_start.cwd, "/ws/c");
    assert_eq!(agy_start.transcript_path.as_deref(), Some("/tmp/t.jsonl"));

    let agy_no_proj = parse_host_hook_stdin(
        HostKind::Antigravity,
        HookEventKind::SessionStart,
        r#"{"conversationId":"agy-np-1","workspacePaths":[]}"#,
    );
    assert_eq!(agy_no_proj.cwd, "");
    assert_eq!(
        resolve_hook_cwd(
            HostKind::Antigravity,
            &json!({"workspacePaths": ["  ", ""]}),
            "/Users/u/workspace/real"
        ),
        ""
    );
    assert_eq!(
        resolve_hook_cwd(
            HostKind::Antigravity,
            &json!({}),
            "/Users/u/.gemini/config/plugins/chaosfold"
        ),
        ""
    );
    assert_eq!(
        resolve_hook_cwd(
            HostKind::Claude,
            &json!({}),
            "/Users/u/.claude/plugins/chaosfold"
        ),
        ""
    );
    assert_eq!(
        resolve_hook_cwd(
            HostKind::Codex,
            &json!({}),
            "/Users/u/.codex/plugins/chaosfold"
        ),
        ""
    );
    assert_eq!(
        resolve_hook_cwd(
            HostKind::Cursor,
            &json!({}),
            "/Users/u/.cursor/plugins/chaosfold"
        ),
        ""
    );
    assert_eq!(
        resolve_hook_cwd(
            HostKind::Cursor,
            &json!({"workspace_roots": []}),
            "/Users/u/workspace/real"
        ),
        ""
    );
    // S6_18: Explicit empty workspace_roots / workspacePaths MUST take precedence over payload cwd
    assert_eq!(
        resolve_hook_cwd(
            HostKind::Cursor,
            &json!({"workspace_roots": [], "cwd": "/Users/u/workspace/real"}),
            "/Users/u/workspace/real"
        ),
        ""
    );
    assert_eq!(
        resolve_hook_cwd(
            HostKind::Antigravity,
            &json!({"workspacePaths": [], "cwd": "/Users/u/workspace/real"}),
            "/Users/u/workspace/real"
        ),
        ""
    );
    assert_eq!(
        resolve_hook_cwd(
            HostKind::Cursor,
            &json!({"workspace_roots": ["  "], "working_directory": "/Users/u/workspace/real"}),
            "/Users/u/workspace/real"
        ),
        ""
    );
    assert_eq!(
        resolve_hook_cwd(
            HostKind::Cursor,
            &json!({"workspace_roots": ["/ws/cur"]}),
            "/Users/u/workspace/real"
        ),
        "/ws/cur"
    );
    assert_eq!(
        resolve_hook_cwd(
            HostKind::Cursor,
            &json!({"cwd": "/ws/cur-fallback"}),
            "/Users/u/workspace/real"
        ),
        "/ws/cur-fallback"
    );
    assert_eq!(
        resolve_hook_cwd(HostKind::Antigravity, &json!({}), "/Users/u/workspace/real"),
        "/Users/u/workspace/real"
    );

    let agy_tool = parse_host_hook_stdin(
        HostKind::Antigravity,
        HookEventKind::PostToolUse,
        r#"{"conversationId":"agy-42","cwd":"/ws/c","toolCall":{"name":"edit_file","args":{"Path":"/ws/c/lib.rs"}}}"#,
    );
    assert_eq!(agy_tool.tool_name.as_deref(), Some("edit_file"));
    assert_eq!(agy_tool.touched_target.as_deref(), Some("/ws/c/lib.rs"));

    let agy_out = format_host_hook_stdout(
        HostKind::Antigravity,
        HookEventKind::SessionStart,
        &HookDaemonDecision {
            inject_context: Some("hello".into()),
            reminder: None,
            touched_count: 0,
        },
    );
    assert_eq!(
        agy_out["injectSteps"][0]["systemMessage"]["systemMessage"],
        "hello"
    );
}

#[test]
fn covers_all_host_event_parsers_fallbacks_and_formatters() {
    assert_eq!(HostKind::parse("claude").unwrap(), HostKind::Claude);
    assert_eq!(HostKind::parse("claude-code").unwrap(), HostKind::Claude);
    assert_eq!(HostKind::parse("claudecode").unwrap(), HostKind::Claude);
    assert_eq!(HostKind::parse("codex").unwrap(), HostKind::Codex);
    assert_eq!(HostKind::parse("codex-cli").unwrap(), HostKind::Codex);
    assert_eq!(HostKind::parse("antigravity").unwrap(), HostKind::Antigravity);
    assert_eq!(HostKind::parse("agy").unwrap(), HostKind::Antigravity);
    assert_eq!(HostKind::parse("cursor").unwrap(), HostKind::Cursor);
    assert_eq!(HostKind::parse("cursor-ide").unwrap(), HostKind::Cursor);
    assert_eq!(HostKind::parse("cursor-agent").unwrap(), HostKind::Cursor);
    assert!(HostKind::parse("unknown").is_err());

    assert_eq!(HostKind::Claude.client_name(), "claude-code");
    assert_eq!(HostKind::Codex.client_name(), "codex");
    assert_eq!(HostKind::Antigravity.client_name(), "antigravity");
    assert_eq!(HostKind::Cursor.client_name(), "cursor");

    assert_eq!(HookEventKind::parse("session_start").unwrap(), HookEventKind::SessionStart);
    assert_eq!(HookEventKind::parse("SessionStart").unwrap(), HookEventKind::SessionStart);
    assert_eq!(
        HookEventKind::parse("user-prompt-submit").unwrap(),
        HookEventKind::UserPromptSubmit
    );
    assert_eq!(
        HookEventKind::parse("beforeSubmitPrompt").unwrap(),
        HookEventKind::UserPromptSubmit
    );
    assert_eq!(HookEventKind::parse("PreInvocation").unwrap(), HookEventKind::PreInvocation);
    assert_eq!(HookEventKind::parse("pre-invocation").unwrap(), HookEventKind::PreInvocation);
    assert_eq!(HookEventKind::parse("PostToolUse").unwrap(), HookEventKind::PostToolUse);
    assert_eq!(HookEventKind::parse("after_tool").unwrap(), HookEventKind::PostToolUse);
    assert_eq!(HookEventKind::parse("stop").unwrap(), HookEventKind::Stop);
    assert_eq!(HookEventKind::parse("session_end").unwrap(), HookEventKind::Stop);
    assert_eq!(HookEventKind::parse("agent_turn_complete").unwrap(), HookEventKind::Stop);
    assert!(HookEventKind::parse("nope").is_err());

    let fallback = parse_host_hook_stdin(HostKind::Claude, HookEventKind::SessionStart, "not-json");
    assert_eq!(fallback.session_id, "hook-claude-code-default");
    assert!(!fallback.cwd.is_empty());

    let agy_term = parse_host_hook_stdin(
        HostKind::Antigravity,
        HookEventKind::Stop,
        r#"{"conversationId":"  ","sessionId":"s2","cwd":"/ws/x","terminationReason":"USER_CANCEL"}"#,
    );
    assert_eq!(agy_term.session_id, "s2");
    assert_eq!(agy_term.cwd, "/ws/x");
    assert!(agy_term.suppress_stop_nudge);

    let agy_normal_stop = parse_host_hook_stdin(
        HostKind::Antigravity,
        HookEventKind::Stop,
        r#"{"conversationId":"s3","cwd":"/ws/x","terminationReason":"NO_TOOL_CALL"}"#,
    );
    assert!(!agy_normal_stop.suppress_stop_nudge);

    let agy_camel_active = parse_host_hook_stdin(
        HostKind::Antigravity,
        HookEventKind::Stop,
        r#"{"conversationId":"s3b","cwd":"/ws/x","stopHookActive":true}"#,
    );
    assert!(agy_camel_active.suppress_stop_nudge);

    let cmd_hook = parse_host_hook_stdin(
        HostKind::Claude,
        HookEventKind::PostToolUse,
        r#"{"session_id":"s4","cwd":"/ws","tool_name":"Bash","toolInput":{"CommandLine":"cargo test --workspace"}}"#,
    );
    assert_eq!(cmd_hook.touched_target.as_deref(), Some("cmd:cargo test --workspace"));
    assert_eq!(cmd_hook.raw_command.as_deref(), Some("cargo test --workspace"));
    assert!(!cmd_hook.is_read_only);

    let bare_tool = parse_host_hook_stdin(
        HostKind::Codex,
        HookEventKind::PostToolUse,
        r#"{"session_id":"s5","cwd":"/ws","tool_name":"Read","tool_input":{"other":"ignored"}}"#,
    );
    assert_eq!(bare_tool.touched_target.as_deref(), Some("tool:Read"));
    assert!(bare_tool.is_read_only);
    assert!(bare_tool.raw_command.is_none());

    let with_ctx = HookDaemonDecision {
        inject_context: Some("ctx".into()),
        reminder: None,
        touched_count: 1,
    };
    let with_rem = HookDaemonDecision {
        inject_context: None,
        reminder: Some("save now".into()),
        touched_count: 2,
    };
    let empty = HookDaemonDecision {
        inject_context: None,
        reminder: None,
        touched_count: 0,
    };

    assert_eq!(
        format_host_hook_stdout(HostKind::Claude, HookEventKind::SessionStart, &with_ctx)
            ["hookSpecificOutput"]["hookEventName"],
        "SessionStart"
    );
    assert_eq!(
        format_host_hook_stdout(HostKind::Claude, HookEventKind::UserPromptSubmit, &with_ctx)
            ["hookSpecificOutput"]["hookEventName"],
        "UserPromptSubmit"
    );
    assert_eq!(
        format_host_hook_stdout(HostKind::Claude, HookEventKind::SessionStart, &empty),
        json!({})
    );
    let claude_stop = format_host_hook_stdout(HostKind::Claude, HookEventKind::Stop, &with_rem);
    assert_eq!(claude_stop["decision"], "block");
    assert_eq!(claude_stop["reason"], "save now");
    assert_eq!(
        format_host_hook_stdout(HostKind::Claude, HookEventKind::Stop, &empty),
        json!({})
    );
    let claude_nb = parse_host_hook_stdin(
        HostKind::Claude,
        HookEventKind::PostToolUse,
        r#"{"session_id":"c-nb","cwd":"/ws","tool_name":"NotebookEdit","tool_input":{"notebook_path":"nb.ipynb"}}"#,
    );
    assert_eq!(claude_nb.touched_target.as_deref(), Some("nb.ipynb"));
    assert_eq!(claude_nb.touch_kind, ToolTouchKind::Mutation);
    assert_eq!(classify_tool_call(Some("LS"), None), ToolTouchKind::None);

    assert_eq!(
        format_host_hook_stdout(HostKind::Antigravity, HookEventKind::UserPromptSubmit, &empty),
        json!({})
    );
    assert_eq!(
        format_host_hook_stdout(HostKind::Antigravity, HookEventKind::Stop, &with_rem)["decision"],
        "continue"
    );
    assert_eq!(
        format_host_hook_stdout(HostKind::Antigravity, HookEventKind::Stop, &empty),
        json!({})
    );

    assert_eq!(
        format_host_hook_stdout(HostKind::Codex, HookEventKind::SessionStart, &with_ctx)
            ["hookSpecificOutput"]["hookEventName"],
        "SessionStart"
    );
    assert_eq!(
        format_host_hook_stdout(HostKind::Codex, HookEventKind::UserPromptSubmit, &with_ctx)
            ["hookSpecificOutput"]["hookEventName"],
        "UserPromptSubmit"
    );
    assert_eq!(
        format_host_hook_stdout(HostKind::Codex, HookEventKind::SessionStart, &empty),
        json!({})
    );
    assert_eq!(
        format_host_hook_stdout(HostKind::Codex, HookEventKind::Stop, &with_rem)["decision"],
        "block"
    );
    assert_eq!(
        format_host_hook_stdout(HostKind::Codex, HookEventKind::Stop, &empty)["continue"],
        true
    );

    assert_eq!(
        format_host_hook_stdout(HostKind::Claude, HookEventKind::PostToolUse, &with_ctx)
            ["hookSpecificOutput"]["hookEventName"],
        "PostToolUse"
    );
    assert_eq!(
        format_host_hook_stdout(HostKind::Codex, HookEventKind::PostToolUse, &with_ctx)
            ["hookSpecificOutput"]["hookEventName"],
        "PostToolUse"
    );
    assert_eq!(
        format_host_hook_stdout(HostKind::Antigravity, HookEventKind::PreInvocation, &with_ctx)
            ["injectSteps"][0]["systemMessage"]["systemMessage"],
        "ctx"
    );
    assert_eq!(
        format_host_hook_stdout(HostKind::Antigravity, HookEventKind::PostToolUse, &with_ctx),
        json!({})
    );

    assert_eq!(
        format_host_hook_stdout(HostKind::Cursor, HookEventKind::SessionStart, &with_ctx)
            ["additional_context"],
        "ctx"
    );
    assert_eq!(
        format_host_hook_stdout(HostKind::Cursor, HookEventKind::PostToolUse, &with_ctx)
            ["additional_context"],
        "ctx"
    );
    assert_eq!(
        format_host_hook_stdout(HostKind::Cursor, HookEventKind::SessionStart, &empty),
        json!({})
    );
    assert_eq!(
        format_host_hook_stdout(HostKind::Cursor, HookEventKind::Stop, &with_rem)
            ["followup_message"],
        "save now"
    );
    assert_eq!(
        format_host_hook_stdout(HostKind::Cursor, HookEventKind::Stop, &empty),
        json!({})
    );
    let cur_loop = parse_host_hook_stdin(
        HostKind::Cursor,
        HookEventKind::Stop,
        r#"{"conversation_id":"cur-1","workspace_roots":["/ws"],"status":"completed","loop_count":1}"#,
    );
    assert!(cur_loop.suppress_stop_nudge);
    let cur_abort = parse_host_hook_stdin(
        HostKind::Cursor,
        HookEventKind::Stop,
        r#"{"conversation_id":"cur-2","workspace_roots":["/ws"],"status":"aborted","loop_count":0}"#,
    );
    assert!(cur_abort.suppress_stop_nudge);
    let cur_ok = parse_host_hook_stdin(
        HostKind::Cursor,
        HookEventKind::Stop,
        r#"{"conversation_id":"cur-3","workspace_roots":["/ws"],"status":"completed","loop_count":0}"#,
    );
    assert!(!cur_ok.suppress_stop_nudge);
    assert_eq!(classify_tool_call(Some("ReadFile"), None), ToolTouchKind::None);
    assert_eq!(classify_tool_call(Some("UpdateCurrentStep"), None), ToolTouchKind::None);

    assert!(is_read_only_shell_command("ls -la && git -C /tmp --no-pager status | head -n 5"));
    assert!(is_read_only_shell_command("FOO=1 grep -rn foo src/ | wc -l"));
    assert!(is_read_only_shell_command("chaosfold status && curl -sS http://127.0.0.1:23653/healthz"));
    assert!(is_read_only_shell_command(
        r#"/Users/dev/.local/bin/chaosfold timeline log "a; b -> \"c\"" --details 'x > y; z' && chaosfold doctor"#
    ));
    assert!(!is_read_only_shell_command(""));
    assert!(!is_read_only_shell_command(";;;"));
    assert!(!is_read_only_shell_command("FOO=1"));
    assert!(!is_read_only_shell_command("echo hi > out.txt"));
    assert!(!is_read_only_shell_command("sed -i '' 's/a/b/' file.txt"));
    assert!(!is_read_only_shell_command("git commit -m test"));
    assert!(!is_read_only_shell_command("git --version"));
    assert!(!is_read_only_shell_command("curl -X POST http://127.0.0.1:23653/api"));
    assert!(!is_read_only_shell_command("cargo test --workspace"));

    let ro_cmd = parse_host_hook_stdin(
        HostKind::Antigravity,
        HookEventKind::PostToolUse,
        r#"{"conversationId":"c1","toolCall":{"name":"run_command","args":{"CommandLine":"git diff --stat"}}}"#,
    );
    assert!(ro_cmd.is_read_only);
    let rw_cmd = parse_host_hook_stdin(
        HostKind::Antigravity,
        HookEventKind::PostToolUse,
        r#"{"conversationId":"c1","toolCall":{"name":"run_command","args":{"CommandLine":"rm -rf tmp"}}}"#,
    );
    assert!(!rw_cmd.is_read_only);

    assert_eq!(resolve_antigravity_transcript_path(None, "cid-1"), None);
    assert_eq!(resolve_antigravity_transcript_path(Some(std::path::Path::new("/tmp")), "../bad"), None);
    let tmp_home = std::env::temp_dir().join(format!("cf-hook-agy-{}", std::process::id()));
    let t_file = tmp_home
        .join(".gemini/antigravity/brain/conv-123/.system_generated/logs/transcript.jsonl");
    std::fs::create_dir_all(t_file.parent().unwrap()).unwrap();
    std::fs::write(&t_file, "{}\n").unwrap();
    assert_eq!(
        resolve_antigravity_transcript_path(Some(&tmp_home), "conv-123").as_deref(),
        Some(t_file.to_string_lossy().as_ref())
    );
    assert_eq!(resolve_antigravity_transcript_path(Some(&tmp_home), "missing-conv"), None);
    assert_eq!(resolve_antigravity_transcript_path(Some(&tmp_home), "hook-agy-default"), None);

    assert_eq!(resolve_codex_transcript_path(None, None, "sid-1"), None);
    assert_eq!(resolve_codex_transcript_path(None, Some(&tmp_home), "hook-codex-default"), None);
    assert_eq!(resolve_claude_transcript_path(None, None, "sid-1"), None);
    assert_eq!(resolve_claude_transcript_path(None, Some(&tmp_home), "../bad"), None);
    assert_eq!(resolve_claude_transcript_path(None, Some(&tmp_home), "missing-claude"), None);

    let codex_rollout = tmp_home
        .join(".codex/sessions/2026/01/20/rollout-2026-01-20T06-30-00-cdx-thread-1.jsonl");
    let codex_older = tmp_home
        .join(".codex/sessions/2026/01/16/rollout-2026-01-16T01-00-00-cdx-other.jsonl");
    std::fs::create_dir_all(codex_rollout.parent().unwrap()).unwrap();
    std::fs::create_dir_all(codex_older.parent().unwrap()).unwrap();
    std::fs::write(&codex_rollout, "{}\n").unwrap();
    std::fs::write(&codex_older, "{}\n").unwrap();
    assert_eq!(
        resolve_codex_transcript_path(None, Some(&tmp_home), "cdx-thread-1").as_deref(),
        Some(codex_rollout.to_string_lossy().as_ref())
    );
    assert_eq!(
        resolve_codex_transcript_path(None, Some(&tmp_home), "cdx-missing"),
        None
    );

    let custom_codex_home = tmp_home.join("custom-codex");
    let flat_rollout_a = custom_codex_home.join("sessions/rollout-2026-01-20T01-cdx-flat.jsonl");
    let flat_rollout_b = custom_codex_home.join("sessions/rollout-2026-01-20T02-cdx-flat.jsonl");
    std::fs::create_dir_all(flat_rollout_a.parent().unwrap()).unwrap();
    std::fs::write(&flat_rollout_a, "{}\n").unwrap();
    std::fs::write(&flat_rollout_b, "{}\n").unwrap();
    assert_eq!(
        resolve_codex_transcript_path(Some(&custom_codex_home), Some(&tmp_home), "cdx-flat").as_deref(),
        Some(flat_rollout_b.to_string_lossy().as_ref())
    );

    let claude_empty_proj = tmp_home.join(".claude/projects/-Users-dev-alpha");
    let claude_proj_dir = tmp_home.join(".claude/projects/-Users-dev-repo");
    std::fs::create_dir_all(&claude_empty_proj).unwrap();
    std::fs::create_dir_all(&claude_proj_dir).unwrap();
    std::fs::write(tmp_home.join(".claude/projects/not-a-dir.txt"), "x").unwrap();
    let claude_file = claude_proj_dir.join("claude-ses-42.jsonl");
    std::fs::write(&claude_file, "{}\n").unwrap();
    assert_eq!(
        resolve_claude_transcript_path(None, Some(&tmp_home), "claude-ses-42").as_deref(),
        Some(claude_file.to_string_lossy().as_ref())
    );
    assert_eq!(
        resolve_claude_transcript_path(None, Some(&tmp_home), "claude-missing"),
        None
    );
    let custom_claude_home = tmp_home.join("custom-claude");
    let custom_claude_file = custom_claude_home.join("projects/-Users-dev-custom/claude-cfg-1.jsonl");
    std::fs::create_dir_all(custom_claude_file.parent().unwrap()).unwrap();
    std::fs::write(&custom_claude_file, "{}\n").unwrap();
    assert_eq!(
        resolve_claude_transcript_path(Some(&custom_claude_home), Some(&tmp_home), "claude-cfg-1").as_deref(),
        Some(custom_claude_file.to_string_lossy().as_ref())
    );

    let codex_auto = parse_host_hook_stdin_with_env(
        HostKind::Codex,
        HookEventKind::Stop,
        r#"{"thread-id":"cdx-thread-1","cwd":"/ws"}"#,
        Some(&tmp_home),
        None,
        None,
    );
    assert_eq!(
        codex_auto.transcript_path.as_deref(),
        Some(codex_rollout.to_string_lossy().as_ref())
    );
    let claude_auto = parse_host_hook_stdin_with_env(
        HostKind::Claude,
        HookEventKind::Stop,
        r#"{"session_id":"claude-ses-42","cwd":"/ws"}"#,
        Some(&tmp_home),
        None,
        None,
    );
    assert_eq!(
        claude_auto.transcript_path.as_deref(),
        Some(claude_file.to_string_lossy().as_ref())
    );
    let claude_cfg_auto = parse_host_hook_stdin_with_env(
        HostKind::Claude,
        HookEventKind::Stop,
        r#"{"session_id":"claude-cfg-1","cwd":"/ws"}"#,
        Some(&tmp_home),
        None,
        Some(&custom_claude_home),
    );
    assert_eq!(
        claude_cfg_auto.transcript_path.as_deref(),
        Some(custom_claude_file.to_string_lossy().as_ref())
    );

    assert_eq!(resolve_cursor_transcript_path(None, "cur-1"), None);
    assert_eq!(resolve_cursor_transcript_path(Some(&tmp_home), "../bad"), None);
    assert_eq!(resolve_cursor_transcript_path(Some(&tmp_home), "cur-missing"), None);
    let cursor_proj = tmp_home.join(".cursor/projects/Users-dev-repo/agent-transcripts");
    let cursor_proj_other = tmp_home.join(".cursor/projects/Users-dev-other/agent-transcripts");
    let cursor_nested = cursor_proj.join("cur-ses-77/cur-ses-77.jsonl");
    let cursor_flat = cursor_proj.join("cur-ses-flat.jsonl");
    std::fs::create_dir_all(cursor_nested.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&cursor_proj_other).unwrap();
    std::fs::write(tmp_home.join(".cursor/projects/.cleanup"), "x").unwrap();
    std::fs::write(&cursor_nested, "{}\n").unwrap();
    std::fs::write(&cursor_flat, "{}\n").unwrap();
    assert_eq!(
        resolve_cursor_transcript_path(Some(&tmp_home), "cur-ses-77").as_deref(),
        Some(cursor_nested.to_string_lossy().as_ref())
    );
    assert_eq!(
        resolve_cursor_transcript_path(Some(&tmp_home), "cur-ses-flat").as_deref(),
        Some(cursor_flat.to_string_lossy().as_ref())
    );
    assert_eq!(
        resolve_cursor_transcript_path(Some(&tmp_home), "cur-still-missing"),
        None
    );
    let cursor_auto = parse_host_hook_stdin_with_env(
        HostKind::Cursor,
        HookEventKind::Stop,
        r#"{"conversation_id":"cur-ses-77","workspace_roots":["/ws"]}"#,
        Some(&tmp_home),
        None,
        None,
    );
    assert_eq!(
        cursor_auto.transcript_path.as_deref(),
        Some(cursor_nested.to_string_lossy().as_ref())
    );

    let _ = std::fs::remove_dir_all(&tmp_home);

    let heredoc_cli = r#"set -euo pipefail
export PATH="$HOME/.local/bin:$PATH"
chaosfold memory upsert strategy.demo --body-file - <<'EOF'
| Player | Model -> Edge |
| ServiceA | Cache-First > Direct-DB |
EOF
cat <<- "DONE" | "$HOME/.local/bin/chaosfold" ws update demo --json-stdin
	{"current_state": "a -> b"}
	DONE
python3 - <<'PY' | chaosfold timeline log "ok" | python3 -c 'print(1)'
print("x > y")
PY"#;
    assert_eq!(classify_shell_command(heredoc_cli), ToolTouchKind::None);
    assert!(is_read_only_shell_command(heredoc_cli));

    let quoted_and_hs = r#"echo "literal <<EOF \"quoted\"" && grep foo <<< "bar" 2>/dev/null || true"#;
    assert_eq!(classify_shell_command(quoted_and_hs), ToolTouchKind::None);
    assert_eq!(classify_shell_command("cat << ''"), ToolTouchKind::None);

    let utf8_cmd = "echo \"\\αβ\" 'テスト한글' && cat <<'끝'\nデータ > αβ\n끝";
    assert_eq!(classify_shell_command(utf8_cmd), ToolTouchKind::None);

    assert_eq!(
        classify_shell_command(
            "UID_NUM=$(id -u -n)\nfor svc in a b; do launchctl print gui/$UID_NUM/$svc 2>&1; done"
        ),
        ToolTouchKind::None
    );
    assert_eq!(classify_shell_command("launchctl list && crontab -l"), ToolTouchKind::None);
    assert_eq!(
        classify_shell_command(r#"sqlite3 ~/.chaosfold/cache/index.db "SELECT * FROM todos;""#),
        ToolTouchKind::None
    );
    assert_eq!(
        classify_shell_command(r#"sqlite3 db.sqlite "DELETE FROM todos;""#),
        ToolTouchKind::Mutation
    );
    assert_eq!(classify_shell_command("launchctl bootout gui/501/x"), ToolTouchKind::Mutation);
    assert_eq!(classify_shell_command("crontab -r"), ToolTouchKind::Mutation);
    assert_eq!(classify_shell_command("git -C /tmp --no-pager commit -m hi"), ToolTouchKind::Mutation);
    assert_eq!(classify_shell_command("git --version"), ToolTouchKind::Exploration);
    assert_eq!(classify_shell_command("cargo test --workspace"), ToolTouchKind::Exploration);
    assert_eq!(classify_shell_command("cargo build --release"), ToolTouchKind::Mutation);
    assert_eq!(classify_shell_command("rm -rf tmp | chaosfold status"), ToolTouchKind::Mutation);
    assert_eq!(classify_shell_command("python3 -c 'print(1)' && echo ok"), ToolTouchKind::Exploration);
    assert_eq!(classify_tool_call(None, None), ToolTouchKind::Mutation);
    assert_eq!(classify_tool_call(Some("run_command"), None), ToolTouchKind::Exploration);

    let codex_turn = parse_host_hook_stdin(
        HostKind::Codex,
        HookEventKind::Stop,
        r#"{"thread-id":"t-chat","cwd":"/ws","last-assistant-message":"Deep framework summary"}"#,
    );
    assert_eq!(codex_turn.turn_chars, Some(22));
}
