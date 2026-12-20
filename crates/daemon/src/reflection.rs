use crate::state::AppState;
use anyhow::{anyhow, Result};
use chrono::Utc;
use kernel_core::models::{
    assess_freshness, compute_revision, new_ulid, now_utc_rfc3339, EdgeKind, MemorySetField,
    ReflectionProposal,
};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_search::{LocateRequest, Retriever, WhiteBoxRetriever};
use kernel_store::tokenizer::tokenize_query_terms;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

/// Deterministic zero-token CPU scanner that turns recall_traces (missed / 0-doc terms),
/// unpromoted learnings with suggested targets, and stale memories into structured
/// ReflectionProposals awaiting human or agent approval.
pub fn run_reflection_scan(state: &AppState, actor: ActorRef) -> Result<Vec<ReflectionProposal>> {
    let existing = state
        .store
        .list_reflection_proposals(None, 200, &ScopeFilter::All)?;
    let mut existing_sigs: HashSet<String> = existing
        .iter()
        .filter(|p| p.status == "pending" || p.status == "applied")
        .map(|p| format!("{}:{}:{}", p.kind, p.target_memory_key, p.title))
        .collect();

    let mut ops = Vec::new();
    let mut created_ids = Vec::new();
    let now = now_utc_rfc3339();

    // 1. Scan recall_traces for missed recalls or 0-doc terms that match learnings/refs
    let traces = state.store.list_recall_traces(60)?;
    let retriever = WhiteBoxRetriever::new(&state.store);
    let mut seen_missed_terms = HashSet::new();

    for tr in &traces {
        for step in &tr.steps {
            if step.get("kind").and_then(|x| x.as_str()) != Some("locate") {
                continue;
            }
            let Some(tdf) = step.get("term_doc_freq").and_then(|x| x.as_object()) else {
                continue;
            };
            for (term, cnt) in tdf {
                if cnt.as_u64() != Some(0) || term.len() < 2 || !seen_missed_terms.insert(term.clone()) {
                    continue;
                }
                // Check whether this 0-doc memory term actually hits workstreams/refs/learnings!
                let cross = retriever.locate(LocateRequest {
                    query: Some(term.clone()),
                    scopes: vec!["all".into()],
                    limit: Some(5),
                    ..Default::default()
                });
                let Ok(res) = cross else { continue };
                if !res.hits.is_empty() || res.related_evidence.is_empty() {
                    continue;
                }

                // If a matched learning already carries a suggested memory target, propose adding an alias;
                // otherwise propose promoting the top learning/ref into a curated memory!
                let mut suggested_target: Option<String> = None;
                let mut src_lrn_ids = Vec::new();
                for ev in &res.related_evidence {
                    if ev.entity_type == "learning" {
                        src_lrn_ids.push(ev.subtitle.clone());
                        let (lrns, _, _) = state.store.search_learnings(
                            Some(&ev.subtitle),
                            None,
                            None,
                            None,
                            1,
                            0,
                            &ScopeFilter::All,
                        )?;
                        if let Some(l) = lrns.first() {
                            if let Some(tgt) = l.suggested_targets.first() {
                                suggested_target = Some(tgt.clone());
                            }
                        }
                    }
                }

                if let Some(target_key) = suggested_target {
                    let title = format!("Add alias '{}' to {}", term, target_key);
                    let sig = format!("add_alias:{}:{}", target_key, title);
                    if existing_sigs.insert(sig) {
                        let id = format!("prp_{}", new_ulid());
                        created_ids.push(id.clone());
                        ops.push(OpPayload::ReflectionProposalUpsert {
                            id,
                            kind: "add_alias".into(),
                            status: "pending".into(),
                            title,
                            rationale: format!(
                                "Recall trace {} searched '{}' with 0 memory hits, while {} related learning/ref record(s) mention it and suggest '{}'.",
                                tr.trace_id,
                                term,
                                res.related_evidence.len(),
                                target_key
                            ),
                            target_memory_key: target_key,
                            payload: json!({ "aliases": [term] }),
                            source_trace_ids: vec![tr.trace_id.clone()],
                            source_learning_ids: src_lrn_ids,
                            source_turn_refs: Vec::new(),
                            dream_run_id: None,
                            timestamp: now.clone(),
                        });
                    }
                } else {
                    let top_ev = &res.related_evidence[0];
                    let ascii_slug: String = term
                        .to_lowercase()
                        .chars()
                        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                        .collect();
                    let trimmed = ascii_slug.trim_matches('-');
                    let suffix = if !trimmed.is_empty() {
                        trimmed.to_string()
                    } else if !top_ev.workstream_slug.is_empty() {
                        top_ev.workstream_slug.clone()
                    } else {
                        format!("term-{}", &compute_revision(&[term])[..8])
                    };
                    let target_key = format!("workspace.promoted.{}", suffix);
                    let title = format!("Promote '{}' evidence into {}", term, target_key);
                    let sig = format!("promote_learning:{}:{}", target_key, title);
                    if existing_sigs.insert(sig) {
                        let id = format!("prp_{}", new_ulid());
                        created_ids.push(id.clone());
                        ops.push(OpPayload::ReflectionProposalUpsert {
                            id,
                            kind: "promote_learning".into(),
                            status: "pending".into(),
                            title,
                            rationale: format!(
                                "Recall trace {} missed '{}' in memories, but matched {} in {}.",
                                tr.trace_id, term, top_ev.title, top_ev.entity_type
                            ),
                            target_memory_key: target_key,
                            payload: json!({
                                "title": top_ev.title,
                                "description": top_ev.snippet,
                                "body": format!("## Evidence\n\nPromoted from {} `{}` (`{}`):\n\n{}", top_ev.entity_type, top_ev.title, top_ev.workstream_slug, top_ev.snippet),
                                "aliases": [term],
                            }),
                            source_trace_ids: vec![tr.trace_id.clone()],
                            source_learning_ids: src_lrn_ids,
                            source_turn_refs: Vec::new(),
                            dream_run_id: None,
                            timestamp: now.clone(),
                        });
                    }
                }
            }
        }
    }

    // 2. Scan recent unpromoted high-signal learnings (correction / best-practice / inbox with suggested_targets)
    let (recent_lrns, _, _) = state.store.search_learnings(
        None,
        Some("inbox"),
        None,
        None,
        40,
        0,
        &ScopeFilter::All,
    )?;
    let mut lrn_added = 0usize;
    for l in recent_lrns {
        if lrn_added >= 10 {
            break;
        }
        if l.summary.trim().is_empty() || l.suggested_targets.is_empty() {
            continue;
        }
        let target_key = l.suggested_targets[0].clone();
        let dl_ref = l.external_dl_id.clone().unwrap_or_else(|| l.id.clone());
        let title = format!("Promote {} -> {}", dl_ref, target_key);
        let sig = format!("promote_learning:{}:{}", target_key, title);
        if !existing_sigs.insert(sig) {
            continue;
        }
        let id = format!("prp_{}", new_ulid());
        created_ids.push(id.clone());
        let mut body = format!("## Summary\n\n{}", l.summary);
        if !l.details.is_empty() {
            body.push_str(&format!("\n\n## Details\n\n{}", l.details));
        }
        if !l.why_reusable.is_empty() {
            body.push_str(&format!("\n\n## Why Reusable\n\n{}", l.why_reusable));
        }
        ops.push(OpPayload::ReflectionProposalUpsert {
            id,
            kind: "promote_learning".into(),
            status: "pending".into(),
            title,
            rationale: format!(
                "Inbox {} learning '{}' already targets '{}' (pattern: {}).",
                l.learning_type,
                l.summary.chars().take(100).collect::<String>(),
                target_key,
                if l.pattern_key.is_empty() { "none" } else { &l.pattern_key }
            ),
            target_memory_key: target_key,
            payload: json!({
                "learning_id": l.id,
                "dl_id": dl_ref,
                "title": l.summary.chars().take(90).collect::<String>(),
                "description": l.summary,
                "body": body,
                "pattern_key": l.pattern_key,
                "related_files": l.related_files,
            }),
            source_trace_ids: Vec::new(),
            source_learning_ids: vec![dl_ref],
            source_turn_refs: Vec::new(),
            dream_run_id: None,
            timestamp: now.clone(),
        });
        lrn_added += 1;
    }

    // 3. Scan recall_traces explicitly marked outcome="stale" + init_set memories with stale freshness posture (cap 5 each)
    let graph = state.store.graph();
    let mut pending_fix_stale_keys: HashSet<String> = existing
        .iter()
        .filter(|p| p.status == "pending" && p.kind == "fix_stale")
        .map(|p| p.target_memory_key.clone())
        .collect();
    let mut stale_fb_added = 0usize;
    for tr in &traces {
        if tr.outcome != "stale" {
            continue;
        }
        for target_key in extract_stale_trace_target_keys(&graph, tr) {
            if stale_fb_added < 5 && pending_fix_stale_keys.insert(target_key.clone()) {
                let (id, _, op) =
                    build_stale_feedback_proposal_op(&target_key, &tr.trace_id, &tr.notes, &now);
                created_ids.push(id);
                ops.push(op);
                stale_fb_added += 1;
            }
        }
    }

    let now_dt = Utc::now();
    let mut stale_added = 0usize;
    for node in graph
        .init_keys
        .iter()
        .filter_map(|k| graph.nodes_by_key.get(k))
    {
        if stale_added >= 5 {
            break;
        }
        let f = assess_freshness(&node.freshness_profile, &node.last_updated_at, now_dt);
        if f.freshness != "stale" {
            continue;
        }
        let title = format!("Review & confirm stale init root {}", node.key);
        let sig = format!("fix_stale:{}:{}", node.key, title);
        if !existing_sigs.insert(sig) {
            continue;
        }
        let id = format!("prp_{}", new_ulid());
        created_ids.push(id.clone());
        ops.push(OpPayload::ReflectionProposalUpsert {
            id,
            kind: "fix_stale".into(),
            status: "pending".into(),
            title,
            rationale: format!(
                "init_set memory '{}' (profile={}) is stale: {}. Approve to refresh last_confirmed_at after review.",
                node.key, f.profile, f.guidance
            ),
            target_memory_key: node.key.clone(),
            payload: json!({ "confirm_fresh": true }),
            source_trace_ids: Vec::new(),
            source_learning_ids: Vec::new(),
            source_turn_refs: Vec::new(),
            dream_run_id: None,
            timestamp: now.clone(),
        });
        stale_added += 1;
    }

    // 4. Mode 0 CPU Transcript Backlog Scan:
    //    (a) High-signal undreamed user turns tagged durable_rule or user_correction (cap 5)
    //    (b) Recurring multi-session uncovered terms across >= 2 undreamed sessions (cap 3)
    let sig_turns = state.store.list_undreamed_turns(true, 60)?;
    let mut sig_added = 0usize;
    for t in &sig_turns {
        if sig_added >= 5 {
            break;
        }
        let is_rule_or_corr = t
            .signal_tags
            .iter()
            .any(|tag| tag == "durable_rule" || tag == "user_correction");
        if !is_rule_or_corr {
            continue;
        }
        let turn_ref = format!("{}#{}", t.session_id, t.turn_index);
        let short_hash = &compute_revision(&[&turn_ref])[..8];
        let target_key = format!("workspace.rule.{}", short_hash);
        let preview: String = t.content.chars().take(72).collect();
        let title = format!("Consolidate user rule from {}", turn_ref);
        let sig = format!("promote_learning:{}:{}", target_key, title);
        if !existing_sigs.insert(sig) {
            continue;
        }
        let id = format!("prp_{}", new_ulid());
        created_ids.push(id.clone());
        ops.push(OpPayload::ReflectionProposalUpsert {
            id,
            kind: "promote_learning".into(),
            status: "pending".into(),
            title,
            rationale: format!(
                "Undreamed user turn {} carried signal tag(s) {:?}: {}",
                turn_ref, t.signal_tags, preview
            ),
            target_memory_key: target_key,
            payload: json!({
                "title": preview,
                "description": preview,
                "body": format!("## Source Turn ({})\n\n{}", turn_ref, t.content.chars().take(1200).collect::<String>()),
            }),
            source_trace_ids: Vec::new(),
            source_learning_ids: Vec::new(),
            source_turn_refs: vec![turn_ref],
            dream_run_id: None,
            timestamp: now.clone(),
        });
        sig_added += 1;
    }

    let undreamed_all = state.store.list_undreamed_turns(false, 120)?;
    let mut term_sessions: BTreeMap<String, (HashSet<String>, Vec<String>)> = BTreeMap::new();
    for t in &undreamed_all {
        if t.role != "user" {
            continue;
        }
        let turn_ref = format!("{}#{}", t.session_id, t.turn_index);
        for term in tokenize_query_terms(&t.content) {
            if term.chars().count() < 4 {
                continue;
            }
            let entry = term_sessions.entry(term).or_default();
            if entry.0.insert(t.session_id.clone()) && entry.1.len() < 5 {
                entry.1.push(turn_ref.clone());
            }
        }
    }
    let mut recurring_added = 0usize;
    for (term, (sess_set, refs)) in term_sessions {
        if recurring_added >= 3 || sess_set.len() < 2 {
            continue;
        }
        let check = retriever.locate(LocateRequest {
            query: Some(term.clone()),
            limit: Some(1),
            ..Default::default()
        });
        let Ok(res) = check else { continue };
        if !res.hits.is_empty() {
            continue;
        }
        let short_hash = &compute_revision(&[&term])[..8];
        let target_key = format!("workspace.topic.{}", short_hash);
        let title = format!("Recurring conversation topic '{}' ({} sessions)", term, sess_set.len());
        let sig = format!("promote_learning:{}:{}", target_key, title);
        if !existing_sigs.insert(sig) {
            continue;
        }
        let id = format!("prp_{}", new_ulid());
        created_ids.push(id.clone());
        ops.push(OpPayload::ReflectionProposalUpsert {
            id,
            kind: "promote_learning".into(),
            status: "pending".into(),
            title,
            rationale: format!(
                "Term '{}' appeared across {} distinct undreamed sessions ({:?}) with 0 curated memory hits.",
                term,
                sess_set.len(),
                refs
            ),
            target_memory_key: target_key,
            payload: json!({
                "title": format!("Recurring topic: {}", term),
                "description": format!("Synthesize durable knowledge about '{}' seen across {} sessions.", term, sess_set.len()),
                "body": format!("## Recurring References\n\nObserved across turns: {:?}", refs),
                "aliases": [term],
            }),
            source_trace_ids: Vec::new(),
            source_learning_ids: Vec::new(),
            source_turn_refs: refs,
            dream_run_id: None,
            timestamp: now.clone(),
        });
        recurring_added += 1;
    }

    if !ops.is_empty() {
        state.store.commit_ops(actor, None, ops)?;
        state.emit("reflection_scanned", &created_ids.len().to_string(), None, None);
    }

    let mut out = Vec::new();
    for id in created_ids {
        out.extend(state.store.get_reflection_proposal(&id)?);
    }
    Ok(out)
}

