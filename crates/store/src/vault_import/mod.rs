mod edges;
mod plan;
mod scan;
mod skills;

use crate::{RevisionCheck, RevisionTarget, Store};
use anyhow::{bail, Result};
use chrono::Utc;
use kernel_core::branding::DEFAULT_SCOPE_ID;
use kernel_core::models::EdgeKind;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::vault::{
    VaultExportedSkillEntry, VaultImportFormat, VaultImportItemSummary, VaultImportOptions,
    VaultImportReport, VaultSecretFinding,
};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub(super) struct ScannedNote {
    pub(super) rel_path: String,
    pub(super) rel_no_ext: String,
    pub(super) dir_rel: String,
    pub(super) stem: String,
    pub(super) is_vault_export: bool,
    pub(super) key: String,
    pub(super) title: String,
    pub(super) description: String,
    pub(super) body: String,
    pub(super) layer: String,
    pub(super) status: String,
    pub(super) is_init: bool,
    pub(super) freshness_profile: String,
    pub(super) scope_id: String,
    pub(super) pattern_key: String,
    pub(super) component: String,
    pub(super) kind: String,
    pub(super) stage: String,
    pub(super) actionability: String,
    pub(super) verification_status: String,
    pub(super) last_confirmed_at: Option<String>,
    pub(super) tags: Vec<String>,
    pub(super) aliases: Vec<String>,
    pub(super) related_files: Vec<String>,
    pub(super) related_symbols: Vec<String>,
    pub(super) provenance: Value,
    pub(super) controlled_edges: Vec<(EdgeKind, String)>,
    pub(super) wikilinks: Vec<String>,
    pub(super) md_links: Vec<String>,
    pub(super) embeds: Vec<String>,
}

#[derive(Debug, Clone)]
pub(super) struct PlannedRouter {
    pub(super) key: String,
    pub(super) title: String,
    pub(super) description: String,
    pub(super) scope_id: String,
    pub(super) dir_rel: String,
    pub(super) parent_key: Option<String>,
}

pub(super) struct VaultScanResult {
    pub(super) notes: Vec<ScannedNote>,
    pub(super) attachments_set: BTreeSet<String>,
    pub(super) skill_candidates: Vec<(String, String, PathBuf)>,
    pub(super) manifest_skills_by_slug: HashMap<String, VaultExportedSkillEntry>,
    pub(super) warnings: Vec<String>,
}

#[derive(Default)]
pub(super) struct ImportPlanAcc {
    pub(super) items: Vec<VaultImportItemSummary>,
    pub(super) blocked_secrets: Vec<VaultSecretFinding>,
    pub(super) blocked_keys: HashSet<String>,
    pub(super) masked_secrets: usize,
    pub(super) memories_created: usize,
    pub(super) memories_updated: usize,
    pub(super) skipped_existing: usize,
    pub(super) skills_created: usize,
    pub(super) skills_updated: usize,
    pub(super) skills_skipped: usize,
    pub(super) available_skill_uris: HashSet<String>,
    pub(super) ops: Vec<(String, OpPayload)>,
    pub(super) checks: Vec<RevisionCheck>,
    pub(super) checked_memory_keys: HashSet<String>,
    pub(super) checked_asset_uris: HashSet<String>,
}

impl ImportPlanAcc {
    pub(super) fn record_memory_check(&mut self, key: &str, expected_revision: String) {
        if self.checked_memory_keys.insert(key.to_string()) {
            self.checks.push(RevisionCheck {
                target: RevisionTarget::Memory(key.to_string()),
                expected_revision,
            });
        }
    }

    pub(super) fn record_asset_check(&mut self, uri: &str, expected_revision: String) {
        if self.checked_asset_uris.insert(uri.to_string()) {
            self.checks.push(RevisionCheck {
                target: RevisionTarget::Asset(uri.to_string()),
                expected_revision,
            });
        }
    }
}

pub(crate) struct PreparedVaultImport {
    pub(crate) ops: Vec<(String, OpPayload)>,
    pub(crate) checks: Vec<RevisionCheck>,
    pub(crate) report: VaultImportReport,
}

