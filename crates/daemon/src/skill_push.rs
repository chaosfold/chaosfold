//! Single-lock Skill Push service (`S4_01` P0).
//!
//! Downward leaf module (zero intra-crate dependencies; depends ONLY on `kernel_core`,
//! `kernel_store`, `kernel_app`) shared by both `skill_handlers::actions::handle_push` and
//! `handlers::asset_refresh` so every cached/local skill mutation acquires `skill_fs_lock` once,
//! rejects inactive or stale caches, enforces symlink/manifest/SecretGuard checks, and commits
//! via one `AssetUpsert` factory.

use kernel_app::common::{commit_with_implicit_cas, guard_fields_mut, guard_mut, ControlPlaneError};
use kernel_core::error::CoreError;
use kernel_core::models::{now_utc_rfc3339, AssetRecord};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::skill_bundle::{
    collect_skill_bundle, derive_skill_cache_slug, effective_skill_bundle_hash,
    ensure_no_dual_skill_cache_dirs, extract_inline_skill_files, inspect_skill_cache_manifest,
    resolve_materialized_skill_dir, sync_bundle_manifest, SkillBundle, SkillManifestStatus,
    BUNDLE_MANIFEST_FILE,
};
use kernel_store::{RevisionCheck, RevisionTarget, Store};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(crate) fn bump_version_label(prev: Option<&str>, changed: bool) -> String {
    match prev {
        None => "v1".to_string(),
        Some(ver) if !changed => ver.to_string(),
        Some(ver) => {
            let n = ver
                .strip_prefix('v')
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(1);
            format!("v{}", n + 1)
        }
    }
}

pub(crate) fn inactive_asset_error_message(asset: &AssetRecord) -> Option<String> {
    match asset.verification_status.as_str() {
        "deprecated" => {
            let reason = asset
                .provenance
                .get("deprecation_reason")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            let replaced_by = asset
                .provenance
                .get("replaced_by")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            let mut msg = format!(
                "'{}' ({}) is deprecated and cannot be materialized",
                asset.title, asset.uri
            );
            if let Some(r) = reason {
                msg.push_str(&format!(": {}", r));
            }
            if let Some(rep) = replaced_by {
                msg.push_str(&format!(". Use '{}' instead.", rep));
            } else {
                msg.push_str(
                    ". Run `chaosfold skill enable` / `chaosfold asset enable` only if restoring it.",
                );
            }
            Some(msg)
        }
        "disabled" => {
            let reason = asset
                .provenance
                .get("disabled_reason")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            let mut msg = format!("'{}' ({}) is disabled", asset.title, asset.uri);
            if let Some(r) = reason {
                msg.push_str(&format!(": {}", r));
            }
            msg.push_str(
                ". Run `chaosfold skill enable` / `chaosfold asset enable` to re-enable it.",
            );
            Some(msg)
        }
        _ => None,
    }
}

pub(crate) struct SkillPushOutcome {
    pub pushed: bool,
    pub asset_id: String,
    pub slug: String,
    pub uri: String,
    pub version: String,
    pub revision: Option<String>,
    pub asset: Option<AssetRecord>,
    pub file_count: usize,
    pub total_bytes: i64,
    pub bundle_blake3: String,
    pub skipped_files: Vec<String>,
    pub manifest_warning: Option<String>,
}

fn paths_same_location(a: &Path, b: &Path) -> bool {
    a == b
        || match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            (Ok(ca), Ok(cb)) => ca == cb,
            _ => false,
        }
}

fn manifest_dir_for_push(source_path: &Path) -> PathBuf {
    if source_path.is_file() {
        match source_path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        }
    } else {
        source_path.to_path_buf()
    }
}

fn hash_prefix(raw: &str) -> String {
    raw.chars().take(12).collect()
}

struct PreparedPush {
    manifest_dir: PathBuf,
    is_file_source: bool,
    is_implicit_cache: bool,
    bundle: SkillBundle,
}

