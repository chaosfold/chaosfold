use super::{ImportPlanAcc, PlannedRouter, ScannedNote};
use crate::Store;
use anyhow::Result;
use kernel_core::config::RedactMode;
use kernel_core::models::{MemoryRecord, MemorySetField};
use kernel_core::ops::OpPayload;
use kernel_core::vault::{
    slugify_vault_key, VaultConflictPolicy, VaultFolderRouterMode, VaultImportItemSummary,
    VaultImportOptions, VaultSecretFinding,
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

fn is_folder_note_candidate(note: &ScannedNote) -> bool {
    let dir_name = note.dir_rel.rsplit('/').next().unwrap_or("");
    let stem_lower = note.stem.to_ascii_lowercase();
    stem_lower == dir_name.to_ascii_lowercase() || stem_lower == "readme" || stem_lower == "index"
}

fn collect_ancestor_dirs(notes: &[ScannedNote], external_indices: &[usize]) -> BTreeSet<String> {
    let mut dirs = BTreeSet::new();
    for &idx in external_indices {
        let d = &notes[idx].dir_rel;
        if d.is_empty() {
            continue;
        }
        let mut acc = String::new();
        for seg in d.split('/') {
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(seg);
            dirs.insert(acc.clone());
        }
    }
    dirs
}

fn reserve_unique_router_key(base: &str, reserved_keys: &mut HashSet<String>) -> String {
    if reserved_keys.insert(base.to_string()) {
        return base.to_string();
    }
    let first = format!("{}.router", base);
    if reserved_keys.insert(first.clone()) {
        return first;
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{}.router-{}", base, n);
        if reserved_keys.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

fn plan_nested_folder_routers(
    notes: &mut [ScannedNote],
    external_indices: &[usize],
    root_parent_key: &str,
    effective_prefix: &str,
    default_scope: &str,
    reserved_keys: &mut HashSet<String>,
    planned_routers: &mut Vec<PlannedRouter>,
    router_edges: &mut Vec<(String, String)>,
) {
    let dirs = collect_ancestor_dirs(notes, external_indices);
    let mut folder_router_key_by_dir: BTreeMap<String, String> = BTreeMap::new();
    let mut promoted_note_indices: HashSet<usize> = HashSet::new();
    for d in &dirs {
        if let Some(&idx) = external_indices
            .iter()
            .find(|&&i| notes[i].dir_rel == *d && is_folder_note_candidate(&notes[i]))
        {
            notes[idx].layer = "abstract".to_string();
            folder_router_key_by_dir.insert(d.clone(), notes[idx].key.clone());
            promoted_note_indices.insert(idx);
        }
    }
    for d in &dirs {
        let parent_key = match d.rsplit_once('/') {
            Some((p_dir, _)) => folder_router_key_by_dir
                .get(p_dir)
                .expect("ancestor folder router registered")
                .clone(),
            None => root_parent_key.to_string(),
        };
        if let Some(existing_note_key) = folder_router_key_by_dir.get(d) {
            if parent_key != *existing_note_key {
                router_edges.push((parent_key, existing_note_key.clone()));
            }
        } else {
            let base_key = slugify_vault_key(effective_prefix, d);
            let r_key = reserve_unique_router_key(&base_key, reserved_keys);
            let dir_title = d.rsplit('/').next().unwrap_or(d).to_string();
            folder_router_key_by_dir.insert(d.clone(), r_key.clone());
            planned_routers.push(PlannedRouter {
                key: r_key.clone(),
                title: dir_title,
                description: format!("Imported topic router for folder `{}`.", d),
                scope_id: default_scope.to_string(),
                dir_rel: d.clone(),
                parent_key: Some(parent_key.clone()),
            });
            if parent_key != r_key {
                router_edges.push((parent_key, r_key));
            }
        }
    }
    for &idx in external_indices {
        if promoted_note_indices.contains(&idx) {
            continue;
        }
        let parent_key = if notes[idx].dir_rel.is_empty() {
            root_parent_key.to_string()
        } else {
            folder_router_key_by_dir
                .get(&notes[idx].dir_rel)
                .expect("folder router registered")
                .clone()
        };
        if parent_key != notes[idx].key {
            router_edges.push((parent_key, notes[idx].key.clone()));
        }
    }
}

pub(super) fn plan_folder_routers(
    notes: &mut [ScannedNote],
    src_dir: &Path,
    opts: &VaultImportOptions,
    effective_prefix: &str,
    default_scope: &str,
) -> (Vec<PlannedRouter>, Vec<(String, String)>) {
    let external_indices: Vec<usize> = notes
        .iter()
        .enumerate()
        .filter(|(_, n)| !n.is_vault_export)
        .map(|(i, _)| i)
        .collect();
    if external_indices.is_empty() {
        return (Vec::new(), Vec::new());
    }

    // Reserve ALL scanned note keys upfront so synthesized root/folder routers never collide with
    // scanned notes (e.g., `root.md` or `foo.md` + `foo/bar.md`) in the same import batch (`S3_05`).
    let mut reserved_keys: HashSet<String> = notes.iter().map(|n| n.key.clone()).collect();
    let mut planned_routers = Vec::new();
    let mut router_edges = Vec::new();
    let root_parent_key = if let Some(p) =
        opts.parent.as_deref().map(str::trim).filter(|s| !s.is_empty())
    {
        reserved_keys.insert(p.to_string());
        p.to_string()
    } else {
        let base_rk = slugify_vault_key(effective_prefix, "root");
        let rk = reserve_unique_router_key(&base_rk, &mut reserved_keys);
        planned_routers.push(PlannedRouter {
            key: rk.clone(),
            title: format!("{} Imported Knowledge", effective_prefix),
            description: format!(
                "Imported router root for {} notes from {}",
                opts.format.as_str(),
                src_dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("vault")
            ),
            scope_id: default_scope.to_string(),
            dir_rel: String::new(),
            parent_key: None,
        });
        rk
    };

    if opts.folder_routers == VaultFolderRouterMode::Flat {
        for &idx in &external_indices {
            if root_parent_key != notes[idx].key {
                router_edges.push((root_parent_key.clone(), notes[idx].key.clone()));
            }
        }
    } else {
        plan_nested_folder_routers(
            notes,
            &external_indices,
            &root_parent_key,
            effective_prefix,
            default_scope,
            &mut reserved_keys,
            &mut planned_routers,
            &mut router_edges,
        );
    }
    (planned_routers, router_edges)
}

pub(super) fn guard_text_field(
    store: &Store,
    val: &str,
    findings: &mut Vec<String>,
    masked: &mut usize,
) -> String {
    let sec = store.live_security();
    if sec.config.redact_mode == RedactMode::Block {
        let (clean, _) = kernel_core::redact::strip_private_tags(val);
        for h in sec.secret_guard.detect_secrets(&clean) {
            if !findings.contains(&h) {
                findings.push(h);
            }
        }
        clean
    } else {
        let out = sec
            .secret_guard
            .apply(val, &sec.config.redact_mode)
            .expect("non-block guard cannot error");
        if out != val {
            *masked += 1;
        }
        out
    }
}

fn guard_vec_field(
    store: &Store,
    items: &[String],
    findings: &mut Vec<String>,
    masked: &mut usize,
) -> Vec<String> {
    items
        .iter()
        .map(|s| guard_text_field(store, s, findings, masked))
        .collect()
}

fn guard_json_field(
    store: &Store,
    val: &serde_json::Value,
    findings: &mut Vec<String>,
    masked: &mut usize,
) -> serde_json::Value {
    match val {
        serde_json::Value::String(s) => {
            serde_json::Value::String(guard_text_field(store, s, findings, masked))
        }
        serde_json::Value::Array(arr) => serde_json::Value::Array(
            arr.iter()
                .map(|item| guard_json_field(store, item, findings, masked))
                .collect(),
        ),
        serde_json::Value::Object(map) => serde_json::Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), guard_json_field(store, v, findings, masked)))
                .collect(),
        ),
        other => other.clone(),
    }
}

