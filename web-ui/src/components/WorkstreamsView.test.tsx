import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { WorkstreamsView } from './WorkstreamsView';
import { api } from '../lib/api';
import * as clipboard from '../lib/clipboard';
import type { Workstream, WorkstreamSummary } from '../types';
import { makeSummary, makeWorkstream, makeRefMeta, makeRef, makeTodo, makeLearning, makeTimelineEvent, makeGraphNode } from '../test/workstreams/workstreamsFixtures';

describe('WorkstreamsView', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: [],
      domain_counts: {},
      nodes: [],
      edges: [],
    });
  });

  it('shows empty placeholder when list is empty and selects initialSlug when populated on refresh', async () => {
    const listSpy = vi.spyOn(api, 'listWorkstreams').mockResolvedValueOnce({ workstreams: [] });
    const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockResolvedValue({
      workstream: makeWorkstream({ id: 'ws-beta', slug: 'beta', title: 'Beta Stream' }),
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });

    const { rerender } = render(
      <WorkstreamsView refreshTick={0} showInstallHint onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledTimes(1);
    });
    expect(screen.getAllByText('Agent-First Workstreams').length).toBeGreaterThanOrEqual(1);
    expect(
      screen.getAllByText(/Workstreams are tracked automatically by your coding agents/i).length
    ).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText('chaosfold install').length).toBeGreaterThanOrEqual(1);
    expect(
      screen.queryByText(/Select a workstream to explore its goal/i)
    ).not.toBeInTheDocument();

    listSpy.mockResolvedValueOnce({
      workstreams: [
        makeSummary({ id: 'ws-alpha', slug: 'alpha', title: 'Alpha Stream' }),
        makeSummary({ id: 'ws-beta', slug: 'beta', title: 'Beta Stream' }),
      ],
    });

    const onSelectWs = vi.fn();
    rerender(
      <WorkstreamsView
        initialSlug="beta"
        initialMode="overview"
        refreshTick={1}
        onSelectWorkstream={onSelectWs}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledWith('beta');
      expect(screen.getByRole('heading', { name: 'Beta Stream' })).toBeInTheDocument();
    });
    expect(onSelectWs).toHaveBeenCalledWith('beta', 'overview');
  });

  it('filters by slug/title/goal, sorts by recent vs refs, handles graphOverview error, and switches selection', async () => {
    vi.spyOn(api, 'graphOverview').mockRejectedValueOnce(new Error('offline'));
    const summaries: WorkstreamSummary[] = [
      makeSummary({
        id: 'ws-alpha',
        slug: 'alpha-slug',
        title: 'Alpha Stream',
        goal: 'Alpha primary goal',
        updated_at: '2026-01-16T12:00:00Z',
        refs_count: 2,
        has_canvas: true,
        open_todos_count: 3,
      }),
      makeSummary({
        id: 'ws-beta',
        slug: 'beta-slug',
        title: 'Beta Stream',
        goal: '',
        updated_at: '2026-01-14T12:00:00Z',
        refs_count: 25,
        has_canvas: false,
        open_todos_count: 0,
      }),
      makeSummary({
        id: 'ws-gamma',
        slug: 'gamma-slug',
        title: 'UniqueGammaTitle',
        goal: 'SearchableGoalPhrase',
        updated_at: '2026-01-17T12:00:00Z',
        refs_count: 8,
        has_canvas: false,
        open_todos_count: 1,
      }),
    ];

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({ workstreams: summaries });
    const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream: makeWorkstream({
        id: `id-${slug}`,
        slug,
        title: slug === 'beta-slug' ? 'Beta Stream' : 'Alpha Stream',
        goal: slug === 'beta-slug' ? '' : 'Alpha primary goal',
        current_state: slug === 'beta-slug' ? '' : '# Notes\nDirect body text.',
      }),
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
    }));

    const { container } = render(
      <WorkstreamsView refreshTick={0} onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledWith('alpha-slug');
    });

    expect(screen.getByText('Workstreams (3)')).toBeInTheDocument();
    expect(screen.getByText('board')).toBeInTheDocument();
    expect(screen.getByText('3 todo')).toBeInTheDocument();
    expect(screen.getByText('beta-slug')).toBeInTheDocument();

    const getSidebarTitles = () =>
      Array.from(container.querySelectorAll('aside .space-y-1 button .font-semibold')).map(
        (el) => el.textContent
      );

    expect(getSidebarTitles()).toEqual(['UniqueGammaTitle', 'Alpha Stream', 'Beta Stream']);

    fireEvent.click(screen.getByRole('button', { name: 'Most references' }));
    expect(getSidebarTitles()).toEqual(['Beta Stream', 'UniqueGammaTitle', 'Alpha Stream']);

    fireEvent.click(screen.getByRole('button', { name: 'Recently updated' }));
    expect(getSidebarTitles()).toEqual(['UniqueGammaTitle', 'Alpha Stream', 'Beta Stream']);

    const filterInput = screen.getByPlaceholderText('Filter workstreams…');
    fireEvent.change(filterInput, { target: { value: 'beta-slug' } });
    expect(getSidebarTitles()).toEqual(['Beta Stream']);

    fireEvent.change(filterInput, { target: { value: 'UniqueGammaTitle' } });
    expect(getSidebarTitles()).toEqual(['UniqueGammaTitle']);

    fireEvent.change(filterInput, { target: { value: 'SearchableGoalPhrase' } });
    expect(getSidebarTitles()).toEqual(['UniqueGammaTitle']);

    fireEvent.change(filterInput, { target: { value: 'no-match-xyz' } });
    expect(screen.getByText('Workstreams (0)')).toBeInTheDocument();

    fireEvent.change(filterInput, { target: { value: '' } });

    // Select beta-slug (empty goal + empty current_state fallbacks)
    fireEvent.click(screen.getByText('Beta Stream').closest('button')!);
    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledWith('beta-slug');
      expect(screen.getByText(/No goal written yet/)).toBeInTheDocument();
      expect(screen.getByText(/No active state summary recorded yet/)).toBeInTheDocument();
    });
  });

  it('renders Goal, Linked Memories, Key Docs (top-level & fallback), Done/Doing/Next, Full State Doc toggle, and Iteration Timeline filters/sort/expand', async () => {
    const onOpenMemory = vi.fn();
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: ['alpha.architecture'],
      domain_counts: { alpha: 2, other: 1 },
      nodes: [
        makeGraphNode({
          id: 'm1',
          key: 'alpha.architecture',
          title: 'Alpha Platform Architecture',
          description: 'Core architecture for alpha-platform',
        }),
        makeGraphNode({
          id: 'm2',
          key: 'alpha.testing',
          title: 'Alpha Testing Guide',
          description: 'Alpha verification checklist',
        }),
        makeGraphNode({
          id: 'm4',
          key: 'alpha.ops',
          title: 'Alpha Ops Runbook',
          description: 'Alpha deployment operations',
        }),
        makeGraphNode({
          id: 'm5',
          key: 'alpha.perf',
          title: 'Alpha Latency Benchmarks',
          description: 'Alpha query latency notes',
        }),
        makeGraphNode({
          id: 'm3',
          key: 'unrelated.node',
          title: 'Unrelated Topic',
          description: 'Nothing in common',
        }),
      ],
      edges: [],
    });

    const wsFull = makeWorkstream({
      slug: 'alpha-platform',
      title: 'Alpha Platform',
      goal: 'Build alpha platform with full verification',
      current_state: '# Status\n\n- **Phase 4** live verified.\n- Ready for Phase 5.',
      decisions: ['Adopted embedded SQL engine'],
      blockers: ['Waiting on token'],
      next_steps: ['Launch Phase 5'],
      open_questions: ['Default sort order?'],
      touched_files: ['src/a.ts'],
    });
    const wsEmpty = makeWorkstream({
      slug: 'empty-ws',
      title: 'Empty WS',
      goal: 'Simple notes',
      current_state: '# Notes\nPlain summary line.',
      decisions: undefined,
      blockers: undefined,
      next_steps: undefined,
      open_questions: undefined,
      touched_files: undefined,
    });

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({ id: 'ws-1', slug: 'alpha-platform', title: 'Alpha Platform' }),
        makeSummary({ id: 'ws-2', slug: 'empty-ws', title: 'Empty WS' }),
      ],
    });
    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => {
      if (slug === 'empty-ws') {
        return {
          workstream: wsEmpty,
          refs_total: 1,
          refs_preview: [
            makeRefMeta({
              id: 'r-phase',
              name: 'phase1-notes.md',
              description: 'Phase 1 notes',
              created_at: '2026-01-14T00:00:00Z',
              updated_at: '',
            }),
          ],
          todos: [],
          learnings: [],
          learnings_total: 0,
          timeline: [],
        };
      }
      return {
        workstream: wsFull,
        refs_total: 2,
        refs_preview: [
          makeRefMeta({
            id: 'r-arch',
            name: 'core-architecture-design.md',
            description: 'Master architecture doc',
            updated_at: '2026-01-15T12:00:00Z',
          }),
          makeRefMeta({
            id: 'r-phase4',
            name: 'phase4-design.md',
            description: 'Phase 4 detailed spec',
            updated_at: '2026-01-17T06:00:00Z',
          }),
        ],
        todos: [
          makeTodo({ id: 't-prog', title: 'Active Task', status: 'in_progress' }),
          makeTodo({ id: 't-done', title: 'Done Task', status: 'done' }),
        ],
        learnings: [
          makeLearning({
            id: 'l-1',
            timestamp: '2026-01-16T10:00:00Z',
            summary: 'Always check binary previews',
            details: 'Use tabular decoder for Parquet.',
            why_reusable: 'Prevents UI corruption.',
            related_files: ['crates/data/src/lib.rs'],
            suggested_targets: ['alpha.testing'],
          }),
          makeLearning({
            id: 'l-2',
            timestamp: '2026-01-14T10:00:00Z',
            summary: '',
            external_dl_id: 'DL-FALLBACK-1',
            details: '',
            why_reusable: '',
            related_files: [],
            suggested_targets: [],
          }),
        ],
        learnings_total: 2,
        timeline: [
          makeTimelineEvent({
            id: 'ev-new',
            kind: 'milestone',
            timestamp: '2026-01-18T09:00:00Z',
            summary: 'Latest Milestone',
            details: 'Expanded milestone details.',
            commit_sha: 'abcdef1234',
            files: ['web-ui/src/App.tsx'],
          }),
          makeTimelineEvent({
            id: 'ev-old',
            kind: '',
            timestamp: '2026-01-13T09:00:00Z',
            summary: 'Initial Commit Milestone',
            details: '',
            commit_sha: '',
            files: [],
          }),
        ],
      };
    });
    vi.spyOn(api, 'listWorkstreamRefs').mockResolvedValue({
      refs: [makeRefMeta({ id: 'r-arch', name: 'core-architecture-design.md' })],
      total: 1,
    });
    const getRefSpy = vi.spyOn(api, 'getWorkstreamRef').mockResolvedValue({
      ref: makeRef({ id: 'r-arch', name: 'core-architecture-design.md', content_md: 'Arch Content' }),
    });

    render(<WorkstreamsView refreshTick={0} onOpenMemory={onOpenMemory} />);

    await waitFor(() => {
      expect(screen.getByText('Alpha Platform Architecture')).toBeInTheDocument();
    });

    // Goal card shows at most 3 linked memory pills + overflow dropdown for remaining linked memories
    fireEvent.click(screen.getByRole('button', { name: 'Alpha Platform Architecture' }));
    expect(onOpenMemory).toHaveBeenCalledWith('alpha.architecture');
    expect(screen.queryByRole('button', { name: 'Alpha Latency Benchmarks' })).not.toBeInTheDocument();
    const moreMemSelect = screen.getByLabelText('More linked memories');
    expect(moreMemSelect).toHaveDisplayValue('+1 more…');
    fireEvent.change(moreMemSelect, { target: { value: 'alpha.perf' } });
    expect(onOpenMemory).toHaveBeenCalledWith('alpha.perf');

    // Done / Doing / Next slots + in_progress todo + blockers + open questions
    expect(screen.getByText('Adopted embedded SQL engine')).toBeInTheDocument();
    expect(screen.getByText('Waiting on token')).toBeInTheDocument();
    expect(screen.getByText('Launch Phase 5')).toBeInTheDocument();
    expect(screen.getByText('Default sort order?')).toBeInTheDocument();
    expect(screen.getByText('In progress: Active Task')).toBeInTheDocument();

    // Expand and collapse Full Living State Doc (also shows touched files)
    fireEvent.click(screen.getByRole('button', { name: /Read Full State Doc/i }));
    expect(screen.getByText('Full Living State Document')).toBeInTheDocument();
    expect(screen.getByText('src/a.ts')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Collapse' }));
    expect(screen.queryByText('Full Living State Document')).not.toBeInTheDocument();

    // Iteration Timeline: default Latest First -> commit badge + expand/collapse details
    expect(screen.getByText('abcdef1')).toBeInTheDocument();
    expect(screen.getByText('DL-FALLBACK-1')).toBeInTheDocument();

    // Toggle sort: Latest First -> Oldest -> Latest -> Latest First
    const sortBtn = screen.getByRole('button', { name: /Latest First/i });
    fireEvent.click(sortBtn);
    expect(screen.getByRole('button', { name: /Oldest → Latest/i })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Oldest → Latest/i }));
    expect(screen.getByRole('button', { name: /Latest First/i })).toBeInTheDocument();

    // Expand milestone details + learning details (with whyReusable, files, suggested target)
    const detailBtns = screen.getAllByRole('button', { name: /Details/i });
    fireEvent.click(detailBtns[0]);
    expect(screen.getByText('Expanded milestone details.')).toBeInTheDocument();
    expect(screen.getByText('web-ui/src/App.tsx')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Hide/i }));
    expect(screen.queryByText('Expanded milestone details.')).not.toBeInTheDocument();

    // Filter to Learnings, expand learning, click target memory
    fireEvent.click(screen.getByRole('button', { name: 'Learnings' }));
    expect(screen.getByText('Always check binary previews')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Details/i }));
    expect(screen.getByText('Prevents UI corruption.')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'alpha.testing' }));
    expect(onOpenMemory).toHaveBeenCalledWith('alpha.testing');

    // Filter to Milestones, then Docs -> Read Document
    fireEvent.click(screen.getByRole('button', { name: 'Milestones' }));
    expect(screen.getByText('Latest Milestone')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Docs' }));
    fireEvent.click(screen.getAllByRole('button', { name: /Read Document →/i })[0]);
    await waitFor(() => {
      expect(getRefSpy).toHaveBeenCalled();
      expect(screen.getByText('Arch Content')).toBeInTheDocument();
    });

    // Switch back to Overview & Timeline, click Key Docs button inside Goal
    fireEvent.click(screen.getByRole('button', { name: /Overview & Timeline/i }));
    fireEvent.click(screen.getByRole('button', { name: /core-architecture-design\.md/i }));
    await waitFor(() => {
      expect(screen.getByText('Arch Content')).toBeInTheDocument();
    });

    // Switch to empty-ws to test empty fallbacks & pickGoalRefs non-top-level fallback & empty filter
    fireEvent.click(screen.getByText('Empty WS').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Empty WS' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Overview & Timeline/i }));
    expect(screen.getByText('No completed decisions recorded yet.')).toBeInTheDocument();
    expect(screen.getByText('No next steps recorded yet.')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Milestones' }));
    expect(screen.getByText('No iteration events match this filter yet.')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'All' }));
    expect(screen.getAllByText('phase1-notes.md').length).toBeGreaterThanOrEqual(1);
  });

  it('edits overview fields and markdown state via Edit Doc, supports cancel, and saves with expected_revision', async () => {
    const initialWs = makeWorkstream({
      slug: 'alpha',
      revision: 'rev-7',
      decisions: ['Dec 1'],
      next_steps: ['Step 1'],
      blockers: ['Block 1'],
      open_questions: ['Q 1'],
    });
    const updatedWs = makeWorkstream({
      slug: 'alpha',
      revision: 'rev-8',
      goal: 'Updated Goal',
      current_state: '# Status\nUpdated State Body',
      decisions: ['Dec A', 'Dec B'],
      next_steps: ['Step A'],
      blockers: ['Block A'],
      open_questions: ['Q A'],
    });

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [makeSummary({ slug: 'alpha' })],
    });
    const detailSpy = vi
      .spyOn(api, 'getWorkstreamDetail')
      .mockResolvedValueOnce({
        workstream: initialWs,
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings: [],
        learnings_total: 0,
        timeline: [],
      })
      .mockResolvedValueOnce({
        workstream: updatedWs,
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings: [],
        learnings_total: 0,
        timeline: [],
      });
    const manageSpy = vi.spyOn(api, 'manageWorkstream').mockResolvedValue({
      workstream: updatedWs,
    });

    render(<WorkstreamsView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Edit Doc/i })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    expect(screen.getByPlaceholderText('Workstream goal')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByPlaceholderText('Workstream goal')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.change(screen.getByPlaceholderText('Workstream goal'), {
      target: { value: 'Updated Goal' },
    });

    const textareas = screen.getAllByRole('textbox');
    // Order: sidebar search (0), goal input (1), decisions (2), nextSteps (3), blockers (4), openQuestions (5), state (6)
    fireEvent.change(textareas[2], { target: { value: '  Dec A  \n\n Dec B ' } });
    fireEvent.change(textareas[3], { target: { value: 'Step A\n   ' } });
    fireEvent.change(textareas[4], { target: { value: 'Block A' } });
    fireEvent.change(textareas[5], { target: { value: 'Q A' } });
    fireEvent.change(textareas[6], { target: { value: '# Status\nUpdated State Body' } });

    fireEvent.click(screen.getByRole('button', { name: /Save/i }));

    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'alpha',
        goal: 'Updated Goal',
        current_state: '# Status\nUpdated State Body',
        decisions: ['Dec A', 'Dec B'],
        blockers: ['Block A'],
        next_steps: ['Step A'],
        open_questions: ['Q A'],
        expected_revision: 'rev-7',
      });
    });
    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledTimes(2);
      expect(screen.getByText('Updated State Body')).toBeInTheDocument();
    });
  });

  it('omits manual + New workstream creation button in Agent-First sidebar', async () => {
    const initialList = [makeSummary({ slug: 'alpha', title: 'Alpha Stream' })];
    const listSpy = vi.spyOn(api, 'listWorkstreams').mockResolvedValue({ workstreams: initialList });
    vi.spyOn(api, 'getWorkstreamDetail').mockResolvedValue({
      workstream: makeWorkstream({ id: 'id-alpha', slug: 'alpha', title: 'Alpha Stream' }),
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });

    render(<WorkstreamsView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledTimes(1);
    });
    expect(screen.getByText('Workstreams (1)')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /New/i })).not.toBeInTheDocument();
    expect(screen.queryByText('Create New Workstream')).not.toBeInTheDocument();
  });

  it('shows error alert with Retry instead of zero-state onboarding when listWorkstreams fails', async () => {
    const listSpy = vi
      .spyOn(api, 'listWorkstreams')
      .mockRejectedValueOnce(new Error('list 503'))
      .mockResolvedValueOnce({ workstreams: [] });

    render(<WorkstreamsView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getAllByRole('alert').some((el) => el.textContent?.includes('list 503'))).toBe(
        true
      );
    });
    expect(screen.queryByText('Agent-First Workstreams')).not.toBeInTheDocument();

    fireEvent.click(screen.getAllByRole('button', { name: 'Retry' })[0]);
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledTimes(2);
      expect(screen.getAllByText('Agent-First Workstreams').length).toBeGreaterThanOrEqual(1);
    });
  });

  it('surfaces error alert + guarded Retry when scope reconciliation fails and shares clipboard lock across responsive onboarding cards', async () => {
    let resolveRetryList!: (v: { workstreams: WorkstreamSummary[] }) => void;
    let resolveCopy!: (ok: boolean) => void;
    const listSpy = vi
      .spyOn(api, 'listWorkstreams')
      .mockResolvedValueOnce({ workstreams: [makeSummary({ slug: 'alpha', title: 'Alpha Stream' })] })
      .mockRejectedValueOnce(new Error('scope list 503'))
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveRetryList = res;
          })
      );
    vi.spyOn(api, 'getWorkstreamDetail').mockResolvedValue({
      workstream: makeWorkstream({ id: 'id-alpha', slug: 'alpha', title: 'Alpha Stream' }),
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });
    const copySpy = vi.spyOn(clipboard, 'copyTextWithFallback').mockImplementationOnce(
      () =>
        new Promise<boolean>((res) => {
          resolveCopy = res;
        })
    );

    const { rerender } = render(
      <WorkstreamsView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Alpha Stream' })).toBeInTheDocument();
    });

    // Bump scopeGen with a failing listWorkstreams -> MUST show error alerts + Retry (NOT stuck Loading workstreams…)
    rerender(<WorkstreamsView refreshTick={0} scopeGen={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(
        screen.getAllByRole('alert').filter((el) => el.textContent?.includes('scope list 503')).length
      ).toBeGreaterThanOrEqual(2);
    });
    expect(screen.queryByText('Loading workstreams…')).not.toBeInTheDocument();

    // Double-clicking Retry while in flight MUST issue only one list request and disable Retry buttons
    const retryBtns = screen.getAllByRole('button', { name: 'Retry' });
    fireEvent.click(retryBtns[0]);
    fireEvent.click(retryBtns[0]);
    expect(listSpy).toHaveBeenCalledTimes(3);
    expect(screen.getAllByRole('button', { name: 'Retrying…' }).every((b) => (b as HTMLButtonElement).disabled)).toBe(true);

    resolveRetryList({ workstreams: [] });
    await waitFor(() => {
      expect(screen.getAllByRole('button', { name: /Copy agent prompt/i }).length).toBeGreaterThanOrEqual(2);
    });

    // Clicking Copy on one responsive onboarding card MUST disable all onboarding Copy buttons via shared lock
    const copyBtns = screen.getAllByRole('button', { name: /Copy agent prompt/i });
    fireEvent.click(copyBtns[0]);
    fireEvent.click(copyBtns[1]);
    expect(copySpy).toHaveBeenCalledTimes(1);
    expect(screen.getAllByRole('button', { name: /Copy agent prompt/i }).every((b) => (b as HTMLButtonElement).disabled)).toBe(true);

    resolveCopy(true);
    await waitFor(() => {
      expect(screen.getAllByRole('button', { name: /Copied prompt/i }).length).toBeGreaterThanOrEqual(2);
    });
  });

  it('releases listRetrying immediately when an SSE refreshTick supersedes an in-flight Retry', async () => {
    let resolveStalledRetry!: (v: { workstreams: WorkstreamSummary[] }) => void;
    vi.spyOn(api, 'listWorkstreams')
      .mockRejectedValueOnce(new Error('list 503'))
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveStalledRetry = res;
          })
      )
      .mockResolvedValueOnce({ workstreams: [] });

    const { rerender } = render(
      <WorkstreamsView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getAllByRole('button', { name: 'Retry' }).length).toBeGreaterThanOrEqual(1);
    });

    // Click Retry -> starts stalled request #2
    fireEvent.click(screen.getAllByRole('button', { name: 'Retry' })[0]);
    expect(screen.getAllByRole('button', { name: 'Retrying…' }).length).toBeGreaterThanOrEqual(1);

    // SSE refreshTick=1 supersedes stalled Retry and resolves with empty list -> MUST render onboarding, NOT hang on Loading workstreams…
    rerender(<WorkstreamsView refreshTick={1} scopeGen={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getAllByText('Agent-First Workstreams').length).toBeGreaterThanOrEqual(1);
    });
    expect(screen.queryByText('Loading workstreams…')).not.toBeInTheDocument();

    // Settling the superseded Retry later MUST NOT break the current view
    resolveStalledRetry({ workstreams: [] });
  });
});
