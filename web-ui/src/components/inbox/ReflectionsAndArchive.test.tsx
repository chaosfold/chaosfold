import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { InboxEvalsView } from '../InboxEvalsView';
import { api, ApiError } from '../../lib/api';
import type { ReflectionProposal } from '../../types';
import { makeLearning, makeProposal } from '../../test/appMemory/inboxFixtures';

describe('InboxEvalsView Reflections & Cold Archive', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it('handles Reflections queue: empty states, scan (0 and >0), filters, apply, and reject', async () => {
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: {},
    });

    const pendingProp = makeProposal();
    const appliedProp = makeProposal({
      id: 'prop_2',
      status: 'applied',
      title: 'Applied alias update',
      rationale: '',
      target_memory_key: '',
      source_trace_ids: [],
      source_learning_ids: [],
    });
    const rejectedProp = makeProposal({
      id: 'prop_3',
      status: 'rejected',
      title: 'Rejected stale cleanup',
      rationale: '',
      target_memory_key: '',
      source_trace_ids: [],
      source_learning_ids: [],
    });

    const listRefSpy = vi
      .spyOn(api, 'listReflections')
      .mockResolvedValueOnce({ proposals: [] })
      .mockResolvedValueOnce({ proposals: [] })
      .mockResolvedValueOnce({ proposals: [] })
      .mockResolvedValue({ proposals: [pendingProp, appliedProp, rejectedProp] });

    vi.spyOn(api, 'dreamStatus').mockResolvedValue({
      undreamed_sessions: 0,
      undreamed_turns: 0,
      undreamed_signal_turns: 0,
      recommended: false,
      recommendation_reason: 'below threshold',
      active_lease: null,
      last_completed_run: null,
      recent_runs: [],
    });

    let resolveScan!: (v: { created_count: number; created: ReflectionProposal[] }) => void;
    const scanSpy = vi.spyOn(api, 'scanReflections').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveScan = res;
        })
    );

    let resolveApply!: (v: { ok: boolean; proposal: ReflectionProposal }) => void;
    const applySpy = vi.spyOn(api, 'applyReflection').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveApply = res;
        })
    );

    let resolveReject!: (v: { ok: boolean }) => void;
    const rejectSpy = vi.spyOn(api, 'rejectReflection').mockImplementation(
      () =>
        new Promise((res) => {
          resolveReject = res;
        })
    );

    const onOpenMemory = vi.fn();
    render(<InboxEvalsView refreshTick={0} onOpenMemory={onOpenMemory} />);

    fireEvent.click(screen.getByRole('button', { name: /Reflections/ }));
    await waitFor(() => {
      expect(screen.getByText(/No pending reflection proposals yet/)).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'all' }));
    await waitFor(() => {
      expect(listRefSpy).toHaveBeenCalledWith('all', 100);
    });
    expect(screen.getByText(/No\s+reflection proposals yet/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Run Reflection Scan/ }));
    expect(screen.getByRole('button', { name: /Scanning…/ })).toBeDisabled();
    resolveScan({ created_count: 0, created: [] });

    await waitFor(() => {
      expect(
        screen.getByText('Scan complete — no new proposals needed right now.')
      ).toBeInTheDocument();
    });

    scanSpy.mockResolvedValueOnce({ created_count: 2, created: [pendingProp] });
    fireEvent.click(screen.getByRole('button', { name: /Run Reflection Scan/ }));

    await waitFor(() => {
      expect(
        screen.getByText(/Generated 2 structured reflection proposal\(s\)/)
      ).toBeInTheDocument();
    });
    expect(screen.getByText('Add alias for metrics series rule')).toBeInTheDocument();
    expect(screen.getByText('Recall trace missed query three times.')).toBeInTheDocument();
    expect(screen.getAllByText(/"metrics-series"/)).toHaveLength(3);
    expect(screen.getByText('trace:tr_100')).toBeInTheDocument();
    expect(screen.getByText('DL-20260116-001')).toBeInTheDocument();
    expect(screen.getByText('Applied alias update')).toBeInTheDocument();
    expect(screen.getByText('Rejected stale cleanup')).toBeInTheDocument();
    expect(screen.getAllByRole('button', { name: /Approve & Apply/ })).toHaveLength(1);
    expect(screen.getAllByRole('button', { name: 'Reject' })).toHaveLength(1);

    fireEvent.click(screen.getByRole('button', { name: /analytics\.series\.data/ }));
    expect(onOpenMemory).toHaveBeenCalledWith('analytics.series.data');

    fireEvent.click(screen.getByRole('button', { name: /Approve & Apply/ }));
    expect(screen.getByRole('button', { name: /Applying…/ })).toBeDisabled();
    resolveApply({ ok: true, proposal: { ...pendingProp, status: 'applied' } });
    await waitFor(() => {
      expect(applySpy).toHaveBeenCalledWith('prop_1');
    });
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Approve & Apply/ })).not.toBeDisabled();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Reject' }));
    expect(screen.getByRole('button', { name: 'Reject' })).toBeDisabled();
    resolveReject({ ok: true });
    await waitFor(() => {
      expect(rejectSpy).toHaveBeenCalledWith('prop_1', false);
    });
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Reject & Archive' })).not.toBeDisabled();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Reject & Archive' }));
    resolveReject({ ok: true });
    await waitFor(() => {
      expect(rejectSpy).toHaveBeenCalledWith('prop_1', true);
    });

    fireEvent.click(screen.getByRole('button', { name: 'applied' }));
    await waitFor(() => {
      expect(listRefSpy).toHaveBeenCalledWith('applied', 100);
    });
    fireEvent.click(screen.getByRole('button', { name: 'rejected' }));
    await waitFor(() => {
      expect(listRefSpy).toHaveBeenCalledWith('rejected', 100);
    });
  });

  it('handles Dreaming status strip (recommended, active lease + abort, recent runs), provenance jump, and Cold Archive tab', async () => {
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: {},
    });

    const dreamProp = makeProposal({
      id: 'prop_dream',
      kind: 'supersede_memory',
      status: 'pending',
      title: 'Supersede old rule from conversation',
      dream_run_id: 'drm_run_001',
      source_turn_refs: ['ses_cold_1#2', 'ses_no_hash', 'ses_bad_num#abc'],
    });
    const pruneProp = makeProposal({
      id: 'prop_prune',
      kind: 'prune_memory',
      status: 'applied',
      title: 'Prune stale memory',
      source_turn_refs: undefined,
    });
    const wsCautionsProp = makeProposal({
      id: 'prop_ws_cautions',
      kind: 'update_ws_cautions',
      status: 'pending',
      title: 'Curate ETL Rollup Workstream Cautions',
      target_memory_key: 'ws:etl-rollup-stream',
      payload: { workstream_slug: 'etl-rollup-stream', cautions: ['Include retry backoff budget'] },
    });

    vi.spyOn(api, 'listReflections').mockResolvedValue({
      proposals: [dreamProp, pruneProp, wsCautionsProp],
    });

    const dreamRunActive = {
      run_id: 'drm_active_001',
      scope_id: 'default',
      mode: 'host_mcp',
      status: 'running',
      executor: 'antigravity',
      lease_expires_at: '2099-01-01T00:00:00Z',
      sessions_covered: ['ses_cold_1'],
      turns_scanned: 5,
      proposals_created: 0,
      notes: 'running',
      started_at: '2026-01-17T06:00:00Z',
      completed_at: null,
    };

    vi.spyOn(api, 'dreamStatus')
      .mockResolvedValueOnce({
        undreamed_sessions: 2,
        undreamed_turns: 8,
        undreamed_signal_turns: 4,
        recommended: false,
        recommendation_reason: 'in progress',
        active_lease: dreamRunActive,
        last_completed_run: null,
        recent_runs: [dreamRunActive],
      })
      .mockResolvedValue({
        undreamed_sessions: 6,
        undreamed_turns: 30,
        undreamed_signal_turns: 12,
        recommended: true,
        recommendation_reason: '6 undreamed sessions >= threshold 5',
        active_lease: null,
        last_completed_run: null,
        recent_runs: [],
      });

    let resolveAbort!: (v: { ok: boolean; run_id: string; status: string }) => void;
    const abortSpy = vi.spyOn(api, 'abortDream').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveAbort = res;
        })
    );

    const sess1 = {
      session_id: 'ses_cold_1',
      scope_id: 'default',
      host: 'antigravity',
      cwd: '/repo/cf',
      repo_root: '/repo/cf',
      workstream_id: null,
      turn_count: 3,
      user_turn_count: 2,
      signal_count: 1,
      dreamed_up_to_turn: -1,
      first_ts: '2026-01-17T05:00:00Z',
      last_ts: '2026-01-17T05:10:00Z',
      purged: false,
    };
    const sess2 = {
      session_id: 'ses_cold_2',
      scope_id: 'default',
      host: 'codex',
      cwd: '',
      repo_root: '',
      workstream_id: null,
      turn_count: 2,
      user_turn_count: 1,
      signal_count: 0,
      dreamed_up_to_turn: 1,
      first_ts: '2026-01-17T04:00:00Z',
      last_ts: '2026-01-17T04:10:00Z',
      purged: false,
    };

    const turns1 = [
      {
        turn_id: 'trn_1',
        session_id: 'ses_cold_1',
        workstream_id: null,
        host: 'antigravity',
        turn_index: 2,
        source_seq: 2,
        role: 'user',
        phase: '',
        timestamp: '2026-01-17T05:05:00Z',
        content: 'Hard rule: always maintain 100% coverage [REDACTED:openai_key]',
        tool_calls: [],
        signal_tags: ['durable_rule'],
        redacted: true,
        char_len: 35,
      },
      {
        turn_id: 'trn_2',
        session_id: 'ses_cold_1',
        workstream_id: null,
        host: 'antigravity',
        turn_index: 3,
        source_seq: 3,
        role: 'assistant',
        phase: 'final_answer',
        timestamp: '2026-01-17T05:06:00Z',
        content: 'Confirmed coverage gate.',
        tool_calls: [
          { name: 'edit_file', target: 'scripts/check-coverage.sh' },
          { name: 'run_check', target: '' },
        ],
        signal_tags: [],
        redacted: false,
        char_len: 24,
      },
    ];

    const listTranscriptsSpy = vi
      .spyOn(api, 'listTranscripts')
      .mockResolvedValueOnce({ sessions: [], total: 0 })
      .mockResolvedValue({ sessions: [sess1, sess2], total: 2 });

    const getTranscriptSpy = vi.spyOn(api, 'getTranscriptSession').mockImplementation(async (sid) => ({
      session: sid === 'ses_cold_2' ? sess2 : sess1,
      turns: turns1,
    }));

    const searchTranscriptSpy = vi.spyOn(api, 'searchTranscripts').mockResolvedValue({
      hits: [
        {
          entity_type: 'transcript_turn',
          id: 'ses_cold_1#2',
          title: '[antigravity] user #2',
          subtitle: 'ses_cold_1',
          workstream_slug: '',
          workstream_id: '',
          snippet: 'Hard rule: always maintain 100% coverage',
          score: 10,
          timestamp: '2026-01-17T05:05:00Z',
        },
      ],
    });

    let resolvePurge!: (v: {
      ok: boolean;
      session_id: string;
      removed_blobs: number;
      removed_remote_blobs: number;
      retained_other_destinations: number;
      unresolved_remote_blobs: number;
    }) => void;
    let resolveRetryPurge!: (v: {
      ok: boolean;
      session_id: string;
      removed_blobs: number;
      removed_remote_blobs: number;
      retained_other_destinations: number;
      unresolved_remote_blobs: number;
    }) => void;
    const purgeSpy = vi
      .spyOn(api, 'purgeTranscript')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolvePurge = res;
          })
      )
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveRetryPurge = res;
          })
      );

    const { rerender } = render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);

    fireEvent.click(screen.getByRole('button', { name: /Cold Archive/ }));
    await waitFor(() => {
      expect(screen.getByText(/No archived conversations yet/)).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Reflections/ }));
    await waitFor(() => {
      expect(screen.getByText('Active Lease')).toBeInTheDocument();
    });
    expect(screen.getByText(/drm_active_0/)).toBeInTheDocument();
    expect(screen.getByText('dream:drm_run_001')).toBeInTheDocument();
    expect(screen.getByText('supersede_memory')).toBeInTheDocument();
    expect(screen.getByText('prune_memory')).toBeInTheDocument();
    expect(screen.getByText('update_ws_cautions')).toBeInTheDocument();
    expect(screen.getByText('ws:etl-rollup-stream')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Abort Active Lease' }));
    expect(screen.getByRole('button', { name: 'Aborting…' })).toBeDisabled();
    resolveAbort({ ok: true, run_id: 'drm_active_001', status: 'aborted' });
    await waitFor(() => {
      expect(abortSpy).toHaveBeenCalledWith('drm_active_001');
      expect(screen.getByText('Dream Recommended')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /turn:ses_no_hash/ }));
    await waitFor(() => {
      expect(getTranscriptSpy).toHaveBeenCalledWith('ses_no_hash', 0, 60);
    });

    fireEvent.click(screen.getByRole('button', { name: /Reflections/ }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /turn:ses_bad_num#abc/ })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /turn:ses_bad_num#abc/ }));
    await waitFor(() => {
      expect(getTranscriptSpy).toHaveBeenCalledWith('ses_bad_num', 0, 60);
    });

    fireEvent.click(screen.getByRole('button', { name: /Reflections/ }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /turn:ses_cold_1#2/ })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /turn:ses_cold_1#2/ }));
    await waitFor(() => {
      expect(getTranscriptSpy).toHaveBeenCalledWith('ses_cold_1', 0, 60);
      expect(screen.getByText('durable_rule')).toBeInTheDocument();
    });
    expect(screen.getByText('Redacted')).toBeInTheDocument();
    expect(screen.getByText('edit_file: scripts/check-coverage.sh')).toBeInTheDocument();
    expect(screen.getByText('run_check')).toBeInTheDocument();
    expect(screen.getByText('undreamed')).toBeInTheDocument();
    expect(screen.getByText('dreamed')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /ses_cold_2/ }));
    await waitFor(() => {
      expect(screen.getByText(/— · dreamed watermark: #1/)).toBeInTheDocument();
    });

    fireEvent.change(screen.getByLabelText('Filter host'), { target: { value: 'codex' } });
    fireEvent.click(screen.getByLabelText('Undreamed only'));
    await waitFor(() => {
      expect(listTranscriptsSpy).toHaveBeenLastCalledWith({
        host: 'codex',
        undreamed_only: true,
        limit: 50,
      });
    });

    const searchInput = screen.getByPlaceholderText(/Opt-in cold archive search/);
    fireEvent.click(screen.getByRole('button', { name: 'Search' }));
    expect(searchTranscriptSpy).not.toHaveBeenCalled();

    fireEvent.change(searchInput, { target: { value: 'coverage' } });
    fireEvent.keyDown(searchInput, { key: 'Escape' });
    fireEvent.keyDown(searchInput, { key: 'Enter' });
    await waitFor(() => {
      expect(searchTranscriptSpy).toHaveBeenCalledWith('coverage', undefined, 20);
      expect(screen.getByText('Cold Search Hits (1)')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /ses_cold_1#2/ }));
    await waitFor(() => {
      expect(screen.getByText(/\/repo\/cf · dreamed watermark: #-1/)).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Clear' }));
    expect(screen.queryByText('Cold Search Hits (1)')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Purge Session/ }));
    expect(screen.getByRole('button', { name: /Purging…/ })).toBeDisabled();
    listTranscriptsSpy.mockResolvedValueOnce({ sessions: [], total: 0 });
    resolvePurge({
      ok: true,
      session_id: 'ses_cold_1',
      removed_blobs: 1,
      removed_remote_blobs: 0,
      retained_other_destinations: 1,
      unresolved_remote_blobs: 2,
    });
    await waitFor(() => {
      expect(purgeSpy).toHaveBeenCalledWith('ses_cold_1');
      expect(screen.getByText('Purge incomplete for ses_cold_1')).toBeInTheDocument();
      expect(screen.getByText(/Unresolved remote: 2/)).toBeInTheDocument();
      expect(screen.getByText(/Retained on other destinations: 1/)).toBeInTheDocument();
      expect(
        screen.getByText('Select an archived conversation session on the left.')
      ).toBeInTheDocument();
    });

    listTranscriptsSpy.mockResolvedValueOnce({ sessions: [], total: 0 });
    rerender(<InboxEvalsView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('Purge incomplete for ses_cold_1')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Retry Purge' }));
    expect(screen.getByRole('button', { name: 'Retrying…' })).toBeDisabled();
    listTranscriptsSpy.mockResolvedValueOnce({ sessions: [], total: 0 });
    resolveRetryPurge({
      ok: true,
      session_id: 'ses_cold_1',
      removed_blobs: 0,
      removed_remote_blobs: 2,
      retained_other_destinations: 0,
      unresolved_remote_blobs: 0,
    });
    await waitFor(() => {
      expect(purgeSpy).toHaveBeenCalledTimes(2);
      expect(screen.getByText('Purged ses_cold_1')).toBeInTheDocument();
      expect(screen.getByText(/Remote removed: 2/)).toBeInTheDocument();
      expect(screen.queryByRole('button', { name: 'Retry Purge' })).not.toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
    expect(screen.queryByText('Purged ses_cold_1')).not.toBeInTheDocument();

    listTranscriptsSpy.mockResolvedValueOnce({ sessions: [sess1], total: 1 });
    fireEvent.click(screen.getByLabelText('Undreamed only'));
    await waitFor(() => {
      expect(getTranscriptSpy).toHaveBeenLastCalledWith('ses_cold_1', 0, 60);
    });
  });

  it('clears selected transcript detail and search hits when purged remotely via SSE refreshTick (P2-13)', async () => {
    vi.spyOn(api, 'listLearnings').mockResolvedValue({ learnings: [], total: 0, status_counts: {} });
    vi.spyOn(api, 'listReflections').mockResolvedValue({ proposals: [] });
    vi.spyOn(api, 'dreamStatus').mockResolvedValue({
      undreamed_sessions: 1,
      undreamed_turns: 2,
      undreamed_signal_turns: 1,
      recommended: false,
      recommendation_reason: '',
      active_lease: null,
      last_completed_run: null,
      recent_runs: [],
    });

    const sessA = {
      session_id: 'ses_remote_purge_a',
      scope_id: 'project:demo-lab',
      host: 'codex',
      cwd: '/repo/demo-lab',
      repo_root: '/repo/demo-lab',
      workstream_id: null,
      turn_count: 2,
      user_turn_count: 1,
      signal_count: 1,
      dreamed_up_to_turn: -1,
      first_ts: '2026-02-12T08:00:00Z',
      last_ts: '2026-02-12T08:05:00Z',
      purged: false,
    };
    const sessB = {
      ...sessA,
      session_id: 'ses_remote_keep_b',
      cwd: '/repo/demo-b',
      repo_root: '/repo/demo-b',
    };

    const listSpy = vi
      .spyOn(api, 'listTranscripts')
      .mockResolvedValueOnce({ sessions: [sessA, sessB], total: 2 });
    const getSpy = vi.spyOn(api, 'getTranscriptSession').mockImplementation(async (sid) => ({
      session: sid === sessA.session_id ? sessA : sessB,
      turns: [
        {
          turn_id: `t_${sid}_0`,
          session_id: sid,
          workstream_id: null,
          host: 'codex',
          turn_index: 0,
          source_seq: 1,
          role: 'user',
          phase: '',
          timestamp: '2026-02-12T08:00:00Z',
          content: sid === sessA.session_id ? 'Sensitive secret turn A' : 'Retained turn B',
          tool_calls: [],
          signal_tags: [],
          redacted: false,
          char_len: 20,
        },
      ],
    }));
    vi.spyOn(api, 'searchTranscripts').mockResolvedValue({
      hits: [
        {
          entity_type: 'transcript_turn',
          id: 'ses_remote_purge_a#0',
          title: 'ses_remote_purge_a',
          subtitle: 'codex',
          workstream_slug: '',
          workstream_id: '',
          snippet: 'Sensitive secret turn A',
          score: 1.0,
          timestamp: '2026-02-12T08:00:00Z',
        },
      ],
    });

    const { rerender } = render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /Cold Archive/ }));
    await waitFor(() => {
      expect(screen.getByText('Sensitive secret turn A')).toBeInTheDocument();
    });

    // Populate search hits referencing ses_remote_purge_a
    const searchInput = screen.getByPlaceholderText(/Opt-in cold archive search/);
    fireEvent.change(searchInput, { target: { value: 'Sensitive' } });
    fireEvent.keyDown(searchInput, { key: 'Enter' });
    await waitFor(() => {
      expect(screen.getByText('Cold Search Hits (1)')).toBeInTheDocument();
    });

    // 1. Remote purge on unfiltered list -> SSE refreshTick clears ses_remote_purge_a & its search hit and switches to remaining sessB
    listSpy.mockResolvedValueOnce({ sessions: [sessB], total: 1 });
    rerender(<InboxEvalsView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.queryByText('Sensitive secret turn A')).not.toBeInTheDocument();
      expect(screen.getByText('Retained turn B')).toBeInTheDocument();
      expect(screen.queryByText('Cold Search Hits (1)')).not.toBeInTheDocument();
    });

    // 2. Filtered view: when selected session is outside filter page, verify via getTranscriptSession -> 404 clears it!
    listSpy.mockResolvedValueOnce({ sessions: [], total: 0 });
    getSpy.mockResolvedValueOnce({ session: sessB, turns: [] });
    fireEvent.change(screen.getByLabelText('Filter host'), { target: { value: 'cursor' } });
    await waitFor(() => {
      // Session still exists (not 404) so SSE/filter preserves open detail
      expect(screen.getByText('Retained turn B')).toBeInTheDocument();
    });

    listSpy.mockResolvedValueOnce({ sessions: [], total: 0 });
    getSpy.mockRejectedValueOnce(new ApiError(404, 'transcript session not found'));
    rerender(<InboxEvalsView refreshTick={2} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.queryByText('Retained turn B')).not.toBeInTheDocument();
      expect(
        screen.getByText('Select an archived conversation session on the left.')
      ).toBeInTheDocument();
    });
  });

  it('prevents stale liveness check or in-flight open from overwriting newly selected transcript header (P2-03)', async () => {
    vi.spyOn(api, 'listLearnings').mockResolvedValue({ learnings: [], total: 0, status_counts: {} });
    vi.spyOn(api, 'listReflections').mockResolvedValue({ proposals: [] });
    vi.spyOn(api, 'dreamStatus').mockResolvedValue({
      undreamed_sessions: 0,
      undreamed_turns: 0,
      undreamed_signal_turns: 0,
      recommended: false,
      recommendation_reason: '',
      active_lease: null,
      last_completed_run: null,
      recent_runs: [],
    });

    const sessA = {
      session_id: 'ses_race_alpha',
      scope_id: 'project:demo-lab',
      host: 'codex',
      cwd: '/repo/alpha',
      repo_root: '/repo/alpha',
      workstream_id: null,
      turn_count: 2,
      user_turn_count: 1,
      signal_count: 1,
      dreamed_up_to_turn: -1,
      first_ts: '2026-02-12T08:00:00Z',
      last_ts: '2026-02-12T08:05:00Z',
      purged: false,
    };
    const sessB = {
      ...sessA,
      session_id: 'ses_race_beta',
      cwd: '/repo/beta',
      repo_root: '/repo/beta',
    };

    const listSpy = vi
      .spyOn(api, 'listTranscripts')
      .mockResolvedValueOnce({ sessions: [sessA, sessB], total: 2 });

    let resolveStaleProbe!: (v: { session: typeof sessA; turns: [] }) => void;
    const getSpy = vi.spyOn(api, 'getTranscriptSession').mockImplementation(async (sid, _from, limit) => {
      if (sid === sessA.session_id && limit === 1) {
        return new Promise((res) => {
          resolveStaleProbe = res;
        });
      }
      return {
        session: sid === sessA.session_id ? sessA : sessB,
        turns: [
          {
            turn_id: `t_${sid}_0`,
            session_id: sid,
            workstream_id: null,
            host: 'codex',
            turn_index: 0,
            source_seq: 1,
            role: 'user',
            phase: '',
            timestamp: '2026-02-12T08:00:00Z',
            content: sid === sessA.session_id ? 'Alpha transcript body' : 'Beta transcript body',
            tool_calls: [],
            signal_tags: [],
            redacted: false,
            char_len: 21,
          },
        ],
      };
    });

    const { rerender } = render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /Cold Archive/ }));
    await waitFor(() => {
      expect(screen.getByText('Alpha transcript body')).toBeInTheDocument();
    });

    // Trigger SSE refresh where sessA is outside the returned page (total > sessions.length),
    // starting an async liveness probe for sessA.
    listSpy.mockResolvedValueOnce({ sessions: [sessB], total: 5 });
    rerender(<InboxEvalsView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(getSpy).toHaveBeenCalledWith('ses_race_alpha', 0, 1);
    });

    // While sessA's liveness check is still in flight, user selects sessB!
    fireEvent.click(screen.getByRole('button', { name: /ses_race_beta/ }));
    await waitFor(() => {
      expect(screen.getByText('Beta transcript body')).toBeInTheDocument();
    });

    // Now resolve the stale sessA liveness check with an updated sessA summary:
    // sessB's header (/repo/beta) and turns MUST remain paired and untouched!
    resolveStaleProbe({ session: { ...sessA, turn_count: 99 }, turns: [] });
    await waitFor(() => {
      expect(screen.getByText('Beta transcript body')).toBeInTheDocument();
      expect(screen.queryByText(/99 turns/)).not.toBeInTheDocument();
    });
  });

  it('distinguishes pending cross-device rechecks and other-destination retention in PurgeNoticeBanner', async () => {
    vi.spyOn(api, 'listLearnings').mockResolvedValue({ learnings: [], total: 0, status_counts: {} });
    vi.spyOn(api, 'listReflections').mockResolvedValue({ proposals: [] });
    vi.spyOn(api, 'dreamStatus').mockResolvedValue({
      undreamed_sessions: 0,
      undreamed_turns: 0,
      undreamed_signal_turns: 0,
      recommended: false,
      recommendation_reason: '',
      active_lease: null,
      last_completed_run: null,
      recent_runs: [],
    });
    const sessA = {
      session_id: 'ses_recheck',
      scope_id: 'project:demo-lab',
      host: 'codex',
      cwd: '/repo/demo-lab',
      repo_root: '/repo/demo-lab',
      workstream_id: null,
      turn_count: 1,
      user_turn_count: 1,
      signal_count: 0,
      dreamed_up_to_turn: -1,
      first_ts: '2026-02-12T10:00:00Z',
      last_ts: '2026-02-12T10:01:00Z',
      purged: false,
    };
    const sessB = { ...sessA, session_id: 'ses_retained' };
    vi.spyOn(api, 'listTranscripts')
      .mockResolvedValueOnce({ sessions: [sessA, sessB], total: 2 })
      .mockResolvedValueOnce({ sessions: [sessB], total: 1 })
      .mockResolvedValueOnce({ sessions: [], total: 0 });
    vi.spyOn(api, 'getTranscriptSession').mockImplementation(async (sid) => ({
      session: sid === 'ses_recheck' ? sessA : sessB,
      turns: [],
    }));
    vi.spyOn(api, 'purgeTranscript')
      .mockResolvedValueOnce({
        ok: true,
        session_id: 'ses_recheck',
        removed_blobs: 1,
        removed_remote_blobs: 1,
        retained_other_destinations: 0,
        unresolved_remote_blobs: 0,
        pending_remote_rechecks: 1,
      })
      .mockResolvedValueOnce({
        ok: true,
        session_id: 'ses_retained',
        removed_blobs: 1,
        removed_remote_blobs: 1,
        retained_other_destinations: 2,
        unresolved_remote_blobs: 0,
        pending_remote_rechecks: 0,
      });

    render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /Cold Archive/ }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Purge Session/ })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Purge Session/ }));
    await waitFor(() => {
      expect(
        screen.getByText('Purged locally · remote cleanup pending for ses_recheck')
      ).toBeInTheDocument();
      expect(screen.getByText(/Pending remote rechecks: 1/)).toBeInTheDocument();
    });

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Purge Session/ })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Purge Session/ }));
    await waitFor(() => {
      expect(
        screen.getByText('Purged on active destination · retained elsewhere for ses_retained')
      ).toBeInTheDocument();
      expect(screen.getByText(/Retained on other destinations: 2/)).toBeInTheDocument();
    });
  });

  it('reloads the live filter rather than stale closure filter when applyReflection resolves after switching tabs (P2-21)', async () => {
    const pendingProp = makeProposal({
      id: 'prp_race_1',
      status: 'pending',
      title: 'Pending Race Proposal',
    });
    const rejectedProp = makeProposal({
      id: 'prp_rej_1',
      status: 'rejected',
      title: 'Rejected Visible Proposal',
    });
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: {},
    });
    vi.spyOn(api, 'dreamStatus').mockResolvedValue({
      undreamed_sessions: 0,
      undreamed_turns: 0,
      undreamed_signal_turns: 0,
      recommended: false,
      recommendation_reason: 'below threshold',
      active_lease: null,
      last_completed_run: null,
      recent_runs: [],
    });
    const listRefSpy = vi.spyOn(api, 'listReflections').mockImplementation(async (status) => ({
      proposals: status === 'rejected' ? [rejectedProp] : [pendingProp],
    }));

    let resolveApply!: (v: { ok: boolean; proposal: ReflectionProposal }) => void;
    vi.spyOn(api, 'applyReflection').mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveApply = resolve;
        })
    );

    render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /Reflections/i }));
    await waitFor(() => {
      expect(screen.getByText('Pending Race Proposal')).toBeInTheDocument();
    });

    // Click Apply while filter is `pending`, then immediately switch filter to `rejected`
    fireEvent.click(screen.getByRole('button', { name: /Apply/i }));
    fireEvent.click(screen.getByRole('button', { name: /^rejected$/i }));
    await waitFor(() => {
      expect(screen.getByText('Rejected Visible Proposal')).toBeInTheDocument();
    });

    // Now applyReflection resolves -> MUST reload `rejected`, NEVER stale `pending`!
    resolveApply({ ok: true, proposal: { ...pendingProp, status: 'applied' } });
    await waitFor(() => {
      const lastStatus = listRefSpy.mock.calls[listRefSpy.mock.calls.length - 1]?.[0];
      expect(lastStatus).toBe('rejected');
    });
    expect(screen.getByText('Rejected Visible Proposal')).toBeInTheDocument();
    expect(screen.queryByText('Pending Race Proposal')).not.toBeInTheDocument();
  });

  it('resets promoting busy state when Promote Learning modal is closed mid-flight and reopened (P2-02)', async () => {
    const learning = makeLearning({
      id: 'learn_busy_1',
      external_dl_id: 'DL-20260116-099',
      summary: 'Prefer bounded decoders across all codecs',
      suggested_targets: ['ops.bounded.codecs'],
    });
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [learning],
      total: 1,
      status_counts: { inbox: 1 },
    });

    type UpsertRes = Awaited<ReturnType<typeof api.upsertMemory>>;
    const okUpsert = {} as UpsertRes;
    let resolveFirst!: (v: UpsertRes) => void;
    const upsertSpy = vi
      .spyOn(api, 'upsertMemory')
      .mockImplementationOnce(
        () => new Promise<UpsertRes>((res) => { resolveFirst = res; })
      )
      .mockResolvedValueOnce(okUpsert);

    render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Promote to Memory/ })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Promote to Memory/ }));
    fireEvent.click(screen.getByRole('button', { name: /Upsert Memory & Mark Promoted/ }));
    expect(screen.getByRole('button', { name: /Promoting…/ })).toBeDisabled();

    // Cancel while request is still in flight, then reopen -> button MUST be re-enabled!
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    fireEvent.click(screen.getByRole('button', { name: /Promote to Memory/ }));
    const submitBtn = screen.getByRole('button', { name: /Upsert Memory & Mark Promoted/ });
    expect(submitBtn).not.toBeDisabled();

    // Settling the first stale promise MUST NOT close or disable the reopened modal.
    resolveFirst(okUpsert);
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.getByText('Promote Learning into Memory Graph')).toBeInTheDocument();

    fireEvent.click(submitBtn);
    await waitFor(() => {
      expect(upsertSpy).toHaveBeenCalledTimes(2);
      expect(screen.queryByText('Promote Learning into Memory Graph')).not.toBeInTheDocument();
    });
  });
});
