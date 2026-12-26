use super::scan::strip_md_ext;
use super::ScannedNote;
use crate::Store;
use anyhow::Result;
use kernel_core::models::{EdgeKind, MemoryRecord};
use kernel_core::ops::OpPayload;
use kernel_core::vault::safe_vault_filename;
use std::collections::{BTreeSet, HashMap, HashSet};

pub(super) struct LinkIndexes {
    by_memory_key: HashMap<String, String>,
    by_rel_no_ext: HashMap<String, String>,
    by_stem: HashMap<String, Option<String>>,
    by_alias: HashMap<String, Option<String>>,
}

pub(super) struct EdgePlanOutput {
    pub(super) edge_ops: Vec<(String, OpPayload)>,
    pub(super) unresolved_links: BTreeSet<String>,
    pub(super) ambiguous_links: BTreeSet<String>,
}

pub(super) fn build_link_indexes(
    existing_memories: &[MemoryRecord],
    notes: &[ScannedNote],
) -> LinkIndexes {
    let mut by_memory_key = HashMap::new();
    let mut by_rel_no_ext = HashMap::new();
    let mut by_stem: HashMap<String, Option<String>> = HashMap::new();
    let mut by_alias: HashMap<String, Option<String>> = HashMap::new();

    for m in existing_memories {
        by_memory_key.insert(m.key.clone(), m.key.clone());
        by_memory_key.insert(safe_vault_filename(&m.key), m.key.clone());
    }
    for n in notes {
        by_memory_key.insert(n.key.clone(), n.key.clone());
        by_memory_key.insert(safe_vault_filename(&n.key), n.key.clone());
        by_rel_no_ext.insert(n.rel_no_ext.to_ascii_lowercase(), n.key.clone());
        by_stem
            .entry(n.stem.to_ascii_lowercase())
            .and_modify(|slot| *slot = None)
            .or_insert_with(|| Some(n.key.clone()));
        for a in &n.aliases {
            by_alias
                .entry(a.to_ascii_lowercase())
                .and_modify(|slot| *slot = None)
                .or_insert_with(|| Some(n.key.clone()));
        }
    }
    LinkIndexes {
        by_memory_key,
        by_rel_no_ext,
        by_stem,
        by_alias,
    }
}

fn resolve_relative_posix_path(base_dir: &str, target: &str) -> String {
    let mut parts: Vec<&str> = if target.starts_with('/') || base_dir.is_empty() {
        Vec::new()
    } else {
        base_dir.split('/').filter(|s| !s.is_empty()).collect()
    };
    for seg in target.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn resolve_link_target(
    raw_target: &str,
    from_dir: &str,
    is_md_link: bool,
    idx: &LinkIndexes,
) -> Result<Option<String>, String> {
    let trimmed = raw_target.trim();
    if is_md_link {
        let resolved = resolve_relative_posix_path(from_dir, trimmed);
        let no_ext = strip_md_ext(&resolved);
        if let Some(k) = idx.by_rel_no_ext.get(&no_ext.to_ascii_lowercase()) {
            return Ok(Some(k.clone()));
        }
        let stem = no_ext.rsplit('/').next().unwrap_or(no_ext);
        return Ok(idx.by_memory_key.get(stem).cloned());
    }
    if let Some(k) = idx.by_memory_key.get(trimmed) {
        return Ok(Some(k.clone()));
    }
    let lower_no_ext = strip_md_ext(trimmed)
        .trim_start_matches("./")
        .to_ascii_lowercase();
    if let Some(k) = idx.by_rel_no_ext.get(&lower_no_ext) {
        return Ok(Some(k.clone()));
    }
    if let Some(entry) = idx.by_stem.get(&lower_no_ext) {
        return entry.clone().map(Some).ok_or_else(|| trimmed.to_string());
    }
    if let Some(entry) = idx.by_alias.get(&lower_no_ext) {
        return entry.clone().map(Some).ok_or_else(|| trimmed.to_string());
    }
    Ok(None)
}

pub(super) struct EdgePlanCtx<'a> {
    pub store: &'a Store,
    pub default_scope: &'a str,
    pub idx: &'a LinkIndexes,
    pub blocked_keys: &'a HashSet<String>,
    pub available_skill_uris: &'a HashSet<String>,
}

