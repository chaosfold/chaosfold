use super::plan::{
    carry_forward_unmodified_managed_digests, load_verified_existing_manifest,
    preflight_validate_plan, prune_stale_vault_files_verified, publish_plan_files,
    write_manifest_atomic, ExportPlan,
};
use super::render::{
    render_fallback_skill_markdown, render_index_markdown, render_memory_markdown,
};
use super::{safe_export_segment, ExportedSkillMeta};
use crate::Store;
use anyhow::{bail, Result};
use chrono::Utc;
use kernel_core::models::MemoryRecord;
use kernel_core::scope::ScopeFilter;
use kernel_core::skill_bundle::{
    derive_skill_cache_slug, extract_inline_skill_files, should_set_executable,
};
use kernel_core::vault::{
    safe_vault_filename, yaml_single_quote, VaultExportManifest, VaultExportOptions,
    VaultExportReport, VaultExportedSkillEntry, VAULT_MANIFEST_FILENAME,
    VAULT_MANIFEST_FORMAT_VERSION,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;

fn resolve_unique_skill_export_slug(uri: &str, id: &str, used: &mut BTreeSet<String>) -> String {
    let base = derive_skill_cache_slug(uri, id);
    if used.insert(base.to_ascii_lowercase()) {
        return base;
    }
    let short = &blake3::hash(uri.as_bytes()).to_hex()[..8];
    let candidate = format!("{}-{}", base, short);
    used.insert(candidate.to_ascii_lowercase());
    candidate
}

fn plan_vault_skills(
    store: &Store,
    scope_filter: &ScopeFilter,
    include_archived: bool,
    plan: &mut ExportPlan,
) -> Result<(Vec<ExportedSkillMeta>, Vec<VaultExportedSkillEntry>)> {
    let mut skills =
        store.list_all_assets_of_kind_in_scope("skill", scope_filter, include_archived)?;
    skills.sort_by(|a, b| a.uri.cmp(&b.uri));
    let mut used_skill_slugs: BTreeSet<String> = BTreeSet::new();
    let mut exported_skills = Vec::new();
    let mut manifest_skills = Vec::new();

    for skill in &skills {
        let slug = resolve_unique_skill_export_slug(&skill.uri, &skill.id, &mut used_skill_slugs);
        let desc = if !skill.description.trim().is_empty() {
            skill.description.trim().to_string()
        } else {
            skill.descriptor.when_to_use.trim().to_string()
        };
        let (entry_rel, file_count) =
            if let Some(files) = extract_inline_skill_files(&skill.schema) {
                for (file_rel, content) in &files {
                    let rel = format!("skills/{}/{}", slug, file_rel);
                    let executable = should_set_executable(file_rel, content);
                    plan.stage_file(rel, content.clone(), executable)?;
                }
                let entry_file = if files.contains_key("SKILL.md") {
                    "SKILL.md"
                } else {
                    files.keys().next().expect("non-empty skill bundle").as_str()
                };
                (format!("skills/{}/{}", slug, entry_file), files.len())
            } else {
                let rel = format!("skills/{}/SKILL.md", slug);
                let fallback_md = render_fallback_skill_markdown(skill);
                plan.stage_file(rel.clone(), fallback_md, false)?;
                (rel, 1)
            };
        exported_skills.push(ExportedSkillMeta {
            uri: skill.uri.clone(),
            title: skill.title.clone(),
            description: desc.clone(),
            version: skill.current_version.clone(),
            file_count,
            entry_rel,
        });
        manifest_skills.push(VaultExportedSkillEntry {
            slug,
            uri: skill.uri.clone(),
            scope_id: skill.scope_id.clone(),
            title: skill.title.clone(),
            description: desc,
            when_to_use: skill.descriptor.when_to_use.clone(),
            current_version: skill.current_version.clone(),
            verification_status: skill.verification_status.clone(),
        });
    }
    Ok((exported_skills, manifest_skills))
}

fn plan_vault_workstreams(
    store: &Store,
    scope_filter: &ScopeFilter,
    plan: &mut ExportPlan,
) -> Result<usize> {
    let mut workstreams_exported = 0usize;
    for ws in store.list_workstreams(None, scope_filter)? {
        workstreams_exported += 1;
        let refs = store.list_workstream_refs(&ws.id)?;
        let mut ws_md = format!(
            "---\nslug: {}\ntitle: {}\nscope_id: {}\nstatus: {}\nupdated_at: {}\n---\n\n# {}\n\n## Goal\n{}\n\n",
            yaml_single_quote(&ws.slug),
            yaml_single_quote(&ws.title),
            yaml_single_quote(&ws.scope_id),
            yaml_single_quote(&ws.status),
            yaml_single_quote(&ws.updated_at),
            ws.title,
            ws.goal,
        );
        if !ws.cautions.is_empty() {
            ws_md.push_str("## Cautions\n");
            for c in &ws.cautions {
                ws_md.push_str(&format!("- {}\n", c));
            }
            ws_md.push('\n');
        }
        ws_md.push_str(&format!("## Current State\n{}\n", ws.current_state));
        let base_slug = safe_export_segment(&ws.slug, &ws.id);
        let ws_rel = plan.allocate_unique_rel(
            "workstreams/",
            &base_slug,
            "/workstream.md",
            &format!("{}:{}", ws.slug, ws.id),
        );
        let ws_dir_seg = ws_rel
            .strip_prefix("workstreams/")
            .and_then(|s| s.strip_suffix("/workstream.md"))
            .unwrap_or(&base_slug)
            .to_string();
        if !refs.is_empty() {
            ws_md.push_str("\n## References\n");
            let ref_prefix = format!("workstreams/{}/references/", ws_dir_seg);
            for rf in &refs {
                let safe_ref = safe_export_segment(&rf.name, &rf.id);
                let ref_rel = plan.allocate_unique_rel(
                    &ref_prefix,
                    &safe_ref,
                    "",
                    &format!("{}:{}", rf.id, rf.name),
                );
                let ref_file = ref_rel.strip_prefix(&ref_prefix).unwrap_or(&safe_ref);
                ws_md.push_str(&format!("- [{}](./references/{})\n", rf.name, ref_file));
                plan.stage_file(ref_rel, rf.content_md.clone(), false)?;
            }
        }
        plan.stage_file(ws_rel, ws_md, false)?;
    }
    Ok(workstreams_exported)
}

fn plan_todos_learnings_timeline(
    store: &Store,
    scope_filter: &ScopeFilter,
    include_todo_due: bool,
    plan: &mut ExportPlan,
) -> Result<(usize, usize, usize)> {
    let todos = store.list_all_todos_in_scope(scope_filter)?;
    let todos_exported = todos.len();
    if !todos.is_empty() {
        let mut md = String::from("# Todos\n\n");
        for t in todos {
            let box_ch = if t.status == "done" { "x" } else { " " };
            let due = if include_todo_due {
                t.due_at
                    .as_deref()
                    .filter(|d| !d.is_empty())
                    .map(|d| format!(" 📅 {}", d))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            md.push_str(&format!(
                "- [{}] **[P{}][{}]** {}{} (`{}`)\n",
                box_ch, t.priority, t.status, t.title, due, t.id
            ));
        }
        plan.stage_file("todos/todos.md".into(), md, false)?;
    }

    let learnings = store.list_all_learnings_in_scope(scope_filter)?;
    let learnings_exported = learnings.len();
    if !learnings.is_empty() {
        let mut md = String::from("# Learnings\n\n");
        for l in learnings {
            md.push_str(&format!(
                "## {} ({})\n- Status: {}\n- Summary: {}\n- Details: {}\n\n",
                l.external_dl_id.as_deref().unwrap_or(&l.id),
                l.timestamp,
                l.status,
                l.summary,
                l.details
            ));
        }
        plan.stage_file("learnings/all-learnings.md".into(), md, false)?;
    }

    let events = store.list_all_timeline_in_scope(scope_filter)?;
    let timeline_exported = events.len();
    if !events.is_empty() {
        let mut md = String::from("# Timeline\n\n");
        for ev in events {
            md.push_str(&format!(
                "- `{}` **[{}]** {}\n",
                ev.timestamp, ev.kind, ev.summary
            ));
        }
        plan.stage_file("timeline/timeline.md".into(), md, false)?;
    }

    Ok((todos_exported, learnings_exported, timeline_exported))
}

fn plan_vault_memories(
    store: &Store,
    opts: &VaultExportOptions,
    effective_space: &str,
    scope_filter: &ScopeFilter,
    plan: &mut ExportPlan,
) -> Result<(Vec<MemoryRecord>, HashMap<String, String>, usize)> {
    let all_memories = store.list_memories(true)?;
    let titles_by_key: HashMap<String, String> = all_memories
        .iter()
        .map(|m| (m.key.clone(), m.title.clone()))
        .collect();
    let mut memories: Vec<MemoryRecord> = all_memories
        .into_iter()
        .filter(|m| opts.include_archived || m.status == "active")
        .filter(|m| scope_filter.matches(&m.scope_id))
        .collect();
    memories.sort_by(|a, b| a.key.cmp(&b.key));

    let mut edges_exported = 0usize;
    for mem in &memories {
        let (md, edge_cnt) =
            render_memory_markdown(mem, effective_space, opts.link_style, &titles_by_key);
        edges_exported += edge_cnt;
        let rel = plan.allocate_unique_rel(
            "memories/",
            &safe_vault_filename(&mem.key),
            ".md",
            &format!("{}:{}", mem.key, mem.id),
        );
        plan.stage_file(rel, md, false)?;
    }
    Ok((memories, titles_by_key, edges_exported))
}

fn finalize_vault_manifest(
    out_dir: &Path,
    opts: &VaultExportOptions,
    effective_space: &str,
    prev_manifest: Option<&VaultExportManifest>,
    mut file_digests: BTreeMap<String, String>,
    manifest_skills: Vec<VaultExportedSkillEntry>,
) -> Result<usize> {
    let files_removed = if opts.clean {
        prune_stale_vault_files_verified(out_dir, prev_manifest, &file_digests)
    } else {
        carry_forward_unmodified_managed_digests(out_dir, prev_manifest, &mut file_digests);
        0
    };
    let manifest = VaultExportManifest {
        format_version: VAULT_MANIFEST_FORMAT_VERSION,
        space: effective_space.to_string(),
        exported_at: Utc::now().to_rfc3339(),
        link_style: opts.link_style.as_str().to_string(),
        files: file_digests.keys().cloned().collect(),
        file_digests,
        skills: manifest_skills,
    };
    write_manifest_atomic(&out_dir.join(VAULT_MANIFEST_FILENAME), &manifest)?;
    Ok(files_removed)
}

fn resolve_export_scope_and_space(
    store: &Store,
    opts: &VaultExportOptions,
) -> Result<(String, ScopeFilter)> {
    let effective_space = store.space_id().to_string();
    let requested_space = opts.space.trim();
    if !requested_space.is_empty() && requested_space != effective_space {
        bail!(
            "refusing vault export: requested space '{}' does not match store space '{}'",
            requested_space,
            effective_space
        );
    }
    let scope_norm = opts.scope.trim();
    let scope_filter = if scope_norm.is_empty() || scope_norm.eq_ignore_ascii_case("all") {
        ScopeFilter::All
    } else {
        ScopeFilter::Exact {
            scope_id: scope_norm.to_string(),
        }
    };
    Ok((effective_space, scope_filter))
}

/// Export the Control Plane into a portable Obsidian & Agent-friendly Markdown Vault.
pub fn export_vault(
    store: &Store,
    out_dir: &Path,
    opts: &VaultExportOptions,
) -> Result<VaultExportReport> {
    let (effective_space, scope_filter) = resolve_export_scope_and_space(store, opts)?;
    let prev_manifest = load_verified_existing_manifest(out_dir, &effective_space)?;

    let mut plan = ExportPlan::default();
    let (memories, titles_by_key, edges_exported) =
        plan_vault_memories(store, opts, &effective_space, &scope_filter, &mut plan)?;
    let (exported_skills, manifest_skills) = if !opts.memories_only {
        plan_vault_skills(store, &scope_filter, opts.include_archived, &mut plan)?
    } else {
        (Vec::new(), Vec::new())
    };
    let skills_exported = exported_skills.len();
    let index_md = render_index_markdown(
        &memories,
        &exported_skills,
        &titles_by_key,
        &effective_space,
        opts.link_style,
    );
    plan.stage_file("INDEX.md".into(), index_md, false)?;
    let (workstreams_exported, todos_exported, learnings_exported, timeline_exported) =
        if !opts.memories_only {
            let ws_cnt = plan_vault_workstreams(store, &scope_filter, &mut plan)?;
            let (td_cnt, lr_cnt, tl_cnt) =
                plan_todos_learnings_timeline(store, &scope_filter, true, &mut plan)?;
            (ws_cnt, td_cnt, lr_cnt, tl_cnt)
        } else {
            (0, 0, 0, 0)
        };

    // Pre-flight check the entire plan before mutating a single file on disk.
    preflight_validate_plan(out_dir, &plan, prev_manifest.as_ref())?;
    let files_written = plan.files.len();
    let digests = publish_plan_files(out_dir, &plan)?;
    fs::create_dir_all(out_dir.join("memories"))?;
    let files_removed = finalize_vault_manifest(
        out_dir,
        opts,
        &effective_space,
        prev_manifest.as_ref(),
        digests,
        manifest_skills,
    )?;

    Ok(VaultExportReport {
        ok: true,
        out_dir: out_dir.to_string_lossy().to_string(),
        space: effective_space,
        link_style: opts.link_style.as_str().to_string(),
        memories_exported: memories.len(),
        edges_exported,
        skills_exported,
        workstreams_exported,
        todos_exported,
        learnings_exported,
        timeline_exported,
        files_written,
        files_removed,
    })
}
