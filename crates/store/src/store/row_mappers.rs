use super::*;

pub(crate) fn push_scope_sql(
    sql: &mut String,
    params: &mut Vec<rusqlite::types::Value>,
    col: &str,
    filter: &ScopeFilter,
) {
    if let Some(allowed) = filter.allowed_scopes() {
        let placeholders = vec!["?"; allowed.len()].join(", ");
        sql.push_str(&format!(" AND {} IN ({})", col, placeholders));
        for s in allowed {
            params.push(s.to_string().into());
        }
    }
}

pub(super) fn map_string_col0(r: &rusqlite::Row<'_>) -> rusqlite::Result<String> {
    r.get(0)
}

pub(super) fn map_i64_col0(r: &rusqlite::Row<'_>) -> rusqlite::Result<i64> {
    r.get(0)
}

pub(super) fn map_inbox_summary_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, i64, i64, i64)> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
}

pub(super) fn map_string_pair_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String)> {
    Ok((r.get(0)?, r.get(1)?))
}

pub(super) fn map_session_corr_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<(String, String, String, String)> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
}

/// Correlate an MCP-minted session (`ses_*`) with its sibling host-hook session(s)
/// (Antigravity `conversationId`, Claude `session_id`, Codex `thread_id`) for the same host client.
/// Prefers exact workspace/repo/scope matches; falls back to the single most recently active hook
/// session for the same host client when global plugins spawn `chaosfold mcp` from the plugin directory.

pub(super) fn map_string_i64_pair_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, i64)> {
    Ok((r.get(0)?, r.get(1)?))
}

pub(super) fn map_i64_pair_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, i64)> {
    Ok((r.get(0)?, r.get(1)?))
}

pub(super) fn map_asset_candidate_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AssetCandidateRecord> {
    Ok(AssetCandidateRecord {
        path: r.get(0)?,
        kind_hint: r.get(1)?,
        ext: r.get(2)?,
        byte_size: r.get(3)?,
        first_seen_at: r.get(4)?,
        last_seen_at: r.get(5)?,
        seen_count: r.get(6)?,
        session_id: r.get(7)?,
        cwd: r.get(8)?,
        suggested_virtual_path: r.get(9)?,
        status: r.get(10)?,
    })
}

pub(super) fn map_eval_run_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let raw: String = r.get(5)?;
    let summary: Value = serde_json::from_str(&raw).unwrap_or(Value::Object(Default::default()));
    Ok(serde_json::json!({
        "run_id": r.get::<_, String>(0)?,
        "case_id": r.get::<_, String>(1)?,
        "scope_id": r.get::<_, String>(2)?,
        "verdict": r.get::<_, String>(3)?,
        "trace_id": r.get::<_, String>(4)?,
        "summary": summary,
        "ran_at": r.get::<_, String>(6)?,
    }))
}

pub(super) fn map_string_triple_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String, String)> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
}

pub(super) fn map_memory_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryRecord> {
    let prov_raw: String = r.get(20)?;
    let description: String = r.get(9)?;
    let body: String = r.get(10)?;
    let conflicts_raw: String = r.get(22)?;
    let mut conflict_branches: Vec<MemoryConflictBranch> =
        serde_json::from_str(&conflicts_raw).unwrap_or_default();
    conflict_branches.retain(|b| b.body != body || b.description != description);
    Ok(MemoryRecord {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        key: r.get(2)?,
        name: r.get(3)?,
        title: r.get(4)?,
        layer: r.get(5)?,
        status: r.get(6)?,
        is_init: r.get::<_, i64>(7)? != 0,
        freshness_profile: r.get(8)?,
        description,
        body,
        pattern_key: r.get(11)?,
        component: r.get(12)?,
        kind: r.get(13)?,
        stage: r.get(14)?,
        actionability: r.get(15)?,
        recurrence_count: r.get(16)?,
        last_updated_at: r.get(17)?,
        last_confirmed_at: r.get(18)?,
        verification_status: r.get(19)?,
        provenance: serde_json::from_str(&prov_raw).unwrap_or(Value::Object(Default::default())),
        tags: Vec::new(),
        aliases: Vec::new(),
        related_files: Vec::new(),
        related_symbols: Vec::new(),
        source_learning_ids: Vec::new(),
        recent_confirmation_ids: Vec::new(),
        edges: Vec::new(),
        conflict_branches,
        revision: r.get(21)?,
    })
}


