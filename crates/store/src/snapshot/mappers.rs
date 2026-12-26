use super::{
    sanitize_todo_attachments_json, ActivationPulseSnapRow, ActivationTraceFeedbackSnapRow,
    ActivationTraceTargetSnapRow, AssetIdAliasSnapRow, AssetSnapRow, DailyNoteSnapRow,
    DreamRunSnapRow, EntityTombstoneSnapRow, EvalCaseSnapRow, EvalRunSnapRow,
    LearningIdAliasSnapRow, LearningSnapRow, MemoryActivationSnapRow,
    MemoryContentVersionSnapRow, MemoryEdgeSnapRow, MemoryIdAliasSnapRow, MemorySetItemSnapRow,
    MemorySnapRow, RecallTraceSnapRow, RecipeSnapRow, ReflectionProposalSnapRow,
    ScopeRedirectSnapRow, TimelineEventSnapRow, TodoSnapRow, TranscriptChunkSnapRow,
    TranscriptRemoteObjectSnapRow, TranscriptSessionSnapRow, WorkstreamIdAliasSnapRow,
    WorkstreamRefSnapRow, WorkstreamSnapRow,
};

pub(super) fn map_workstream_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkstreamSnapRow> {
    Ok(WorkstreamSnapRow {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        raw_scope_id: r.get(2)?,
        slug: r.get(3)?,
        title: r.get(4)?,
        status: r.get(5)?,
        goal: r.get(6)?,
        current_state: r.get(7)?,
        decisions_json: r.get(8)?,
        blockers_json: r.get(9)?,
        open_questions_json: r.get(10)?,
        next_steps_json: r.get(11)?,
        touched_files_json: r.get(12)?,
        provenance_json: r.get(13)?,
        repo_refs_json: r.get(14)?,
        canvas_layout_json: r.get(15)?,
        revision: r.get(16)?,
        hlc_sort: r.get(17)?,
        winner_op_id: r.get(22)?,
        created_at: r.get(18)?,
        updated_at: r.get(19)?,
        deleted: r.get(20)?,
        cautions_json: r.get(21)?,
    })
}

pub(super) fn map_workstream_id_alias_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<WorkstreamIdAliasSnapRow> {
    Ok(WorkstreamIdAliasSnapRow {
        alias_id: r.get(0)?,
        canonical_id: r.get(1)?,
    })
}

pub(super) fn map_todo_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TodoSnapRow> {
    let raw_att: String = r.get(12)?;
    Ok(TodoSnapRow {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        raw_scope_id: r.get(2)?,
        workstream_id: r.get(3)?,
        title: r.get(4)?,
        description: r.get(5)?,
        status: r.get(6)?,
        priority: r.get(7)?,
        due_at: r.get(8)?,
        source: r.get(9)?,
        blocker_reason: r.get(10)?,
        tags_json: r.get(11)?,
        attachments_json: sanitize_todo_attachments_json(&raw_att),
        revision: r.get(13)?,
        hlc_sort: r.get(14)?,
        winner_op_id: r.get(15)?,
        created_at: r.get(16)?,
        updated_at: r.get(17)?,
        deleted: r.get(18)?,
    })
}

pub(super) fn map_memory_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemorySnapRow> {
    Ok(MemorySnapRow {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        raw_scope_id: r.get(2)?,
        key: r.get(3)?,
        name: r.get(4)?,
        title: r.get(5)?,
        layer: r.get(6)?,
        status: r.get(7)?,
        is_init: r.get(8)?,
        freshness_profile: r.get(9)?,
        description: r.get(10)?,
        body: r.get(11)?,
        pattern_key: r.get(12)?,
        component: r.get(13)?,
        kind: r.get(14)?,
        stage: r.get(15)?,
        actionability: r.get(16)?,
        recurrence_count: r.get(17)?,
        last_updated_at: r.get(18)?,
        last_confirmed_at: r.get(19)?,
        verification_status: r.get(20)?,
        provenance_json: r.get(21)?,
        body_base_op_id: r.get(22)?,
        conflict_branches_json: r.get(23)?,
        winner_dot: r.get(24)?,
        meta_hlc_sort: r.get(25)?,
        meta_op_id: r.get(26)?,
        revision: r.get(27)?,
        hlc_sort: r.get(28)?,
        deleted: r.get(29)?,
    })
}