struct GuardedNoteData {
    title: String,
    description: String,
    body: String,
    provenance: serde_json::Value,
    tags: Vec<String>,
    aliases: Vec<String>,
    related_files: Vec<String>,
    related_symbols: Vec<String>,
    masked: usize,
}

fn guard_note_fields(store: &Store, note: &ScannedNote) -> Result<GuardedNoteData, Vec<String>> {
    let mut masked = 0usize;
    let mut findings = Vec::new();
    let title = guard_text_field(store, &note.title, &mut findings, &mut masked);
    let description = guard_text_field(store, &note.description, &mut findings, &mut masked);
    let body = guard_text_field(store, &note.body, &mut findings, &mut masked);
    let provenance = guard_json_field(store, &note.provenance, &mut findings, &mut masked);
    let tags = guard_vec_field(store, &note.tags, &mut findings, &mut masked);
    let aliases = guard_vec_field(store, &note.aliases, &mut findings, &mut masked);
    let related_files = guard_vec_field(store, &note.related_files, &mut findings, &mut masked);
    let related_symbols = guard_vec_field(store, &note.related_symbols, &mut findings, &mut masked);
    if !findings.is_empty() {
        return Err(findings);
    }
    Ok(GuardedNoteData {
        title,
        description,
        body,
        provenance,
        tags,
        aliases,
        related_files,
        related_symbols,
        masked,
    })
}