/// Deterministically apply a ReflectionProposal into the Memory Graph + mark it applied in one atomic OpLog batch.
fn collect_resolved_learning_ids(
    store: &kernel_store::Store,
    prop: &ReflectionProposal,
) -> Result<Vec<String>> {
    let mut raw_refs: Vec<String> = prop.source_learning_ids.clone();
    if let Some(id) = prop.payload.get("learning_id").and_then(|x| x.as_str()) {
        raw_refs.push(id.to_string());
    }
    if let Some(arr) = prop.payload.get("learning_ids").and_then(|v| v.as_array()) {
        for item in arr.iter().filter_map(|x| x.as_str()) {
            raw_refs.push(item.to_string());
        }
    }
    let mut seen = HashSet::new();
    let mut resolved = Vec::new();
    for raw in raw_refs {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let canonical = store
            .find_learning_id_by_external_dl_id(trimmed)?
            .unwrap_or_else(|| trimmed.to_string());
        if seen.insert(canonical.clone()) {
            resolved.push(canonical);
        }
    }
    Ok(resolved)
}

/// Reject a reflection proposal and optionally archive its source learnings atomically via OpLog.
pub fn reject_reflection_proposal(
    state: &AppState,
    actor: ActorRef,
    proposal_id: &str,
    archive_sources: bool,
) -> Result<Vec<String>> {
    let mut ops = vec![OpPayload::ReflectionProposalResolve {
        id: proposal_id.to_string(),
        status: "rejected".into(),
        timestamp: now_utc_rfc3339(),
    }];
    let mut archived_ids = Vec::new();
    if archive_sources {
        if let Some(prop) = state.store.get_reflection_proposal(proposal_id)? {
            for canonical_id in collect_resolved_learning_ids(&state.store, &prop)? {
                if let Some(lrn) = state.store.get_learning(&canonical_id)? {
                    if lrn.status != "archived" {
                        ops.push(OpPayload::LearningUpdateStatus {
                            id: lrn.id.clone(),
                            status: "archived".into(),
                            promoted_memory_ids: lrn.promoted_memory_ids,
                        });
                        archived_ids.push(lrn.id);
                    }
                }
            }
        }
    }
    state.store.commit_ops(actor, None, ops)?;
    state.emit("reflection_rejected", proposal_id, None, None);
    for id in &archived_ids {
        state.emit("learning_updated", id, None, None);
    }
    Ok(archived_ids)
}

