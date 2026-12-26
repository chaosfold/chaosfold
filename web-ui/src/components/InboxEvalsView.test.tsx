import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor, within } from '@testing-library/react';
import { InboxEvalsView } from './InboxEvalsView';
import { api } from '../lib/api';
import { setActiveSpace } from '../lib/api/client';
import { makeLearning, makeProposal } from '../test/appMemory/inboxFixtures';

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
    fireEvent.click(within(l1Card as HTMLElement).getByRole('button', { name: /Curated/ }));
    await waitFor(() => {
      expect(updateStatusSpy).toHaveBeenCalledWith('learn_1', 'curated', []);
    });

    const l1Buttons = within(l1Card as HTMLElement).getAllByRole('button');
    fireEvent.click(l1Buttons[l1Buttons.length - 1]);
    await waitFor(() => {
      expect(updateStatusSpy).toHaveBeenCalledWith('learn_1', 'archived', []);
    });

    const l2Card = screen.getByText('learn_2').closest('.rounded-2xl')!;
    expect(within(l2Card as HTMLElement).queryByRole('button', { name: /Curated/ })).not.toBeInTheDocument();
    const l4Card = screen.getByText('Archived learning item').closest('.rounded-2xl')!;
    expect(within(l4Card as HTMLElement).getAllByRole('button')).toHaveLength(3);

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

  it('handles Promote Learning modal prefill fallbacks, editing, guard, submission, and close controls', async () => {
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
      external_dl_id: 'DL-B',
      suggested_targets: [],
      pattern_key: 'pat.from.key',
      source_slug: 'slug-b',
      summary: '',
      details: '',
      why_reusable: 'Why B only',
    });
    const itemC = makeLearning({
      id: 'l_c',
      external_dl_id: null,
      suggested_targets: [],
      pattern_key: '',
      source_slug: 'slug-c',
      summary: '',
      details: '',
      why_reusable: '',
    });
    const itemD = makeLearning({
      id: 'l_d',
      external_dl_id: 'DL-D',
      suggested_targets: [],
      pattern_key: '',
      source_slug: '',
      summary: 'Summary D',
      details: '',
      why_reusable: '',
    });

    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [itemA, itemB, itemC, itemD],
      total: 4,
      status_counts: { inbox: 4 },
    });

    type UpsertRes = Awaited<ReturnType<typeof api.upsertMemory>>;
    let resolveUpsert!: (val: UpsertRes) => void;
    const upsertSpy = vi.spyOn(api, 'upsertMemory').mockImplementationOnce(
      () =>
        new Promise<UpsertRes>((res) => {
          resolveUpsert = res;
        })
    );
    const statusSpy = vi.spyOn(api, 'updateLearningStatus').mockResolvedValue({ ok: true });

    render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('Summary A')).toBeInTheDocument();
    });

    const promoteBtns = screen.getAllByRole('button', { name: /Promote to Memory/ });

    fireEvent.click(promoteBtns[0]);
    expect(screen.getByText('Promote Learning into Memory Graph')).toBeInTheDocument();

    fireEvent.click(screen.getByText('Promote Learning into Memory Graph'));
    expect(screen.getByText('Promote Learning into Memory Graph')).toBeInTheDocument();

    const modal = screen
      .getByText('Promote Learning into Memory Graph')
      .closest('.rounded-2xl') as HTMLElement;
    const inputs = modal.querySelectorAll('input');
    const textareas = modal.querySelectorAll('textarea');
    expect(inputs[0].value).toBe('mem.from.target');
    expect(inputs[1].value).toBe('Summary A');
    expect(textareas[0].value).toBe('Summary A');
    expect(textareas[1].value).toContain('## Summary\nSummary A');
    expect(textareas[1].value).toContain('## Details\nDetails A');
    expect(textareas[1].value).toContain('## Why Reusable\nWhy A');

    fireEvent.change(inputs[0], { target: { value: '   ' } });
    fireEvent.click(screen.getByRole('button', { name: /Upsert Memory & Mark Promoted/ }));
    expect(upsertSpy).not.toHaveBeenCalled();

    fireEvent.change(inputs[0], { target: { value: '  mem.custom.key  ' } });
    fireEvent.change(inputs[1], { target: { value: '  Custom Title  ' } });
    fireEvent.change(textareas[0], { target: { value: '  Custom Desc  ' } });
    fireEvent.change(textareas[1], { target: { value: '  Custom Body  ' } });
    fireEvent.click(screen.getByRole('button', { name: /Upsert Memory & Mark Promoted/ }));

    expect(screen.getByRole('button', { name: 'Promoting…' })).toBeDisabled();
    resolveUpsert({} as UpsertRes);

    await waitFor(() => {
      expect(screen.queryByText('Promote Learning into Memory Graph')).not.toBeInTheDocument();
    });
    expect(upsertSpy).toHaveBeenCalledWith(
      'mem.custom.key',
      {
        title: 'Custom Title',
        description: 'Custom Desc',
        body: 'Custom Body',
        source_learning_ids: ['DL-A'],
        promote_learning_ids: ['l_a'],
      },
      'default'
    );
    expect(statusSpy).not.toHaveBeenCalled();

    fireEvent.click(screen.getAllByRole('button', { name: /Promote to Memory/ })[1]);
    const modalB = screen
      .getByText('Promote Learning into Memory Graph')
      .closest('.rounded-2xl') as HTMLElement;
    expect(modalB.querySelectorAll('input')[0].value).toBe('pat.from.key');
    expect(modalB.querySelectorAll('input')[1].value).toBe('DL-B');
    expect(modalB.querySelectorAll('textarea')[0].value).toBe('Why B only');
    expect(modalB.querySelectorAll('textarea')[1].value).toBe('## Why Reusable\nWhy B only');

    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByText('Promote Learning into Memory Graph')).not.toBeInTheDocument();

    upsertSpy.mockResolvedValueOnce({} as Awaited<ReturnType<typeof api.upsertMemory>>);
    fireEvent.click(screen.getAllByRole('button', { name: /Promote to Memory/ })[2]);
    const modalC = screen
      .getByText('Promote Learning into Memory Graph')
      .closest('.rounded-2xl') as HTMLElement;
    expect(modalC.querySelectorAll('input')[0].value).toBe('workspace.slug-c');
    expect(modalC.querySelectorAll('input')[1].value).toBe('Promoted Learning');
    fireEvent.click(screen.getByRole('button', { name: /Upsert Memory & Mark Promoted/ }));

    await waitFor(() => {
      expect(upsertSpy).toHaveBeenLastCalledWith(
        'workspace.slug-c',
        {
          title: 'Promoted Learning',
          description: '',
          body: '',
          source_learning_ids: ['l_c'],
          promote_learning_ids: ['l_c'],
        },
        'default'
      );
    });

    // P1-07 race test: switching Space mid-promote sends ONLY ONE atomic request bound to originSpace
    // and never leaks a second request or UI reload into the newly active space.
    let resolveRace!: (val: UpsertRes) => void;
    upsertSpy.mockImplementationOnce(
      () =>
        new Promise<UpsertRes>((res) => {
          resolveRace = res;
        })
    );
    fireEvent.click(screen.getAllByRole('button', { name: /Promote to Memory/ })[3]);
    fireEvent.click(screen.getByRole('button', { name: /Upsert Memory & Mark Promoted/ }));
    setActiveSpace('space-b');
    resolveRace({} as UpsertRes);
    await new Promise((r) => setTimeout(r, 0));
    expect(statusSpy).not.toHaveBeenCalled();
    expect(upsertSpy).toHaveBeenLastCalledWith(
      'workspace.promoted',
      expect.objectContaining({ promote_learning_ids: ['l_d'] }),
      'default'
    );
    setActiveSpace('default');

    fireEvent.click(screen.getAllByRole('button', { name: /Promote to Memory/ })[3]);
    const modalD = screen
      .getByText('Promote Learning into Memory Graph')
      .closest('.rounded-2xl') as HTMLElement;
    expect(modalD.querySelectorAll('input')[0].value).toBe('workspace.promoted');

    const headerRow = screen.getByText('Promote Learning into Memory Graph').parentElement!;
    fireEvent.click(within(headerRow).getByRole('button'));
    expect(screen.queryByText('Promote Learning into Memory Graph')).not.toBeInTheDocument();

    fireEvent.click(screen.getAllByRole('button', { name: /Promote to Memory/ })[3]);
    const backdrop = screen.getByText('Promote Learning into Memory Graph').closest('.fixed')!;
    fireEvent.click(backdrop);
    expect(screen.queryByText('Promote Learning into Memory Graph')).not.toBeInTheDocument();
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
});