fn resolve_import_target_causality(
    store: &Store,
    existing: Option<&MemoryRecord>,
) -> Result<(String, kernel_core::ops::MemoryCausality, String)> {
    match existing {
        Some(m) => Ok((
            m.id.clone(),
            store.memory_causality(
                &m.id,
                kernel_core::ops::MemoryContentIntent::ResolveConflicts,
            )?,
            m.revision.clone(),
        )),
        None => Ok((
            kernel_core::models::new_ulid(),
            kernel_core::ops::MemoryCausality {
                v: 1,
                intent: kernel_core::ops::MemoryContentIntent::ContentUpdate,
                observed_heads: Vec::new(),
            },
            String::new(),
        )),
    }
}

fn push_router_summary(
    acc: &mut ImportPlanAcc,
    router: &PlannedRouter,
    action: &str,
) {
    acc.items.push(VaultImportItemSummary {
        key: router.key.clone(),
        title: router.title.clone(),
        layer: "abstract".into(),
        scope_id: router.scope_id.clone(),
        action: action.into(),
        source_rel_path: router.dir_rel.clone(),
    });
}

pub(super) fn plan_router_ops(
    store: &Store,
    planned_routers: &[PlannedRouter],
    existing_by_key: &HashMap<String, &MemoryRecord>,
    opts: &VaultImportOptions,
    now: &str,
    acc: &mut ImportPlanAcc,
) -> Result<()> {
    for router in planned_routers {
        let existing = existing_by_key.get(&router.key).copied();
        if existing.is_some() && opts.on_conflict == VaultConflictPolicy::Skip {
            acc.skipped_existing += 1;
            push_router_summary(acc, router, "skipped");
            continue;
        }
        let action = if existing.is_some() {
            acc.memories_updated += 1;
            "updated"
        } else {
            acc.memories_created += 1;
            "created"
        };
        let (id, causality, expected_rev) = resolve_import_target_causality(store, existing)?;
        acc.record_memory_check(&router.key, expected_rev);
        push_router_summary(acc, router, action);
        acc.ops.push((
            router.scope_id.clone(),
            OpPayload::MemoryUpsert {
                id,
                key: router.key.clone(),
                name: router.key.clone(),
                title: router.title.clone(),
                layer: "abstract".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: router.description.clone(),
                body: format!("# {}\n\n{}\n", router.title, router.description),
                base_op_id: String::new(),
                causality: Some(causality),
                pattern_key: String::new(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 1,
                last_updated_at: now.to_string(),
                last_confirmed_at: None,
                verification_status: "unverified".into(),
                provenance: json!({
                    "imported_from": opts.format.as_str(),
                    "router_dir": router.dir_rel,
                    "parent_key": router.parent_key,
                }),
            },
        ));
    }
    Ok(())
}

fn push_note_set_ops(
    scope_id: &str,
    guarded: &GuardedNoteData,
    memory_id: &str,
    ops: &mut Vec<(String, OpPayload)>,
) {
    for (field, values) in [
        (MemorySetField::Tags, &guarded.tags),
        (MemorySetField::Aliases, &guarded.aliases),
        (MemorySetField::RelatedFiles, &guarded.related_files),
        (MemorySetField::RelatedSymbols, &guarded.related_symbols),
    ] {
        for value in values {
            ops.push((
                scope_id.to_string(),
                OpPayload::MemorySetAdd {
                    memory_id: memory_id.to_string(),
                    field,
                    value: value.clone(),
                },
            ));
        }
    }
}

fn push_note_upsert_op(
    note: &ScannedNote,
    id: String,
    causality: kernel_core::ops::MemoryCausality,
    guarded: GuardedNoteData,
    now: &str,
    ops: &mut Vec<(String, OpPayload)>,
) {
    let mem_id = id.clone();
    let base_op_id = causality
        .observed_heads
        .iter()
        .map(|dot| format!("dot:{dot}"))
        .collect::<Vec<_>>()
        .join(",");
    ops.push((
        note.scope_id.clone(),
        OpPayload::MemoryUpsert {
            id,
            key: note.key.clone(),
            name: note.key.clone(),
            title: guarded.title.clone(),
            layer: note.layer.clone(),
            status: note.status.clone(),
            is_init: note.is_init,
            freshness_profile: note.freshness_profile.clone(),
            description: guarded.description.clone(),
            body: guarded.body.clone(),
            base_op_id,
            causality: Some(causality),
            pattern_key: note.pattern_key.clone(),
            component: note.component.clone(),
            kind: note.kind.clone(),
            stage: note.stage.clone(),
            actionability: note.actionability.clone(),
            recurrence_count: 1,
            last_updated_at: now.to_string(),
            last_confirmed_at: note.last_confirmed_at.clone(),
            verification_status: note.verification_status.clone(),
            provenance: guarded.provenance.clone(),
        },
    ));
    push_note_set_ops(&note.scope_id, &guarded, &mem_id, ops);
}

pub(super) fn plan_note_ops(
    store: &Store,
    notes: &[ScannedNote],
    existing_by_key: &HashMap<String, &MemoryRecord>,
    opts: &VaultImportOptions,
    now: &str,
    acc: &mut ImportPlanAcc,
) -> Result<()> {
    for note in notes {
        let existing = existing_by_key.get(&note.key).copied();
        if existing.is_some() && opts.on_conflict == VaultConflictPolicy::Skip {
            acc.skipped_existing += 1;
            acc.items.push(VaultImportItemSummary {
                key: note.key.clone(),
                title: note.title.clone(),
                layer: note.layer.clone(),
                scope_id: note.scope_id.clone(),
                action: "skipped".into(),
                source_rel_path: note.rel_path.clone(),
            });
            continue;
        }
        let guarded = match guard_note_fields(store, note) {
            Ok(v) => v,
            Err(findings) => {
                acc.blocked_secrets.push(VaultSecretFinding {
                    path: note.rel_path.clone(),
                    key: note.key.clone(),
                    findings,
                });
                acc.blocked_keys.insert(note.key.clone());
                acc.items.push(VaultImportItemSummary {
                    key: note.key.clone(),
                    title: note.title.clone(),
                    layer: note.layer.clone(),
                    scope_id: note.scope_id.clone(),
                    action: "blocked_secret".into(),
                    source_rel_path: note.rel_path.clone(),
                });
                continue;
            }
        };
        acc.masked_secrets += guarded.masked;
        let action = if existing.is_some() {
            acc.memories_updated += 1;
            "updated"
        } else {
            acc.memories_created += 1;
            "created"
        };
        let (id, causality, expected_rev) = resolve_import_target_causality(store, existing)?;
        acc.record_memory_check(&note.key, expected_rev);
        acc.items.push(VaultImportItemSummary {
            key: note.key.clone(),
            title: guarded.title.clone(),
            layer: note.layer.clone(),
            scope_id: note.scope_id.clone(),
            action: action.into(),
            source_rel_path: note.rel_path.clone(),
        });
        push_note_upsert_op(note, id, causality, guarded, now, &mut acc.ops);
    }
    Ok(())
}
