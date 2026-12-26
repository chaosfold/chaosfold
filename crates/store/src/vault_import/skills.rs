use super::plan::guard_text_field;
use super::ImportPlanAcc;
use crate::Store;
use anyhow::Result;
use kernel_core::models::AssetDescriptor;
use kernel_core::ops::OpPayload;
use kernel_core::skill_bundle::{
    collect_skill_bundle, compute_skill_bundle_hash, derive_skill_cache_slug, SkillBundle,
};
use kernel_core::vault::{
    VaultConflictPolicy, VaultExportedSkillEntry, VaultImportItemSummary, VaultImportOptions,
    VaultSecretFinding,
};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

fn guard_skill_bundle(
    store: &Store,
    title: &str,
    description: &str,
    when_to_use: &str,
    files: &BTreeMap<String, String>,
) -> Result<(String, String, String, BTreeMap<String, String>, usize), Vec<String>> {
    let mut masked = 0usize;
    let mut findings = Vec::new();
    let t = guard_text_field(store, title, &mut findings, &mut masked);
    let d = guard_text_field(store, description, &mut findings, &mut masked);
    let w = guard_text_field(store, when_to_use, &mut findings, &mut masked);
    let mut out_files = BTreeMap::new();
    for (k, v) in files {
        out_files.insert(
            k.clone(),
            guard_text_field(store, v, &mut findings, &mut masked),
        );
    }
    if !findings.is_empty() {
        return Err(findings);
    }
    Ok((t, d, w, out_files, masked))
}

fn bump_import_skill_version(prev: &str, changed: bool) -> String {
    if !changed {
        return prev.to_string();
    }
    let next = prev
        .strip_prefix('v')
        .and_then(|n| n.parse::<u32>().ok())
        .map(|n| n + 1)
        .unwrap_or(2);
    format!("v{}", next)
}

struct SkillImportMeta {
    uri: String,
    scope_id: String,
    raw_title: String,
    raw_desc: String,
    raw_when: String,
    verification_status: String,
    manifest_version: Option<String>,
}

fn resolve_skill_import_meta(
    bundle: &SkillBundle,
    m_entry: Option<&VaultExportedSkillEntry>,
    explicit_scope: Option<&str>,
    default_scope: &str,
) -> SkillImportMeta {
    let pick = |f: fn(&VaultExportedSkillEntry) -> &str| {
        m_entry
            .map(f)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };
    let raw_desc = pick(|m| &m.description).unwrap_or_else(|| bundle.description.clone());
    SkillImportMeta {
        uri: pick(|m| &m.uri).unwrap_or_else(|| format!("skill://workspace/{}", bundle.slug)),
        scope_id: explicit_scope
            .map(ToString::to_string)
            .or_else(|| pick(|m| &m.scope_id))
            .unwrap_or_else(|| default_scope.to_string()),
        raw_title: pick(|m| &m.title).unwrap_or_else(|| bundle.title.clone()),
        raw_when: pick(|m| &m.when_to_use).unwrap_or_else(|| raw_desc.clone()),
        raw_desc,
        verification_status: pick(|m| &m.verification_status).unwrap_or_else(|| "verified".into()),
        manifest_version: pick(|m| &m.current_version),
    }
}

struct SkillUpsertDraft<'a> {
    id: String,
    version: String,
    next_etag: String,
    g_title: String,
    g_desc: String,
    g_when: String,
    rel_dir: &'a str,
}

fn build_skill_asset_upsert_op(
    meta: &SkillImportMeta,
    bundle: &SkillBundle,
    draft: SkillUpsertDraft<'_>,
    opts: &VaultImportOptions,
    now: &str,
) -> OpPayload {
    let SkillUpsertDraft { id, version, next_etag, g_title, g_desc, g_when, rel_dir } = draft;
    let canonical_slug = derive_skill_cache_slug(&meta.uri, &bundle.slug);
    let portable_rel = format!("./skills/{}", canonical_slug);
    let descriptor = AssetDescriptor {
        granularity: "artifact".into(),
        catalog_status: "described".into(),
        when_to_use: g_when,
        not_for: String::new(),
        aliases: vec![canonical_slug.clone()],
        entities: Vec::new(),
        access_recipe: format!("chaosfold skill use {}", canonical_slug),
        coverage: String::new(),
        virtual_path: "Skills".into(),
    }
    .normalized("skill", bundle.files.len() as i64, &g_desc);

    OpPayload::AssetUpsert {
        id,
        uri: meta.uri.clone(),
        title: g_title,
        description: g_desc,
        kind: "skill".into(),
        storage_mode: "managed".into(),
        source_url: portable_rel.clone(),
        mount_name: "control_plane".into(),
        remote_prefix: portable_rel.clone(),
        local_blob_sha256: String::new(),
        mime_type: "text/markdown".into(),
        byte_size: bundle.total_bytes,
        object_count: bundle.files.len() as i64,
        etag: next_etag,
        schema: bundle.to_schema_json(Some(&portable_rel)),
        descriptor,
        current_version: version,
        tags: vec!["skill".into()],
        derived_from: Vec::new(),
        provenance: json!({
            "imported_from": opts.format.as_str(),
            "skill_dir": rel_dir,
        }),
        verification_status: meta.verification_status.clone(),
        timestamp: now.to_string(),
    }
}

