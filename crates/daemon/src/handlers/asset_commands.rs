//! Internal typed domain commands for `asset_manage` & `asset_classify`, converted from
//! wire-compatible DTOs ([`AssetManageBody`] / [`AssetClassifyBody`]) while preserving
//! missing-action defaults (`register`), HTTP `400` on unknown actions, and precondition rules.

use super::assets::{AssetClassifyBody, AssetClassifyItem, AssetManageBody, RenameFolderSpec};
use super::request_ctx::{err_resp, reconcile_scope_aliases, DaemonRequestContext, HandlerResult};
use axum::http::StatusCode;
use kernel_core::protocol::WritePrecondition;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AssetLifecycleAction {
    Disable,
    Enable,
    Deprecate,
}

impl AssetLifecycleAction {
    pub(super) fn next_status(self) -> &'static str {
        match self {
            Self::Disable => "disabled",
            Self::Deprecate => "deprecated",
            Self::Enable => "verified",
        }
    }
}

#[derive(Clone)]
pub(super) struct AssetRegisterCommand {
    pub source_url: Option<String>,
    pub uri: Option<String>,
    pub asset_id: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub kind: Option<String>,
    pub granularity: Option<String>,
    pub when_to_use: Option<String>,
    pub not_for: Option<String>,
    pub aliases: Option<Vec<String>>,
    pub entities: Option<Vec<String>>,
    pub access_recipe: Option<String>,
    pub coverage: Option<String>,
    pub virtual_path: Option<String>,
    pub derived_from: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    pub link_memory_ids: Vec<String>,
    pub object_count: Option<i64>,
    pub byte_size: Option<i64>,
    pub schema: Option<Value>,
    pub allow_unverified: Option<bool>,
    pub inline_bundle: Option<bool>,
    pub scope_id: Option<String>,
    pub precondition: WritePrecondition,
}

#[derive(Clone)]
pub(super) struct AssetDescribeCommand {
    pub asset_id: Option<String>,
    pub uri: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub granularity: Option<String>,
    pub when_to_use: Option<String>,
    pub not_for: Option<String>,
    pub aliases: Option<Vec<String>>,
    pub entities: Option<Vec<String>>,
    pub access_recipe: Option<String>,
    pub coverage: Option<String>,
    pub virtual_path: Option<String>,
    pub derived_from: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    pub link_memory_ids: Vec<String>,
    pub precondition: WritePrecondition,
}

pub(super) struct AssetTreeCommand {
    pub query: Option<String>,
    pub kind: Option<String>,
    pub exclude_skills: bool,
    pub include_inactive: bool,
    pub scope_id: Option<String>,
}

pub(super) struct AssetClassifyCommand {
    pub items: Vec<AssetClassifyItem>,
    pub rename_folder: Option<RenameFolderSpec>,
    pub scope_id: Option<String>,
}

pub(super) struct AssetCandidatesCommand {
    pub status: Option<String>,
    pub limit: usize,
    pub scope_id: Option<String>,
}

pub(super) struct AssetDismissCandidateCommand {
    pub path: String,
}

pub(super) struct AssetListObjectsCommand {
    pub key: String,
    pub prefix: Option<String>,
    pub limit: usize,
}

pub(super) struct AssetDiscoverCommand {
    pub query: Option<String>,
    pub kind: Option<String>,
    pub exclude_skills: bool,
    pub include_inactive: bool,
    pub scope_id: Option<String>,
}

pub(super) struct AssetAccessCommand {
    pub key: String,
    pub subpath: Option<String>,
    pub materialize: bool,
}

pub(super) struct AssetRefreshCommand {
    pub key: String,
    pub precondition: WritePrecondition,
}

pub(super) struct AssetLifecycleCommand {
    pub action: AssetLifecycleAction,
    pub key: String,
    pub reason: Option<String>,
    pub replaced_by: Option<String>,
    pub precondition: WritePrecondition,
}

pub(super) enum AssetCommand {
    Register(AssetRegisterCommand),
    Describe(AssetDescribeCommand),
    Tree(AssetTreeCommand),
    Classify(AssetClassifyCommand),
    Candidates(AssetCandidatesCommand),
    DismissCandidate(AssetDismissCandidateCommand),
    ListObjects(AssetListObjectsCommand),
    Discover(AssetDiscoverCommand),
    Access(AssetAccessCommand),
    Refresh(AssetRefreshCommand),
    Lifecycle(AssetLifecycleCommand),
}

