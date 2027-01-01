import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor, within } from '@testing-library/react';
import { InboxEvalsView } from './InboxEvalsView';
import { api } from '../lib/api';
import * as clipboard from '../lib/clipboard';
import { makeLearning, makeProposal, makeTrace } from '../test/appMemory/inboxFixtures';

describe('InboxEvalsView Learning Inbox', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it('renders Learning Inbox with triage actions, details toggle, filters, and pagination', async () => {
    const l1 = makeLearning();
    const l2 = makeLearning({
      id: 'learn_2',
      external_dl_id: null,
      source_slug: '',
      summary: '',
      details: '',
      why_reusable: '',
      related_files: [],
      suggested_targets: [],
      status: 'curated',
    });
    const l3 = makeLearning({
      id: 'learn_3',
      external_dl_id: 'DL-20260116-003',
      summary: 'Already promoted item',
      status: 'promoted',
      suggested_targets: [],
    });
    const l4 = makeLearning({
      id: 'learn_4',
      external_dl_id: 'DL-20260116-004',
      summary: 'Archived learning item',
      status: 'archived',
      suggested_targets: [],
    });

    const listSpy = vi
      .spyOn(api, 'listLearnings')
      .mockResolvedValueOnce({
        learnings: [l1, l2, l3, l4],
        total: 65,
        status_counts: {},
      })
      .mockResolvedValue({
        learnings: [l1, l2, l3, l4],
        total: 65,
        status_counts: { inbox: 20, curated: 15, promoted: 25, archived: 5 },
      });
    const updateStatusSpy = vi.spyOn(api, 'updateLearningStatus').mockResolvedValue({ ok: true });
    const onOpenMemory = vi.fn();

    render(<InboxEvalsView refreshTick={0} onOpenMemory={onOpenMemory} />);

    await waitFor(() => {
      expect(screen.getByText('Use MetricsApi as primary source for EU spans')).toBeInTheDocument();
    });
    expect(screen.getByRole('button', { name: /Learning Inbox \(65\)/ })).toBeInTheDocument();
    expect(screen.getByText('learn_2')).toBeInTheDocument();
    expect(screen.getAllByText('@telemetry-sync').length).toBeGreaterThan(0);

    const showButtons = screen.getAllByRole('button', { name: 'Show details' });
    fireEvent.click(showButtons[0]);
    expect(
      screen.getByText('MetricsApi fetch_spans avoids stale LegacyLog archives.')
    ).toBeInTheDocument();
    expect(screen.getByText('Applies to all EU telemetry backfills.')).toBeInTheDocument();
    expect(screen.getByText('src/loader.py')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Hide details' }));
    expect(screen.queryByText('src/loader.py')).not.toBeInTheDocument();

    fireEvent.click(screen.getAllByRole('button', { name: 'Show details' })[1]);
    expect(screen.getByRole('button', { name: 'Hide details' })).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /telemetry\.span\.data/ }));
    expect(onOpenMemory).toHaveBeenCalledWith('telemetry.span.data');

    const l1Card = screen
      .getByText('Use MetricsApi as primary source for EU spans')
      .closest('.rounded-2xl')!;
    expect(within(l1Card as HTMLElement).queryByRole('button', { name: /Curated/ })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /^curated/i })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /^new/i })).not.toBeInTheDocument();

    fireEvent.click(within(l1Card as HTMLElement).getByRole('button', { name: 'Archive DL-20260116-001' }));
    await waitFor(() => {
      expect(updateStatusSpy).toHaveBeenCalledWith('learn_1', 'archived', []);
    });
    // Legacy curated pill appears read-only once status_counts.curated > 0, while new (0) stays hidden
    expect(screen.getByRole('button', { name: /^curated \(15\)$/i })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /^new/i })).not.toBeInTheDocument();

    const l2Card = screen.getByText('learn_2').closest('.rounded-2xl')!;
    expect(within(l2Card as HTMLElement).queryByRole('button', { name: /Curated/ })).not.toBeInTheDocument();
    const l4Card = screen.getByText('Archived learning item').closest('.rounded-2xl')!;
    expect(within(l4Card as HTMLElement).queryByRole('button', { name: /^Archive / })).not.toBeInTheDocument();
    expect(within(l4Card as HTMLElement).getAllByRole('button')).toHaveLength(2);

    fireEvent.change(screen.getByPlaceholderText(/Search daily learnings/), {
      target: { value: 'metricsapi' },
    });
    await waitFor(() => {
      expect(listSpy).toHaveBeenLastCalledWith({
        q: 'metricsapi',
        status: 'all',
        limit: 30,
        offset: 0,
      });
    });

    fireEvent.click(screen.getByRole('button', { name: /^inbox \(20\)$/i }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenLastCalledWith({
        q: 'metricsapi',
        status: 'inbox',
        limit: 30,
        offset: 0,
      });
    });

    expect(screen.getByText('Showing 1–30 of 65')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Next' }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenLastCalledWith({
        q: 'metricsapi',
        status: 'inbox',
        limit: 30,
        offset: 30,
      });
    });
    expect(screen.getByText('Showing 31–60 of 65')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Previous' }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenLastCalledWith({
        q: 'metricsapi',
        status: 'inbox',
        limit: 30,
        offset: 0,
      });
    });
  });

  it('renders Agent-First /chaosfold-dream guidance, Copy for Agent prompt, clipboard error alert, and omits Promote to Memory', async () => {
    const itemA = makeLearning({
      id: 'l_a',
      external_dl_id: 'DL-A',
      suggested_targets: ['mem.from.target'],
      summary: 'Summary A',
      details: 'Details A',
      why_reusable: 'Why A',
    });
    const itemB = makeLearning({
      id: 'l_b',
      external_dl_id: null,
      suggested_targets: [],
      summary: '',
    });

    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [itemA, itemB],
      total: 2,
      status_counts: { inbox: 2 },
    });
    vi.spyOn(api, 'listEvals').mockResolvedValue({ eval_cases: [], total: 0 });
    const copySpy = vi
      .spyOn(clipboard, 'copyTextWithFallback')
      .mockResolvedValueOnce(true)
      .mockResolvedValueOnce(true)
      .mockResolvedValueOnce(false);

    const { rerender } = render(<InboxEvalsView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('Summary A')).toBeInTheDocument();
    });

    expect(screen.queryByRole('button', { name: /Promote to Memory/ })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /Curated/ })).not.toBeInTheDocument();
    expect(screen.getByText('Consolidate inbox learnings with your coding agent')).toBeInTheDocument();
    expect(
      screen.getByText(/Claude Code, Codex, Cursor, Antigravity, or any connected agent/i)
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Copy \/chaosfold-dream/ }));
    await waitFor(() => {
      expect(copySpy).toHaveBeenCalledWith('/chaosfold-dream');
      expect(screen.getByRole('button', { name: /Copied \/chaosfold-dream/ })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Copy prompt for DL-A' }));
    await waitFor(() => {
      expect(copySpy).toHaveBeenLastCalledWith(
        'Review Chaosfold learning DL-A: "Summary A" (suggested targets: mem.from.target) and distill it into the right Memory Graph node or run /chaosfold-dream.'
      );
      expect(screen.getByRole('button', { name: 'Copy prompt for DL-A' })).toHaveTextContent('Copied');
    });

    // scopeGen reset clears visible copied state immediately
    rerender(<InboxEvalsView refreshTick={1} scopeGen={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Copy \/chaosfold-dream/ })).toBeInTheDocument();
      expect(screen.getByRole('button', { name: 'Copy prompt for DL-A' })).toHaveTextContent(
        'Copy for Agent'
      );
    });

    // Clipboard failure surfaces accessible role="alert" with Dismiss
    fireEvent.click(screen.getByRole('button', { name: 'Copy prompt for l_b' }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(/Could not copy prompt for l_b to clipboard/);
    });
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
  });

  it('retains selected legacy new/curated filter pill after archiving its last item and hides it once switching to all', async () => {
    for (const legacyStatus of ['new', 'curated'] as const) {
      vi.restoreAllMocks();
      let items = [
        makeLearning({
          id: `lrn_${legacyStatus}_only`,
          external_dl_id: `DL-${legacyStatus.toUpperCase()}-1`,
          summary: `Legacy ${legacyStatus} learning`,
          status: legacyStatus,
        }),
      ];
      vi.spyOn(api, 'listLearnings').mockImplementation(async (params) => {
        const status = params?.status ?? 'all';
        const counts: Record<string, number> = {};
        for (const item of items) {
          counts[item.status] = (counts[item.status] ?? 0) + 1;
        }
        const filtered = status === 'all' ? items : items.filter((item) => item.status === status);
        return {
          learnings: filtered,
          total: filtered.length,
          status_counts: counts,
        };
      });
      vi.spyOn(api, 'updateLearningStatus').mockImplementation(async (id, nextStatus) => {
        items = items.map((item) => (item.id === id ? { ...item, status: nextStatus } : item));
        return { ok: true };
      });
      vi.spyOn(api, 'listEvals').mockResolvedValue({ eval_cases: [], total: 0 });

      const { unmount } = render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);

      const legacyPillRegex = new RegExp(`^${legacyStatus} \\(1\\)$`, 'i');
      await waitFor(() => {
        expect(screen.getByRole('button', { name: legacyPillRegex })).toBeInTheDocument();
      });
      fireEvent.click(screen.getByRole('button', { name: legacyPillRegex }));
      await waitFor(() => {
        expect(screen.getByText(`Legacy ${legacyStatus} learning`)).toBeInTheDocument();
      });

      fireEvent.click(
        screen.getByRole('button', { name: `Archive DL-${legacyStatus.toUpperCase()}-1` })
      );
      await waitFor(() => {
        expect(screen.getByText('No learnings match the current filter.')).toBeInTheDocument();
      });
      // Active zero-count legacy filter pill MUST remain visible while selected
      expect(
        screen.getByRole('button', { name: new RegExp(`^${legacyStatus}$`, 'i') })
      ).toBeInTheDocument();

      // Switching away to All hides the now-empty legacy filter pill
      fireEvent.click(screen.getByRole('button', { name: /^all \(1\)$/i }));
      await waitFor(() => {
        expect(
          screen.queryByRole('button', { name: new RegExp(`^${legacyStatus}`, 'i') })
        ).not.toBeInTheDocument();
      });
      unmount();
    }
  });

  it('supports batch-archiving selected learnings, archive_learning proposal badge, and preserves selection under SSE refreshTick', async () => {
    const l1 = makeLearning({ id: 'lrn_batch_1', external_dl_id: 'DL-20251127-001', status: 'inbox' });
    const l2 = makeLearning({
      id: 'lrn_batch_2',
      external_dl_id: null,
      status: 'inbox',
      summary: 'One-off observation',
    });
    const l3 = makeLearning({
      id: 'lrn_batch_3',
      external_dl_id: 'DL-20251127-003',
      status: 'archived',
      summary: 'Already archived',
    });
    const listLearningsSpy = vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [l1, l2, l3],
      total: 3,
      status_counts: { inbox: 2, archived: 1 },
    });
    let resolveBatch!: (v: {
      ok: boolean;
      dry_run: boolean;
      matched_count: number;
      archived_count: number;
      archived_ids: string[];
    }) => void;
    const batchSpy = vi.spyOn(api, 'archiveLearningsBatch').mockImplementation(
      () =>
        new Promise((res) => {
          resolveBatch = res;
        })
    );
    const archiveProp = makeProposal({
      id: 'prop_arch',
      kind: 'archive_learning',
      status: 'pending',
      title: 'Archive stale observations',
      target_memory_key: 'inbox:archive',
      source_learning_ids: ['lrn_batch_1', 'lrn_batch_2'],
    });
    vi.spyOn(api, 'listReflections').mockResolvedValue({ proposals: [archiveProp] });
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

    const { rerender } = render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByText('One-off observation')).toBeInTheDocument();
    });

    const cb1 = screen.getByLabelText('Select DL-20251127-001') as HTMLInputElement;
    const cb2 = screen.getByLabelText('Select lrn_batch_2') as HTMLInputElement;
    expect(screen.queryByLabelText('Select DL-20251127-003')).not.toBeInTheDocument();
    fireEvent.click(cb1);
    expect(cb1.checked).toBe(true);
    expect(screen.getByRole('button', { name: /Archive Selected \(1\)/ })).toBeInTheDocument();

    rerender(<InboxEvalsView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(listLearningsSpy).toHaveBeenCalledTimes(2);
    });
    expect((screen.getByLabelText('Select DL-20251127-001') as HTMLInputElement).checked).toBe(true);
    expect(screen.getByRole('button', { name: /Archive Selected \(1\)/ })).toBeInTheDocument();

    fireEvent.click(cb1);
    expect(cb1.checked).toBe(false);
    fireEvent.click(screen.getByRole('button', { name: /Select page \(2\)/ }));
    expect(cb1.checked).toBe(true);
    expect(cb2.checked).toBe(true);
    fireEvent.click(screen.getByRole('button', { name: 'Clear selection' }));
    expect(cb1.checked).toBe(false);
    fireEvent.click(screen.getByRole('button', { name: /Select page \(2\)/ }));

    fireEvent.click(screen.getByRole('button', { name: /Archive Selected \(2\)/ }));
    expect(screen.getByRole('button', { name: /Archiving…/ })).toBeDisabled();
    resolveBatch({
      ok: true,
      dry_run: false,
      matched_count: 2,
      archived_count: 2,
      archived_ids: ['lrn_batch_1', 'lrn_batch_2'],
    });
    await waitFor(() => {
      expect(batchSpy).toHaveBeenCalledWith({ ids: ['lrn_batch_1', 'lrn_batch_2'] });
      expect(screen.queryByRole('button', { name: /Archive Selected/ })).not.toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Reflections/ }));
    await waitFor(() => {
      expect(screen.getByText('archive_learning')).toBeInTheDocument();
      expect(screen.getByText('inbox:archive')).toBeInTheDocument();
    });
  });

  it('preserves learnings newly selected while an earlier batch archive request is in flight (P2-05)', async () => {
    const l1 = makeLearning({
      id: 'lrn_race_1',
      external_dl_id: 'DL-20260101-001',
      status: 'inbox',
      summary: 'First inbox item',
    });
    const l2 = makeLearning({
      id: 'lrn_race_2',
      external_dl_id: 'DL-20260101-002',
      status: 'inbox',
      summary: 'Second inbox item checked mid-flight',
    });
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [l1, l2],
      total: 2,
      status_counts: { inbox: 2 },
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

    let resolveArchive!: (v: {
      ok: boolean;
      dry_run: boolean;
      matched_count: number;
      archived_count: number;
      archived_ids: string[];
    }) => void;
    vi.spyOn(api, 'archiveLearningsBatch').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveArchive = res;
        })
    );

    render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('Second inbox item checked mid-flight')).toBeInTheDocument();
    });

    const cb1 = screen.getByLabelText('Select DL-20260101-001') as HTMLInputElement;
    const cb2 = screen.getByLabelText('Select DL-20260101-002') as HTMLInputElement;

    // 1. Select l1 and click Archive Selected (1)
    fireEvent.click(cb1);
    fireEvent.click(screen.getByRole('button', { name: /Archive Selected \(1\)/ }));

    // 2. While l1 archive is in flight, user selects l2
    fireEvent.click(cb2);
    expect(cb2.checked).toBe(true);

    // 3. l1 archive completes -> MUST remove only lrn_race_1 and KEEP lrn_race_2 selected!
    resolveArchive({
      ok: true,
      dry_run: false,
      matched_count: 1,
      archived_count: 1,
      archived_ids: ['lrn_race_1'],
    });
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Archive Selected \(1\)/ })).toBeInTheDocument();
    });
    expect(cb1.checked).toBe(false);
    expect(cb2.checked).toBe(true);
  });

  it('renders lazy truthful Inbox sub-tab badges: omits unloaded (0), shows exact loaded counts, and marks capped lists with +', async () => {
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [makeLearning({ id: 'lrn_badge_1', summary: 'Badge check item' })],
      total: 1,
      status_counts: { inbox: 1 },
    });
    vi.spyOn(api, 'listEvals').mockResolvedValue({ eval_cases: [], total: 4 });
    const hundredProposals = Array.from({ length: 100 }, (_, i) =>
      makeProposal({ id: `prop_${i}`, title: `Proposal ${i}` })
    );
    vi.spyOn(api, 'listReflections').mockResolvedValue({ proposals: hundredProposals });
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
    const fiftyTraces = Array.from({ length: 50 }, (_, i) =>
      makeTrace({ trace_id: `tr_${i}`, question: `Question ${i}` })
    );
    vi.spyOn(api, 'traces').mockResolvedValue({ traces: fiftyTraces });
    vi.spyOn(api, 'listTranscripts').mockResolvedValue({ sessions: [], total: 0 });

    render(<InboxEvalsView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Learning Inbox (1)' })).toBeInTheDocument();
      expect(screen.getByRole('button', { name: 'Behavior Evals (4)' })).toBeInTheDocument();
    });
    // Unvisited lazy tabs MUST omit dishonest (0)
    expect(screen.getByRole('button', { name: 'Reflections' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Cold Archive' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Recall Traces' })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /Reflections \(0\)/ })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /Cold Archive \(0\)/ })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /Recall Traces \(0\)/ })).not.toBeInTheDocument();

    // Visiting capped Reflections (100) shows (100+)
    fireEvent.click(screen.getByRole('button', { name: 'Reflections' }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Reflections (100+)' })).toBeInTheDocument();
    });

    // Visiting capped Recall Traces (50) shows (50+)
    fireEvent.click(screen.getByRole('button', { name: 'Recall Traces' }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Recall Traces (50+)' })).toBeInTheDocument();
    });

    // Visiting genuinely empty Cold Archive (0) shows truthful (0) after load
    fireEvent.click(screen.getByRole('button', { name: 'Cold Archive' }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Cold Archive (0)' })).toBeInTheDocument();
    });
  });

  it('distinguishes loading and dismissed load failure from empty learnings in LearningsTabPanel', async () => {
    let rejectFirst!: (err: Error) => void;
    let resolveRetry!: (v: Awaited<ReturnType<typeof api.listLearnings>>) => void;
    vi.spyOn(api, 'listLearnings')
      .mockImplementationOnce(() => new Promise((_, rej) => { rejectFirst = rej; }))
      .mockImplementationOnce(() => new Promise((res) => { resolveRetry = res; }));
    vi.spyOn(api, 'listEvals').mockResolvedValue({ eval_cases: [], total: 0 });

    render(<InboxEvalsView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);

    // Pending initial load shows Loading state, NOT "No learnings match..." or all (0)
    expect(screen.getAllByText('Loading learnings…').length).toBeGreaterThanOrEqual(1);
    expect(screen.queryByText('No learnings match the current filter.')).not.toBeInTheDocument();
    expect(screen.getByRole('button', { name: /^all$/i })).toBeInTheDocument();

    // Reject -> dismiss banner -> MUST show Unable to load learnings + Retry, NOT false empty!
    rejectFirst(new Error('Learnings 503'));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('Learnings 503');
    });
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
    expect(screen.getByText('Unable to load learnings')).toBeInTheDocument();
    expect(screen.queryByText('No learnings match the current filter.')).not.toBeInTheDocument();

    // Clicking Retry immediately transitions back to pending Loading state while in flight
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(screen.getAllByText('Loading learnings…').length).toBeGreaterThanOrEqual(1);
    expect(screen.queryByText('Unable to load learnings')).not.toBeInTheDocument();

    // Retry resolves with genuine 0 learnings -> shows true zero-state onboarding & calm Dream banner
    resolveRetry({ learnings: [], total: 0, status_counts: {} });
    await waitFor(() => {
      expect(screen.getByText('Agent-First Learning Inbox')).toBeInTheDocument();
      expect(screen.getByText('No learnings captured yet')).toBeInTheDocument();
      expect(screen.getByText('Automatic Learning Capture & Dream Consolidation')).toBeInTheDocument();
      expect(screen.queryByText('No learnings match the current filter.')).not.toBeInTheDocument();
      expect(screen.getByRole('button', { name: 'all (0)' })).toBeInTheDocument();
    });
  });

  it('shows calm inbox-clear banner when all learnings are archived/promoted and keeps filter-empty message', async () => {
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: { archived: 2 },
    });
    vi.spyOn(api, 'listEvals').mockResolvedValue({ eval_cases: [], total: 0 });

    render(<InboxEvalsView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByText('Learning inbox is clear')).toBeInTheDocument();
      expect(screen.getByText('No learnings match the current filter.')).toBeInTheDocument();
      expect(screen.queryByText('No learnings captured yet')).not.toBeInTheDocument();
    });
  });

  it('does not falsely claim Learning inbox is clear when status_counts are incomplete or pending rows are visible', async () => {
    const listSpy = vi
      .spyOn(api, 'listLearnings')
      .mockResolvedValueOnce({
        learnings: [makeLearning({ id: 'lrn_inc_1', status: 'promoted', summary: 'Promoted item' })],
        total: 5,
        status_counts: {},
      })
      .mockResolvedValueOnce({
        learnings: [makeLearning({ id: 'lrn_inc_2', status: 'inbox', summary: 'Still pending' })],
        total: 1,
        status_counts: { promoted: 1 },
      });
    vi.spyOn(api, 'listEvals').mockResolvedValue({ eval_cases: [], total: 0 });

    const { rerender } = render(<InboxEvalsView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByText('Promoted item')).toBeInTheDocument();
    });
    expect(screen.queryByText('Learning inbox is clear')).not.toBeInTheDocument();
    expect(screen.getByText('Consolidate inbox learnings with your coding agent')).toBeInTheDocument();

    rerender(<InboxEvalsView refreshTick={1} scopeGen={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledTimes(2);
      expect(screen.getByText('Still pending')).toBeInTheDocument();
    });
    expect(screen.queryByText('Learning inbox is clear')).not.toBeInTheDocument();
    expect(screen.getByText('Consolidate inbox learnings with your coding agent')).toBeInTheDocument();
  });
});
