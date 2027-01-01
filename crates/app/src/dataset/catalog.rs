//! Shared catalog query & candidate dismissal services for REST, `/manage`, and offline CLI.

use crate::common::{
    CallerReadCap, CallerScopeCap, ControlPlaneError, RequestFacts, ScopePreset,
};
use kernel_core::models::{
    build_virtual_tree, AssetCandidateRecord, AssetRecord, VirtualTreeNode,
};
use kernel_core::scope::ScopeFilter;
use kernel_store::Store;

#[derive(Debug, Clone)]
pub struct AssetTreeCore {
    pub assets: Vec<AssetRecord>,
    pub root: VirtualTreeNode,
    pub folders: Vec<String>,
    pub total_assets: usize,
    pub unclassified_count: usize,
}

#[derive(Debug, Clone)]
pub struct AssetCandidatesResult {
    pub candidates: Vec<AssetCandidateRecord>,
    pub total: usize,
    pub existing_folders: Vec<String>,
}

/// Build the virtual directory tree over non-deleted assets matching `query`, `kind`,
/// `exclude_skills`, `include_inactive`, and `scope_filter`. Propagates store errors faithfully.
pub fn build_asset_tree_core(
    store: &Store,
    query: Option<&str>,
    kind: Option<&str>,
    exclude_skills: bool,
    include_inactive: bool,
    scope_filter: &ScopeFilter,
) -> Result<AssetTreeCore, ControlPlaneError> {
    let exclude_kind = (exclude_skills && kind.is_none()).then_some("skill");
    let assets = store
        .list_assets_filtered_excluding_kind(
            query,
            kind,
            exclude_kind,
            500,
            scope_filter,
            include_inactive,
        )
        .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
    let (root, folders, unclassified_count) = build_virtual_tree(&assets);
    let total_assets = assets.len();
    Ok(AssetTreeCore {
        assets,
        root,
        folders,
        total_assets,
        unclassified_count,
    })
}

/// Collect sorted existing virtual folders across active assets visible in `scope_filter`.
pub fn list_existing_virtual_folders(
    store: &Store,
    scope_filter: &ScopeFilter,
) -> Result<Vec<String>, ControlPlaneError> {
    let assets = store
        .list_assets(None, None, 500, scope_filter)
        .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
    let (_, folders, _) = build_virtual_tree(&assets);
    Ok(folders)
}

/// List passively discovered asset candidates alongside existing virtual folders visible in
/// `scope_filter`. Defaults to `"pending"` only when `status` is `None` (preserving explicit `""`).
pub fn list_asset_candidates_with_folders(
    store: &Store,
    status: Option<&str>,
    limit: usize,
    scope_filter: &ScopeFilter,
) -> Result<AssetCandidatesResult, ControlPlaneError> {
    let st = status.map(str::trim).unwrap_or("pending");
    if limit == 0 {
        let existing_folders = list_existing_virtual_folders(store, scope_filter)?;
        return Ok(AssetCandidatesResult {
            candidates: Vec::new(),
            total: 0,
            existing_folders,
        });
    }
    let fetch_limit = if matches!(scope_filter, ScopeFilter::All) {
        limit
    } else {
        usize::MAX
    };
    let mut candidates = store
        .list_asset_candidates(Some(st), fetch_limit)
        .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
    if !matches!(scope_filter, ScopeFilter::All) {
        let resolved_filter = store.resolve_scope_filter(scope_filter.clone());
        let mut filtered = Vec::with_capacity(candidates.len().min(limit));
        for cand in candidates {
            let owner_scope = derive_candidate_owner_scope(store, &cand)?;
            let canon_owner = store.resolve_canonical_scope(&owner_scope);
            if resolved_filter.matches(&canon_owner) {
                filtered.push(cand);
                if filtered.len() >= limit {
                    break;
                }
            }
        }
        candidates = filtered;
    }
    let existing_folders = list_existing_virtual_folders(store, scope_filter)?;
    let total = candidates.len();
    Ok(AssetCandidatesResult {
        candidates,
        total,
        existing_folders,
    })
}

fn derive_candidate_owner_scope(
    store: &Store,
    cand: &AssetCandidateRecord,
) -> Result<String, ControlPlaneError> {
    let facts = RequestFacts {
        header_session_id: (!cand.session_id.trim().is_empty()).then(|| cand.session_id.clone()),
        header_cwd: (!cand.cwd.trim().is_empty()).then(|| cand.cwd.clone()),
        ..RequestFacts::default()
    };
    let cap = CallerScopeCap::derive(store, &facts, ScopePreset::ScopedAction, None)?;
    Ok(cap.active_scope().to_string())
}

/// Scope-authorized dismissal of a discovered asset candidate: derives the candidate's
/// owner scope through `CallerScopeCap` (session > cwd > personal) before dismissing it.
pub fn dismiss_asset_candidate_with_cap(
    store: &Store,
    raw_path: &str,
    auth_cap: &CallerReadCap,
) -> Result<bool, ControlPlaneError> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err(ControlPlaneError::BadRequest("path is required".into()));
    }
    let Some(cand) = store
        .get_asset_candidate(trimmed)
        .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
    else {
        return Ok(false);
    };
    let owner_scope = derive_candidate_owner_scope(store, &cand)?;
    auth_cap.ensure_entity_in_scope(store, "asset candidate", trimmed, &owner_scope)?;
    store
        .set_asset_candidate_status(trimmed, "dismissed")
        .map_err(|e| ControlPlaneError::Internal(e.to_string()))
}

/// Single semantic authority for dismissing a discovered asset candidate across REST, `/manage`,
/// and offline CLI: trims `raw_path`, rejects empty paths, and propagates store errors.
pub fn dismiss_asset_candidate(store: &Store, raw_path: &str) -> Result<bool, ControlPlaneError> {
    let all_cap = CallerReadCap::from_canonical_filter(ScopeFilter::All);
    dismiss_asset_candidate_with_cap(store, raw_path, &all_cap)
}
