//! Internal typed domain commands for `skill_manage`, converted from wire-compatible
//! [`SkillManageBody`] with single-authority precondition resolution and required-field checks.

use super::SkillManageBody;
use crate::handlers::{err_resp, reconcile_scope_aliases, DaemonRequestContext};
use axum::http::StatusCode;
use axum::response::Response;
use kernel_core::protocol::WritePrecondition;

pub(super) type HandlerResult<T> = std::result::Result<T, Box<Response>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SkillLifecycleAction {
    Disable,
    Enable,
    Deprecate,
}

impl SkillLifecycleAction {
    pub(super) fn next_status(self) -> &'static str {
        match self {
            Self::Disable => "disabled",
            Self::Deprecate => "deprecated",
            Self::Enable => "verified",
        }
    }
}

pub(super) struct SkillListCommand {
    pub query: Option<String>,
    pub limit: usize,
    pub include_inactive: bool,
}

pub(super) struct SkillSaveCommand {
    pub path: String,
    pub slug: Option<String>,
    pub uri: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub when_to_use: Option<String>,
    pub link_memory_ids: Vec<String>,
    pub detach_host: bool,
    pub scope: Option<String>,
    pub precondition: WritePrecondition,
}

pub(super) struct SkillUseCommand {
    pub target: String,
    pub subpath: Option<String>,
}

pub(super) struct SkillPushCommand {
    pub target: String,
    pub path: Option<String>,
    pub precondition: WritePrecondition,
}

pub(super) struct SkillInspectCommand {
    pub target: String,
    pub file: Option<String>,
    pub subpath: Option<String>,
}

pub(super) struct SkillLifecycleCommand {
    pub action: SkillLifecycleAction,
    pub target: String,
    pub reason: Option<String>,
    pub replaced_by: Option<String>,
    pub precondition: WritePrecondition,
}

pub(super) enum SkillCommand {
    List(SkillListCommand),
    Save(SkillSaveCommand),
    Use(SkillUseCommand),
    Push(SkillPushCommand),
    Inspect(SkillInspectCommand),
    Lifecycle(SkillLifecycleCommand),
}

fn require_non_empty(raw: Option<String>, msg: &str) -> HandlerResult<String> {
    raw.map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Box::new(err_resp(StatusCode::BAD_REQUEST, msg)))
}

fn into_lifecycle_cmd(
    body: SkillManageBody,
    req_ctx: &DaemonRequestContext,
    action: SkillLifecycleAction,
) -> HandlerResult<SkillCommand> {
    let precondition = req_ctx.resolve_precondition(body.expected_revision.as_deref())?;
    let target = require_non_empty(body.target, "target is required")?;
    Ok(SkillCommand::Lifecycle(SkillLifecycleCommand {
        action,
        target,
        reason: body.reason,
        replaced_by: body.replaced_by,
        precondition,
    }))
}

impl SkillManageBody {
    pub(super) fn into_command(
        self,
        req_ctx: &DaemonRequestContext,
    ) -> HandlerResult<(Option<String>, SkillCommand)> {
        let scope = reconcile_scope_aliases(self.scope.clone(), self.scope_id.clone())?;
        let cmd = match self.action.as_str() {
            "list" => SkillCommand::List(SkillListCommand {
                query: self.query,
                limit: self.limit.unwrap_or(100),
                include_inactive: self.include_inactive,
            }),
            "save" => {
                let precondition = req_ctx.resolve_precondition(self.expected_revision.as_deref())?;
                let path = require_non_empty(self.path, "path is required for skill save")?;
                SkillCommand::Save(SkillSaveCommand {
                    path,
                    slug: self.slug,
                    uri: self.uri,
                    title: self.title,
                    description: self.description,
                    when_to_use: self.when_to_use,
                    link_memory_ids: self.link_memory_ids,
                    detach_host: self.detach_host,
                    scope: scope.clone(),
                    precondition,
                })
            }
            "use" => SkillCommand::Use(SkillUseCommand {
                target: require_non_empty(
                    self.target,
                    "target (slug, skill:// URI, or skill_id) is required",
                )?,
                subpath: self.subpath,
            }),
            "push" => {
                let precondition = req_ctx.resolve_precondition(self.expected_revision.as_deref())?;
                SkillCommand::Push(SkillPushCommand {
                    target: require_non_empty(self.target, "target is required for skill push")?,
                    path: self.path,
                    precondition,
                })
            }
            "inspect" => SkillCommand::Inspect(SkillInspectCommand {
                target: require_non_empty(self.target, "target is required for skill inspect")?,
                file: self.file,
                subpath: self.subpath,
            }),
            "disable" => into_lifecycle_cmd(self, req_ctx, SkillLifecycleAction::Disable)?,
            "enable" => into_lifecycle_cmd(self, req_ctx, SkillLifecycleAction::Enable)?,
            "deprecate" => into_lifecycle_cmd(self, req_ctx, SkillLifecycleAction::Deprecate)?,
            other => {
                return Err(Box::new(err_resp(
                    StatusCode::BAD_REQUEST,
                    format!("unknown skill action: {}", other),
                )));
            }
        };
        Ok((scope, cmd))
    }
}