pub(super) fn first_non_empty_trimmed(a: Option<String>, b: Option<String>) -> Option<String> {
    a.into_iter()
        .chain(b)
        .map(|s| s.trim().to_string())
        .find(|s| !s.is_empty())
}

fn merge_single_classify_item(
    mut items: Vec<AssetClassifyItem>,
    asset_id: Option<String>,
    uri: Option<String>,
    virtual_path: Option<String>,
) -> HandlerResult<Vec<AssetClassifyItem>> {
    let has_singleton_field = asset_id.is_some() || uri.is_some() || virtual_path.is_some();
    if !has_singleton_field {
        return Ok(items);
    }
    if !items.is_empty() {
        return Err(Box::new(err_resp(
            StatusCode::BAD_REQUEST,
            "cannot combine 'items' with singleton asset_id/uri/virtual_path fields",
        )));
    }
    let Some(id) = first_non_empty_trimmed(asset_id, uri) else {
        return Err(Box::new(err_resp(
            StatusCode::BAD_REQUEST,
            "asset_id or uri must be non-empty when classifying a single asset",
        )));
    };
    let Some(vp) = virtual_path else {
        return Err(Box::new(err_resp(
            StatusCode::BAD_REQUEST,
            "virtual_path is required when classifying a single asset",
        )));
    };
    items.push(AssetClassifyItem {
        asset_id: id,
        virtual_path: vp,
    });
    Ok(items)
}

impl AssetClassifyBody {
    pub(super) fn into_command(
        self,
        req_ctx: &DaemonRequestContext,
    ) -> HandlerResult<AssetClassifyCommand> {
        req_ctx.reject_explicit_precondition(
            self.expected_revision.as_deref(),
            "expected_revision is not supported on asset classify",
        )?;
        let scope_id = reconcile_scope_aliases(self.scope, self.scope_id)?;
        let items = merge_single_classify_item(
            self.items,
            self.asset_id,
            self.uri,
            self.virtual_path,
        )?;
        Ok(AssetClassifyCommand {
            items,
            rename_folder: self.rename_folder,
            scope_id,
        })
    }
}

fn into_register_cmd(
    body: AssetManageBody,
    req_ctx: &DaemonRequestContext,
    scope_id: Option<String>,
) -> HandlerResult<AssetCommand> {
    let precondition = req_ctx.resolve_precondition(body.expected_revision.as_deref())?;
    Ok(AssetCommand::Register(AssetRegisterCommand {
        source_url: body.source_url,
        uri: body.uri,
        asset_id: body.asset_id,
        title: body.title,
        description: body.description,
        kind: body.kind,
        granularity: body.granularity,
        when_to_use: body.when_to_use,
        not_for: body.not_for,
        aliases: body.aliases,
        entities: body.entities,
        access_recipe: body.access_recipe,
        coverage: body.coverage,
        virtual_path: body.virtual_path,
        derived_from: body.derived_from,
        tags: body.tags,
        link_memory_ids: body.link_memory_ids,
        object_count: body.object_count,
        byte_size: body.byte_size,
        schema: body.schema,
        allow_unverified: body.allow_unverified,
        inline_bundle: body.inline_bundle,
        scope_id,
        precondition,
    }))
}

fn into_describe_cmd(
    body: AssetManageBody,
    req_ctx: &DaemonRequestContext,
) -> HandlerResult<AssetCommand> {
    let precondition = req_ctx.resolve_precondition(body.expected_revision.as_deref())?;
    Ok(AssetCommand::Describe(AssetDescribeCommand {
        asset_id: body.asset_id,
        uri: body.uri,
        title: body.title,
        description: body.description,
        granularity: body.granularity,
        when_to_use: body.when_to_use,
        not_for: body.not_for,
        aliases: body.aliases,
        entities: body.entities,
        access_recipe: body.access_recipe,
        coverage: body.coverage,
        virtual_path: body.virtual_path,
        derived_from: body.derived_from,
        tags: body.tags,
        link_memory_ids: body.link_memory_ids,
        precondition,
    }))
}