fn guard_bundle_mut(store: &Store, bundle: &mut SkillBundle) -> Result<(), ControlPlaneError> {
    for content in bundle.files.values_mut() {
        guard_mut(store, content)?;
    }
    guard_fields_mut(store, &mut [&mut bundle.title, &mut bundle.description])?;
    bundle.recompute_integrity();
    Ok(())
}

fn ensure_push_manifest_ownership(
    source_path: &Path,
    manifest_dir: &Path,
    uri: &str,
) -> Result<(), ControlPlaneError> {
    if let Ok(meta) = std::fs::symlink_metadata(source_path) {
        if meta.file_type().is_symlink() {
            return Err(ControlPlaneError::ConflictMessage(format!(
                "refusing skill push for '{}': source path is a symlink",
                uri
            )));
        }
    }
    if !manifest_dir.exists() {
        return Ok(());
    }
    match inspect_skill_cache_manifest(manifest_dir, uri) {
        SkillManifestStatus::WrongUri(other) => Err(ControlPlaneError::ConflictMessage(format!(
            "refusing skill push for '{}': directory manifest belongs to '{}'",
            uri, other
        ))),
        SkillManifestStatus::Malformed(reason) => Err(ControlPlaneError::ConflictMessage(format!(
            "refusing skill push for '{}': {}",
            uri, reason
        ))),
        SkillManifestStatus::Valid(_) | SkillManifestStatus::Missing => Ok(()),
    }
}

fn ensure_push_baseline_current(
    manifest_dir: &Path,
    is_implicit_cache: bool,
    uri: &str,
    prev_hash: Option<&str>,
) -> Result<(), ControlPlaneError> {
    let Some(prev_hash) = prev_hash.filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    match inspect_skill_cache_manifest(manifest_dir, uri) {
        SkillManifestStatus::Valid(base_hash) if base_hash != prev_hash => {
            Err(ControlPlaneError::ConflictMessage(format!(
                "refusing stale skill push for '{}': local directory baseline ({}) differs from persisted bundle ({}). Reconcile with the latest saved version or run `chaosfold skill save <dir> --uri {}` explicitly.",
                uri,
                hash_prefix(&base_hash),
                hash_prefix(prev_hash),
                uri,
            )))
        }
        SkillManifestStatus::WrongUri(other) => Err(ControlPlaneError::ConflictMessage(format!(
            "refusing skill push for '{}': directory manifest belongs to '{}'",
            uri, other
        ))),
        SkillManifestStatus::Malformed(reason) => Err(ControlPlaneError::ConflictMessage(format!(
            "refusing skill push for '{}': {}",
            uri, reason
        ))),
        SkillManifestStatus::Missing if is_implicit_cache => {
            Err(ControlPlaneError::ConflictMessage(format!(
                "refusing stale skill push for '{}': materialized cache is missing '{}' baseline manifest; pass `--path <dir>` explicitly or run `chaosfold skill save <dir> --uri {}`.",
                uri, BUNDLE_MANIFEST_FILE, uri
            )))
        }
        SkillManifestStatus::Valid(_) | SkillManifestStatus::Missing => Ok(()),
    }
}

fn ensure_no_tracked_files_skipped(
    asset: &AssetRecord,
    bundle: &SkillBundle,
) -> Result<(), ControlPlaneError> {
    if bundle.skipped_files.is_empty() {
        return Ok(());
    }
    let Some(prev_files) = extract_inline_skill_files(&asset.schema) else {
        return Ok(());
    };
    let dropped: Vec<&str> = prev_files
        .keys()
        .filter(|tracked| {
            bundle.skipped_files.iter().any(|s| {
                tracked.as_str() == s.as_str() || tracked.starts_with(&format!("{}/", s))
            })
        })
        .map(String::as_str)
        .collect();
    if !dropped.is_empty() {
        return Err(ControlPlaneError::BadRequest(format!(
            "refusing to push '{}': previously tracked file(s) [{}] were skipped during collection (oversized, binary, non-UTF-8, or symlink)",
            asset.uri,
            dropped.join(", ")
        )));
    }
    Ok(())
}