pub fn apply_reflection_proposal(
    state: &AppState,
    actor: ActorRef,
    proposal_id: &str,
) -> Result<ReflectionProposal> {
    let Some(prop) = state.store.get_reflection_proposal(proposal_id)? else {
        return Err(anyhow!("reflection proposal not found: {}", proposal_id));
    };
    if prop.status == "applied" {
        return Ok(prop);
    }

    let eff_actor = ActorRef {
        kind: if prop.dream_run_id.is_some() {
            "dream".into()
        } else {
            "reflect".into()
        },
        client: actor.client,
        session_id: actor.session_id,
    };
    let actor = eff_actor;
    let now = now_utc_rfc3339();
    let mut ops = Vec::new();
    let key = prop.target_memory_key.clone();
    let preserved_scope = if prop.kind == "promote_scope"
        || prop.kind == "update_ws_cautions"
        || prop.kind == "archive_learning"
    {
        None
    } else {
        state.store.get_memory(&key)?.map(|m| m.scope_id)
    };

    match prop.kind.as_str() {
        "add_alias" => {
            let Some(mem) = state.store.get_memory(&key)? else {
                return Err(anyhow!("target memory not found for add_alias: {}", key));
            };
            if let Some(arr) = prop.payload.get("aliases").and_then(|v| v.as_array()) {
                for a in arr.iter().filter_map(|x| x.as_str()) {
                    if !a.trim().is_empty() {
                        ops.push(OpPayload::MemorySetAdd {
                            memory_id: mem.id.clone(),
                            field: MemorySetField::Aliases,
                            value: a.trim().to_string(),
                        });
                    }
                }
            }
        }
        "add_edge" => {
            let edge_kind_str = prop
                .payload
                .get("kind")
                .and_then(|x| x.as_str())
                .unwrap_or("load_next");
            let dst = prop
                .payload
                .get("dst")
                .and_then(|x| x.as_str())
                .unwrap_or("");
            if let (Some(kind), false) = (EdgeKind::parse(edge_kind_str), dst.is_empty()) {
                ops.push(OpPayload::EdgeAdd {
                    src_id: key.clone(),
                    kind,
                    dst_id: dst.to_string(),
                });
            }
        }
        "update_description" | "fix_stale" => {
            let Some(mem) = state.store.get_memory(&key)? else {
                return Err(anyhow!("target memory not found: {}", key));
            };
            let new_desc = prop
                .payload
                .get("description")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string())
                .unwrap_or(mem.description);
            ops.push(OpPayload::MemoryUpsert {
                id: mem.id,
                key: mem.key,
                name: mem.name,
                title: mem.title,
                layer: mem.layer,
                status: mem.status,
                is_init: mem.is_init,
                freshness_profile: mem.freshness_profile,
                description: new_desc,
                body: mem.body,
                base_op_id: mem.revision,
                pattern_key: mem.pattern_key,
                component: mem.component,
                kind: mem.kind,
                stage: mem.stage,
                actionability: mem.actionability,
                recurrence_count: mem.recurrence_count + 1,
                last_updated_at: now.clone(),
                last_confirmed_at: Some(now.clone()),
                verification_status: "verified".into(),
                provenance: mem.provenance,
            });
        }
        "promote_learning" | "merge_memory" => {
            let existing = state.store.get_memory(&key)?;
            let mem_id = existing.as_ref().map(|m| m.id.clone()).unwrap_or_else(new_ulid);
            let patch_title = prop
                .payload
                .get("title")
                .and_then(|x| x.as_str())
                .unwrap_or(&key);
            let patch_desc = prop
                .payload
                .get("description")
                .and_then(|x| x.as_str())
                .unwrap_or("");
            let patch_body = prop
                .payload
                .get("body")
                .and_then(|x| x.as_str())
                .unwrap_or("");

            let (title, description, body) = if let Some(cur) = &existing {
                let appended = if patch_body.is_empty() {
                    cur.body.clone()
                } else {
                    format!("{}\n\n---\n\n### Promoted Update ({})\n\n{}", cur.body.trim(), &now[..10], patch_body)
                };
                (cur.title.clone(), cur.description.clone(), appended)
            } else {
                (patch_title.to_string(), patch_desc.to_string(), patch_body.to_string())
            };

            ops.push(OpPayload::MemoryUpsert {
                id: mem_id.clone(),
                key: key.clone(),
                name: existing.as_ref().map(|m| m.name.clone()).unwrap_or_else(|| key.replace('.', "-")),
                title,
                layer: existing.as_ref().map(|m| m.layer.clone()).unwrap_or_else(|| "detailed".into()),
                status: "active".into(),
                is_init: existing.as_ref().map(|m| m.is_init).unwrap_or(false),
                freshness_profile: existing.as_ref().map(|m| m.freshness_profile.clone()).unwrap_or_else(|| "workflow".into()),
                description,
                body,
                base_op_id: existing.as_ref().map(|m| m.revision.clone()).unwrap_or_default(),
                pattern_key: existing
                    .as_ref()
                    .map(|m| m.pattern_key.clone())
                    .filter(|s| !s.is_empty())
                    .or_else(|| prop.payload.get("pattern_key").and_then(|x| x.as_str()).map(|s| s.to_string()))
                    .unwrap_or_default(),
                component: existing.as_ref().map(|m| m.component.clone()).unwrap_or_default(),
                kind: existing.as_ref().map(|m| m.kind.clone()).unwrap_or_default(),
                stage: existing.as_ref().map(|m| m.stage.clone()).unwrap_or_default(),
                actionability: existing.as_ref().map(|m| m.actionability.clone()).unwrap_or_default(),
                recurrence_count: existing.as_ref().map(|m| m.recurrence_count + 1).unwrap_or(1),
                last_updated_at: now.clone(),
                last_confirmed_at: Some(now.clone()),
                verification_status: "verified".into(),
                provenance: json!({ "reflection_proposal_id": prop.id }),
            });

            if let Some(arr) = prop.payload.get("aliases").and_then(|v| v.as_array()) {
                for a in arr.iter().filter_map(|x| x.as_str()) {
                    ops.push(OpPayload::MemorySetAdd {
                        memory_id: mem_id.clone(),
                        field: MemorySetField::Aliases,
                        value: a.to_string(),
                    });
                }
            }
            for dl in &prop.source_learning_ids {
                ops.push(OpPayload::MemorySetAdd {
                    memory_id: mem_id.clone(),
                    field: MemorySetField::SourceLearningIds,
                    value: dl.clone(),
                });
            }
            for canonical_id in collect_resolved_learning_ids(&state.store, &prop)? {
                ops.push(OpPayload::LearningUpdateStatus {
                    id: canonical_id,
                    status: "promoted".into(),
                    promoted_memory_ids: vec![key.clone()],
                });
            }
        }
        "supersede_memory" => {
            let Some(mem) = state.store.get_memory(&key)? else {
                return Err(anyhow!("target memory not found for supersede_memory: {}", key));
            };
            let superseded_by = prop
                .payload
                .get("superseded_by")
                .and_then(|x| x.as_str())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("payload.superseded_by is required for supersede_memory"))?;
            ops.push(OpPayload::MemoryUpsert {
                id: mem.id,
                key: mem.key.clone(),
                name: mem.name,
                title: mem.title,
                layer: mem.layer,
                status: "superseded".into(),
                is_init: false,
                freshness_profile: mem.freshness_profile,
                description: mem.description,
                body: mem.body,
                base_op_id: mem.revision,
                pattern_key: mem.pattern_key,
                component: mem.component,
                kind: mem.kind,
                stage: mem.stage,
                actionability: mem.actionability,
                recurrence_count: mem.recurrence_count,
                last_updated_at: now.clone(),
                last_confirmed_at: mem.last_confirmed_at,
                verification_status: mem.verification_status,
                provenance: json!({
                    "reflection_proposal_id": prop.id,
                    "superseded_by": superseded_by,
                }),
            });
            ops.push(OpPayload::EdgeAdd {
                src_id: superseded_by.to_string(),
                kind: EdgeKind::Supersedes,
                dst_id: key.clone(),
            });
        }
        "prune_memory" => {
            let Some(mem) = state.store.get_memory(&key)? else {
                return Err(anyhow!("target memory not found for prune_memory: {}", key));
            };
            let new_status = match prop.payload.get("status").and_then(|x| x.as_str()) {
                Some("superseded") => "superseded",
                _ => "archived",
            };
            ops.push(OpPayload::MemoryUpsert {
                id: mem.id,
                key: mem.key,
                name: mem.name,
                title: mem.title,
                layer: mem.layer,
                status: new_status.into(),
                is_init: false,
                freshness_profile: mem.freshness_profile,
                description: mem.description,
                body: mem.body,
                base_op_id: mem.revision,
                pattern_key: mem.pattern_key,
                component: mem.component,
                kind: mem.kind,
                stage: mem.stage,
                actionability: mem.actionability,
                recurrence_count: mem.recurrence_count,
                last_updated_at: now.clone(),
                last_confirmed_at: mem.last_confirmed_at,
                verification_status: mem.verification_status,
                provenance: json!({
                    "reflection_proposal_id": prop.id,
                    "pruned_reason": prop.rationale,
                }),
            });
        }
        "promote_scope" => {
            let Some(mem) = state.store.get_memory(&key)? else {
                return Err(anyhow!("target memory not found for promote_scope: {}", key));
            };
            let target_scope = prop
                .payload
                .get("target_scope")
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(kernel_core::branding::DEFAULT_SCOPE_ID)
                .to_string();
            state.store.commit_ops(
                actor.clone(),
                Some(&target_scope),
                vec![OpPayload::MemoryUpsert {
                    id: mem.id,
                    key: mem.key,
                    name: mem.name,
                    title: mem.title,
                    layer: mem.layer,
                    status: mem.status,
                    is_init: mem.is_init,
                    freshness_profile: mem.freshness_profile,
                    description: mem.description,
                    body: mem.body,
                    base_op_id: mem.revision,
                    pattern_key: mem.pattern_key,
                    component: mem.component,
                    kind: mem.kind,
                    stage: mem.stage,
                    actionability: mem.actionability,
                    recurrence_count: mem.recurrence_count,
                    last_updated_at: now.clone(),
                    last_confirmed_at: mem.last_confirmed_at,
                    verification_status: mem.verification_status,
                    provenance: json!({
                        "reflection_proposal_id": prop.id,
                        "promoted_from_scope": mem.scope_id,
                    }),
                }],
            )?;
        }
        "update_ws_cautions" => {
            let raw_ws = prop
                .payload
                .get("workstream_slug")
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| key.strip_prefix("ws:").unwrap_or(&key).trim());
            let Some(ws) = state.store.get_workstream_by_id_or_slug(raw_ws)? else {
                return Err(anyhow!(
                    "target workstream not found for update_ws_cautions: {}",
                    raw_ws
                ));
            };
            let next_raw: Vec<String> = prop
                .payload
                .get("cautions")
                .and_then(|v| v.as_array())
                .ok_or_else(|| anyhow!("payload.cautions array is required for update_ws_cautions"))?
                .iter()
                .filter_map(|x| x.as_str().map(ToString::to_string))
                .collect();
            let cautions = kernel_core::models::normalize_workstream_cautions(next_raw);
            let mut ws_ops = vec![OpPayload::WorkstreamUpsert {
                id: ws.id.clone(),
                slug: ws.slug.clone(),
                title: ws.title,
                status: ws.status,
                goal: ws.goal,
                current_state: ws.current_state,
                cautions,
                decisions: ws.decisions,
                blockers: ws.blockers,
                open_questions: ws.open_questions,
                next_steps: ws.next_steps,
                touched_files: ws.touched_files,
                provenance: ws.provenance,
                repo_refs: ws.repo_refs,
                canvas_layout: ws.canvas_layout,
                timestamp: now.clone(),
            }];
            for resolved_id in collect_resolved_learning_ids(&state.store, &prop)? {
                ws_ops.push(OpPayload::LearningUpdateStatus {
                    id: resolved_id,
                    status: "promoted".into(),
                    promoted_memory_ids: vec![format!("ws:{}", ws.slug)],
                });
            }
            state
                .store
                .commit_ops(actor.clone(), Some(&ws.scope_id), ws_ops)?;
            state.emit("workstream_updated", &ws.id, Some(ws.id.clone()), None);
        }
        "archive_learning" => {
            let resolved_ids = collect_resolved_learning_ids(&state.store, &prop)?;
            if resolved_ids.is_empty() {
                return Err(anyhow!(
                    "archive_learning requires at least one learning id in source_learning_ids or payload"
                ));
            }
            for canonical_id in resolved_ids {
                let existing_promoted = state
                    .store
                    .get_learning(&canonical_id)?
                    .map(|l| l.promoted_memory_ids)
                    .unwrap_or_default();
                ops.push(OpPayload::LearningUpdateStatus {
                    id: canonical_id,
                    status: "archived".into(),
                    promoted_memory_ids: existing_promoted,
                });
            }
        }
        other => return Err(anyhow!("unsupported reflection proposal kind: {}", other)),
    }

    ops.push(OpPayload::ReflectionProposalResolve {
        id: prop.id.clone(),
        status: "applied".into(),
        timestamp: now,
    });

    state
        .store
        .commit_ops(actor, preserved_scope.as_deref(), ops)?;
    state.emit("reflection_applied", &prop.id, None, None);
    state.emit("memory_upserted", &key, None, None);

    Ok(state
        .store
        .get_reflection_proposal(&prop.id)?
        .unwrap_or(prop))
}