fn into_lifecycle_cmd(
    body: AssetManageBody,
    req_ctx: &DaemonRequestContext,
    action: AssetLifecycleAction,
) -> HandlerResult<AssetCommand> {
    let precondition = req_ctx.resolve_precondition(body.expected_revision.as_deref())?;
    let Some(key) = first_non_empty_trimmed(body.asset_id, body.uri) else {
        return Err(Box::new(err_resp(
            StatusCode::BAD_REQUEST,
            "asset_id or uri is required",
        )));
    };
    Ok(AssetCommand::Lifecycle(AssetLifecycleCommand {
        action,
        key,
        reason: body.reason,
        replaced_by: body.replaced_by,
        precondition,
    }))
}

fn into_classify_cmd(
    body: AssetManageBody,
    req_ctx: &DaemonRequestContext,
    scope_id: Option<String>,
) -> HandlerResult<AssetCommand> {
    req_ctx.reject_explicit_precondition(
        body.expected_revision.as_deref(),
        "expected_revision is not supported on asset classify",
    )?;
    let items = merge_single_classify_item(
        body.items,
        body.asset_id,
        body.uri,
        body.virtual_path,
    )?;
    Ok(AssetCommand::Classify(AssetClassifyCommand {
        items,
        rename_folder: body.rename_folder,
        scope_id,
    }))
}

impl AssetManageBody {
    pub(super) fn into_command(
        self,
        req_ctx: &DaemonRequestContext,
    ) -> HandlerResult<AssetCommand> {
        let reconciled_scope = reconcile_scope_aliases(self.scope.clone(), self.scope_id.clone())?;
        match self.action.as_str() {
            "register" => into_register_cmd(self, req_ctx, reconciled_scope),
            "describe" => into_describe_cmd(self, req_ctx),
            "tree" => Ok(AssetCommand::Tree(AssetTreeCommand {
                query: self.query,
                kind: self.kind,
                exclude_skills: self.exclude_skills,
                include_inactive: self.include_inactive,
                scope_id: reconciled_scope,
            })),
            "classify" => into_classify_cmd(self, req_ctx, reconciled_scope),
            "candidates" => Ok(AssetCommand::Candidates(AssetCandidatesCommand {
                status: self.status,
                limit: self.limit.unwrap_or(50),
                scope_id: reconciled_scope,
            })),
            "dismiss_candidate" => {
                req_ctx.reject_explicit_precondition(
                    self.expected_revision.as_deref(),
                    "expected_revision / If-Match is not supported on asset dismiss_candidate",
                )?;
                Ok(AssetCommand::DismissCandidate(AssetDismissCandidateCommand {
                    path: self.path.unwrap_or_default(),
                }))
            }
            "list_objects" => Ok(AssetCommand::ListObjects(AssetListObjectsCommand {
                key: first_non_empty_trimmed(self.asset_id, self.uri).unwrap_or_default(),
                prefix: self.prefix.or(self.subpath),
                limit: self.limit.unwrap_or(100),
            })),
            "discover" => Ok(AssetCommand::Discover(AssetDiscoverCommand {
                query: self.query,
                kind: self.kind,
                exclude_skills: self.exclude_skills,
                include_inactive: self.include_inactive,
                scope_id: reconciled_scope,
            })),
            "access" => Ok(AssetCommand::Access(AssetAccessCommand {
                key: first_non_empty_trimmed(self.asset_id, self.uri).unwrap_or_default(),
                subpath: self.subpath,
                materialize: self.materialize.unwrap_or(false),
            })),
            "refresh" => {
                let precondition =
                    req_ctx.resolve_precondition(self.expected_revision.as_deref())?;
                Ok(AssetCommand::Refresh(AssetRefreshCommand {
                    key: first_non_empty_trimmed(self.asset_id, self.uri).unwrap_or_default(),
                    precondition,
                }))
            }
            "disable" => into_lifecycle_cmd(self, req_ctx, AssetLifecycleAction::Disable),
            "enable" => into_lifecycle_cmd(self, req_ctx, AssetLifecycleAction::Enable),
            "deprecate" => into_lifecycle_cmd(self, req_ctx, AssetLifecycleAction::Deprecate),
            other => Err(Box::new(err_resp(
                StatusCode::BAD_REQUEST,
                format!("unknown asset action: {}", other),
            ))),
        }
    }
}
