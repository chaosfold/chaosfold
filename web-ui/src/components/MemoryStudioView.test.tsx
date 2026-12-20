import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, act } from '@testing-library/react';
import { MemoryStudioView } from './MemoryStudioView';
import { api } from '../lib/api';
import type {
  CrossEntityHit,
  FreshnessAssessment,
  GraphOverviewEdge,
  GraphOverviewNode,
  GraphOverviewResponse,
  LocateHit,
  LocateResponse,
  NavigateNodeView,
  NavigateResponse,
} from '../types';

function makeFreshness(overrides: Partial<FreshnessAssessment> = {}): FreshnessAssessment {
  return {
    profile: 'workflow',
    window: '7d',
    age_hours: 2,
    freshness: 'fresh',
    use_posture: 'normal',
    guidance: '',
    ...overrides,
  };
}

function makeNavNode(overrides: Partial<NavigateNodeView> = {}): NavigateNodeView {
  return {
    id: 'n_1',
    key: 'alpha-service.root',
    title: 'Alpha Service Root',
    layer: 'abstract',
    status: 'active',
    is_init: true,
    depth: 0,
    freshness: makeFreshness(),
    description: 'Entry root for ops workflows.',
    pattern_key: 'ops.root',
    load_next: ['alpha-service.child1'],
    reverse_load_next: [],
    related: ['workspace.guide'],
    linked_assets: ['asset://metrics-series'],
    linked_skills: ['alpha-service'],
    aliases: ['metrics-entry'],
    ...overrides,
  };
}

function makeNavigateResponse(overrides: Partial<NavigateResponse> = {}): NavigateResponse {
  return {
    trace_id: 'tr_001',
    mode: 'init',
    depth: 0,
    missing_start_ids: [],
    nodes: [makeNavNode()],
    next_hint: 'Choose a memory card to expand.',
    ...overrides,
  };
}

function makeOverviewNode(overrides: Partial<GraphOverviewNode> = {}): GraphOverviewNode {
  return {
    id: 'ov_1',
    key: 'alpha-service.root',
    title: 'Alpha Service Root',
    domain: 'alpha-service',
    layer: 'abstract',
    status: 'active',
    is_init: true,
    freshness_profile: 'conceptual',
    description: 'Overview description',
    pattern_key: '',
    last_updated_at: '2026-01-16T00:00:00Z',
    load_next_count: 2,
    related_count: 1,
    degree: 3,
    linked_assets_count: 1,
    linked_skills_count: 0,
    aliases: [],
    ...overrides,
  };
}

function makeOverview(
  nodes: GraphOverviewNode[],
  edges: GraphOverviewEdge[] = []
): GraphOverviewResponse {
  const domain_counts: Record<string, number> = {};
  const init_keys: string[] = [];
  for (const n of nodes) {
    domain_counts[n.domain] = (domain_counts[n.domain] ?? 0) + 1;
    if (n.is_init) init_keys.push(n.key);
  }
  return { init_keys, domain_counts, nodes, edges };
}

function makeLocateHit(overrides: Partial<LocateHit> = {}): LocateHit {
  return {
    id: 'hit_1',
    key: 'ops.svc1001.rollup',
    title: 'Service Rollup Rule',
    layer: 'detailed',
    status: 'active',
    score: 12.5,
    match_reasons: ['alias_exact', 'fts_title'],
    freshness: makeFreshness(),
    description: 'Use mode="rollup" for SVC.1001 latency telemetry.',
    pattern_key: 'ops.rollup.svc1001',
    parents: ['alpha-service.root'],
    load_next: ['ops.metricsapi.auth', 'ops.parquet.cache'],
    linked_assets: [],
    linked_skills: [],
    ...overrides,
  };
}

function makeCrossEntity(overrides: Partial<CrossEntityHit> = {}): CrossEntityHit {
  return {
    entity_type: 'workstream',
    id: 'ws_1',
    title: 'Simulation Migration',
    subtitle: 'active workstream',
    workstream_slug: 'simulation-migration',
    workstream_id: 'ws_1',
    snippet: 'Migrated SVC.1001 loader to MetricsApi.',
    score: 8.2,
    timestamp: '2026-01-16T00:00:00Z',
    ...overrides,
  };
}