#[allow(clippy::too_many_arguments)]
pub fn create_custom_proposal(
    state: &AppState,
    actor: ActorRef,
    kind: String,
    title: String,
    rationale: String,
    target_memory_key: String,
    payload: Value,
    source_trace_ids: Vec<String>,
    source_learning_ids: Vec<String>,
    source_turn_refs: Vec<String>,
    dream_run_id: Option<String>,
) -> Result<ReflectionProposal> {
    let id = format!("prp_{}", new_ulid());
    let now = now_utc_rfc3339();
    let created = ReflectionProposal {
        id: id.clone(),
        scope_id: kernel_core::branding::DEFAULT_SCOPE_ID.into(),
        kind: kind.clone(),
        status: "pending".into(),
        title: title.clone(),
        rationale: rationale.clone(),
        target_memory_key: target_memory_key.clone(),
        payload: payload.clone(),
        source_trace_ids: source_trace_ids.clone(),
        source_learning_ids: source_learning_ids.clone(),
        source_turn_refs: source_turn_refs.clone(),
        dream_run_id: dream_run_id.clone(),
        created_at: now.clone(),
        resolved_at: None,
    };
    state.store.commit_ops(
        actor,
        None,
        vec![OpPayload::ReflectionProposalUpsert {
            id: id.clone(),
            kind,
            status: "pending".into(),
            title,
            rationale,
            target_memory_key,
            payload,
            source_trace_ids,
            source_learning_ids,
            source_turn_refs,
            dream_run_id,
            timestamp: now,
        }],
    )?;
    state.emit("reflection_created", &id, None, None);
    Ok(state
        .store
        .get_reflection_proposal(&id)?
        .unwrap_or(created))
}