pub(super) fn map_timeline_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TimelineEvent> {
    let files_raw: String = r.get(8)?;
    let meta_raw: String = r.get(10)?;
    Ok(TimelineEvent {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        timestamp: r.get(2)?,
        workstream_id: r.get(3)?,
        todo_id: r.get(4)?,
        kind: r.get(5)?,
        summary: r.get(6)?,
        details: r.get(7)?,
        files: serde_json::from_str(&files_raw).unwrap_or_default(),
        commit_sha: r.get(9)?,
        metadata: serde_json::from_str(&meta_raw).unwrap_or(Value::Object(Default::default())),
    })
}

pub(super) fn map_recipe_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RecipeRecord> {
    Ok(RecipeRecord {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        uri: r.get(2)?,
        title: r.get(3)?,
        description: r.get(4)?,
        tier: r.get(5)?,
        version: r.get(6)?,
        body: r.get(7)?,
        input_assets: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
        output_asset: r.get(9)?,
        assertions: serde_json::from_str(&r.get::<_, String>(10)?)
            .unwrap_or(Value::Array(vec![])),
        last_run_at: r.get(11)?,
        last_run_status: r.get(12)?,
        provenance: serde_json::from_str(&r.get::<_, String>(13)?)
            .unwrap_or(Value::Object(Default::default())),
        verification_status: r.get(14)?,
        revision: r.get(15)?,
        updated_at: r.get(16)?,
    })
}

pub(super) fn map_timeline_activity_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ActivityItem> {
    Ok(ActivityItem {
        id: r.get(0)?,
        source_type: "timeline".into(),
        kind: r.get(1)?,
        timestamp: r.get(2)?,
        title: r.get(3)?,
        summary: r.get(4)?,
        entity_ref: r.get(0)?,
        workstream_slug: r.get(5)?,
        status: "logged".into(),
    })
}

pub(super) fn map_learning_activity_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ActivityItem> {
    let dl: String = r.get(3)?;
    let sum: String = r.get(4)?;
    Ok(ActivityItem {
        id: r.get(0)?,
        source_type: "learning".into(),
        kind: r.get(1)?,
        timestamp: r.get(2)?,
        title: if sum.is_empty() {
            dl.clone()
        } else {
            sum.chars().take(140).collect()
        },
        summary: dl,
        entity_ref: r.get(0)?,
        workstream_slug: r.get(5)?,
        status: r.get(6)?,
    })
}

pub(super) fn map_memory_activity_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ActivityItem> {
    let key: String = r.get(0)?;
    Ok(ActivityItem {
        id: format!("mem:{}", key),
        source_type: "memory".into(),
        kind: r.get(1)?,
        timestamp: r.get(2)?,
        title: r.get(3)?,
        summary: r.get(4)?,
        entity_ref: key,
        workstream_slug: String::new(),
        status: r.get(5)?,
    })
}

pub(super) fn map_chat_density_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, i64, i64, i64)> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
}


pub(super) fn truncate_preview(text: &str, max_chars: usize) -> String {
    let compact: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = compact.chars().take(max_chars).collect();
    if compact.chars().count() > max_chars {
        out.push('…');
    }
    out
}

pub(super) fn map_turn_stats_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, i64, String)> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
}