pub(super) fn map_memory_content_version_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<MemoryContentVersionSnapRow> {
    Ok(MemoryContentVersionSnapRow {
        memory_id: r.get(0)?,
        dot_op_id: r.get(1)?,
        replica_id: r.get(2)?,
        hlc_sort: r.get(3)?,
        updated_at: r.get(4)?,
        title: r.get(5)?,
        description: r.get(6)?,
        body: r.get(7)?,
    })
}

pub(super) fn map_memory_id_alias_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<MemoryIdAliasSnapRow> {
    Ok(MemoryIdAliasSnapRow {
        alias_id: r.get(0)?,
        canonical_id: r.get(1)?,
    })
}

pub(super) fn map_memory_edge_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryEdgeSnapRow> {
    Ok(MemoryEdgeSnapRow {
        src_id: r.get(0)?,
        kind: r.get(1)?,
        dst_id: r.get(2)?,
        last_hlc: r.get(3)?,
        winner_op_id: r.get(4)?,
        deleted: r.get(5)?,
    })
}

pub(super) fn map_memory_set_item_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<MemorySetItemSnapRow> {
    Ok(MemorySetItemSnapRow {
        memory_id: r.get(0)?,
        field: r.get(1)?,
        value: r.get(2)?,
        last_hlc: r.get(3)?,
        winner_op_id: r.get(4)?,
        deleted: r.get(5)?,
    })
}

pub(super) fn map_memory_activation_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<MemoryActivationSnapRow> {
    Ok(MemoryActivationSnapRow {
        memory_key: r.get(0)?,
        citation_days: r.get(1)?,
        last_cited_day: r.get(2)?,
        cited_days_mask: r.get(3)?,
        fast_energy: r.get(4)?,
        slow_energy: r.get(5)?,
        ref_ts: r.get(6)?,
        last_touched_at: r.get(7)?,
    })
}

pub(super) fn map_activation_pulse_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<ActivationPulseSnapRow> {
    Ok(ActivationPulseSnapRow {
        pulse_id: r.get(0)?,
        raw_target: r.get(1)?,
        ts_ms: r.get(2)?,
        fast_milli: r.get(3)?,
        slow_milli: r.get(4)?,
    })
}

pub(super) fn map_activation_trace_target_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<ActivationTraceTargetSnapRow> {
    Ok(ActivationTraceTargetSnapRow {
        trace_id: r.get(0)?,
        raw_target: r.get(1)?,
    })
}

pub(super) fn map_activation_trace_feedback_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<ActivationTraceFeedbackSnapRow> {
    Ok(ActivationTraceFeedbackSnapRow {
        op_id: r.get(0)?,
        trace_id: r.get(1)?,
        outcome: r.get(2)?,
        ts_ms: r.get(3)?,
    })
}

pub(super) fn map_learning_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<LearningSnapRow> {
    Ok(LearningSnapRow {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        raw_scope_id: r.get(2)?,
        external_dl_id: r.get(3)?,
        timestamp: r.get(4)?,
        source_workstream_id: r.get(5)?,
        source_slug: r.get(6)?,
        source_sections: r.get(7)?,
        learning_type: r.get(8)?,
        pattern_key: r.get(9)?,
        summary: r.get(10)?,
        details: r.get(11)?,
        why_reusable: r.get(12)?,
        suggested_targets_json: r.get(13)?,
        related_files_json: r.get(14)?,
        see_also: r.get(15)?,
        status: r.get(16)?,
        promoted_memory_ids_json: r.get(17)?,
        hlc_sort: r.get(18)?,
    })
}

pub(super) fn map_timeline_event_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<TimelineEventSnapRow> {
    Ok(TimelineEventSnapRow {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        raw_scope_id: r.get(2)?,
        timestamp: r.get(3)?,
        workstream_id: r.get(4)?,
        todo_id: r.get(5)?,
        kind: r.get(6)?,
        summary: r.get(7)?,
        details: r.get(8)?,
        files_json: r.get(9)?,
        commit_sha: r.get(10)?,
        metadata_json: r.get(11)?,
    })
}