fn resolve_skill_id_and_version(
    existing: Option<&kernel_core::models::AssetRecord>,
    next_etag: &str,
    manifest_version: Option<&str>,
    acc: &mut ImportPlanAcc,
) -> (String, String, &'static str) {
    if let Some(ex) = existing {
        acc.skills_updated += 1;
        (
            ex.id.clone(),
            bump_import_skill_version(&ex.current_version, ex.etag != next_etag),
            "updated",
        )
    } else {
        acc.skills_created += 1;
        (
            format!("ast_{}", kernel_core::models::new_ulid()),
            manifest_version.unwrap_or("v1").to_string(),
            "created",
        )
    }
}

pub(super) struct SkillPlanCtx<'a> {
    pub store: &'a Store,
    pub manifest_skills_by_slug: &'a HashMap<String, VaultExportedSkillEntry>,
    pub opts: &'a VaultImportOptions,
    pub default_scope: &'a str,
    pub now: &'a str,
}

fn plan_single_skill_op(
    ctx: &SkillPlanCtx<'_>,
    slug: &str,
    rel_dir: &str,
    skill_path: &Path,
    explicit_scope: Option<&str>,
    warnings: &mut Vec<String>,
    acc: &mut ImportPlanAcc,
) -> Result<()> {
    let SkillPlanCtx { store, manifest_skills_by_slug, opts, default_scope, now } = *ctx;
    let mut bundle = match collect_skill_bundle(skill_path) {
        Ok(b) => b,
        Err(e) => {
            warnings.push(format!("Skipped skill '{}': {}", rel_dir, e));
            return Ok(());
        }
    };
    let meta = resolve_skill_import_meta(
        &bundle,
        manifest_skills_by_slug.get(slug),
        explicit_scope,
        default_scope,
    );
    let existing = store.get_asset(&meta.uri)?;
    if existing.is_some() && opts.on_conflict == VaultConflictPolicy::Skip {
        acc.skills_skipped += 1;
        acc.items.push(VaultImportItemSummary {
            key: meta.uri,
            title: meta.raw_title,
            layer: "skill".into(),
            scope_id: meta.scope_id,
            action: "skipped".into(),
            source_rel_path: rel_dir.to_string(),
        });
        return Ok(());
    }
    let (g_title, g_desc, g_when, g_files, masked) = match guard_skill_bundle(
        store, &meta.raw_title, &meta.raw_desc, &meta.raw_when, &bundle.files,
    ) {
        Ok(v) => v,
        Err(findings) => {
            acc.blocked_secrets.push(VaultSecretFinding {
                path: rel_dir.to_string(),
                key: meta.uri,
                findings,
            });
            return Ok(());
        }
    };
    acc.masked_secrets += masked;
    bundle.files = g_files;
    bundle.bundle_blake3 = compute_skill_bundle_hash(&bundle.files);
    bundle.total_bytes = bundle.files.values().map(|s| s.len() as i64).sum();

    let next_etag = format!("bundle:{}", &bundle.bundle_blake3[..16]);
    let (id, version, action) = resolve_skill_id_and_version(
        existing.as_ref(),
        &next_etag,
        meta.manifest_version.as_deref(),
        acc,
    );
    acc.items.push(VaultImportItemSummary {
        key: meta.uri.clone(),
        title: g_title.clone(),
        layer: "skill".into(),
        scope_id: meta.scope_id.clone(),
        action: action.into(),
        source_rel_path: rel_dir.to_string(),
    });
    let expected_rev = existing.as_ref().map(|a| a.revision.clone()).unwrap_or_default();
    acc.record_asset_check(&meta.uri, expected_rev);
    let draft = SkillUpsertDraft { id, version, next_etag, g_title, g_desc, g_when, rel_dir };
    let op = build_skill_asset_upsert_op(&meta, &bundle, draft, opts, now);
    acc.ops.push((meta.scope_id, op));
    acc.available_skill_uris.insert(meta.uri);
    Ok(())
}

pub(super) fn plan_skill_ops(
    ctx: &SkillPlanCtx<'_>,
    skill_candidates: &[(String, String, PathBuf)],
    warnings: &mut Vec<String>,
    acc: &mut ImportPlanAcc,
) -> Result<()> {
    let explicit_scope = ctx
        .opts
        .scope_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    for (slug, rel_dir, skill_path) in skill_candidates {
        plan_single_skill_op(ctx, slug, rel_dir, skill_path, explicit_scope, warnings, acc)?;
    }
    Ok(())
}
