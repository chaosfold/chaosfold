//! Internal typed domain commands for `view_manage`, converted from wire-compatible
//! [`ViewManageBody`] while preserving HTTP `400` on unknown actions, aliases, and preconditions.

use super::{HandlerResult, RenameViewCategoryReq, ViewClassifyItemReq, ViewManageBody};
use crate::handlers::{err_resp, DaemonRequestContext};
use axum::http::StatusCode;
use kernel_app::recipe::ViewLifecycleAction;
use kernel_core::protocol::WritePrecondition;

pub(super) struct ViewScaffoldCommand {
    pub target: Option<String>,
    pub targets: Vec<String>,
    pub mount: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub category: Option<String>,
}

pub(super) struct ViewListCommand {
    pub target: Option<String>,
    pub mount: Option<String>,
    pub include_inactive: bool,
}

pub(super) struct ViewGetCommand {
    pub target: Option<String>,
}

pub(super) struct ViewDraftCheckCommand {
    pub target: Option<String>,
    pub path: Option<String>,
    pub content: Option<String>,
    pub workstream: Option<String>,
    pub scope: Option<String>,
}

pub(super) enum ViewCheckCommand {
    Draft(ViewDraftCheckCommand),
    Saved { target: Option<String> },
}

pub(super) struct ViewPutCommand {
    pub target: Option<String>,
    pub path: Option<String>,
    pub content: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub category: Option<String>,
    pub mount: Option<String>,
    pub workstream: Option<String>,
    pub scope: Option<String>,
    pub precondition: WritePrecondition,
}

pub(super) struct ViewClassifyCommand {
    pub target: Option<String>,
    pub category: Option<String>,
    pub workstream: Option<String>,
    pub items: Vec<ViewClassifyItemReq>,
    pub rename_category: Option<RenameViewCategoryReq>,
}

pub(super) struct ViewLifecycleCommand {
    pub action: ViewLifecycleAction,
    pub target: Option<String>,
    pub reason: Option<String>,
    pub replaced_by: Option<String>,
    pub precondition: WritePrecondition,
}

pub(super) enum ViewCommand {
    Schema { example: bool },
    Scaffold(ViewScaffoldCommand),
    List(ViewListCommand),
    Get(ViewGetCommand),
    Check(ViewCheckCommand),
    Put(ViewPutCommand),
    Classify(ViewClassifyCommand),
    Lifecycle(ViewLifecycleCommand),
}

fn into_check_cmd(body: ViewManageBody, scope: Option<String>) -> ViewCommand {
    let has_draft_payload = body.path.as_deref().is_some_and(|s| !s.trim().is_empty())
        || body.content.as_deref().is_some_and(|s| !s.trim().is_empty());
    if has_draft_payload {
        ViewCommand::Check(ViewCheckCommand::Draft(ViewDraftCheckCommand {
            target: body.target,
            path: body.path,
            content: body.content,
            workstream: body.workstream,
            scope,
        }))
    } else {
        ViewCommand::Check(ViewCheckCommand::Saved {
            target: body.target,
        })
    }
}

fn into_lifecycle_cmd(
    body: ViewManageBody,
    req_ctx: &DaemonRequestContext,
    action: ViewLifecycleAction,
) -> HandlerResult<ViewCommand> {
    let precondition = req_ctx.resolve_precondition(body.expected_revision.as_deref())?;
    Ok(ViewCommand::Lifecycle(ViewLifecycleCommand {
        action,
        target: body.target,
        reason: body.reason,
        replaced_by: body.replaced_by,
        precondition,
    }))
}

impl ViewManageBody {
    pub(super) fn into_command(
        self,
        req_ctx: &DaemonRequestContext,
        scope: Option<String>,
    ) -> HandlerResult<ViewCommand> {
        match self.action.as_str() {
            "schema" => Ok(ViewCommand::Schema {
                example: self.example,
            }),
            "scaffold" => Ok(ViewCommand::Scaffold(ViewScaffoldCommand {
                target: self.target,
                targets: self.targets,
                mount: self.mount,
                title: self.title,
                description: self.description,
                category: self.category,
            })),
            "ls" | "list" => Ok(ViewCommand::List(ViewListCommand {
                target: self.target,
                mount: self.mount,
                include_inactive: self.include_inactive,
            })),
            "get" | "inspect" => Ok(ViewCommand::Get(ViewGetCommand {
                target: self.target,
            })),
            "check" => Ok(into_check_cmd(self, scope)),
            "put" => {
                let precondition = req_ctx.resolve_precondition(self.expected_revision.as_deref())?;
                Ok(ViewCommand::Put(ViewPutCommand {
                    target: self.target,
                    path: self.path,
                    content: self.content,
                    title: self.title,
                    description: self.description,
                    category: self.category,
                    mount: self.mount,
                    workstream: self.workstream,
                    scope,
                    precondition,
                }))
            }
            "classify" => {
                req_ctx.reject_explicit_precondition(
                    self.expected_revision.as_deref(),
                    "expected_revision is not supported on view classify",
                )?;
                Ok(ViewCommand::Classify(ViewClassifyCommand {
                    target: self.target,
                    category: self.category,
                    workstream: self.workstream,
                    items: self.items,
                    rename_category: self.rename_category,
                }))
            }
            "disable" => into_lifecycle_cmd(self, req_ctx, ViewLifecycleAction::Disable),
            "enable" => into_lifecycle_cmd(self, req_ctx, ViewLifecycleAction::Enable),
            "deprecate" => into_lifecycle_cmd(self, req_ctx, ViewLifecycleAction::Deprecate),
            "archive_broken" => {
                into_lifecycle_cmd(self, req_ctx, ViewLifecycleAction::ArchiveBroken)
            }
            other => Err(Box::new(err_resp(
                StatusCode::BAD_REQUEST,
                format!("unknown view action '{}'", other),
            ))),
        }
    }
}