pub(super) fn map_asset_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AssetSnapRow> {
    Ok(AssetSnapRow {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        raw_scope_id: r.get(2)?,
        uri: r.get(3)?,
        title: r.get(4)?,
        description: r.get(5)?,
        kind: r.get(6)?,
        storage_mode: r.get(7)?,
        source_url: r.get(8)?,
        mount_name: r.get(9)?,
        remote_prefix: r.get(10)?,
        local_blob_sha256: r.get(11)?,
        mime_type: r.get(12)?,
        byte_size: r.get(13)?,
        object_count: r.get(14)?,
        etag: r.get(15)?,
        schema_json: r.get(16)?,
        descriptor_json: r.get(17)?,
        current_version: r.get(18)?,
        tags_json: r.get(19)?,
        derived_from_json: r.get(20)?,
        provenance_json: r.get(21)?,
        verification_status: r.get(22)?,
        revision: r.get(23)?,
        version_rank: r.get(24)?,
        hlc_sort: r.get(25)?,
        winner_op_id: r.get(26)?,
        created_at: r.get(27)?,
        updated_at: r.get(28)?,
        deleted: r.get(29)?,
    })
}

pub(super) fn map_asset_id_alias_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<AssetIdAliasSnapRow> {
    Ok(AssetIdAliasSnapRow {
        alias_id: r.get(0)?,
        canonical_id: r.get(1)?,
    })
}

pub(super) fn map_learning_id_alias_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<LearningIdAliasSnapRow> {
    Ok(LearningIdAliasSnapRow {
        alias_id: r.get(0)?,
        canonical_id: r.get(1)?,
    })
}

pub(super) fn map_scope_redirect_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<ScopeRedirectSnapRow> {
    Ok(ScopeRedirectSnapRow {
        from_scope: r.get(0)?,
        to_scope: r.get(1)?,
        hlc_sort: r.get(2)?,
        source_op_id: r.get(3)?,
        updated_at: r.get(4)?,
    })
}