fn resolve_push_source_dir(
    store: &Store,
    explicit_path: Option<&str>,
    asset: &AssetRecord,
) -> Result<(PathBuf, PathBuf, bool), ControlPlaneError> {
    if let Some(raw) = explicit_path.map(str::trim).filter(|s| !s.is_empty()) {
        let p: PathBuf = Path::new(raw).components().collect();
        if p.is_file() {
            let confirmed_single_file = asset.object_count <= 1
                && extract_inline_skill_files(&asset.schema).is_some_and(|m| m.len() == 1);
            if !confirmed_single_file {
                return Err(ControlPlaneError::BadRequest(format!(
                    "skill '{}' tracks multiple or legacy files; pass the skill directory path instead of '{}' so companion files are not dropped",
                    asset.uri, raw
                )));
            }
        }
        let manifest_dir = manifest_dir_for_push(&p);
        return Ok((p, manifest_dir, false));
    }
    match ensure_no_dual_skill_cache_dirs(store.cache_dir(), &asset.uri, &asset.id) {
        Ok(()) => {}
        Err(CoreError::Conflict(msg)) => {
            return Err(ControlPlaneError::ConflictMessage(format!(
                "{}; or pass `--path` explicitly",
                msg
            )));
        }
        Err(e) => return Err(ControlPlaneError::Internal(e.to_string())),
    }
    let dir = resolve_materialized_skill_dir(store.cache_dir(), &asset.uri, &asset.id);
    Ok((dir.clone(), dir, true))
}

fn prepare_push_bundle(
    store: &Store,
    explicit_path: Option<&str>,
    asset: &AssetRecord,
) -> Result<PreparedPush, ControlPlaneError> {
    let (source_path, manifest_dir, is_implicit_cache) =
        resolve_push_source_dir(store, explicit_path, asset)?;
    let is_file_source = source_path.is_file();
    ensure_push_manifest_ownership(&source_path, &manifest_dir, &asset.uri)?;
    let mut bundle = collect_skill_bundle(&source_path)
        .map_err(|e| ControlPlaneError::BadRequest(e.to_string()))?;
    ensure_push_manifest_ownership(&source_path, &manifest_dir, &asset.uri)?;
    ensure_no_tracked_files_skipped(asset, &bundle)?;
    guard_bundle_mut(store, &mut bundle)?;
    Ok(PreparedPush {
        manifest_dir,
        is_file_source,
        is_implicit_cache,
        bundle,
    })
}

