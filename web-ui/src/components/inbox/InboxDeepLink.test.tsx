import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { api, ApiError } from '../../lib/api';
import { buildRouteUrl, INITIAL_NAV, parseRouteFromSearch } from '../../app/routing';
import { InboxEvalsView } from '../InboxEvalsView';
import { MemoryStudioView } from '../MemoryStudioView';
import { NowDashboard } from '../NowDashboard';
import { makeLearning } from '../../test/appMemory/inboxFixtures';
import type { LocateScope } from '../memory/useMemoryStudio';

describe('Wave 2: Inbox deep-links, Cold Transcripts opt-in search, and URL round-trip', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    HTMLElement.prototype.scrollIntoView = vi.fn();
  });

  it('round-trips deep-link URL params for refs, todos, inbox tabs, transcript turns, and highlight', () => {
    const refUrl = buildRouteUrl(
      {
        ...INITIAL_NAV,
        tab: 'workstreams',
        wsSlug: 'demo-lab',
        wsMode: 'refs',
        wsRefId: 'ref_42',
        highlight: 'fs::write',
      },
      'default',
      'all'
    );
    expect(refUrl).toContain('tab=workstreams');
    expect(refUrl).toContain('ws=demo-lab');
    expect(refUrl).toContain('wsMode=refs');
    expect(refUrl).toContain('ref=ref_42');
    expect(refUrl).toContain('hl=fs%3A%3Awrite');
    expect(parseRouteFromSearch(refUrl.slice(refUrl.indexOf('?')))).toMatchObject({
      tab: 'workstreams',
      wsSlug: 'demo-lab',
      wsMode: 'refs',
      wsRefId: 'ref_42',
      highlight: 'fs::write',
    });

    const turnUrl = buildRouteUrl(
      {
        ...INITIAL_NAV,
        tab: 'inbox',
        inboxTab: 'conversations',
        transcriptRef: 'sess_1#7',
        highlight: 'fs::write',
      },
      'default',
      'all'
    );
    expect(parseRouteFromSearch(turnUrl.slice(turnUrl.indexOf('?')))).toMatchObject({
      tab: 'inbox',
      inboxTab: 'conversations',
      transcriptRef: 'sess_1#7',
      highlight: 'fs::write',
    });
  });

  it('supports opt-in Transcripts (Cold) scope pill in White-Box Search Lab and deep-links to Inbox conversation turn', async () => {
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: [],
      domain_counts: {},
      nodes: [],
      edges: [],
    });
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: {},
    });
    vi.spyOn(api, 'navigate').mockResolvedValue({
      trace_id: 'trc_nav',
      mode: 'init_set',
      depth: 0,
      missing_start_ids: [],
      nodes: [],
      next_hint: '',
    });
    const locateSpy = vi.spyOn(api, 'locate').mockImplementation(async (req) => {
      if (req.scopes?.includes('transcripts')) {
        return {
          trace_id: 'trc_cold',
          hits: [],
          related_evidence: [
            {
              entity_type: 'transcript_turn',
              id: 'sess_cold_1#7',
              title: '[generic] assistant #7',
              subtitle: 'sess_cold_1',
              workstream_slug: '',
              workstream_id: '',
              snippet: '…replace direct fs::write with atomic_write_bytes…',
              score: 4.5,
              timestamp: '2026-01-16T00:00:00Z',
            },
          ],
          diagnostics: {
            parsed_terms: ['fs::write'],
            term_doc_freq: { 'fs::write': 0 },
            fallback_used: false,
            hint: 'Matched cold archive.',
          },
        };
      }
      return {
        trace_id: 'trc_all',
        hits: [],
        related_evidence: [],
        diagnostics: {
          parsed_terms: ['fs::write'],
          term_doc_freq: { 'fs::write': 0 },
          fallback_used: false,
          hint: 'Zero hits under All Entities.',
        },
      };
    });

    const onNavigateResult = vi.fn();
    render(
      <MemoryStudioView
        initialMode="locate"
        initialQuery="fs::write"
        refreshTick={0}
        onOpenMemory={vi.fn()}
        onNavigateResult={onNavigateResult}
      />
    );

    await waitFor(() => {
      expect(locateSpy).toHaveBeenCalledTimes(1);
    });
    expect(screen.queryByRole('button', { name: 'Open conversation turn →' })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Transcripts (Cold)' }));
    await waitFor(() => {
      expect(locateSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({
          query: 'fs::write',
          scopes: ['transcripts'],
        })
      );
      expect(screen.getByRole('button', { name: 'Open conversation turn →' })).toBeInTheDocument();
    });
    expect(screen.getByText(/Opt-in Layer 0 Cold Archive search/i)).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Open conversation turn →' }));
    expect(onNavigateResult).toHaveBeenCalledWith(
      expect.objectContaining({
        tab: 'inbox',
        inboxTab: 'conversations',
        transcriptRef: 'sess_cold_1#7',
        highlight: 'fs::write',
      })
    );

    // Switching back to All Entities immediately clears cold results even if the new request rejects!
    locateSpy.mockRejectedValueOnce(new Error('network blip'));
    fireEvent.click(screen.getByRole('button', { name: 'All Entities' }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(/network blip/i);
    });
    expect(screen.queryByRole('button', { name: 'Open conversation turn →' })).not.toBeInTheDocument();
  });

  it('deep-links into Inbox conversations turn with in-turn Markdown highlight, and preserves manual session switch across SSE', async () => {
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: {},
    });
    vi.spyOn(api, 'listEvals').mockResolvedValue({ eval_cases: [], total: 0 });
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
    vi.spyOn(api, 'traces').mockResolvedValue({ traces: [] });
    vi.spyOn(api, 'listTranscripts').mockResolvedValue({
      sessions: [
        {
          session_id: 'sess_cold_1',
          scope_id: 'project:demo-lab',
          host: 'generic',
          cwd: '/demo',
          repo_root: '/demo',
          workstream_id: null,
          turn_count: 10,
          user_turn_count: 5,
          signal_count: 1,
          dreamed_up_to_turn: -1,
          first_ts: '2026-01-16T00:00:00Z',
          last_ts: '2026-01-16T00:05:00Z',
          purged: false,
        },
        {
          session_id: 'sess_other',
          scope_id: 'project:demo-lab',
          host: 'generic',
          cwd: '/demo',
          repo_root: '/demo',
          workstream_id: null,
          turn_count: 2,
          user_turn_count: 1,
          signal_count: 0,
          dreamed_up_to_turn: 1,
          first_ts: '2026-01-15T00:00:00Z',
          last_ts: '2026-01-15T00:01:00Z',
          purged: false,
        },
      ],
      total: 2,
    });
    const getSessSpy = vi.spyOn(api, 'getTranscriptSession').mockImplementation(async (sid) => ({
      session: {
        session_id: sid,
        scope_id: 'project:demo-lab',
        host: 'generic',
        cwd: '/demo',
        repo_root: '/demo',
        workstream_id: null,
        turn_count: sid === 'sess_cold_1' ? 10 : 2,
        user_turn_count: 1,
        signal_count: 0,
        dreamed_up_to_turn: -1,
        first_ts: '2026-01-16T00:00:00Z',
        last_ts: '2026-01-16T00:05:00Z',
        purged: false,
      },
      turns:
        sid === 'sess_cold_1'
          ? [
              {
                turn_id: 'trn_7',
                session_id: 'sess_cold_1',
                workstream_id: null,
                host: 'generic',
                turn_index: 7,
                source_seq: 7,
                role: 'assistant',
                phase: 'final',
                timestamp: '2026-01-16T00:04:00Z',
                content: 'Never call raw `fs::write` directly in storage.',
                tool_calls: [],
                signal_tags: [],
                redacted: false,
                char_len: 48,
              },
            ]
          : [
              {
                turn_id: 'trn_other_0',
                session_id: 'sess_other',
                workstream_id: null,
                host: 'generic',
                turn_index: 0,
                source_seq: 0,
                role: 'user',
                phase: 'final',
                timestamp: '2026-01-15T00:00:00Z',
                content: 'Other session turn content.',
                tool_calls: [],
                signal_tags: [],
                redacted: false,
                char_len: 27,
              },
            ],
    }));

    const { rerender } = render(
      <InboxEvalsView
        initialSubTab="conversations"
        initialTurnRef="sess_cold_1#7"
        highlightQuery="fs::write"
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByTestId('doc-highlight-bar')).toHaveTextContent('1 / 1');
    });
    expect(getSessSpy).toHaveBeenCalledWith('sess_cold_1', 2, 60);

    // Manually select another session -> SSE refreshTick must NOT jump back to sess_cold_1#7
    fireEvent.click(screen.getByRole('button', { name: /sess_other/i }));
    await waitFor(() => {
      expect(screen.getByText('Other session turn content.')).toBeInTheDocument();
    });

    rerender(
      <InboxEvalsView
        initialSubTab="conversations"
        initialTurnRef="sess_cold_1#7"
        highlightQuery="fs::write"
        refreshTick={1}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('Other session turn content.')).toBeInTheDocument();
    });
  });

  it('deep-links into Learnings and Evals sub-tabs with filter, auto-expand/select, and text highlights', async () => {
    const l1 = makeLearning({
      id: 'lrn_hit_1',
      external_dl_id: 'DL-42',
      summary: 'Use atomic_write_bytes over fs::write',
      details: 'Direct fs::write can leave truncated metadata files.',
    });
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [l1],
      total: 1,
      status_counts: { inbox: 1 },
    });
    vi.spyOn(api, 'listEvals').mockResolvedValue({
      eval_cases: [
        {
          id: 'evl_hit_1',
          scope_id: 'project:demo-lab',
          case_id: 'eval.storage.atomic',
          suite: 'core',
          case_type: 'behavior',
          status: 'active',
          description: '',
          question: 'How should we write config instead of fs::write?',
          active_answer_id: 'ans_1',
          current_answer: { reference_answer: 'Use atomic_write_bytes, never direct fs::write.' },
          answer_history: [],
          evidence: {},
          diagnostics: {},
          tags: [],
          updated_at: '2026-01-16T00:00:00Z',
        },
      ],
      total: 1,
    });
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
    vi.spyOn(api, 'traces').mockResolvedValue({ traces: [] });
    vi.spyOn(api, 'listTranscripts').mockResolvedValue({ sessions: [], total: 0 });

    const { container, rerender } = render(
      <InboxEvalsView
        initialSubTab="learnings"
        initialFilter="DL-42"
        initialTargetId="lrn_hit_1"
        highlightQuery="fs::write"
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText(/can leave truncated metadata files/i)).toBeInTheDocument();
    });
    expect(container.querySelectorAll('mark.wb-search-hit').length).toBeGreaterThanOrEqual(2);

    rerender(
      <InboxEvalsView
        initialSubTab="evals"
        initialFilter="eval.storage.atomic"
        initialTargetId="evl_hit_1"
        highlightQuery="fs::write"
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText(/Use atomic_write_bytes, never direct/i)).toBeInTheDocument();
    });
    expect(container.querySelectorAll('mark.wb-search-hit').length).toBeGreaterThanOrEqual(2);
  });

  it('preserves failed transcript turn deep-link error without overwriting by sessions[0], scrolls highlighted turn on 0 DOM marks, and clears intent on sub-tab switch', async () => {
    vi.spyOn(api, 'listLearnings').mockResolvedValue({ learnings: [], total: 0, status_counts: {} });
    vi.spyOn(api, 'listEvals').mockResolvedValue({ eval_cases: [], total: 0 });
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
    vi.spyOn(api, 'traces').mockResolvedValue({ traces: [] });
    vi.spyOn(api, 'listTranscripts').mockResolvedValue({
      sessions: [
        {
          session_id: 'sess_fallback',
          scope_id: 'project:demo-lab',
          host: 'generic',
          cwd: '/demo',
          repo_root: '/demo',
          workstream_id: null,
          turn_count: 1,
          user_turn_count: 1,
          signal_count: 0,
          dreamed_up_to_turn: -1,
          first_ts: '2026-01-16T00:00:00Z',
          last_ts: '2026-01-16T00:01:00Z',
          purged: false,
        },
      ],
      total: 1,
    });
    const getSessSpy = vi.spyOn(api, 'getTranscriptSession').mockRejectedValueOnce(new Error('session purged'));

    const onSubTabChange = vi.fn();
    const { rerender } = render(
      <InboxEvalsView
        initialSubTab="conversations"
        initialTurnRef="sess_missing#9"
        highlightQuery="stemmed_token"
        navVisitGen={1}
        refreshTick={0}
        onSubTabChange={onSubTabChange}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(/session purged/i);
    });
    // Must NOT have auto-selected sess_fallback and wiped the deep-link error!
    expect(getSessSpy).toHaveBeenCalledTimes(1);
    expect(getSessSpy).toHaveBeenCalledWith('sess_missing', 4, 60);

    // Stemmed hit with 0 literal DOM marks still scrolls the target TranscriptTurnCard into view
    getSessSpy.mockResolvedValueOnce({
      session: {
        session_id: 'sess_stemmed',
        scope_id: 'project:demo-lab',
        host: 'generic',
        cwd: '/demo',
        repo_root: '/demo',
        workstream_id: null,
        turn_count: 1,
        user_turn_count: 1,
        signal_count: 0,
        dreamed_up_to_turn: -1,
        first_ts: '2026-01-16T00:00:00Z',
        last_ts: '2026-01-16T00:01:00Z',
        purged: false,
      },
      turns: [
        {
          turn_id: 'trn_3',
          session_id: 'sess_stemmed',
          workstream_id: null,
          host: 'generic',
          turn_index: 3,
          source_seq: 3,
          role: 'assistant',
          phase: 'final',
          timestamp: '2026-01-16T00:01:00Z',
          content: 'Running migrations safely.',
          tool_calls: [],
          signal_tags: [],
          redacted: false,
          char_len: 26,
        },
      ],
    });
    rerender(
      <InboxEvalsView
        initialSubTab="conversations"
        initialTurnRef="sess_stemmed#3"
        highlightQuery="migrated"
        navVisitGen={2}
        refreshTick={0}
        onSubTabChange={onSubTabChange}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Running migrations safely.')).toBeInTheDocument();
      expect(HTMLElement.prototype.scrollIntoView).toHaveBeenCalled();
    });

    // Switching Inbox sub-tab invokes onSubTabChange (parent clears transient deep-link intent)
    fireEvent.click(screen.getByRole('button', { name: /Behavior Evals/i }));
    expect(onSubTabChange).toHaveBeenCalledWith('evals');
  });

  it('falls back to api.getEvalCase when a deep-linked eval case is absent from page 0 and avoids duplicate transcript fetch on search hit click', async () => {
    vi.spyOn(api, 'listLearnings').mockResolvedValue({ learnings: [], total: 0, status_counts: {} });
    vi.spyOn(api, 'listEvals').mockResolvedValue({ eval_cases: [], total: 45 });
    vi.spyOn(api, 'getEvalCase').mockResolvedValue({
      eval_case: {
        id: 'evl_page2',
        scope_id: 'project:demo-lab',
        case_id: 'eval.deep.page2',
        suite: 'core',
        case_type: 'behavior',
        status: 'active',
        description: '',
        question: 'Deep page2 question about fs::write?',
        active_answer_id: 'ans_p2',
        current_answer: { reference_answer: 'Use atomic_write_bytes.' },
        answer_history: [],
        evidence: {},
        diagnostics: {},
        tags: [],
        updated_at: '2026-01-16T00:00:00Z',
      },
    });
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
    vi.spyOn(api, 'traces').mockResolvedValue({ traces: [] });
    vi.spyOn(api, 'listTranscripts').mockResolvedValue({ sessions: [], total: 0 });
    vi.spyOn(api, 'searchTranscripts').mockResolvedValue({
      hits: [
        {
          entity_type: 'transcript_turn',
          id: 'sess_hit#5',
          title: 'assistant #5',
          subtitle: 'sess_hit',
          workstream_slug: '',
          workstream_id: '',
          snippet: 'avoid fs::write',
          score: 5,
          timestamp: '2026-01-16T00:00:00Z',
        },
      ],
    });
    const getSessSpy = vi.spyOn(api, 'getTranscriptSession').mockResolvedValue({
      session: {
        session_id: 'sess_hit',
        scope_id: 'project:demo-lab',
        host: 'generic',
        cwd: '/demo',
        repo_root: '/demo',
        workstream_id: null,
        turn_count: 6,
        user_turn_count: 3,
        signal_count: 0,
        dreamed_up_to_turn: -1,
        first_ts: '2026-01-16T00:00:00Z',
        last_ts: '2026-01-16T00:01:00Z',
        purged: false,
      },
      turns: [],
    });

    const { rerender } = render(
      <InboxEvalsView
        initialSubTab="evals"
        initialFilter="eval.deep.page2"
        initialTargetId="evl_page2"
        highlightQuery="fs::write"
        navVisitGen={1}
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText(/Deep page2 question about/i)).toBeInTheDocument();
    });

    // Click a cold archive search hit -> must call getTranscriptSession exactly ONCE even when parent updates initialTurnRef
    let turnRefProp: string | null = null;
    const onSelectTurnRef = vi.fn((ref: string | null) => {
      turnRefProp = ref;
    });
    rerender(
      <InboxEvalsView
        initialSubTab="conversations"
        initialTurnRef={turnRefProp}
        navVisitGen={2}
        refreshTick={0}
        onSelectTurnRef={onSelectTurnRef}
        onOpenMemory={vi.fn()}
      />
    );

    const searchInput = screen.getByPlaceholderText(/Opt-in cold archive search/i);
    fireEvent.change(searchInput, { target: { value: 'fs::write' } });
    fireEvent.keyDown(searchInput, { key: 'Enter' });

    const hitBtn = await screen.findByRole('button', { name: /sess_hit#5/i });
    fireEvent.click(hitBtn);
    rerender(
      <InboxEvalsView
        initialSubTab="conversations"
        initialTurnRef={turnRefProp}
        navVisitGen={2}
        refreshTick={0}
        onSelectTurnRef={onSelectTurnRef}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(getSessSpy).toHaveBeenCalledTimes(1);
    });
  });

  it('deduplicates scope-chip locate calls with parent URL sync and clears cold results on Back to empty query', async () => {
    vi.spyOn(api, 'graphOverview').mockResolvedValue({ init_keys: [], domain_counts: {}, nodes: [], edges: [] });
    vi.spyOn(api, 'listLearnings').mockResolvedValue({ learnings: [], total: 0, status_counts: {} });
    vi.spyOn(api, 'navigate').mockResolvedValue({
      trace_id: 'trc_nav', mode: 'init_set', depth: 0, missing_start_ids: [], nodes: [], next_hint: '',
    });
    const locateSpy = vi.spyOn(api, 'locate').mockImplementation(async (req) => ({
      trace_id: req.scopes?.includes('transcripts') ? 'trc_cold' : 'trc_all',
      hits: [],
      related_evidence: req.scopes?.includes('transcripts')
        ? [{
            entity_type: 'transcript_turn', id: 'sess_r2#3', title: 'assistant #3',
            subtitle: 'sess_r2', workstream_slug: '', workstream_id: '',
            snippet: 'cold hit fs::write', score: 4, timestamp: '2026-01-16T00:00:00Z',
          }]
        : [],
      diagnostics: { parsed_terms: ['fs::write'], term_doc_freq: {}, fallback_used: false, hint: '' },
    }));

    let routeQ = 'fs::write';
    let routeScope: LocateScope = 'all';
    const { rerender } = render(
      <MemoryStudioView
        initialMode="locate"
        initialQuery={routeQ}
        initialLocateScope={routeScope}
        refreshTick={0}
        onQueryChange={(q, sc) => {
          routeQ = q;
          if (sc) routeScope = sc;
        }}
        onOpenMemory={vi.fn()}
        onNavigateResult={vi.fn()}
      />
    );
    await waitFor(() => expect(locateSpy).toHaveBeenCalledTimes(1));

    // Click Transcripts (Cold) and simulate parent URL sync back into props -> MUST NOT fire duplicate locate!
    fireEvent.click(screen.getByRole('button', { name: 'Transcripts (Cold)' }));
    rerender(
      <MemoryStudioView
        initialMode="locate"
        initialQuery={routeQ}
        initialLocateScope={routeScope}
        refreshTick={0}
        onQueryChange={(q, sc) => {
          routeQ = q;
          if (sc) routeScope = sc;
        }}
        onOpenMemory={vi.fn()}
        onNavigateResult={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Open conversation turn →' })).toBeInTheDocument();
    });
    expect(locateSpy).toHaveBeenCalledTimes(2);

    // Browser Back to empty query + All Entities MUST clear cold archive results immediately
    rerender(
      <MemoryStudioView
        initialMode="locate"
        initialQuery=""
        initialLocateScope="all"
        refreshTick={0}
        onOpenMemory={vi.fn()}
        onNavigateResult={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.queryByRole('button', { name: 'Open conversation turn →' })).not.toBeInTheDocument();
    });
  });

  it('surfaces retryable alert on eval 500 error, preserves foreground transcript failure across SSE, and resets coldHitHighlight on navVisitGen', async () => {
    vi.spyOn(api, 'listLearnings').mockResolvedValue({ learnings: [], total: 0, status_counts: {} });
    vi.spyOn(api, 'listEvals').mockResolvedValue({ eval_cases: [], total: 40 });
    vi.spyOn(api, 'listReflections').mockResolvedValue({ proposals: [] });
    vi.spyOn(api, 'dreamStatus').mockResolvedValue({
      undreamed_sessions: 0, undreamed_turns: 0, undreamed_signal_turns: 0,
      recommended: false, recommendation_reason: '', active_lease: null, last_completed_run: null, recent_runs: [],
    });
    vi.spyOn(api, 'traces').mockResolvedValue({ traces: [] });
    let okTurnCount = 1;
    vi.spyOn(api, 'listTranscripts').mockImplementation(async () => ({
      sessions: [
        {
          session_id: 'sess_ok', scope_id: 'project:demo-lab', host: 'generic', cwd: '/demo', repo_root: '/demo',
          workstream_id: null, turn_count: okTurnCount, user_turn_count: 1, signal_count: 0, dreamed_up_to_turn: -1,
          first_ts: '2026-01-16T00:00:00Z', last_ts: '2026-01-16T00:01:00Z', purged: false,
        },
      ],
      total: 1,
    }));
    const evalSpy = vi.spyOn(api, 'getEvalCase')
      .mockRejectedValueOnce(new ApiError(500, 'backend exploded'))
      .mockResolvedValueOnce({
        eval_case: {
          id: 'evl_500_recover', scope_id: 'project:demo-lab', case_id: 'eval.retry.case',
          suite: 'core', case_type: 'behavior', status: 'active', description: '',
          question: 'Recovered eval case after 500', active_answer_id: 'ans_r',
          current_answer: { reference_answer: 'Recovered answer' }, answer_history: [],
          evidence: {}, diagnostics: {}, tags: [], updated_at: '2026-01-16T00:00:00Z',
        },
      });

    const { rerender } = render(
      <InboxEvalsView
        initialSubTab="evals"
        initialFilter="eval.retry.case"
        initialTargetId="evl_500_recover"
        navVisitGen={1}
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(/backend exploded/i);
    });
    expect(screen.getByRole('alert')).not.toHaveTextContent(/was not found/i);
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await waitFor(() => {
      expect(screen.getByText('Recovered eval case after 500')).toBeInTheDocument();
    });
    expect(evalSpy).toHaveBeenCalledTimes(2);

    // Foreground transcript failure while sess_ok is open must survive background SSE refreshTick
    const getSessSpy = vi.spyOn(api, 'getTranscriptSession')
      .mockResolvedValueOnce({
        session: {
          session_id: 'sess_ok', scope_id: 'project:demo-lab', host: 'generic', cwd: '/demo', repo_root: '/demo',
          workstream_id: null, turn_count: 1, user_turn_count: 1, signal_count: 0, dreamed_up_to_turn: -1,
          first_ts: '2026-01-16T00:00:00Z', last_ts: '2026-01-16T00:01:00Z', purged: false,
        },
        turns: [{
          turn_id: 'trn_ok_0', session_id: 'sess_ok', workstream_id: null, host: 'generic',
          turn_index: 0, source_seq: 0, role: 'assistant', phase: 'final',
          timestamp: '2026-01-16T00:01:00Z', content: 'Contains fs::write marker.',
          tool_calls: [], signal_tags: [], redacted: false, char_len: 26,
        }],
      })
      .mockRejectedValueOnce(new Error('sess_bad unavailable'));

    rerender(
      <InboxEvalsView
        initialSubTab="conversations"
        initialTurnRef="sess_ok#0"
        highlightQuery="fs::write"
        navVisitGen={2}
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByTestId('doc-highlight-bar')).toHaveTextContent('1 / 1'));

    // Trigger foreground failure on sess_bad, then SSE refreshTick with updated turn_count for sess_ok
    rerender(
      <InboxEvalsView
        initialSubTab="conversations"
        initialTurnRef="sess_bad#4"
        highlightQuery="fs::write"
        navVisitGen={3}
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent(/sess_bad unavailable/i));
    okTurnCount = 2;
    rerender(
      <InboxEvalsView
        initialSubTab="conversations"
        initialTurnRef="sess_bad#4"
        highlightQuery="fs::write"
        navVisitGen={3}
        refreshTick={1}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent(/sess_bad unavailable/i));
    expect(getSessSpy).toHaveBeenCalledTimes(2);
  });

  it('NowDashboard opens deep-linked todo after transient error Retry and never consumes against stale previous-scope todos', async () => {
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({ workstreams: [] });
    vi.spyOn(api, 'activity').mockResolvedValue({ items: [] });
    vi.spyOn(api, 'listDaily').mockResolvedValue({
      days: [],
      from_date: '2026-01-01',
      to_date: '2026-01-16',
      tz_offset_minutes: 0,
    });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({ init_keys: [], domain_counts: {}, nodes: [], edges: [] });
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    const todoA = {
      id: 'tod_scope_a', scope_id: 'project:a', workstream_id: null, title: 'Scope A Todo',
      description: 'Contains fs::write in A', status: 'open', priority: 1, due_at: null,
      source: 'user', blocker_reason: '', tags: [], revision: 'rev_a',
      created_at: '2026-01-16T00:00:00Z', updated_at: '2026-01-16T00:00:00Z',
    };
    const todoB = {
      ...todoA, id: 'tod_scope_b', scope_id: 'project:b', title: 'Scope B Todo', revision: 'rev_b',
    };
    const todosSpy = vi.spyOn(api, 'listTodos')
      .mockRejectedValueOnce(new Error('initial todos 503'))
      .mockResolvedValueOnce({ todos: [todoA] })
      .mockResolvedValueOnce({ todos: [todoB] });

    const { rerender } = render(
      <NowDashboard
        status={null}
        refreshTick={0}
        scopeGen={0}
        navVisitGen={1}
        initialTodoId="tod_scope_a"
        highlightQuery="fs::write"
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent(/initial todos 503/i));
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await waitFor(() => {
      expect(screen.getByRole('dialog', { name: /Todo document: Scope A Todo/i })).toBeInTheDocument();
    });

    // Scope transition to scopeGen=1 with tod_scope_b MUST wait for scope 1 todos (never fire false alert against scope A's list)
    rerender(
      <NowDashboard
        status={null}
        refreshTick={0}
        scopeGen={1}
        navVisitGen={2}
        initialTodoId="tod_scope_b"
        highlightQuery="fs::write"
        onNavigateTab={vi.fn()}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByRole('dialog', { name: /Todo document: Scope B Todo/i })).toBeInTheDocument();
    });
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
    expect(todosSpy).toHaveBeenCalledTimes(3);
  });
});