pub(super) fn map_entity_tombstone_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<EntityTombstoneSnapRow> {
    Ok(EntityTombstoneSnapRow {
        entity_kind: r.get(0)?,
        entity_id: r.get(1)?,
        natural_key: r.get(2)?,
        hlc_sort: r.get(3)?,
        source_op_id: r.get(4)?,
        terminal_status: r.get(5)?,
        pruned_through_hlc: r.get(6)?,
        payload_json: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

pub(super) fn map_recipe_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RecipeSnapRow> {
    Ok(RecipeSnapRow {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        raw_scope_id: r.get(2)?,
        uri: r.get(3)?,
        title: r.get(4)?,
        description: r.get(5)?,
        tier: r.get(6)?,
        version: r.get(7)?,
        body: r.get(8)?,
        input_assets_json: r.get(9)?,
        output_asset: r.get(10)?,
        assertions_json: r.get(11)?,
        provenance_json: r.get(12)?,
        verification_status: r.get(13)?,
        revision: r.get(14)?,
        hlc_sort: r.get(15)?,
        winner_op_id: r.get(16)?,
        updated_at: r.get(17)?,
        deleted: r.get(18)?,
    })
}

pub(super) fn map_eval_run_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<EvalRunSnapRow> {
    Ok(EvalRunSnapRow {
        run_id: r.get(0)?,
        case_id: r.get(1)?,
        scope_id: r.get(2)?,
        raw_scope_id: r.get(3)?,
        verdict: r.get(4)?,
        trace_id: r.get(5)?,
        summary_json: r.get(6)?,
        ran_at: r.get(7)?,
    })
}

pub(super) fn map_eval_case_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<EvalCaseSnapRow> {
    Ok(EvalCaseSnapRow {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        raw_scope_id: r.get(2)?,
        case_id: r.get(3)?,
        suite: r.get(4)?,
        case_type: r.get(5)?,
        status: r.get(6)?,
        description: r.get(7)?,
        question: r.get(8)?,
        active_answer_id: r.get(9)?,
        current_answer_json: r.get(10)?,
        answer_history_json: r.get(11)?,
        evidence_json: r.get(12)?,
        diagnostics_json: r.get(13)?,
        tags_json: r.get(14)?,
        hlc_sort: r.get(15)?,
        updated_at: r.get(16)?,
    })
}

pub(super) fn map_recall_trace_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<RecallTraceSnapRow> {
    Ok(RecallTraceSnapRow {
        trace_id: r.get(0)?,
        session_id: r.get(1)?,
        question: r.get(2)?,
        steps_json: r.get(3)?,
        outcome: r.get(4)?,
        notes: r.get(5)?,
        missing_target: r.get(6)?,
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

pub(super) fn map_reflection_proposal_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<ReflectionProposalSnapRow> {
    Ok(ReflectionProposalSnapRow {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        raw_scope_id: r.get(2)?,
        kind: r.get(3)?,
        status: r.get(4)?,
        title: r.get(5)?,
        rationale: r.get(6)?,
        target_memory_key: r.get(7)?,
        payload_json: r.get(8)?,
        source_trace_ids_json: r.get(9)?,
        source_learning_ids_json: r.get(10)?,
        source_turn_refs_json: r.get(11)?,
        dream_run_id: r.get(12)?,
        created_at: r.get(13)?,
        resolved_at: r.get(14)?,
        hlc_sort: r.get(15)?,
    })
}

pub(super) fn map_transcript_session_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<TranscriptSessionSnapRow> {
    Ok(TranscriptSessionSnapRow {
        session_id: r.get(0)?,
        scope_id: r.get(1)?,
        raw_scope_id: r.get(2)?,
        host: r.get(3)?,
        cwd: r.get(4)?,
        repo_root: r.get(5)?,
        workstream_id: r.get(6)?,
        turn_count: r.get(7)?,
        user_turn_count: r.get(8)?,
        signal_count: r.get(9)?,
        dreamed_up_to_turn: r.get(10)?,
        first_ts: r.get(11)?,
        last_ts: r.get(12)?,
        purged: r.get(13)?,
    })
}

pub(super) fn map_transcript_chunk_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<TranscriptChunkSnapRow> {
    Ok(TranscriptChunkSnapRow {
        chunk_id: r.get(0)?,
        session_id: r.get(1)?,
        blob_rel_path: r.get(2)?,
        blake3_hash: r.get(3)?,
        start_turn_index: r.get(4)?,
        end_turn_index: r.get(5)?,
        turn_count: r.get(6)?,
        user_turn_count: r.get(7)?,
        signal_count: r.get(8)?,
        raw_workstream_id: r.get(9)?,
        user_turn_bitmap: r.get(10)?,
        signal_turn_bitmap: r.get(11)?,
        created_at: r.get(12)?,
    })
}

pub(super) fn map_transcript_remote_object_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<TranscriptRemoteObjectSnapRow> {
    Ok(TranscriptRemoteObjectSnapRow {
        destination_id: r.get(0)?,
        remote_key: r.get(1)?,
        session_id: r.get(2)?,
        chunk_id: r.get(3)?,
        blake3_hash: r.get(4)?,
        encrypted: r.get(5)?,
        deleted: r.get(6)?,
        state: r.get(7)?,
        key_fingerprint: r.get(8)?,
        updated_at: r.get(9)?,
    })
}

pub(super) fn map_dream_run_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DreamRunSnapRow> {
    Ok(DreamRunSnapRow {
        run_id: r.get(0)?,
        scope_id: r.get(1)?,
        raw_scope_id: r.get(2)?,
        mode: r.get(3)?,
        status: r.get(4)?,
        executor: r.get(5)?,
        lease_expires_at: r.get(6)?,
        sessions_covered_json: r.get(7)?,
        session_watermarks_json: r.get(8)?,
        turns_scanned: r.get(9)?,
        proposals_created: r.get(10)?,
        notes: r.get(11)?,
        started_at: r.get(12)?,
        completed_at: r.get(13)?,
    })
}

pub(super) fn map_daily_note_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DailyNoteSnapRow> {
    Ok(DailyNoteSnapRow {
        date: r.get(0)?,
        scope_id: r.get(1)?,
        raw_scope_id: r.get(2)?,
        headline: r.get(3)?,
        summary: r.get(4)?,
        user_notes: r.get(5)?,
        highlights_json: r.get(6)?,
        tags_json: r.get(7)?,
        revision: r.get(8)?,
        hlc_sort: r.get(9)?,
        updated_at: r.get(10)?,
    })
}

pub(super) fn map_workstream_ref_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<WorkstreamRefSnapRow> {
    Ok(WorkstreamRefSnapRow {
        id: r.get(0)?,
        workstream_id: r.get(1)?,
        name: r.get(2)?,
        description: r.get(3)?,
        kind: r.get(4)?,
        content_md: r.get(5)?,
        metadata_json: r.get(6)?,
        hlc_sort: r.get(7)?,
        winner_op_id: r.get(10)?,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
    })
}