fn refresh_skill_cache_manifest_if_eligible(
    store: &Store,
    prep: &PreparedPush,
    uri: &str,
    asset_id: &str,
    committed: bool,
) -> Option<String> {
    if !prep.manifest_dir.is_dir() {
        return None;
    }
    let can_stamp = match inspect_skill_cache_manifest(&prep.manifest_dir, uri) {
        SkillManifestStatus::Valid(_) => true,
        SkillManifestStatus::Missing => {
            let resolved = resolve_materialized_skill_dir(store.cache_dir(), uri, asset_id);
            paths_same_location(&prep.manifest_dir, &resolved)
                && ensure_no_dual_skill_cache_dirs(store.cache_dir(), uri, asset_id).is_ok()
        }
        SkillManifestStatus::WrongUri(_) | SkillManifestStatus::Malformed(_) => false,
    };
    if !can_stamp {
        return None;
    }
    if prep.is_file_source
        && !committed
        && !collect_skill_bundle(&prep.manifest_dir).is_ok_and(|dir_b| {
            dir_b.skipped_files.is_empty() && dir_b.bundle_blake3 == prep.bundle.bundle_blake3
        })
    {
        return None;
    }
    if let Err(err) = sync_bundle_manifest(
        &prep.manifest_dir,
        uri,
        &prep.bundle.bundle_blake3,
        &prep.bundle.files,
    ) {
        tracing::warn!("failed to refresh skill cache manifest after push: {err}");
        return Some(format!("failed to refresh skill cache manifest: {err}"));
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SkillPushMode {
    /// Explicit `chaosfold skill push`: bumps version label and marks bundle as managed.
    SkillPush,
    /// `chaosfold asset refresh` on a materialized cache skill: preserves existing
    /// `current_version` and `storage_mode` while enforcing all push guards and CAS.
    CachedAssetRefresh,
}

/// Sole daemon `AssetUpsert` factory for skill bundle push & cached skill refresh (`ARCH-E028`).
fn build_push_upsert_op(
    asset: AssetRecord,
    bundle: &SkillBundle,
    next_ver: &str,
    mode: SkillPushMode,
) -> (String, String, OpPayload) {
    let slug = derive_skill_cache_slug(&asset.uri, &asset.id);
    let existing_portable = asset
        .schema
        .get("portable_rel_path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let (next_storage_mode, next_source_url, next_mount_name, next_remote_prefix, next_portable) =
        match mode {
            SkillPushMode::SkillPush => {
                let portable_rel = existing_portable.unwrap_or_else(|| format!("./skills/{slug}"));
                (
                    "managed".to_string(),
                    portable_rel.clone(),
                    "control_plane".to_string(),
                    portable_rel.clone(),
                    Some(portable_rel),
                )
            }
            SkillPushMode::CachedAssetRefresh => (
                asset.storage_mode,
                asset.source_url,
                asset.mount_name,
                asset.remote_prefix,
                existing_portable,
            ),
        };
    let next_schema = bundle.to_schema_json(next_portable.as_deref());
    let next_desc = if !bundle.description.is_empty() {
        bundle.description.clone()
    } else {
        asset.description
    };
    let id = asset.id.clone();
    let scope_id = asset.scope_id;
    let op = OpPayload::AssetUpsert {
        id: asset.id,
        uri: asset.uri,
        title: asset.title,
        description: next_desc,
        kind: "skill".into(),
        storage_mode: next_storage_mode,
        source_url: next_source_url,
        mount_name: next_mount_name,
        remote_prefix: next_remote_prefix,
        local_blob_sha256: asset.local_blob_sha256,
        mime_type: "text/markdown".into(),
        byte_size: bundle.total_bytes,
        object_count: bundle.files.len() as i64,
        etag: format!("bundle:{}", &bundle.bundle_blake3[..16]),
        schema: next_schema,
        descriptor: asset.descriptor,
        current_version: next_ver.to_string(),
        tags: asset.tags,
        derived_from: asset.derived_from,
        provenance: asset.provenance,
        verification_status: "verified".into(),
        timestamp: now_utc_rfc3339(),
    };
    (id, scope_id, op)
}

fn validate_skill_push_fresh_asset(
    fresh: &AssetRecord,
    exp_rev: Option<&str>,
    expected_prev_hash: Option<&str>,
) -> anyhow::Result<()> {
    if let Some(exp) = exp_rev {
        if fresh.revision != exp {
            return Err(anyhow::Error::new(kernel_store::RevisionConflictError {
                target: fresh.id.clone(),
                expected: exp.to_string(),
                actual: fresh.revision.clone(),
            }));
        }
    }
    if let Some(msg) = inactive_asset_error_message(fresh) {
        return Err(CoreError::Conflict(msg).into());
    }
    if effective_skill_bundle_hash(&fresh.schema).as_deref() != expected_prev_hash {
        return Err(CoreError::Conflict(format!(
            "refusing stale skill push for '{}': persisted bundle changed concurrently; reconcile before retrying",
            fresh.uri
        ))
        .into());
    }
    Ok(())
}

fn map_skill_push_commit_err(
    store: &Store,
    auth_cap: &kernel_app::common::CallerReadCap,
    asset_id: &str,
    err: anyhow::Error,
) -> ControlPlaneError {
    if let Ok(Some(cur)) = store.get_asset(asset_id) {
        if let Err(forb) = auth_cap.ensure_entity_in_scope(store, "skill", asset_id, &cur.scope_id)
        {
            return forb;
        }
        return ControlPlaneError::from_commit_error(err, serde_json::json!(cur));
    }
    ControlPlaneError::from_commit_error(err, serde_json::Value::Null)
}

fn commit_skill_push_cas(
    store: &Store,
    auth_cap: &kernel_app::common::CallerReadCap,
    actor: ActorRef,
    asset_id: &str,
    expected_prev_hash: Option<&str>,
    bundle: &SkillBundle,
    mode: SkillPushMode,
    expected_revision: Option<&str>,
) -> Result<(String, String, AssetRecord, bool), ControlPlaneError> {
    let attempt_res: Result<Result<(String, String, AssetRecord, bool), ControlPlaneError>, anyhow::Error> =
        commit_with_implicit_cas(expected_revision, |exp_rev| {
            let fresh = store
                .get_asset(asset_id)?
                .ok_or_else(|| CoreError::NotFound(format!("skill asset disappeared during push: {asset_id}")))?;
            if let Err(forb) =
                auth_cap.ensure_entity_in_scope(store, "skill", asset_id, &fresh.scope_id)
            {
                return Ok(Err(forb));
            }
            validate_skill_push_fresh_asset(&fresh, exp_rev, expected_prev_hash)?;
            if expected_prev_hash == Some(bundle.bundle_blake3.as_str())
                && (mode != SkillPushMode::SkillPush
                    || (fresh.storage_mode == "managed" && fresh.mount_name == "control_plane"))
            {
                return Ok(Ok((fresh.id.clone(), fresh.current_version.clone(), fresh, false)));
            }
            let next_ver = bump_version_label(Some(&fresh.current_version), mode == SkillPushMode::SkillPush);
            let chk = RevisionCheck {
                target: RevisionTarget::Asset(fresh.id.clone()),
                expected_revision: exp_rev.map(ToString::to_string).unwrap_or_else(|| fresh.revision.clone()),
            };
            let (req_id, scope_id, op) = build_push_upsert_op(fresh, bundle, &next_ver, mode);
            let mut outcome = store.commit_ops_checked_with_outcome(actor.clone(), Some(&scope_id), vec![op], &chk)?;
            let changed = outcome.assets.iter().any(|a| a.changed);
            let canonical_id = outcome.canonical_asset_id(&req_id).unwrap_or(&req_id).to_string();
            let committed_asset = outcome
                .asset_records
                .remove(&canonical_id)
                .or_else(|| outcome.asset_records.remove(&req_id))
                .filter(|a| effective_skill_bundle_hash(&a.schema).as_deref() == Some(bundle.bundle_blake3.as_str()))
                .ok_or_else(|| {
                    CoreError::Conflict(format!("skill push for '{canonical_id}' was superseded by a newer revision or tombstone"))
                })?;
            let committed_ver = committed_asset.current_version.clone();
            Ok(Ok((canonical_id, committed_ver, committed_asset, changed)))
        });
    match attempt_res {
        Ok(inner) => inner,
        Err(err) => Err(map_skill_push_commit_err(store, auth_cap, asset_id, err)),
    }
}

fn load_and_authorize_skill_for_push(
    store: &Store,
    auth_cap: &kernel_app::common::CallerReadCap,
    asset_id: &str,
    expected_revision: Option<&str>,
) -> Result<AssetRecord, ControlPlaneError> {
    let asset = store
        .get_asset(asset_id)
        .map_err(|e| ControlPlaneError::Internal(e.to_string()))?
        .ok_or_else(|| ControlPlaneError::NotFound(format!("skill not found: {asset_id}")))?;
    auth_cap.ensure_entity_in_scope(store, "skill", asset_id, &asset.scope_id)?;
    if let Some(exp) = expected_revision {
        if asset.revision != exp {
            return Err(ControlPlaneError::RevisionConflict {
                expected: exp.to_string(),
                actual: asset.revision.clone(),
                current: serde_json::json!(asset),
            });
        }
    }
    if let Some(msg) = inactive_asset_error_message(&asset) {
        return Err(ControlPlaneError::ConflictMessage(msg));
    }
    Ok(asset)
}

/// Push a skill bundle from `explicit_path` (or the skill's materialized cache when `None`)
/// under a single acquisition of `skill_fs_lock`.
pub(crate) fn push_skill_from_path(
    store: &Store,
    skill_fs_lock: &Mutex<()>,
    auth_cap: &kernel_app::common::CallerReadCap,
    actor: ActorRef,
    asset_id: &str,
    explicit_path: Option<&str>,
    mode: SkillPushMode,
    expected_revision: Option<&str>,
) -> Result<SkillPushOutcome, ControlPlaneError> {
    let _skill_guard = skill_fs_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let asset = load_and_authorize_skill_for_push(store, auth_cap, asset_id, expected_revision)?;
    let slug = derive_skill_cache_slug(&asset.uri, &asset.id);
    let prep = prepare_push_bundle(store, explicit_path, &asset)?;
    let prev_hash = effective_skill_bundle_hash(&asset.schema);
    let needs_ownership_migration = mode == SkillPushMode::SkillPush
        && (asset.storage_mode != "managed" || asset.mount_name != "control_plane");
    if prev_hash.as_deref() == Some(prep.bundle.bundle_blake3.as_str())
        && !needs_ownership_migration
    {
        let fresh = load_and_authorize_skill_for_push(store, auth_cap, &asset.id, expected_revision)?;
        if effective_skill_bundle_hash(&fresh.schema).as_deref()
            == Some(prep.bundle.bundle_blake3.as_str())
            && (mode != SkillPushMode::SkillPush
                || (fresh.storage_mode == "managed" && fresh.mount_name == "control_plane"))
        {
            let manifest_warning =
                refresh_skill_cache_manifest_if_eligible(store, &prep, &fresh.uri, &fresh.id, false);
            let revision = Some(fresh.revision.clone());
            return Ok(SkillPushOutcome {
                pushed: false,
                asset_id: fresh.id.clone(),
                slug,
                uri: fresh.uri.clone(),
                version: fresh.current_version.clone(),
                revision,
                asset: Some(fresh),
                file_count: prep.bundle.files.len(),
                total_bytes: prep.bundle.total_bytes,
                bundle_blake3: prep.bundle.bundle_blake3,
                skipped_files: prep.bundle.skipped_files,
                manifest_warning,
            });
        }
    }
    ensure_push_baseline_current(
        &prep.manifest_dir,
        prep.is_implicit_cache,
        &asset.uri,
        prev_hash.as_deref(),
    )?;
    let (canonical_id, next_ver, committed_asset, changed) = commit_skill_push_cas(
        store,
        auth_cap,
        actor,
        &asset.id,
        prev_hash.as_deref(),
        &prep.bundle,
        mode,
        expected_revision,
    )?;
    let manifest_warning =
        refresh_skill_cache_manifest_if_eligible(store, &prep, &asset.uri, &canonical_id, changed);
    let revision = Some(committed_asset.revision.clone());
    Ok(SkillPushOutcome {
        pushed: changed, asset_id: canonical_id, slug, uri: asset.uri, version: next_ver,
        revision, asset: Some(committed_asset), file_count: prep.bundle.files.len(),
        total_bytes: prep.bundle.total_bytes, bundle_blake3: prep.bundle.bundle_blake3,
        skipped_files: prep.bundle.skipped_files, manifest_warning,
    })
}