struct EdgePlanMut<'a> {
    attachments_set: &'a mut BTreeSet<String>,
    warnings: &'a mut Vec<String>,
    unresolved_links: &'a mut BTreeSet<String>,
    ambiguous_links: &'a mut BTreeSet<String>,
}

fn plan_note_edges(
    ctx: &EdgePlanCtx<'_>,
    note: &ScannedNote,
    push_edge: &mut impl FnMut(&str, &str, EdgeKind, &str),
    out: &mut EdgePlanMut<'_>,
) -> Result<()> {
    for (kind, raw_dst) in &note.controlled_edges {
        match kind {
            EdgeKind::GovernsAsset | EdgeKind::RoutesSkill => {
                if ctx.store.get_asset(raw_dst)?.is_some()
                    || ctx.available_skill_uris.contains(raw_dst)
                {
                    push_edge(&note.scope_id, &note.key, *kind, raw_dst);
                } else {
                    out.warnings.push(format!(
                        "Skipped {} edge from '{}' -> '{}': target asset/skill not present in space",
                        kind.as_str(),
                        note.key,
                        raw_dst
                    ));
                }
            }
            _ => {
                if let Some(dst_key) = ctx.idx.by_memory_key.get(raw_dst) {
                    push_edge(&note.scope_id, &note.key, *kind, dst_key);
                } else {
                    out.unresolved_links.insert(format!("{} -> {}", note.rel_path, raw_dst));
                }
            }
        }
    }
    for wl in &note.wikilinks {
        match resolve_link_target(wl, &note.dir_rel, false, ctx.idx) {
            Ok(Some(dst)) => push_edge(&note.scope_id, &note.key, EdgeKind::Related, &dst),
            Ok(None) => {
                out.unresolved_links.insert(format!("{} -> [[{}]]", note.rel_path, wl));
            }
            Err(amb) => {
                out.ambiguous_links.insert(format!("{} -> [[{}]]", note.rel_path, amb));
            }
        }
    }
    for ml in &note.md_links {
        if let Ok(Some(dst)) = resolve_link_target(ml, &note.dir_rel, true, ctx.idx) {
            push_edge(&note.scope_id, &note.key, EdgeKind::Related, &dst);
        } else {
            out.unresolved_links.insert(format!("{} -> ({})", note.rel_path, ml));
        }
    }
    for emb in &note.embeds {
        let emb_lower = emb.to_ascii_lowercase();
        if emb_lower.contains('.') && !emb_lower.ends_with(".md") {
            out.attachments_set.insert(resolve_relative_posix_path(&note.dir_rel, emb));
        } else if let Ok(Some(dst)) = resolve_link_target(emb, &note.dir_rel, false, ctx.idx) {
            push_edge(&note.scope_id, &note.key, EdgeKind::Related, &dst);
        }
    }
    Ok(())
}

pub(super) fn plan_import_edges(
    ctx: &EdgePlanCtx<'_>,
    notes: &[ScannedNote],
    router_edges: Vec<(String, String)>,
    attachments_set: &mut BTreeSet<String>,
    warnings: &mut Vec<String>,
) -> Result<EdgePlanOutput> {
    let mut planned_edges: BTreeSet<(String, &'static str, String)> = BTreeSet::new();
    let mut edge_ops = Vec::new();
    let mut unresolved_links = BTreeSet::new();
    let mut ambiguous_links = BTreeSet::new();

    let mut push_edge = |scope: &str, src: &str, kind: EdgeKind, dst: &str| {
        if src == dst || ctx.blocked_keys.contains(src) || ctx.blocked_keys.contains(dst) {
            return;
        }
        if planned_edges.insert((src.to_string(), kind.as_str(), dst.to_string())) {
            edge_ops.push((
                scope.to_string(),
                OpPayload::EdgeAdd {
                    src_id: src.to_string(),
                    kind,
                    dst_id: dst.to_string(),
                },
            ));
        }
    };

    for (src, dst) in router_edges {
        push_edge(ctx.default_scope, &src, EdgeKind::LoadNext, &dst);
    }
    let mut out = EdgePlanMut {
        attachments_set,
        warnings,
        unresolved_links: &mut unresolved_links,
        ambiguous_links: &mut ambiguous_links,
    };
    for note in notes {
        if !ctx.blocked_keys.contains(&note.key) {
            plan_note_edges(ctx, note, &mut push_edge, &mut out)?;
        }
    }
    Ok(EdgePlanOutput {
        edge_ops,
        unresolved_links,
        ambiguous_links,
    })
}