fn validate_import_inputs<'a>(
    store: &Store,
    src_dir: &Path,
    opts: &'a VaultImportOptions,
) -> Result<(PathBuf, &'a str, &'a str)> {
    if !src_dir.exists() || !src_dir.is_dir() {
        bail!("vault source directory does not exist: {}", src_dir.display());
    }
    let canon_root = fs::canonicalize(src_dir)?;
    if let Some(ref p) = opts.parent {
        let p_trim = p.trim();
        if !p_trim.is_empty() && store.get_memory(p_trim)?.is_none() {
            bail!("parent router memory not found: {}", p_trim);
        }
    }
    let default_prefix = match opts.format {
        VaultImportFormat::Obsidian => "obsidian",
        VaultImportFormat::ClaudeMemory => "claude-memory",
    };
    let effective_prefix = opts
        .key_prefix
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_prefix);
    let default_scope = opts
        .scope_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_SCOPE_ID);
    Ok((canon_root, effective_prefix, default_scope))
}

fn build_import_report(
    src_dir: &Path,
    opts: &VaultImportOptions,
    scanned: VaultScanResult,
    routers_planned: usize,
    edges_created: usize,
    edge_res: edges::EdgePlanOutput,
    acc: ImportPlanAcc,
) -> VaultImportReport {
    VaultImportReport {
        ok: true,
        dry_run: opts.dry_run,
        src_dir: src_dir.to_string_lossy().to_string(),
        format: opts.format.as_str().to_string(),
        notes_scanned: scanned.notes.len(),
        routers_planned,
        memories_created: acc.memories_created,
        memories_updated: acc.memories_updated,
        skipped_existing: acc.skipped_existing,
        skills_created: acc.skills_created,
        skills_updated: acc.skills_updated,
        skills_skipped: acc.skills_skipped,
        edges_created,
        unresolved_links: edge_res.unresolved_links.into_iter().collect(),
        ambiguous_links: edge_res.ambiguous_links.into_iter().collect(),
        attachments_found: scanned.attachments_set.into_iter().collect(),
        blocked_secrets: acc.blocked_secrets,
        masked_secrets: acc.masked_secrets,
        warnings: scanned.warnings,
        items: acc.items,
    }
}

pub(crate) fn plan_vault_import(
    store: &Store,
    src_dir: &Path,
    opts: &VaultImportOptions,
) -> Result<PreparedVaultImport> {
    let (canon_root, effective_prefix, default_scope) =
        validate_import_inputs(store, src_dir, opts)?;
    let now = Utc::now().to_rfc3339();
    let mut scanned =
        scan::scan_vault_source(&canon_root, opts, effective_prefix, default_scope, &now)?;
    let (planned_routers, router_edges) = plan::plan_folder_routers(
        &mut scanned.notes,
        src_dir,
        opts,
        effective_prefix,
        default_scope,
    );

    let existing_memories = store.list_memories(true)?;
    let existing_by_key: HashMap<String, &kernel_core::models::MemoryRecord> =
        existing_memories.iter().map(|m| (m.key.clone(), m)).collect();
    let link_idx = edges::build_link_indexes(&existing_memories, &scanned.notes);

    let mut acc = ImportPlanAcc::default();
    plan::plan_router_ops(store, &planned_routers, &existing_by_key, opts, &now, &mut acc)?;
    plan::plan_note_ops(store, &scanned.notes, &existing_by_key, opts, &now, &mut acc)?;
    skills::plan_skill_ops(
        &skills::SkillPlanCtx {
            store,
            manifest_skills_by_slug: &scanned.manifest_skills_by_slug,
            opts,
            default_scope,
            now: &now,
        },
        &scanned.skill_candidates,
        &mut scanned.warnings,
        &mut acc,
    )?;

    if opts.fail_on_secret && !acc.blocked_secrets.is_empty() {
        let paths: Vec<&str> = acc.blocked_secrets.iter().map(|b| b.path.as_str()).collect();
        bail!(
            "vault import aborted (--fail-on-secret): secrets detected in {}",
            paths.join(", ")
        );
    }

    let mut edge_res = edges::plan_import_edges(
        &edges::EdgePlanCtx {
            store,
            default_scope,
            idx: &link_idx,
            blocked_keys: &acc.blocked_keys,
            available_skill_uris: &acc.available_skill_uris,
        },
        &scanned.notes,
        router_edges,
        &mut scanned.attachments_set,
        &mut scanned.warnings,
    )?;
    let edges_created = edge_res.edge_ops.len();
    acc.ops.append(&mut edge_res.edge_ops);

    let ops = std::mem::take(&mut acc.ops);
    let checks = std::mem::take(&mut acc.checks);
    let report = build_import_report(
        src_dir,
        opts,
        scanned,
        planned_routers.len(),
        edges_created,
        edge_res,
        acc,
    );
    Ok(PreparedVaultImport { ops, checks, report })
}