pub fn extract_stale_trace_target_keys(
    graph: &kernel_store::graph::MemoryGraph,
    tr: &kernel_core::models::RecallTraceRecord,
) -> Vec<String> {
    let mut last_fb_step: Option<&Value> = None;
    for st in &tr.steps {
        if st.get("kind").and_then(Value::as_str) == Some("feedback_target") {
            last_fb_step = Some(st);
        }
    }
    let raw_keys = kernel_store::activation::resolve_feedback_target_keys(&tr.steps, last_fb_step);
    let mut resolved = Vec::new();
    for raw_k in raw_keys {
        if let Some(canon) = graph.resolve_key(&raw_k) {
            let node = &graph.nodes_by_key[canon];
            if node.status == "active"
                && node.superseded_by.is_empty()
                && node.last_updated_at.as_str() <= tr.updated_at.as_str()
                && !resolved.contains(&node.key)
            {
                resolved.push(node.key.clone());
            }
        }
    }
    resolved
}

pub fn build_stale_feedback_proposal_op(
    target_key: &str,
    trace_id: &str,
    notes: &str,
    now: &str,
) -> (String, String, OpPayload) {
    let id = format!("prp_{}", new_ulid());
    let title = format!("Revise stale-flagged memory {}", target_key);
    let note_clean = notes.trim();
    let note_part = if note_clean.is_empty() {
        String::new()
    } else {
        format!(" Notes: {}", note_clean)
    };
    let rationale = format!(
        "Memory '{}' was explicitly flagged stale in recall trace {}.{} Patch or supersede via `chaosfold memory upsert`.",
        target_key, trace_id, note_part
    );
    let op = OpPayload::ReflectionProposalUpsert {
        id: id.clone(),
        kind: "fix_stale".into(),
        status: "pending".into(),
        title: title.clone(),
        rationale,
        target_memory_key: target_key.to_string(),
        payload: json!({
            "confirm_fresh": true,
            "flagged_stale": true,
            "notes": note_clean,
        }),
        source_trace_ids: vec![trace_id.to_string()],
        source_learning_ids: Vec::new(),
        source_turn_refs: Vec::new(),
        dream_run_id: None,
        timestamp: now.to_string(),
    };
    (id, title, op)
}