pub(super) fn map_session_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SessionRecord> {
    let touched_raw: String = r.get(7)?;
    let recalled_raw: String = r.get(16)?;
    Ok(SessionRecord {
        session_id: r.get(0)?,
        client_name: r.get(1)?,
        scope_id: r.get(2)?,
        cwd: r.get(3)?,
        repo_root: r.get(4)?,
        bound_workstream_id: r.get(5)?,
        transcript_path: r.get(6)?,
        touched_files: serde_json::from_str(&touched_raw).unwrap_or_default(),
        exploration_count: r.get(8)?,
        chat_turns_since_persist: r.get(9)?,
        chat_chars_since_persist: r.get(10)?,
        chat_total_turns: r.get(11)?,
        chat_nudge_cooldown_until: r.get(12)?,
        chat_transcript_byte_off: r.get(13)?,
        unbound_nudge_sent: r.get::<_, i64>(14)? != 0,
        last_reminded_touch_count: r.get(15)?,
        recalled_conceptual_keys: serde_json::from_str(&recalled_raw).unwrap_or_default(),
        last_persisted_at: r.get(17)?,
        started_at: r.get(18)?,
        last_seen_at: r.get(19)?,
        status: r.get(20)?,
    })
}

pub(super) fn map_workstream_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Workstream> {
    let provenance: Value = serde_json::from_str(&r.get::<_, String>(12)?)
        .unwrap_or(Value::Object(Default::default()));
    let parent_workstream_id = kernel_core::models::extract_ws_parent_id(&provenance);
    let parent_todo_id = kernel_core::models::extract_ws_parent_todo_id(&provenance);
    let depends_on = kernel_core::models::extract_ws_depends_on(&provenance);
    let linked_asset_uris = kernel_core::models::extract_ws_linked_asset_uris(&provenance);
    let pinned = kernel_core::models::extract_ws_pinned(&provenance);
    Ok(Workstream {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        slug: r.get(2)?,
        title: r.get(3)?,
        status: r.get(4)?,
        goal: r.get(5)?,
        current_state: r.get(6)?,
        cautions: serde_json::from_str(&r.get::<_, String>(18)?).unwrap_or_default(),
        decisions: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
        blockers: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
        open_questions: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or_default(),
        next_steps: serde_json::from_str(&r.get::<_, String>(10)?).unwrap_or_default(),
        touched_files: serde_json::from_str(&r.get::<_, String>(11)?).unwrap_or_default(),
        provenance,
        parent_workstream_id,
        parent_todo_id,
        depends_on,
        linked_asset_uris,
        pinned,
        repo_refs: serde_json::from_str(&r.get::<_, String>(13)?).unwrap_or_default(),
        canvas_layout: serde_json::from_str(&r.get::<_, String>(14)?)
            .unwrap_or(Value::Object(Default::default())),
        revision: r.get(15)?,
        created_at: r.get(16)?,
        updated_at: r.get(17)?,
    })
}