/// Import an Obsidian Vault, Chaosfold exported directory, or Claude Code memory directory
/// into the active `Store` via a single atomic checked OpLog transaction (or report plan on `--dry-run`).
pub fn import_vault(
    store: &Store,
    src_dir: &Path,
    opts: &VaultImportOptions,
    actor: ActorRef,
) -> Result<VaultImportReport> {
    let prepared = plan_vault_import(store, src_dir, opts)?;
    if !opts.dry_run && !prepared.ops.is_empty() {
        store.commit_scoped_ops_checked_many(actor, prepared.ops, &prepared.checks)?;
    }
    Ok(prepared.report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RevisionConflictError;
    use kernel_core::vault::VaultConflictPolicy;
    use tempfile::TempDir;

    #[test]
    fn vault_import_rejects_concurrent_create_or_update_via_cas_checks() {
        let home = TempDir::new().unwrap();
        let store = Store::open(home.path()).unwrap();
        let vault = TempDir::new().unwrap();
        fs::write(vault.path().join("alpha.md"), "# Alpha\nInitial vault body\n").unwrap();

        let opts = VaultImportOptions {
            on_conflict: VaultConflictPolicy::Overwrite,
            ..VaultImportOptions::default()
        };
        let planned_create = plan_vault_import(&store, vault.path(), &opts).unwrap();
        assert!(!planned_create.checks.is_empty());

        // Concurrent writer creates `obsidian.alpha` before planned import commits -> create-only CAS fails!
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::MemoryUpsert {
                    id: kernel_core::models::new_ulid(),
                    key: "obsidian.alpha".into(),
                    name: "obsidian.alpha".into(),
                    title: "Concurrent".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "conceptual".into(),
                    description: "Concurrent".into(),
                    body: "Created concurrently".into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    last_updated_at: "2026-02-14T10:00:00Z".into(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: serde_json::json!({}),
                }],
            )
            .unwrap();
        let err_create = store
            .commit_scoped_ops_checked_many(
                ActorRef::default(),
                planned_create.ops,
                &planned_create.checks,
            )
            .unwrap_err();
        assert!(
            err_create.downcast_ref::<RevisionConflictError>().is_some(),
            "expected RevisionConflictError on concurrent create, got: {err_create:?}"
        );

        // Now plan an overwrite, mutate concurrently, and verify existing-revision CAS rejects stale overwrite
        let planned_upd = plan_vault_import(&store, vault.path(), &opts).unwrap();
        let existing = store.get_memory("obsidian.alpha").unwrap().unwrap();
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::MemoryUpsert {
                    id: existing.id,
                    key: existing.key,
                    name: existing.name,
                    title: "Mutated".into(),
                    layer: existing.layer,
                    status: existing.status,
                    is_init: existing.is_init,
                    freshness_profile: existing.freshness_profile,
                    description: "Mutated".into(),
                    body: "Updated concurrently".into(),
                    base_op_id: existing.revision,
                    causality: None,
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    last_updated_at: "2026-02-14T10:05:00Z".into(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: serde_json::json!({}),
                }],
            )
            .unwrap();
        let err_upd = store
            .commit_scoped_ops_checked_many(
                ActorRef::default(),
                planned_upd.ops,
                &planned_upd.checks,
            )
            .unwrap_err();
        assert!(
            err_upd.downcast_ref::<RevisionConflictError>().is_some(),
            "expected RevisionConflictError on concurrent update, got: {err_upd:?}"
        );
    }
}