pub fn enqueue_stale_feedback_proposals(
    state: &AppState,
    actor: ActorRef,
    trace_id: &str,
) -> usize {
    let Some(tr) = state.store.get_recall_trace(trace_id).ok().flatten() else {
        return 0;
    };
    let existing = state
        .store
        .list_reflection_proposals(Some("pending"), 200, &ScopeFilter::All)
        .unwrap_or_default();
    let mut pending_keys: HashSet<String> = existing
        .into_iter()
        .filter(|p| p.kind == "fix_stale")
        .map(|p| p.target_memory_key)
        .collect();
    let graph = state.store.graph();
    let now = now_utc_rfc3339();
    let mut ops_by_scope: BTreeMap<String, Vec<(String, OpPayload)>> = BTreeMap::new();
    for target_key in extract_stale_trace_target_keys(&graph, &tr) {
        if pending_keys.insert(target_key.clone()) {
            let scope_id = graph.nodes_by_key[&target_key].scope_id.clone();
            let (id, _, op) =
                build_stale_feedback_proposal_op(&target_key, &tr.trace_id, &tr.notes, &now);
            ops_by_scope.entry(scope_id).or_default().push((id, op));
        }
    }
    let mut queued = 0usize;
    for (scope_id, items) in ops_by_scope {
        let ids: Vec<String> = items.iter().map(|(id, _)| id.clone()).collect();
        let batch: Vec<OpPayload> = items.into_iter().map(|(_, op)| op).collect();
        if state
            .store
            .commit_ops(actor.clone(), Some(&scope_id), batch)
            .is_ok()
        {
            for id in ids {
                state.emit("reflection_created", &id, None, None);
                queued += 1;
            }
        }
    }
    queued
}
