import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, act } from '@testing-library/react';
import { MemoryStudioView } from './MemoryStudioView';
import { api } from '../lib/api';
import type {
  FreshnessAssessment,
  GraphOverviewResponse,
  LocateResponse,
  NavigateNodeView,
  NavigateResponse,
} from '../types';
import {
  makeFreshness,
  makeLocateHit,
  makeLocateResponse,
  makeNavigateResponse,
  makeNavNode,
  makeOverview,
  makeOverviewNode,
} from '../test/appMemory/memoryFixtures';

describe('MemoryStudioView', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: { inbox: 0 },
    });
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('walks the memory graph: loading, freshness advisories, load_next truncation, hop expand, breadcrumbs, reset, full details, and refreshTick', async () => {
    let resolveInitNav!: (val: NavigateResponse) => void;
    let resolveOverview!: (val: GraphOverviewResponse) => void;

    const navSpy = vi.spyOn(api, 'navigate').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveInitNav = res;
        })
    );
    const overviewSpy = vi.spyOn(api, 'graphOverview').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveOverview = res;
        })
    );

    const onOpenMemory = vi.fn();
    const onOpenInbox = vi.fn();
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 4,
      status_counts: { inbox: 4 },
    });
    const { rerender } = render(
      <MemoryStudioView
        initialMode="navigate"
        refreshTick={0}
        onOpenMemory={onOpenMemory}
        onOpenInbox={onOpenInbox}
      />
    );
    await waitFor(() =>
      expect(screen.getByRole('button', { name: /Inbox \(4\)/ })).toBeInTheDocument()
    );
    fireEvent.click(screen.getByRole('button', { name: /Inbox \(4\)/ }));
    expect(onOpenInbox).toHaveBeenCalledTimes(1);

    expect(screen.getByText('Traversing memory graph…')).toBeInTheDocument();
    expect(screen.getByText(/0 init roots · 0 memories · 0 typed edges/)).toBeInTheDocument();

    const rootNode = makeNavNode({
      key: 'root.alpha',
      title: 'Root Alpha',
      is_init: true,
      activation_score: 1.42,
      citation_days: 5,
      freshness: makeFreshness({
        profile: 'conceptual',
        freshness: 'fresh',
        use_posture: 'normal',
        guidance: 'Should stay hidden for fresh normal nodes',
      }),
      load_next: ['c1', 'c2', 'c3', 'c4', 'c5', 'c6', 'c7'],
      folded_cold_count: 5,
      superseded_by: ['root.alpha.v2'],
    });
    const staleNode = makeNavNode({
      id: 'n_2',
      key: 'node.stale',
      title: 'Stale Node',
      is_init: false,
      superseded_by: [],
      freshness: makeFreshness({
        profile: 'volatile',
        freshness: 'stale',
        use_posture: 'normal',
        guidance: 'Verify before relying on this node.',
      }),
      load_next: [],
    });
    const skepticalNode = makeNavNode({
      id: 'n_3',
      key: 'node.skeptical',
      title: 'Skeptical Node',
      is_init: false,
      freshness: makeFreshness({
        profile: 'workflow',
        freshness: 'contextual',
        use_posture: 'skeptical',
        guidance: '',
      }),
      load_next: [],
    });
    const missingFreshnessNode = makeNavNode({
      id: 'n_4',
      key: 'node.nofresh',
      title: 'No Freshness Node',
      is_init: false,
      freshness: undefined as unknown as FreshnessAssessment,
      load_next: [],
    });

    resolveOverview(makeOverview([makeOverviewNode({ key: 'root.alpha' })]));
    resolveInitNav(
      makeNavigateResponse({
        trace_id: 'tr_walk_1',
        nodes: [rootNode, staleNode, skepticalNode, missingFreshnessNode],
        next_hint: 'Select a child to drill deeper.',
      })
    );

    await waitFor(() => {
      expect(screen.getByText('Root Alpha')).toBeInTheDocument();
    });

    expect(screen.getByText('tr_walk_1')).toBeInTheDocument();
    expect(screen.getByText('act:1.42 · 5d')).toBeInTheDocument();
    expect(screen.getByText('Freshness Advisories')).toBeInTheDocument();
    expect(
      screen.getByText('node.stale: Verify before relying on this node.')
    ).toBeInTheDocument();
    expect(screen.getByText('node.skeptical: workflow (contextual)')).toBeInTheDocument();
    expect(screen.getByText('Verify before relying on this node.')).toBeInTheDocument();
    expect(screen.queryByText('Should stay hidden for fresh normal nodes')).not.toBeInTheDocument();
    expect(screen.getByText('workflow · fresh')).toBeInTheDocument();
    expect(screen.getByText('Select a child to drill deeper.')).toBeInTheDocument();
    expect(screen.getByText('+1 more')).toBeInTheDocument();
    expect(screen.getByText('+5 cold folded')).toBeInTheDocument();
    expect(screen.getByText('superseded → root.alpha.v2')).toBeInTheDocument();

    fireEvent.click(screen.getAllByRole('button', { name: /Full Details/i })[0]);
    expect(onOpenMemory).toHaveBeenCalledWith('root.alpha');

    navSpy.mockResolvedValueOnce(
      makeNavigateResponse({
        trace_id: 'tr_walk_1',
        nodes: [makeNavNode({ key: 'c1', title: 'Child One', load_next: ['c1.leaf'] })],
        next_hint: '',
      })
    );
    fireEvent.click(screen.getByRole('button', { name: /^c1$/ }));
    await waitFor(() => {
      expect(screen.getByText('Child One')).toBeInTheDocument();
    });
    expect(navSpy).toHaveBeenLastCalledWith({
      start_ids: ['c1'],
      depth: 1,
      trace_id: 'tr_walk_1',
    });

    navSpy.mockResolvedValueOnce(
      makeNavigateResponse({
        trace_id: 'tr_walk_1',
        nodes: null as unknown as NavigateNodeView[],
        next_hint: '',
      })
    );
    fireEvent.click(screen.getByRole('button', { name: /Expand \(1\)/ }));
    await waitFor(() => {
      expect(navSpy).toHaveBeenCalledTimes(3);
    });

    navSpy.mockResolvedValueOnce(
      makeNavigateResponse({
        trace_id: 'tr_walk_1',
        nodes: [rootNode],
      })
    );
    fireEvent.click(screen.getByRole('button', { name: 'init_set (roots)' }));
    await waitFor(() => {
      expect(screen.getByText('Root Alpha')).toBeInTheDocument();
    });

    const hopNode = makeNavNode({ key: 'c1', title: 'Child One', load_next: ['c1.leaf'] });
    navSpy.mockResolvedValueOnce(
      makeNavigateResponse({
        trace_id: 'tr_walk_hop',
        nodes: [hopNode],
      })
    );
    fireEvent.click(screen.getByRole('button', { name: /^c1$/ }));
    await waitFor(() => {
      expect(screen.getByText('Child One')).toBeInTheDocument();
    });
    navSpy.mockResolvedValueOnce(
      makeNavigateResponse({
        trace_id: 'tr_walk_hop_sse',
        nodes: [hopNode],
      })
    );
    overviewSpy.mockResolvedValueOnce(makeOverview([]));
    rerender(
      <MemoryStudioView initialMode="navigate" refreshTick={1} onOpenMemory={onOpenMemory} />
    );
    await waitFor(() => {
      expect(screen.getByText('tr_walk_hop_sse')).toBeInTheDocument();
    });
    expect(navSpy).toHaveBeenLastCalledWith({
      start_ids: ['c1'],
      depth: 1,
      trace_id: 'tr_walk_hop',
    });
    expect(screen.getAllByRole('button', { name: 'c1' }).length).toBeGreaterThanOrEqual(1);

    navSpy.mockResolvedValueOnce(
      makeNavigateResponse({
        trace_id: 'tr_walk_2',
        nodes: [rootNode],
      })
    );
    fireEvent.click(screen.getByRole('button', { name: /Reset/ }));
    await waitFor(() => {
      expect(screen.getByText('tr_walk_2')).toBeInTheDocument();
    });
    expect(navSpy).toHaveBeenLastCalledWith({
      start_ids: [],
      depth: 0,
      trace_id: undefined,
    });

    navSpy.mockResolvedValueOnce(makeNavigateResponse({ trace_id: 'tr_walk_3' }));
    overviewSpy.mockResolvedValueOnce(makeOverview([]));
    rerender(
      <MemoryStudioView initialMode="navigate" refreshTick={2} onOpenMemory={onOpenMemory} />
    );
    await waitFor(() => {
      expect(screen.getByText('tr_walk_3')).toBeInTheDocument();
    });
  });

  it('handles feedback (helpful, missed, stale), guards null traceId, and dismisses feedback toast after 3500ms', async () => {
    vi.useFakeTimers();

    let resolveNav!: (val: NavigateResponse) => void;
    const navSpy = vi
      .spyOn(api, 'navigate')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveNav = res;
          })
      )
      .mockResolvedValueOnce(makeNavigateResponse({ trace_id: 'tr_fb' }));
    vi.spyOn(api, 'graphOverview').mockResolvedValueOnce(makeOverview([]));
    const fbSpy = vi
      .spyOn(api, 'memoryFeedback')
      .mockResolvedValueOnce({ ok: true, trace_id: 'tr_fb', next_hint: 'Logged helpful' })
      .mockResolvedValueOnce({ ok: true, trace_id: 'tr_fb', next_hint: 'Logged missed' })
      .mockResolvedValueOnce({ ok: true, trace_id: 'tr_fb', next_hint: 'Logged stale' });

    render(<MemoryStudioView initialMode="navigate" refreshTick={0} onOpenMemory={vi.fn()} />);

    fireEvent.click(screen.getByRole('button', { name: /Helpful/i }));
    expect(fbSpy).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole('button', { name: 'init_set (roots)' }));
    expect(navSpy).toHaveBeenLastCalledWith({
      start_ids: [],
      depth: 0,
      trace_id: undefined,
    });

    await act(async () => {
      resolveNav(makeNavigateResponse({ trace_id: 'tr_fb' }));
      await Promise.resolve();
      await Promise.resolve();
    });

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: /Helpful/i }));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(screen.getByText('helpful: Logged helpful')).toBeInTheDocument();
    expect(fbSpy).toHaveBeenLastCalledWith({
      trace_id: 'tr_fb',
      outcome: 'helpful',
      notes: 'Logged from Memory Studio (init_set (roots))',
    });

    act(() => {
      vi.advanceTimersByTime(3500);
    });
    expect(screen.queryByText('helpful: Logged helpful')).not.toBeInTheDocument();

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: /Missed/i }));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(screen.getByText('missed: Logged missed')).toBeInTheDocument();

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: /Stale/i }));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(screen.getByText('stale: Logged stale')).toBeInTheDocument();
  });

  it('renders multi-parent reverse_load_next chips in Graph-First Walk, walks upward without breadcrumb ping-pong cycles, and survives SSE refreshTick', async () => {
    const sharedLeaf = makeNavNode({
      id: 'n_shared',
      key: 'leaf.shared',
      title: 'Multi-Parent Shared Leaf',
      layer: 'detailed',
      is_init: false,
      load_next: [],
      reverse_load_next: ['router.alpha', 'router.beta'],
    });
    const routerAlpha = makeNavNode({
      id: 'n_alpha',
      key: 'router.alpha',
      title: 'Router Alpha',
      layer: 'abstract',
      is_init: true,
      load_next: ['leaf.shared'],
      reverse_load_next: [],
    });

    const navSpy = vi
      .spyOn(api, 'navigate')
      .mockResolvedValueOnce(
        makeNavigateResponse({
          trace_id: 'tr_mp_init',
          nodes: [makeNavNode({ key: 'router.other', load_next: ['leaf.shared'] })],
        })
      )
      .mockResolvedValueOnce(
        makeNavigateResponse({
          trace_id: 'tr_mp_leaf',
          nodes: [sharedLeaf],
        })
      )
      .mockResolvedValueOnce(
        makeNavigateResponse({
          trace_id: 'tr_mp_up_reset',
          nodes: [routerAlpha, sharedLeaf],
        })
      )
      .mockResolvedValueOnce(
        makeNavigateResponse({
          trace_id: 'tr_mp_down',
          nodes: [sharedLeaf],
        })
      )
      .mockResolvedValueOnce(
        makeNavigateResponse({
          trace_id: 'tr_mp_up_trunc',
          nodes: [routerAlpha, sharedLeaf],
        })
      )
      .mockResolvedValueOnce(
        makeNavigateResponse({
          trace_id: 'tr_mp_sse',
          nodes: [routerAlpha, sharedLeaf],
        })
      );
    const overviewSpy = vi.spyOn(api, 'graphOverview').mockResolvedValue(makeOverview([]));

    const { rerender } = render(
      <MemoryStudioView initialMode="navigate" refreshTick={0} onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /^leaf\.shared$/ })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /^leaf\.shared$/ }));
    await waitFor(() => {
      expect(screen.getByText('Multi-Parent Shared Leaf')).toBeInTheDocument();
    });
    expect(screen.getByText('parents (2)')).toBeInTheDocument();
    expect(screen.getByTitle('Walk upward to parent router.alpha')).toBeInTheDocument();
    expect(screen.getByTitle('Walk upward to parent router.beta')).toBeInTheDocument();

    fireEvent.click(screen.getByTitle('Walk upward to parent router.alpha'));
    await waitFor(() => {
      expect(screen.getByText('Router Alpha')).toBeInTheDocument();
    });
    expect(navSpy).toHaveBeenLastCalledWith({
      start_ids: ['router.alpha'],
      depth: 1,
      trace_id: undefined,
    });

    fireEvent.click(screen.getByRole('button', { name: /^leaf\.shared$/ }));
    await waitFor(() => {
      expect(screen.getByText('tr_mp_down')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTitle('Walk upward to parent router.alpha'));
    await waitFor(() => {
      expect(screen.getByText('tr_mp_up_trunc')).toBeInTheDocument();
    });
    expect(navSpy).toHaveBeenLastCalledWith({
      start_ids: ['router.alpha'],
      depth: 1,
      trace_id: 'tr_mp_down',
    });
    expect(screen.getAllByRole('button', { name: 'leaf.shared' }).length).toBe(1);
    expect(screen.getAllByRole('button', { name: 'router.alpha' }).length).toBe(2);

    overviewSpy.mockResolvedValueOnce(makeOverview([]));
    rerender(<MemoryStudioView initialMode="navigate" refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('tr_mp_sse')).toBeInTheDocument();
    });
    expect(navSpy).toHaveBeenLastCalledWith({
      start_ids: ['router.alpha'],
      depth: 1,
      trace_id: 'tr_mp_up_trunc',
    });
  });

  it('ignores out-of-order stale navigate and locate responses', async () => {
    let resolveStaleNav!: (v: NavigateResponse) => void;
    vi.spyOn(api, 'navigate')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveStaleNav = res;
          })
      )
      .mockResolvedValueOnce(makeNavigateResponse({ trace_id: 'tr_nav_fresh' }));
    vi.spyOn(api, 'graphOverview').mockResolvedValue(makeOverview([]));
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: {},
    });

    let resolveStaleLoc!: (v: LocateResponse) => void;
    vi.spyOn(api, 'locate')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveStaleLoc = res;
          })
      )
      .mockResolvedValueOnce(
        makeLocateResponse({
          trace_id: 'tr_loc_fresh',
          hits: [makeLocateHit({ title: 'Fresh Locate Hit' })],
        })
      );

    const { rerender } = render(
      <MemoryStudioView initialMode="navigate" refreshTick={0} onOpenMemory={vi.fn()} />
    );
    rerender(<MemoryStudioView initialMode="navigate" refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByText('tr_nav_fresh')).toBeInTheDocument());
    resolveStaleNav(makeNavigateResponse({ trace_id: 'tr_nav_stale' }));
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.getByText('tr_nav_fresh')).toBeInTheDocument();
    expect(screen.queryByText('tr_nav_stale')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /White-Box Search Lab/i }));
    fireEvent.click(screen.getByRole('button', { name: 'Locate' }));
    fireEvent.click(screen.getByRole('button', { name: 'memories' }));
    await waitFor(() => expect(screen.getByText('Fresh Locate Hit')).toBeInTheDocument());
    resolveStaleLoc(
      makeLocateResponse({
        trace_id: 'tr_loc_stale',
        hits: [makeLocateHit({ title: 'Stale Locate Hit' })],
      })
    );
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.getByText('Fresh Locate Hit')).toBeInTheDocument();
    expect(screen.queryByText('Stale Locate Hit')).not.toBeInTheDocument();
  });

  it('background SSE refresh never cancels an in-flight user foreground graph walk', async () => {
    let resolveChildWalk!: (v: NavigateResponse) => void;
    const navSpy = vi
      .spyOn(api, 'navigate')
      .mockResolvedValueOnce(
        makeNavigateResponse({
          trace_id: 'tr_root',
          nodes: [
            makeNavNode({
              id: 'n_root',
              key: 'root.router',
              title: 'Root Router',
              load_next: ['child.target'],
            }),
          ],
        })
      )
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveChildWalk = res;
          })
      );
    vi.spyOn(api, 'graphOverview').mockResolvedValue(makeOverview([]));
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: {},
    });

    const { rerender } = render(
      <MemoryStudioView initialMode="navigate" refreshTick={0} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => expect(screen.getByText('Root Router')).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: /child\.target/i }));
    expect(navSpy).toHaveBeenCalledTimes(2);

    rerender(<MemoryStudioView initialMode="navigate" refreshTick={1} onOpenMemory={vi.fn()} />);
    expect(navSpy).toHaveBeenCalledTimes(2);

    resolveChildWalk(
      makeNavigateResponse({
        trace_id: 'tr_child',
        nodes: [
          makeNavNode({
            id: 'n_child',
            key: 'child.target',
            title: 'Child Target Node',
          }),
        ],
      })
    );
    await waitFor(() => expect(screen.getByText('Child Target Node')).toBeInTheDocument());
  });

  it('clears local locate query, secondary filters, and hits on map or empty-locate Back transitions and restores on Forward', async () => {
    vi.spyOn(api, 'navigate').mockResolvedValue(makeNavigateResponse());
    vi.spyOn(api, 'graphOverview').mockResolvedValue(makeOverview([]));
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: {},
    });
    const locateSpy = vi.spyOn(api, 'locate').mockResolvedValue(
      makeLocateResponse({
        trace_id: 'tr_reset_1',
        hits: [makeLocateHit({ title: 'Raft Consensus Hit' })],
      })
    );
    const onQueryChange = vi.fn();

    const { rerender } = render(
      <MemoryStudioView
        initialMode="locate"
        initialQuery="raft"
        searchNonce={1}
        refreshTick={0}
        onQueryChange={onQueryChange}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByText('Raft Consensus Hit')).toBeInTheDocument());
    expect(locateSpy).toHaveBeenCalledTimes(1);

    // Enter a secondary related_file filter before resetting
    fireEvent.change(screen.getByPlaceholderText('Exact related_file filter…'), {
      target: { value: 'crates/store/src/wal.rs' },
    });

    // Browser Back from ?tab=memory&memMode=locate&q=raft -> ?tab=memory&memMode=locate (empty q) MUST clear hits & secondary filters!
    rerender(
      <MemoryStudioView
        initialMode="locate"
        initialQuery=""
        searchNonce={1}
        refreshTick={0}
        onQueryChange={onQueryChange}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.queryByText('Raft Consensus Hit')).not.toBeInTheDocument());
    const locateInput = screen.getByPlaceholderText(/Search memories, todos/i) as HTMLInputElement;
    expect(locateInput.value).toBe('');
    expect(
      (screen.getByPlaceholderText('Exact related_file filter…') as HTMLInputElement).value
    ).toBe('');

    // SSE refreshTick after empty-locate Back MUST NOT replay stale 'raft' search
    rerender(
      <MemoryStudioView
        initialMode="locate"
        initialQuery=""
        searchNonce={1}
        refreshTick={1}
        onQueryChange={onQueryChange}
        onOpenMemory={vi.fn()}
      />
    );
    expect(locateSpy).toHaveBeenCalledTimes(1);

    // Browser Forward restores initialMode -> 'locate', initialQuery -> 'raft' without stale file filter
    rerender(
      <MemoryStudioView
        initialMode="locate"
        initialQuery="raft"
        searchNonce={1}
        refreshTick={1}
        onQueryChange={onQueryChange}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByText('Raft Consensus Hit')).toBeInTheDocument());
    expect(locateInput.value).toBe('raft');
    expect(locateSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({ query: 'raft', file: undefined })
    );

    // Simultaneous scopeGen + initialQuery transition while secondary filter is populated MUST NOT leak Scope 0's file filter into Scope 1
    fireEvent.change(screen.getByPlaceholderText('Exact related_file filter…'), {
      target: { value: 'crates/store/src/scope0.rs' },
    });
    rerender(
      <MemoryStudioView
        initialMode="locate"
        initialQuery="wal"
        searchNonce={1}
        refreshTick={1}
        scopeGen={1}
        onQueryChange={onQueryChange}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() =>
      expect(locateSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({ query: 'wal', file: undefined, scopes: ['all'] })
      )
    );
    // Subsequent SSE refreshTick in Scope 1 replays clean params (no hidden Scope 0 file filter)
    const callsBeforeSse = locateSpy.mock.calls.length;
    rerender(
      <MemoryStudioView
        initialMode="locate"
        initialQuery="wal"
        searchNonce={1}
        refreshTick={2}
        scopeGen={1}
        onQueryChange={onQueryChange}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => expect(locateSpy.mock.calls.length).toBeGreaterThan(callsBeforeSse));
    expect(locateSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({ query: 'wal', file: undefined, scopes: ['all'] })
    );

    // Top-nav Memory click resets initialMode -> 'map' and initialQuery -> ''; Back through map('wal') -> locate('wal') restores query
    rerender(
      <MemoryStudioView
        initialMode="map"
        initialQuery=""
        searchNonce={1}
        refreshTick={2}
        scopeGen={1}
        onQueryChange={onQueryChange}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.queryByText('Raft Consensus Hit')).not.toBeInTheDocument());
    rerender(
      <MemoryStudioView
        initialMode="map"
        initialQuery="wal"
        searchNonce={1}
        refreshTick={2}
        scopeGen={1}
        onQueryChange={onQueryChange}
        onOpenMemory={vi.fn()}
      />
    );
    rerender(
      <MemoryStudioView
        initialMode="locate"
        initialQuery="wal"
        searchNonce={1}
        refreshTick={2}
        scopeGen={1}
        onQueryChange={onQueryChange}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByText('Raft Consensus Hit')).toBeInTheDocument());
    expect((screen.getByPlaceholderText(/Search memories, todos/i) as HTMLInputElement).value).toBe('wal');
  });
});
