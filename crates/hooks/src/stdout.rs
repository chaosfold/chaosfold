use crate::{HookDaemonDecision, HookEventKind, HostKind};
use serde_json::{json, Value};

fn format_hook_specific_context(event: HookEventKind, ctx: &str) -> Value {
    let ev_name = match event {
        HookEventKind::SessionStart => "SessionStart",
        HookEventKind::UserPromptSubmit => "UserPromptSubmit",
        _ => "PostToolUse",
    };
    json!({
        "hookSpecificOutput": {
            "hookEventName": ev_name,
            "additionalContext": ctx
        }
    })
}

fn format_stop_stdout(host: HostKind, reminder: Option<&str>) -> Value {
    match (host, reminder) {
        // Claude Code Stop official contract: { "decision": "block", "reason": "..." } or {}
        (HostKind::Claude, Some(rem)) => json!({ "decision": "block", "reason": rem }),
        (HostKind::Claude, None) => json!({}),
        // Antigravity Stop official contract: { "decision": "continue", "reason": "..." } or {}
        (HostKind::Antigravity, Some(rem)) => json!({ "decision": "continue", "reason": rem }),
        (HostKind::Antigravity, None) => json!({}),
        // Codex Stop official contract: { "decision": "block", "reason": "..." } or { "continue": true }
        (HostKind::Codex, Some(rem)) => json!({ "decision": "block", "reason": rem }),
        (HostKind::Codex, None) => json!({ "continue": true }),
        // Cursor stop official contract: { "followup_message": "..." } or {}
        (HostKind::Cursor, Some(rem)) => json!({ "followup_message": rem }),
        (HostKind::Cursor, None) => json!({}),
    }
}

/// Format the daemon's hook decision back into each host's expected stdout JSON contract.
pub fn format_host_hook_stdout(
    host: HostKind,
    event: HookEventKind,
    decision: &HookDaemonDecision,
) -> Value {
    if event == HookEventKind::Stop {
        return format_stop_stdout(host, decision.reminder.as_deref());
    }

    let Some(ctx) = decision
        .inject_context
        .as_deref()
        .or(decision.reminder.as_deref())
    else {
        return json!({});
    };

    match (host, event) {
        (
            HostKind::Claude | HostKind::Codex,
            HookEventKind::SessionStart
            | HookEventKind::UserPromptSubmit
            | HookEventKind::PostToolUse,
        ) => format_hook_specific_context(event, ctx),
        // Antigravity SessionStart / UserPromptSubmit / PreInvocation official contract:
        // { "injectSteps": [{ "systemMessage": { "systemMessage": "..." } }] }
        (
            HostKind::Antigravity,
            HookEventKind::SessionStart
            | HookEventKind::UserPromptSubmit
            | HookEventKind::PreInvocation,
        ) => json!({
            "injectSteps": [
                { "systemMessage": { "systemMessage": ctx } }
            ]
        }),
        // Cursor sessionStart / beforeSubmitPrompt / postToolUse contract: { "additional_context": "..." }
        (
            HostKind::Cursor,
            HookEventKind::SessionStart
            | HookEventKind::UserPromptSubmit
            | HookEventKind::PostToolUse,
        ) => json!({ "additional_context": ctx }),
        _ => json!({}),
    }
}