pub(super) fn map_workstream_ref_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkstreamRef> {
    Ok(WorkstreamRef {
        id: r.get(0)?,
        workstream_id: r.get(1)?,
        name: r.get(2)?,
        description: r.get(3)?,
        kind: r.get(4)?,
        content_md: r.get(5)?,
        metadata: serde_json::from_str(&r.get::<_, String>(6)?)
            .unwrap_or(Value::Object(Default::default())),
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

pub(super) fn map_todo_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Todo> {
    let tags_raw: String = r.get(10)?;
    let attachments_raw: String = r.get(11)?;
    Ok(Todo {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        workstream_id: r.get(2)?,
        title: r.get(3)?,
        description: r.get(4)?,
        status: r.get(5)?,
        priority: r.get(6)?,
        due_at: r.get(7)?,
        source: r.get(8)?,
        blocker_reason: r.get(9)?,
        tags: serde_json::from_str(&tags_raw).unwrap_or_default(),
        attachments: serde_json::from_str(&attachments_raw).unwrap_or_default(),
        revision: r.get(12)?,
        created_at: r.get(13)?,
        updated_at: r.get(14)?,
    })
}

pub(super) fn map_learning_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<LearningRecord> {
    let sug: String = r.get(12)?;
    let rel: String = r.get(13)?;
    let prom: String = r.get(16)?;
    Ok(LearningRecord {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        external_dl_id: r.get(2)?,
        timestamp: r.get(3)?,
        source_workstream_id: r.get(4)?,
        source_slug: r.get(5)?,
        source_sections: r.get(6)?,
        learning_type: r.get(7)?,
        pattern_key: r.get(8)?,
        summary: r.get(9)?,
        details: r.get(10)?,
        why_reusable: r.get(11)?,
        suggested_targets: serde_json::from_str(&sug).unwrap_or_default(),
        related_files: serde_json::from_str(&rel).unwrap_or_default(),
        see_also: r.get(14)?,
        status: r.get(15)?,
        promoted_memory_ids: serde_json::from_str(&prom).unwrap_or_default(),
    })
}

pub(super) fn map_asset_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AssetRecord> {
    let kind: String = r.get(5)?;
    let description: String = r.get(4)?;
    let object_count: i64 = r.get(13)?;
    let descriptor: kernel_core::models::AssetDescriptor =
        serde_json::from_str(&r.get::<_, String>(16)?).unwrap_or_default();
    Ok(AssetRecord {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        uri: r.get(2)?,
        title: r.get(3)?,
        description: description.clone(),
        kind: kind.clone(),
        storage_mode: r.get(6)?,
        source_url: r.get(7)?,
        mount_name: r.get(8)?,
        remote_prefix: r.get(9)?,
        local_blob_sha256: r.get(10)?,
        mime_type: r.get(11)?,
        byte_size: r.get(12)?,
        object_count,
        etag: r.get(14)?,
        schema: serde_json::from_str(&r.get::<_, String>(15)?)
            .unwrap_or(Value::Object(Default::default())),
        descriptor: descriptor.normalized(&kind, object_count, &description),
        current_version: r.get(17)?,
        tags: serde_json::from_str(&r.get::<_, String>(18)?).unwrap_or_default(),
        derived_from: serde_json::from_str(&r.get::<_, String>(19)?).unwrap_or_default(),
        provenance: serde_json::from_str(&r.get::<_, String>(20)?)
            .unwrap_or(Value::Object(Default::default())),
        verification_status: r.get(21)?,
        revision: r.get(22)?,
        created_at: r.get(23)?,
        updated_at: r.get(24)?,
    })
}

pub(super) fn map_eval_case_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<EvalCaseRecord> {
    Ok(EvalCaseRecord {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        case_id: r.get(2)?,
        suite: r.get(3)?,
        case_type: r.get(4)?,
        status: r.get(5)?,
        description: r.get(6)?,
        question: r.get(7)?,
        active_answer_id: r.get(8)?,
        current_answer: serde_json::from_str(&r.get::<_, String>(9)?)
            .unwrap_or(Value::Object(Default::default())),
        answer_history: serde_json::from_str(&r.get::<_, String>(10)?)
            .unwrap_or(Value::Array(vec![])),
        evidence: serde_json::from_str(&r.get::<_, String>(11)?)
            .unwrap_or(Value::Object(Default::default())),
        diagnostics: serde_json::from_str(&r.get::<_, String>(12)?)
            .unwrap_or(Value::Object(Default::default())),
        tags: serde_json::from_str(&r.get::<_, String>(13)?).unwrap_or_default(),
        updated_at: r.get(14)?,
    })
}

/// Check whether an eval case references any memory identifier in `targets` via either
/// `evidence` (`source_memory_ids` / `memory_ids` / `memories`) or `diagnostics.recall_surface`
/// (`expected_memory_ids` / `start_memory_ids`).

pub(super) fn map_recall_trace_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RecallTraceRecord> {
    Ok(RecallTraceRecord {
        trace_id: r.get(0)?,
        session_id: r.get(1)?,
        question: r.get(2)?,
        steps: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
        outcome: r.get(4)?,
        notes: r.get(5)?,
        missing_target: r.get(6)?,
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

pub(super) fn map_reflection_proposal_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ReflectionProposal> {
    Ok(ReflectionProposal {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        kind: r.get(2)?,
        status: r.get(3)?,
        title: r.get(4)?,
        rationale: r.get(5)?,
        target_memory_key: r.get(6)?,
        payload: serde_json::from_str(&r.get::<_, String>(7)?)
            .unwrap_or(Value::Object(Default::default())),
        source_trace_ids: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
        source_learning_ids: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or_default(),
        source_turn_refs: serde_json::from_str(&r.get::<_, String>(10)?).unwrap_or_default(),
        dream_run_id: r.get(11)?,
        created_at: r.get(12)?,
        resolved_at: r.get(13)?,
    })
}

pub(super) fn map_cursor_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<(String, String, i64, i64, i64, i64, String)> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
    ))
}

pub(super) fn map_transcript_session_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<TranscriptSessionSummary> {
    Ok(TranscriptSessionSummary {
        session_id: r.get(0)?,
        scope_id: r.get(1)?,
        host: r.get(2)?,
        cwd: r.get(3)?,
        repo_root: r.get(4)?,
        workstream_id: r.get(5)?,
        turn_count: r.get(6)?,
        user_turn_count: r.get(7)?,
        signal_count: r.get(8)?,
        dreamed_up_to_turn: r.get(9)?,
        first_ts: r.get(10)?,
        last_ts: r.get(11)?,
        purged: r.get::<_, i64>(12)? != 0,
    })
}

pub(super) fn map_transcript_turn_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TranscriptTurn> {
    Ok(TranscriptTurn {
        turn_id: r.get(0)?,
        session_id: r.get(1)?,
        workstream_id: r.get(2)?,
        host: r.get(3)?,
        turn_index: r.get(4)?,
        source_seq: r.get(5)?,
        role: r.get(6)?,
        phase: r.get(7)?,
        timestamp: r.get(8)?,
        content: r.get(9)?,
        tool_calls: serde_json::from_str(&r.get::<_, String>(10)?).unwrap_or_default(),
        signal_tags: serde_json::from_str(&r.get::<_, String>(11)?).unwrap_or_default(),
        redacted: r.get::<_, i64>(12)? != 0,
        char_len: r.get(13)?,
    })
}

pub(super) fn map_dream_run_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DreamRun> {
    Ok(DreamRun {
        run_id: r.get(0)?,
        scope_id: r.get(1)?,
        mode: r.get(2)?,
        status: r.get(3)?,
        executor: r.get(4)?,
        lease_expires_at: r.get(5)?,
        sessions_covered: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
        session_watermarks: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
        turns_scanned: r.get(8)?,
        proposals_created: r.get(9)?,
        notes: r.get(10)?,
        started_at: r.get(11)?,
        completed_at: r.get(12)?,
    })
}

pub(super) fn map_hydrated_cache_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<HydratedCacheEntry> {
    Ok(HydratedCacheEntry {
        cache_key: r.get(0)?,
        asset_id: r.get(1)?,
        source_url: r.get(2)?,
        bucket: r.get(3)?,
        object_key: r.get(4)?,
        etag: r.get(5)?,
        rel_path: r.get(6)?,
        byte_size: r.get(7)?,
        pinned: r.get::<_, i64>(8)? != 0,
        created_at: r.get(9)?,
        last_accessed_at: r.get(10)?,
    })
}

pub(super) fn map_cache_evict_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String, i64)> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
}

pub(super) fn map_transcript_remote_object_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<TranscriptRemoteObjectRecord> {
    Ok(TranscriptRemoteObjectRecord {
        destination_id: r.get(0)?,
        remote_key: r.get(1)?,
        session_id: r.get(2)?,
        chunk_id: r.get(3)?,
        blake3_hash: r.get(4)?,
        encrypted: r.get::<_, i64>(5)? != 0,
        state: r.get(6)?,
        key_fingerprint: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

pub(super) fn map_transcript_chunk_sync_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<TranscriptChunkSyncRecord> {
    Ok(TranscriptChunkSyncRecord {
        chunk_id: r.get(0)?,
        session_id: r.get(1)?,
        blob_rel_path: r.get(2)?,
        blake3_hash: r.get(3)?,
        indexed_local: r.get::<_, i64>(4)? != 0,
    })
}

