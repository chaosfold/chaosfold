use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};

mod shell;
mod stdin;
mod stdout;

pub use shell::{classify_shell_command, classify_tool_call, is_read_only_shell_command, strip_heredocs};
pub use stdin::{
    is_host_plugin_dir, parse_host_hook_stdin, parse_host_hook_stdin_with_env,
    resolve_antigravity_transcript_path, resolve_claude_transcript_path,
    resolve_codex_transcript_path, resolve_cursor_transcript_path, resolve_hook_cwd,
};
pub use stdout::format_host_hook_stdout;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HostKind {
    Claude,
    Codex,
    Antigravity,
    Cursor,
}

impl HostKind {
    pub fn parse(s: &str) -> Result<Self> {
        match s.to_lowercase().as_str() {
            "claude" | "claude-code" | "claudecode" => Ok(Self::Claude),
            "codex" | "codex-cli" => Ok(Self::Codex),
            "antigravity" | "agy" => Ok(Self::Antigravity),
            "cursor" | "cursor-ide" | "cursor-agent" => Ok(Self::Cursor),
            other => Err(anyhow!("unsupported hook host '{}'", other)),
        }
    }

    pub fn client_name(&self) -> &'static str {
        match self {
            Self::Claude => "claude-code",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
            Self::Cursor => "cursor",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HookEventKind {
    SessionStart,
    UserPromptSubmit,
    PreInvocation,
    PostToolUse,
    Stop,
}

impl HookEventKind {
    pub fn parse(s: &str) -> Result<Self> {
        match s.to_lowercase().replace('-', "_").as_str() {
            "session_start" | "sessionstart" => Ok(Self::SessionStart),
            "user_prompt_submit"
            | "userpromptsubmit"
            | "before_submit_prompt"
            | "beforesubmitprompt" => Ok(Self::UserPromptSubmit),
            "pre_invocation" | "preinvocation" => Ok(Self::PreInvocation),
            "post_tool_use" | "posttooluse" | "after_tool" => Ok(Self::PostToolUse),
            "stop" | "session_end" | "sessionend" | "agent_turn_complete" => Ok(Self::Stop),
            other => Err(anyhow!("unsupported hook event '{}'", other)),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ToolTouchKind {
    None,
    Exploration,
    #[default]
    Mutation,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NormalizedHookInput {
    pub host: HostKind,
    pub event: HookEventKind,
    pub session_id: String,
    pub cwd: String,
    #[serde(default)]
    pub scope_id: Option<String>,
    pub transcript_path: Option<String>,
    pub tool_name: Option<String>,
    pub touched_target: Option<String>,
    #[serde(default)]
    pub raw_command: Option<String>,
    #[serde(default)]
    pub is_read_only: bool,
    #[serde(default)]
    pub touch_kind: ToolTouchKind,
    #[serde(default)]
    pub turn_chars: Option<usize>,
    #[serde(default)]
    pub suppress_stop_nudge: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookDaemonDecision {
    pub inject_context: Option<String>,
    pub reminder: Option<String>,
    pub touched_count: usize,
}