function makeLocateResponse(overrides: Partial<LocateResponse> = {}): LocateResponse {
  return {
    trace_id: 'tr_loc_1',
    hits: [makeLocateHit()],
    related_evidence: [],
    diagnostics: {
      parsed_terms: ['cache', 'SVC.1001'],
      term_doc_freq: { cache: 4, 'SVC.1001': 2 },
      fallback_used: false,
      hint: '',
    },
    ...overrides,
  };
}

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

    const navSpy = vi
      .spyOn(api, 'navigate')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveInitNav = res;
          })
      );
    const overviewSpy = vi
      .spyOn(api, 'graphOverview')
      .mockImplementationOnce(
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
    await waitFor(() => expect(screen.getByRole('button', { name: /Inbox \(4\)/ })).toBeInTheDocument());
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

    // Open full details
    fireEvent.click(screen.getAllByRole('button', { name: /Full Details/i })[0]);
    expect(onOpenMemory).toHaveBeenCalledWith('root.alpha');

    // Click a load_next child chip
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

    // Click Expand button on Child One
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

    // Click earlier breadcrumb to jump back without appending label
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

    // Increment refreshTick while 1-hop deep preserves navHistory breadcrumbs instead of resetting to init_set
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
    rerender(<MemoryStudioView initialMode="navigate" refreshTick={1} onOpenMemory={onOpenMemory} />);
    await waitFor(() => {
      expect(screen.getByText('tr_walk_hop_sse')).toBeInTheDocument();
    });
    expect(navSpy).toHaveBeenLastCalledWith({
      start_ids: ['c1'],
      depth: 1,
      trace_id: 'tr_walk_hop',
    });
    expect(screen.getAllByRole('button', { name: 'c1' }).length).toBeGreaterThanOrEqual(1);

    // Click Reset button back to roots, then refreshTick reloads init_set cleanly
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
    rerender(<MemoryStudioView initialMode="navigate" refreshTick={2} onOpenMemory={onOpenMemory} />);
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

    // Clicking feedback while traceId is null is a no-op
    fireEvent.click(screen.getByRole('button', { name: /Helpful/i }));
    expect(fbSpy).not.toHaveBeenCalled();

    // Clicking breadcrumb while traceId is null sends trace_id: undefined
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

  it('renders Full Constellation Map before overview loads and handles 5-domain layout, filters, search, zoom, pan, spotlight HUD, Walk, Inspect, and stale spotlight', async () => {
    const nodes: GraphOverviewNode[] = [];
    const longKey = 'alpha-service.extremely.long.memory.key.beyond.34.chars';

    // 101 nodes in alpha-service (>100 threshold)
    nodes.push(
      makeOverviewNode({
        id: 'alpha_0',
        key: 'alpha-service.init',
        title: 'Alpha Init Node',
        domain: 'alpha-service',
        layer: 'abstract',
        is_init: true,
        degree: 10,
      })
    );
    nodes.push(
      makeOverviewNode({
        id: 'alpha_1',
        key: longKey,
        title: 'Special Title Match Target',
        domain: 'alpha-service',
        layer: 'detailed',
        status: 'superseded',
        is_init: false,
        degree: 4,
      })
    );
    nodes.push(
      makeOverviewNode({
        id: 'alpha_2',
        key: 'alpha-service.abstract_non_init',
        title: 'Alpha Abstract',
        domain: 'alpha-service',
        layer: 'abstract',
        is_init: false,
        degree: 6,
      })
    );
    for (let i = 3; i < 101; i++) {
      nodes.push(
        makeOverviewNode({
          id: `alpha_${i}`,
          key: `alpha-service.n${i}`,
          title: `Alpha Node ${i}`,
          domain: 'alpha-service',
          layer: 'detailed',
          is_init: i === 50,
          degree: 1,
        })
      );
    }

    // 41 nodes in workspace (>40 threshold)
    for (let i = 0; i < 41; i++) {
      nodes.push(
        makeOverviewNode({
          id: `ws_${i}`,
          key: `workspace.n${i}`,
          title: `WS Node ${i}`,
          domain: 'workspace',
          layer: i === 0 ? 'abstract' : 'detailed',
          is_init: i === 0,
          degree: 2,
        })
      );
    }

    // 3 nodes in ops (<=40 threshold)
    for (let i = 0; i < 3; i++) {
      nodes.push(
        makeOverviewNode({
          id: `o_${i}`,
          key: `ops.n${i}`,
          title: `Ops Node ${i}`,
          domain: 'ops',
          layer: 'detailed',
          is_init: false,
          degree: 1,
        })
      );
    }

    // 1 node in python (single-node cluster branch)
    nodes.push(
      makeOverviewNode({
        id: 'py_0',
        key: 'python.only',
        title: 'Python Only',
        domain: 'python',
        layer: 'detailed',
        is_init: false,
        degree: 1,
      })
    );

    // 2 nodes in custom-domain (5th cluster fallback + unknown domainColor fallback)
    nodes.push(
      makeOverviewNode({
        id: 'cu_0',
        key: 'custom.one',
        title: 'Custom One',
        domain: 'custom-domain',
        layer: 'detailed',
        is_init: false,
        degree: 1,
      })
    );
    nodes.push(
      makeOverviewNode({
        id: 'cu_1',
        key: 'custom.two',
        title: 'Custom Two',
        domain: 'custom-domain',
        layer: 'detailed',
        is_init: false,
        degree: 1,
      })
    );

    const edges: GraphOverviewEdge[] = [
      { src: 'alpha-service.init', dst: longKey, kind: 'load_next' },
      { src: 'alpha-service.abstract_non_init', dst: 'alpha-service.init', kind: 'load_next' },
      { src: 'workspace.n0', dst: 'workspace.n1', kind: 'load_next' },
      { src: 'alpha-service.init', dst: 'ops.n0', kind: 'related' },
      { src: 'alpha-service.init', dst: 'custom.one', kind: 'supersedes' },
      // Missing endpoints to exercise layout.pos.has(src) && layout.pos.has(dst)
      { src: 'missing.src', dst: 'alpha-service.init', kind: 'load_next' },
      { src: 'alpha-service.init', dst: 'missing.dst', kind: 'load_next' },
    ];

    const fullOverview = makeOverview(nodes, edges);
    const navSpy = vi.spyOn(api, 'navigate').mockResolvedValue(makeNavigateResponse());
    let resolveOverview!: (val: GraphOverviewResponse) => void;
    const overviewSpy = vi
      .spyOn(api, 'graphOverview')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveOverview = res;
          })
      );

    const onOpenMemory = vi.fn();
    const { container, rerender } = render(
      <MemoryStudioView refreshTick={0} onOpenMemory={onOpenMemory} />
    );

    // Before overview loads
    expect(screen.getByRole('button', { name: 'All (0)' })).toBeInTheDocument();

    resolveOverview(fullOverview);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'All (148)' })).toBeInTheDocument();
    });

    // Edge filter options
    const edgeSelect = container.querySelector('select')!;
    fireEvent.change(edgeSelect, { target: { value: 'all' } });
    expect(container.querySelectorAll('.canvas-dot-grid svg line').length).toBe(5);
    fireEvent.change(edgeSelect, { target: { value: 'related' } });
    expect(container.querySelectorAll('.canvas-dot-grid svg line').length).toBe(1);
    fireEvent.change(edgeSelect, { target: { value: 'supersedes' } });
    expect(container.querySelectorAll('.canvas-dot-grid svg line').length).toBe(1);
    fireEvent.change(edgeSelect, { target: { value: 'all' } });

    // Domain filtering: single-domain layout (python has 1 node)
    fireEvent.click(screen.getByRole('button', { name: /python \(1\)/ }));
    expect(container.querySelectorAll('g[data-node="true"]').length).toBe(1);

    // Return to All domains
    fireEvent.click(screen.getByRole('button', { name: 'All (148)' }));
    expect(container.querySelectorAll('g[data-node="true"]').length).toBe(148);

    // Search highlight by title (truncates key > 34 chars in label)
    const searchInput = screen.getByPlaceholderText(/Highlight node key\/title/);
    fireEvent.change(searchInput, { target: { value: 'Special Title Match' } });
    expect(
      screen.getByText(`${longKey.slice(0, 32)}…`)
    ).toBeInTheDocument();

    // Search highlight by key
    fireEvent.change(searchInput, { target: { value: 'custom.one' } });
    expect(screen.getByText('custom.one')).toBeInTheDocument();
    fireEvent.change(searchInput, { target: { value: '' } });

    // Zoom out, zoom in past 1.5 (revealing all node labels), then reset
    const resetBtn = screen.getByTitle('Reset view');
    const zoomGroup = resetBtn.parentElement!;
    const zoomButtons = zoomGroup.querySelectorAll('button');
    const zoomOutBtn = zoomButtons[0];
    const zoomInBtn = zoomButtons[1];

    fireEvent.click(zoomOutBtn);
    expect(screen.getByText('80%')).toBeInTheDocument();
    for (let i = 0; i < 6; i++) {
      fireEvent.click(zoomInBtn);
    }
    expect(screen.getByText('170%')).toBeInTheDocument();
    expect(screen.getByText('custom.two')).toBeInTheDocument();

    fireEvent.click(resetBtn);
    expect(screen.getByText('95%')).toBeInTheDocument();

    // Pointer pan drag on map container (jsdom MouseEvent preserves clientX/clientY on pointer events)
    const firePointer = (el: Element, type: string, clientX = 0, clientY = 0) => {
      fireEvent(el, new MouseEvent(type, { bubbles: true, clientX, clientY }));
    };
    const canvasDiv = container.querySelector('.canvas-dot-grid')!;
    const nodeGroups = container.querySelectorAll('g[data-node="true"]');

    // Move without active drag is ignored
    firePointer(canvasDiv, 'pointermove', 20, 30);

    // Pointer down on a node does not initiate background drag
    firePointer(nodeGroups[0], 'pointerdown', 10, 10);
    firePointer(canvasDiv, 'pointermove', 50, 60);

    // Drag background and release with pointerUp, then drag again and pointerLeave
    firePointer(canvasDiv, 'pointerdown', 100, 100);
    firePointer(canvasDiv, 'pointermove', 140, 125);
    expect(container.querySelector('.canvas-dot-grid svg > g')).toHaveAttribute(
      'transform',
      'translate(40, 25) scale(0.95)'
    );
    firePointer(canvasDiv, 'pointerup', 140, 125);

    firePointer(canvasDiv, 'pointerdown', 140, 125);
    fireEvent.pointerLeave(canvasDiv);

    // Click node to open Spotlight HUD & highlight 1-hop neighborhood
    fireEvent.click(nodeGroups[0]);
    expect(screen.getByText('Alpha Init Node')).toBeInTheDocument();
    expect(screen.getByText('2 load_next · 1 related')).toBeInTheDocument();

    // PointerDown on Spotlight HUD stops propagation (keeps HUD open)
    fireEvent.pointerDown(screen.getByText('Alpha Init Node'));
    expect(screen.getByText('Alpha Init Node')).toBeInTheDocument();

    // Double-click node calls onOpenMemory
    fireEvent.doubleClick(nodeGroups[0]);
    expect(onOpenMemory).toHaveBeenCalledWith('alpha-service.init');

    // Click Inspect inside Spotlight HUD
    fireEvent.click(screen.getByRole('button', { name: 'Inspect' }));
    expect(onOpenMemory).toHaveBeenCalledTimes(2);

    // Refresh overview WITHOUT the currently spotlighted key -> HUD returns null
    overviewSpy.mockResolvedValueOnce(
      makeOverview([makeOverviewNode({ key: 'other.node', title: 'Other Node' })])
    );
    rerender(<MemoryStudioView initialMode="map" refreshTick={1} onOpenMemory={onOpenMemory} />);
    await waitFor(() => {
      expect(screen.queryByText('Alpha Init Node')).not.toBeInTheDocument();
    });

    // Spotlight the remaining node and click Walk -> switches to navigate mode
    const remainingNode = container.querySelector('g[data-node="true"]')!;
    fireEvent.click(remainingNode);
    expect(screen.getByText('Other Node')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Walk' }));

    await waitFor(() => {
      expect(navSpy).toHaveBeenLastCalledWith({
        start_ids: ['other.node'],
        depth: 1,
        trace_id: undefined,
      });
    });

    // Switch via sub-nav tabs: Map then back to Graph-First Walk
    fireEvent.click(screen.getByRole('button', { name: /Full Constellation/i }));
    expect(screen.getByTitle('Reset view')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Graph-First Walk/i }));
    expect(screen.getByRole('button', { name: /Reset/ })).toBeInTheDocument();
  });

  it('runs White-Box Search Lab: initialQuery, filters, scopes, presets, diagnostics, hits, Walk Graph, empty state, and cross-entity evidence', async () => {
    const navSpy = vi.spyOn(api, 'navigate').mockResolvedValue(makeNavigateResponse());
    vi.spyOn(api, 'graphOverview').mockResolvedValue(makeOverview([]));

    const richLocate = makeLocateResponse({
      trace_id: 'tr_loc_rich',
      hits: [
        makeLocateHit({
          key: 'ops.svc1001.rollup',
          title: 'SVC.1001 Rollup Rule',
          match_reasons: ['alias_exact'],
          load_next: ['ops.metricsapi.auth'],
          governing_routers: [
            {
              key: 'alpha-service.root',
              title: 'Alpha Service Root',
              description: 'Always use p99 rollup and mode="rollup" for latency telemetry.',
            },
          ],
        }),
        makeLocateHit({
          id: 'hit_2',
          key: '',
          title: 'Untitled Edge Hit',
          match_reasons: undefined as unknown as string[],
          load_next: [],
          governing_routers: [],
        }),
      ],
      related_evidence: [
        makeCrossEntity({
          entity_type: 'workstream',
          id: 'ws_1',
          title: 'Workstream Hit',
          workstream_slug: 'ws-alpha',
          snippet: 'Workstream snippet text',
        }),
        makeCrossEntity({
          entity_type: 'workstream_ref',
          id: 'ref_1',
          title: 'Ref Hit',
          workstream_slug: 'ws-beta',
          snippet: '',
        }),
        makeCrossEntity({
          entity_type: 'learning',
          id: 'dl_1',
          title: 'Learning Hit',
          workstream_slug: '',
          snippet: 'Learning snippet text',
        }),
      ],
      diagnostics: {
        parsed_terms: ['SVC.1001', 'missingterm'],
        term_doc_freq: { 'SVC.1001': 3, missingterm: 0 },
        fallback_used: true,
        hint: 'Dropped 0-doc term using OR fallback.',
      },
    });

    const locateSpy = vi.spyOn(api, 'locate').mockResolvedValue(richLocate);
    const onOpenMemory = vi.fn();
    const onOpenWorkstream = vi.fn();

    const { rerender } = render(
      <MemoryStudioView
        initialQuery="SVC.1001"
        refreshTick={0}
        onOpenMemory={onOpenMemory}
        onOpenWorkstream={onOpenWorkstream}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('SVC.1001 Rollup Rule')).toBeInTheDocument();
    });

    expect(locateSpy).toHaveBeenCalledWith({
      query: 'SVC.1001',
      file: undefined,
      symbol: undefined,
      pattern_key: undefined,
      scopes: ['all'],
      limit: 15,
    });

    // White-box diagnostics & OR relaxation banner
    expect(screen.getByText('3 docs')).toBeInTheDocument();
    expect(screen.getByText('0 docs')).toBeInTheDocument();
    expect(screen.getByText(/Transparent OR Relaxation:/)).toBeInTheDocument();
    expect(screen.getByText(/Dropped 0-doc term using OR fallback/)).toBeInTheDocument();

    // Hit actions: Inspect & Add Alias, load_next child button, inline governing router guardrail
    expect(
      screen.getByText('Guardrail (alpha-service.root): Always use p99 rollup and mode="rollup" for latency telemetry.')
    ).toBeInTheDocument();
    fireEvent.click(screen.getAllByRole('button', { name: 'Inspect & Add Alias' })[0]);
    expect(onOpenMemory).toHaveBeenCalledWith('ops.svc1001.rollup');

    fireEvent.click(screen.getByRole('button', { name: 'ops.metricsapi.auth' }));
    expect(onOpenMemory).toHaveBeenCalledWith('ops.metricsapi.auth');

    // Cross-entity evidence buttons for workstream ('overview') and workstream_ref ('refs')
    expect(screen.getByText('Workstream snippet text')).toBeInTheDocument();
    expect(screen.getByText('Learning snippet text')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Open in ws-alpha/ }));
    expect(onOpenWorkstream).toHaveBeenCalledWith('ws-alpha', 'overview');
    fireEvent.click(screen.getByRole('button', { name: /Open in ws-beta/ }));
    expect(onOpenWorkstream).toHaveBeenCalledWith('ws-beta', 'refs');

    // Without onOpenWorkstream prop, cross-entity jump buttons are hidden
    rerender(
      <MemoryStudioView
        initialQuery="SVC.1001"
        refreshTick={0}
        onOpenMemory={onOpenMemory}
      />
    );
    expect(screen.queryByRole('button', { name: /Open in ws-alpha/ })).not.toBeInTheDocument();

    // Clicking Walk Graph on hit with empty key triggers runNavigate fallback label 'init_set (roots)'
    fireEvent.click(screen.getAllByRole('button', { name: 'Walk Graph' })[1]);
    await waitFor(() => {
      expect(navSpy).toHaveBeenLastCalledWith({
        start_ids: [''],
        depth: 1,
        trace_id: undefined,
      });
    });

    // Switch back to Search Lab when locateRes is already populated -> does NOT auto re-run locate
    const callsBeforeSwitch = locateSpy.mock.calls.length;
    fireEvent.click(screen.getByRole('button', { name: /White-Box Search Lab/i }));
    expect(locateSpy).toHaveBeenCalledTimes(callsBeforeSwitch);

    // Exact filter inputs + cleared query + Enter / non-Enter + deferred Locating… state
    let resolveExact!: (val: LocateResponse) => void;
    locateSpy.mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveExact = res;
        })
    );

    const queryInput = screen.getByPlaceholderText(/Search memories, todos/);
    const fileInput = screen.getByPlaceholderText(/Exact related_file filter/);
    const symbolInput = screen.getByPlaceholderText(/Exact related_symbol filter/);
    const patternInput = screen.getByPlaceholderText(/Exact pattern_key filter/);

    fireEvent.change(queryInput, { target: { value: '   ' } });
    fireEvent.change(fileInput, { target: { value: 'src/loader.py' } });
    fireEvent.change(symbolInput, { target: { value: 'fetch_metrics' } });
    fireEvent.change(patternInput, { target: { value: 'ops.rollup' } });

    // Non-Enter key does nothing
    fireEvent.keyDown(queryInput, { key: 'Escape' });
    expect(locateSpy).toHaveBeenCalledTimes(callsBeforeSwitch);

    // Enter triggers locate
    fireEvent.keyDown(queryInput, { key: 'Enter' });
    expect(screen.getByRole('button', { name: 'Locating…' })).toBeDisabled();
    expect(locateSpy).toHaveBeenLastCalledWith({
      query: undefined,
      file: 'src/loader.py',
      symbol: 'fetch_metrics',
      pattern_key: 'ops.rollup',
      scopes: ['all'],
      limit: 15,
    });

    // Resolve with empty hits & undefined related_evidence & empty term_doc_freq
    resolveExact(
      makeLocateResponse({
        hits: [],
        related_evidence: undefined,
        diagnostics: {
          parsed_terms: [],
          term_doc_freq: {},
          fallback_used: false,
          hint: '',
        },
      })
    );

    await waitFor(() => {
      expect(screen.getByText('Exact metadata filter mode (no FTS terms).')).toBeInTheDocument();
    });
    expect(screen.getByText(/No matching memories or cross-entity records/)).toBeInTheDocument();

    // Scope selector pill + empty related_evidence array + Locate button click
    locateSpy.mockResolvedValueOnce(
      makeLocateResponse({
        hits: [],
        related_evidence: [],
      })
    );
    fireEvent.click(screen.getByRole('button', { name: 'memories' }));
    await waitFor(() => {
      expect(locateSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({ scopes: ['memories'] })
      );
    });

    // Preset "Try:" button (generic fallback when graph is empty) + todo cross-entity hit + Copy ID
    const writeText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    locateSpy.mockResolvedValueOnce(
      makeLocateResponse({
        hits: [],
        related_evidence: [
          makeCrossEntity({
            entity_type: 'todo',
            id: 'tod_01DEMO00000000000000000001',
            title: 'checkout_api BatchFetch parallel read',
            subtitle: 'tod_01DEMO00000000000000000001 · P1 · open · api-perf',
            workstream_slug: 'api-perf',
          }),
        ],
      })
    );
    fireEvent.click(screen.getByRole('button', { name: 'architecture' }));
    await waitFor(() => {
      expect(locateSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({ query: 'architecture', scopes: ['memories'] })
      );
    });
    expect(
      screen.queryByText(/No matching memories or cross-entity records/)
    ).not.toBeInTheDocument();
    expect(screen.getByText('checkout_api BatchFetch parallel read')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Copy ID' }));
    expect(writeText).toHaveBeenCalledWith('tod_01DEMO00000000000000000001');
    expect(screen.getByRole('button', { name: 'Copied ID' })).toBeInTheDocument();
    vi.unstubAllGlobals();

    // Todos scope button works cleanly
    locateSpy.mockResolvedValueOnce(
      makeLocateResponse({
        hits: [],
        related_evidence: [],
      })
    );
    fireEvent.click(screen.getByRole('button', { name: 'todos' }));
    await waitFor(() => {
      expect(locateSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({ query: 'architecture', scopes: ['todos'] })
      );
    });

    // Explicit Locate button click
    locateSpy.mockResolvedValueOnce(
      makeLocateResponse({
        hits: [makeLocateHit({ activation_score: 1.15, citation_days: 3 })],
      })
    );
    fireEvent.click(screen.getByRole('button', { name: 'Locate' }));
    await waitFor(() => {
      expect(screen.getByText('Service Rollup Rule')).toBeInTheDocument();
    });
    expect(screen.getByText('act:1.15 · 3d')).toBeInTheDocument();

    // Bumping refreshTick (e.g. scope switch or live SSE) while in Search Lab revalidates locate without wiping filters
    locateSpy.mockResolvedValueOnce(
      makeLocateResponse({
        hits: [makeLocateHit({ title: 'Scoped Revalidated Rule' })],
      })
    );
    rerender(
      <MemoryStudioView
        initialQuery="SVC.1001"
        refreshTick={1}
        onOpenMemory={onOpenMemory}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('Scoped Revalidated Rule')).toBeInTheDocument();
    });
    expect(locateSpy).toHaveBeenLastCalledWith({
      query: 'architecture',
      file: 'src/loader.py',
      symbol: 'fetch_metrics',
      pattern_key: 'ops.rollup',
      scopes: ['todos'],
      limit: 15,
    });
  });

  it('derives dynamic Try suggestions from workspace graph without firing hardcoded queries on Search Lab open', async () => {
    vi.spyOn(api, 'navigate').mockResolvedValue(makeNavigateResponse());
    vi.spyOn(api, 'graphOverview').mockResolvedValue(
      makeOverview([
        makeOverviewNode({
          key: 'checkout.batch-write-pipeline',
          domain: 'checkout',
          is_init: true,
          degree: 6,
        }),
      ])
    );
    const locateSpy = vi.spyOn(api, 'locate').mockResolvedValue(makeLocateResponse());

    const { rerender } = render(
      <MemoryStudioView initialMode="navigate" refreshTick={0} onOpenMemory={vi.fn()} />
    );

    fireEvent.click(screen.getByRole('button', { name: /White-Box Search Lab/i }));

    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'checkout' })).toBeInTheDocument();
    });
    // Does not auto-run a bogus hardcoded query before the user searches
    expect(locateSpy).not.toHaveBeenCalled();

    // SSE refreshTick with no active locate search stays quiet
    rerender(<MemoryStudioView initialMode="navigate" refreshTick={1} onOpenMemory={vi.fn()} />);
    expect(locateSpy).not.toHaveBeenCalled();

    // Clicking a workspace-derived suggestion runs locate
    fireEvent.click(screen.getByRole('button', { name: 'checkout' }));
    await waitFor(() => {
      expect(locateSpy).toHaveBeenCalledWith({
        query: 'checkout',
        file: undefined,
        symbol: undefined,
        pattern_key: undefined,
        scopes: ['all'],
        limit: 15,
      });
    });
  });

  it('shows Islands header & map filter pills, filters to active unreachable islands, and preserves filter across SSE refreshTick', async () => {
    vi.spyOn(api, 'navigate').mockResolvedValue(makeNavigateResponse());
    const overviewWithIslands = {
      ...makeOverview([
        makeOverviewNode({
          key: 'root.alpha',
          domain: 'root',
          is_init: true,
          status: 'active',
          reachable_from_init: true,
        }),
        makeOverviewNode({
          key: 'personal.island-one',
          domain: 'personal',
          is_init: false,
          status: 'active',
          reachable_from_init: false,
        }),
        makeOverviewNode({
          key: 'personal.archived-old',
          domain: 'personal',
          is_init: false,
          status: 'archived',
          reachable_from_init: false,
        }),
      ]),
      unreachable_count: 1,
      unreachable_keys: ['personal.island-one'],
    };
    vi.spyOn(api, 'graphOverview').mockResolvedValue(overviewWithIslands);

    const { container, rerender } = render(
      <MemoryStudioView initialMode="navigate" refreshTick={0} onOpenMemory={vi.fn()} />
    );

    const headerPill = await screen.findByRole('button', { name: /Islands \(1\)/i });
    fireEvent.click(headerPill);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Unreachable \(1\)/i })).toBeInTheDocument();
    });
    expect(container.querySelectorAll('[data-node]').length).toBe(1);

    // Switch back to All, then back to Unreachable via map toolbar button
    fireEvent.click(screen.getByRole('button', { name: /All \(3\)/i }));
    expect(container.querySelectorAll('[data-node]').length).toBe(3);

    fireEvent.click(screen.getByRole('button', { name: /Unreachable \(1\)/i }));
    expect(container.querySelectorAll('[data-node]').length).toBe(1);

    // SSE refreshTick must preserve map mode and __islands__ filter
    rerender(<MemoryStudioView initialMode="navigate" refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(container.querySelectorAll('[data-node]').length).toBe(1);
    });
  });

  it('renders Recent Updates stream: newest-first updated & recalled sorting, time buckets, filters, pagination, Walk/Inspect, onModeChange, and SSE state preservation', async () => {
    const now = Date.now();
    const isoAgo = (hoursAgo: number) => new Date(now - hoursAgo * 3_600_000).toISOString();

    const baseNodes: GraphOverviewNode[] = [
      makeOverviewNode({
        id: 'r_now_b',
        key: 'personal.b-tie',
        title: 'Newest Tie B',
        domain: 'personal',
        layer: 'detailed',
        status: 'active',
        is_init: false,
        reachable_from_init: false,
        last_updated_at: isoAgo(1),
        last_touched_at: isoAgo(0.5),
        activation_score: 2.35,
        citation_days: undefined,
        linked_skills_count: 2,
        linked_assets_count: 3,
      }),
      makeOverviewNode({
        id: 'r_now_a',
        key: 'personal.a-tie',
        title: 'Newest Tie A',
        domain: 'personal',
        layer: 'detailed',
        status: 'active',
        is_init: true,
        reachable_from_init: true,
        last_updated_at: isoAgo(1),
        last_touched_at: isoAgo(48),
        activation_score: 1.1,
        citation_days: 4,
        linked_skills_count: 0,
        linked_assets_count: 0,
      }),
      makeOverviewNode({
        id: 'r_week',
        key: 'workspace.week-node',
        title: 'Week Summary Node',
        domain: 'workspace',
        layer: 'summary',
        status: 'active',
        is_init: false,
        last_updated_at: isoAgo(72),
        last_touched_at: isoAgo(10 * 24),
      }),
      makeOverviewNode({
        id: 'r_month',
        key: 'alpha-service.month-node',
        title: 'Month Abstract Router',
        domain: 'alpha-service',
        layer: 'abstract',
        status: 'active',
        is_init: true,
        last_updated_at: isoAgo(15 * 24),
        last_touched_at: isoAgo(45 * 24),
      }),
      makeOverviewNode({
        id: 'r_old',
        key: 'alpha-service.old-node',
        title: 'Earlier Legacy Node',
        domain: 'alpha-service',
        layer: 'detailed',
        status: 'active',
        is_init: false,
        last_updated_at: isoAgo(60 * 24),
        last_touched_at: '',
      }),
      makeOverviewNode({
        id: 'r_bad_ts',
        key: 'workspace.no-ts',
        title: 'Empty Timestamp Node',
        domain: 'workspace',
        layer: 'detailed',
        status: 'active',
        is_init: false,
        last_updated_at: '',
        last_touched_at: 'not-a-valid-date',
      }),
      makeOverviewNode({
        id: 'r_sup',
        key: 'personal.old-superseded',
        title: 'Superseded Rule',
        domain: 'personal',
        layer: 'detailed',
        status: 'superseded',
        is_init: false,
        last_updated_at: isoAgo(2),
        superseded_by: undefined,
      }),
      makeOverviewNode({
        id: 'r_sup_edge',
        key: 'personal.edge-superseded',
        title: 'Edge Superseded Rule',
        domain: 'personal',
        layer: 'detailed',
        status: 'active',
        is_init: false,
        last_updated_at: isoAgo(1.5),
        superseded_by: ['personal.a-tie'],
      }),
    ];

    // Add 56 extra active detailed nodes so total active = 62 (> 60 page size)
    for (let i = 0; i < 56; i++) {
      baseNodes.push(
        makeOverviewNode({
          id: `r_bulk_${i}`,
          key: `bulk.node-${String(i).padStart(2, '0')}`,
          title: `Bulk Memory ${i}`,
          domain: 'bulk',
          layer: 'detailed',
          status: 'active',
          is_init: false,
          last_updated_at: isoAgo(80 * 24 + i),
          last_touched_at: undefined,
        })
      );
    }

    let resolveOverview!: (val: GraphOverviewResponse) => void;
    const overviewSpy = vi.spyOn(api, 'graphOverview').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveOverview = res;
        })
    );
    const navSpy = vi.spyOn(api, 'navigate').mockResolvedValue(makeNavigateResponse());
    const onModeChange = vi.fn();
    const onOpenMemory = vi.fn();

    const { container, rerender } = render(
      <MemoryStudioView
        initialMode="recent"
        refreshTick={0}
        onModeChange={onModeChange}
        onOpenMemory={onOpenMemory}
      />
    );

    // Loading state before overview resolves
    expect(screen.getByText('Loading memory timeline…')).toBeInTheDocument();

    resolveOverview(makeOverview(baseNodes));

    await waitFor(() => {
      expect(screen.getByText('Newest Tie A')).toBeInTheDocument();
    });

    // Verify all 4 updated time buckets rendered in newest-to-oldest order & key tie-break ('personal.a-tie' before 'personal.b-tie')
    expect(screen.getByText('Last 24 Hours')).toBeInTheDocument();
    expect(screen.getByText('Last 7 Days')).toBeInTheDocument();
    expect(screen.getByText('Last 30 Days')).toBeInTheDocument();
    expect(screen.getByText('Earlier')).toBeInTheDocument();

    const orderedKeys = Array.from(container.querySelectorAll('[data-recent-key]')).map((el) =>
      el.getAttribute('data-recent-key')
    );
    expect(orderedKeys.slice(0, 5)).toEqual([
      'personal.a-tie',
      'personal.b-tie',
      'workspace.week-node',
      'alpha-service.month-node',
      'alpha-service.old-node',
    ]);
    // Active-only default excludes superseded node; 62 active nodes capped at 60 with Show all (62)
    expect(orderedKeys.length).toBe(60);
    expect(screen.getByText('Showing 60 of 62')).toBeInTheDocument();
    expect(screen.getByText('island')).toBeInTheDocument();
    expect(screen.getByText('act:2.35 · 0d')).toBeInTheDocument();
    expect(screen.getByText('act:1.10 · 4d')).toBeInTheDocument();
    expect(screen.getByText(/2 skills · 3 assets/)).toBeInTheDocument();

    // Expand Show all (62) -> reveals all 62 active nodes including empty-timestamp node at tail
    fireEvent.click(screen.getByRole('button', { name: 'Show all (62)' }));
    expect(container.querySelectorAll('[data-recent-key]').length).toBe(62);
    expect(screen.getByText('Empty Timestamp Node')).toBeInTheDocument();

    // Switch sort to Recalled (Cited) -> orders by last_touched_at DESC and groups uncited into 'Never Recalled'
    fireEvent.click(screen.getByRole('button', { name: 'Recalled (Cited)' }));
    expect(screen.getByText('Never Recalled')).toBeInTheDocument();
    const recalledKeys = Array.from(container.querySelectorAll('[data-recent-key]')).map((el) =>
      el.getAttribute('data-recent-key')
    );
    expect(recalledKeys.slice(0, 4)).toEqual([
      'personal.b-tie',
      'personal.a-tie',
      'workspace.week-node',
      'alpha-service.month-node',
    ]);

    // Switch back to Updated (Newest)
    fireEvent.click(screen.getByRole('button', { name: 'Updated (Newest)' }));

    // Filter by Status: Superseded -> shows both status='superseded' and edge-superseded nodes
    const statusSelect = screen.getByLabelText('Filter recent memories by status');
    fireEvent.change(statusSelect, { target: { value: 'superseded' } });
    expect(screen.getByText('Superseded Rule')).toBeInTheDocument();
    expect(screen.getByText('Edge Superseded Rule')).toBeInTheDocument();
    expect(screen.getByText('superseded → personal.a-tie')).toBeInTheDocument();

    // Filter by Status: All, Domain: personal, Layer: detailed, Search: 'Tie'
    fireEvent.change(statusSelect, { target: { value: 'all' } });
    fireEvent.click(screen.getByRole('button', { name: /personal \(4\)/ }));
    const layerSelect = screen.getByLabelText('Filter recent memories by layer');
    fireEvent.change(layerSelect, { target: { value: 'detailed' } });
    const searchInput = screen.getByPlaceholderText(/Filter recent memories/);
    fireEvent.change(searchInput, { target: { value: 'Tie' } });
    expect(container.querySelectorAll('[data-recent-key]').length).toBe(2);

    // SSE live refresh (`refreshTick` 0 -> 1) MUST preserve mode, sort, domain, layer, status, search & Show All while surfacing new memory at top!
    const liveNode = makeOverviewNode({
      id: 'r_sse_live',
      key: 'personal.live-tie-sse',
      title: 'Live SSE Tie Update',
      domain: 'personal',
      layer: 'detailed',
      status: 'active',
      last_updated_at: new Date(now + 5_000).toISOString(),
    });
    overviewSpy.mockResolvedValueOnce(makeOverview([liveNode, ...baseNodes]));
    rerender(
      <MemoryStudioView
        initialMode="recent"
        refreshTick={1}
        onModeChange={onModeChange}
        onOpenMemory={onOpenMemory}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('Live SSE Tie Update')).toBeInTheDocument();
    });
    const postSseKeys = Array.from(container.querySelectorAll('[data-recent-key]')).map((el) =>
      el.getAttribute('data-recent-key')
    );
    expect(postSseKeys).toEqual(['personal.live-tie-sse', 'personal.a-tie', 'personal.b-tie']);

    // Search with zero matches -> empty state banner, then reset domain to All & clear search
    fireEvent.change(searchInput, { target: { value: 'nonexistent-xyz-999' } });
    expect(screen.getByText('No memories match the current recent filters.')).toBeInTheDocument();
    fireEvent.change(searchInput, { target: { value: '' } });
    fireEvent.click(screen.getByRole('button', { name: 'All (65)' }));

    // Inspect button opens MemoryInspector
    fireEvent.click(screen.getAllByRole('button', { name: /^Inspect$/ })[0]);
    expect(onOpenMemory).toHaveBeenCalledWith('personal.live-tie-sse');

    // Walk button jumps to Graph-First Walk on that node & fires onModeChange('navigate')
    fireEvent.click(screen.getAllByRole('button', { name: /^Walk$/ })[0]);
    expect(onModeChange).toHaveBeenCalledWith('navigate');
    await waitFor(() => {
      expect(navSpy).toHaveBeenLastCalledWith({
        start_ids: ['personal.live-tie-sse'],
        depth: 1,
        trace_id: undefined,
      });
    });

    // Sub-nav Recent Updates button switches back & notifies onModeChange('recent')
    fireEvent.click(screen.getByRole('button', { name: /Recent Updates/i }));
    expect(onModeChange).toHaveBeenLastCalledWith('recent');

    // External initialMode change (e.g. browser Back popstate) syncs active mode
    rerender(
      <MemoryStudioView
        initialMode="map"
        refreshTick={1}
        onModeChange={onModeChange}
        onOpenMemory={onOpenMemory}
      />
    );
    expect(screen.getByTitle('Reset view')).toBeInTheDocument();
  }, 15000);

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

    // Step 1: Drill into leaf.shared from router.other -> navHistory is [init_set (roots), leaf.shared]
    fireEvent.click(screen.getByRole('button', { name: /^leaf\.shared$/ }));
    await waitFor(() => {
      expect(screen.getByText('Multi-Parent Shared Leaf')).toBeInTheDocument();
    });
    expect(screen.getByText('parents (2)')).toBeInTheDocument();
    expect(screen.getByTitle('Walk upward to parent router.alpha')).toBeInTheDocument();
    expect(screen.getByTitle('Walk upward to parent router.beta')).toBeInTheDocument();

    // Step 2: Click parent router.alpha (not in navHistory) -> starts clean upward subtree walk from router.alpha
    fireEvent.click(screen.getByTitle('Walk upward to parent router.alpha'));
    await waitFor(() => {
      expect(screen.getByText('Router Alpha')).toBeInTheDocument();
    });
    expect(navSpy).toHaveBeenLastCalledWith({
      start_ids: ['router.alpha'],
      depth: 1,
      trace_id: undefined,
    });

    // Step 3: Drill down from router.alpha into leaf.shared -> navHistory is [router.alpha, leaf.shared]
    fireEvent.click(screen.getByRole('button', { name: /^leaf\.shared$/ }));
    await waitFor(() => {
      expect(screen.getByText('tr_mp_down')).toBeInTheDocument();
    });

    // Step 4: Click parent router.alpha again -> truncates navHistory back to [router.alpha] without ping-pong cycle!
    fireEvent.click(screen.getByTitle('Walk upward to parent router.alpha'));
    await waitFor(() => {
      expect(screen.getByText('tr_mp_up_trunc')).toBeInTheDocument();
    });
    expect(navSpy).toHaveBeenLastCalledWith({
      start_ids: ['router.alpha'],
      depth: 1,
      trace_id: 'tr_mp_down',
    });
    expect(screen.getAllByRole('button', { name: 'leaf.shared' }).length).toBe(1); // child chip only, removed from breadcrumb
    expect(screen.getAllByRole('button', { name: 'router.alpha' }).length).toBe(2); // 1 breadcrumb + 1 parent chip (no ping-pong duplicate)

    // Step 5: SSE refreshTick preserves upward-walked router.alpha position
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
    vi.spyOn(api, 'listLearnings').mockResolvedValue({ learnings: [], total: 0, status_counts: {} });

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
    // Second navigate fires while first is in-flight
    rerender(<MemoryStudioView initialMode="navigate" refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByText('tr_nav_fresh')).toBeInTheDocument());
    resolveStaleNav(makeNavigateResponse({ trace_id: 'tr_nav_stale' }));
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.getByText('tr_nav_fresh')).toBeInTheDocument();
    expect(screen.queryByText('tr_nav_stale')).not.toBeInTheDocument();

    // Switch to Search Lab and fire two overlapping locate requests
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
    vi.spyOn(api, 'listLearnings').mockResolvedValue({ learnings: [], total: 0, status_counts: {} });

    const { rerender } = render(
      <MemoryStudioView initialMode="navigate" refreshTick={0} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => expect(screen.getByText('Root Router')).toBeInTheDocument());

    // User initiates foreground graph walk to child.target
    fireEvent.click(screen.getByRole('button', { name: /child\.target/i }));
    expect(navSpy).toHaveBeenCalledTimes(2);

    // Background SSE refresh fires while child walk is still in-flight -> MUST NOT issue a root reload or cancel child walk!
    rerender(<MemoryStudioView initialMode="navigate" refreshTick={1} onOpenMemory={vi.fn()} />);
    expect(navSpy).toHaveBeenCalledTimes(2);

    // Foreground child walk completes and lands on Child Target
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

  it('derives the Constellation "Edges: all" option count dynamically from live graph overview data', async () => {
    const ovSmall = makeOverview(
      [makeOverviewNode({ key: 'a.root', title: 'A Root' }), makeOverviewNode({ id: 'ov_2', key: 'a.leaf', title: 'A Leaf', is_init: false })],
      [{ src: 'a.root', dst: 'a.leaf', kind: 'load_next' }]
    );
    const ovLarge = makeOverview(
      [
        makeOverviewNode({ key: 'a.root', title: 'A Root' }),
        makeOverviewNode({ id: 'ov_2', key: 'a.leaf', title: 'A Leaf', is_init: false }),
        makeOverviewNode({ id: 'ov_3', key: 'b.leaf', title: 'B Leaf', is_init: false }),
      ],
      [
        { src: 'a.root', dst: 'a.leaf', kind: 'load_next' },
        { src: 'a.root', dst: 'b.leaf', kind: 'related' },
        { src: 'a.leaf', dst: 'b.leaf', kind: 'supersedes' },
      ]
    );
    vi.spyOn(api, 'navigate').mockResolvedValue(makeNavigateResponse());
    vi.spyOn(api, 'listLearnings').mockResolvedValue({ learnings: [], total: 0, status_counts: {} });
    const ovSpy = vi.spyOn(api, 'graphOverview').mockResolvedValueOnce(ovSmall).mockResolvedValueOnce(ovLarge);

    const { rerender } = render(
      <MemoryStudioView initialMode="map" refreshTick={0} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByRole('option', { name: 'Edges: all (1)' })).toBeInTheDocument();
    });

    rerender(<MemoryStudioView initialMode="map" refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(ovSpy).toHaveBeenCalledTimes(2);
      expect(screen.getByRole('option', { name: 'Edges: all (3)' })).toBeInTheDocument();
    });
  });
});
