import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { MemoryStudioView } from '../MemoryStudioView';
import { api } from '../../lib/api';
import * as clipboard from '../../lib/clipboard';
import type {
  GraphOverviewEdge,
  GraphOverviewNode,
  GraphOverviewResponse,
} from '../../types';
import {
  makeNavigateResponse,
  makeOverview,
  makeOverviewNode,
} from '../../test/appMemory/memoryFixtures';

describe('MemoryStudioView Full Constellation Map', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: { inbox: 0 },
    });
  });

  it('renders Full Constellation Map before overview loads and handles 5-domain layout, filters, search, zoom, pan, spotlight HUD, Walk, Inspect, and stale spotlight', async () => {
    const nodes: GraphOverviewNode[] = [];
    const longKey = 'alpha-service.extremely.long.memory.key.beyond.34.chars';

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
      { src: 'missing.src', dst: 'alpha-service.init', kind: 'load_next' },
      { src: 'alpha-service.init', dst: 'missing.dst', kind: 'load_next' },
    ];

    const fullOverview = makeOverview(nodes, edges);
    const navSpy = vi.spyOn(api, 'navigate').mockResolvedValue(makeNavigateResponse());
    let resolveOverview!: (val: GraphOverviewResponse) => void;
    const overviewSpy = vi.spyOn(api, 'graphOverview').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveOverview = res;
        })
    );

    const onOpenMemory = vi.fn();
    const { container, rerender } = render(
      <MemoryStudioView refreshTick={0} onOpenMemory={onOpenMemory} />
    );

    expect(screen.getByRole('button', { name: 'All (0)' })).toBeInTheDocument();

    resolveOverview(fullOverview);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'All (148)' })).toBeInTheDocument();
    });

    const edgeSelect = container.querySelector('select')!;
    fireEvent.change(edgeSelect, { target: { value: 'all' } });
    expect(container.querySelectorAll('.canvas-dot-grid svg line').length).toBe(5);
    fireEvent.change(edgeSelect, { target: { value: 'related' } });
    expect(container.querySelectorAll('.canvas-dot-grid svg line').length).toBe(1);
    fireEvent.change(edgeSelect, { target: { value: 'supersedes' } });
    expect(container.querySelectorAll('.canvas-dot-grid svg line').length).toBe(1);
    fireEvent.change(edgeSelect, { target: { value: 'all' } });

    fireEvent.click(screen.getByRole('button', { name: /python \(1\)/ }));
    expect(container.querySelectorAll('g[data-node="true"]').length).toBe(1);

    fireEvent.click(screen.getByRole('button', { name: 'All (148)' }));
    expect(container.querySelectorAll('g[data-node="true"]').length).toBe(148);

    const searchInput = screen.getByPlaceholderText(/Highlight node key\/title/);
    fireEvent.change(searchInput, { target: { value: 'Special Title Match' } });
    expect(screen.getByText(`${longKey.slice(0, 32)}…`)).toBeInTheDocument();

    fireEvent.change(searchInput, { target: { value: 'custom.one' } });
    expect(screen.getByText('custom.one')).toBeInTheDocument();
    fireEvent.change(searchInput, { target: { value: '' } });

    const resetBtn = screen.getByTitle('Reset view');
    const zoomButtons = resetBtn.parentElement!.querySelectorAll('button');
    fireEvent.click(zoomButtons[0]);
    expect(screen.getByText('80%')).toBeInTheDocument();
    for (let i = 0; i < 6; i++) {
      fireEvent.click(zoomButtons[1]);
    }
    expect(screen.getByText('170%')).toBeInTheDocument();
    expect(screen.getByText('custom.two')).toBeInTheDocument();

    fireEvent.click(resetBtn);
    expect(screen.getByText('95%')).toBeInTheDocument();

    const firePointer = (el: Element, type: string, clientX = 0, clientY = 0) => {
      fireEvent(el, new MouseEvent(type, { bubbles: true, clientX, clientY }));
    };
    const canvasDiv = container.querySelector('.canvas-dot-grid')!;
    const nodeGroups = container.querySelectorAll('g[data-node="true"]');

    firePointer(canvasDiv, 'pointermove', 20, 30);
    firePointer(nodeGroups[0], 'pointerdown', 10, 10);
    firePointer(canvasDiv, 'pointermove', 50, 60);

    firePointer(canvasDiv, 'pointerdown', 100, 100);
    firePointer(canvasDiv, 'pointermove', 140, 125);
    expect(container.querySelector('.canvas-dot-grid svg > g')).toHaveAttribute(
      'transform',
      'translate(40, 25) scale(0.95)'
    );
    firePointer(canvasDiv, 'pointerup', 140, 125);

    firePointer(canvasDiv, 'pointerdown', 140, 125);
    fireEvent.pointerLeave(canvasDiv);

    fireEvent.click(nodeGroups[0]);
    expect(screen.getByText('Alpha Init Node')).toBeInTheDocument();
    expect(screen.getByText('2 load_next · 1 related')).toBeInTheDocument();

    fireEvent.pointerDown(screen.getByText('Alpha Init Node'));
    expect(screen.getByText('Alpha Init Node')).toBeInTheDocument();

    fireEvent.doubleClick(nodeGroups[0]);
    expect(onOpenMemory).toHaveBeenCalledWith('alpha-service.init');

    fireEvent.click(screen.getByRole('button', { name: 'Inspect' }));
    expect(onOpenMemory).toHaveBeenCalledTimes(2);

    overviewSpy.mockResolvedValueOnce(
      makeOverview([makeOverviewNode({ key: 'other.node', title: 'Other Node' })])
    );
    rerender(<MemoryStudioView initialMode="map" refreshTick={1} onOpenMemory={onOpenMemory} />);
    await waitFor(() => {
      expect(screen.queryByText('Alpha Init Node')).not.toBeInTheDocument();
    });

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

    fireEvent.click(screen.getByRole('button', { name: /Full Constellation/i }));
    expect(screen.getByTitle('Reset view')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Graph-First Walk/i }));
    expect(screen.getByRole('button', { name: /Reset/ })).toBeInTheDocument();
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

    fireEvent.click(screen.getByRole('button', { name: /All \(3\)/i }));
    expect(container.querySelectorAll('[data-node]').length).toBe(3);

    fireEvent.click(screen.getByRole('button', { name: /Unreachable \(1\)/i }));
    expect(container.querySelectorAll('[data-node]').length).toBe(1);

    rerender(<MemoryStudioView initialMode="navigate" refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(container.querySelectorAll('[data-node]').length).toBe(1);
    });
  });

  it('derives the Constellation "Edges: all" option count dynamically from live graph overview data', async () => {
    const ovSmall = makeOverview(
      [
        makeOverviewNode({ key: 'a.root', title: 'A Root' }),
        makeOverviewNode({ id: 'ov_2', key: 'a.leaf', title: 'A Leaf', is_init: false }),
      ],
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
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: {},
    });
    const ovSpy = vi
      .spyOn(api, 'graphOverview')
      .mockResolvedValueOnce(ovSmall)
      .mockResolvedValueOnce(ovLarge);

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

  it('renders centered Agent-First empty overlay on 0-node constellation, hides canvas hint, handles copy & scopeGen reset, and keeps Error != Empty', async () => {
    const copySpy = vi
      .spyOn(clipboard, 'copyTextWithFallback')
      .mockResolvedValueOnce(true)
      .mockResolvedValueOnce(false);
    vi.spyOn(api, 'navigate').mockResolvedValue(makeNavigateResponse());
    vi.spyOn(api, 'graphOverview')
      .mockResolvedValueOnce(makeOverview([], []))
      .mockResolvedValueOnce(makeOverview([], []))
      .mockRejectedValueOnce(new Error('graph 503'));

    const { rerender } = render(
      <MemoryStudioView initialMode="map" scopeGen={0} refreshTick={0} onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(screen.getByText('Agent-First Memory Graph')).toBeInTheDocument();
    });
    expect(screen.queryByText(/Click a node to spotlight/i)).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Copy agent prompt to seed memories/i }));
    await waitFor(() => {
      expect(copySpy).toHaveBeenCalledTimes(1);
      expect(screen.getByRole('button', { name: /Copied prompt/i })).toBeInTheDocument();
    });

    // scopeGen bump resets copied state cleanly
    rerender(
      <MemoryStudioView initialMode="map" scopeGen={1} refreshTick={1} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(
        screen.getByRole('button', { name: /Copy agent prompt to seed memories/i })
      ).toBeInTheDocument();
    });

    // Clipboard failure surfaces accessible alert
    fireEvent.click(screen.getByRole('button', { name: /Copy agent prompt to seed memories/i }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('Could not copy prompt to clipboard.');
    });

    // Overview load error MUST render role="alert" + Retry, NOT zero-state onboarding
    rerender(
      <MemoryStudioView initialMode="map" scopeGen={2} refreshTick={2} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('graph 503');
    });
    expect(screen.queryByText('Agent-First Memory Graph')).not.toBeInTheDocument();
  });

  it('surfaces overviewError with Retry over both cached 0-node overview and populated cached overview', async () => {
    vi.spyOn(api, 'navigate').mockResolvedValue(makeNavigateResponse());
    const ovSpy = vi
      .spyOn(api, 'graphOverview')
      .mockRejectedValueOnce(new Error('initial 503'))
      .mockResolvedValueOnce(makeOverview([], []))
      .mockRejectedValueOnce(new Error('cached-empty refresh 503'))
      .mockResolvedValueOnce(makeOverview([makeOverviewNode({ key: 'alpha.init', title: 'Alpha Init' })], []))
      .mockRejectedValueOnce(new Error('cached-populated refresh 502'))
      .mockResolvedValueOnce(makeOverview([makeOverviewNode({ key: 'alpha.init', title: 'Alpha Init' })], []));

    const { container, rerender } = render(
      <MemoryStudioView initialMode="map" scopeGen={0} refreshTick={0} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('initial 503');
    });

    // Retry loads cached 0-node overview (and enters foreground retry state)
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await waitFor(() => {
      expect(screen.getByText('Agent-First Memory Graph')).toBeInTheDocument();
    });

    // Refresh fails while cached overview has 0 nodes -> MUST show centered alert + Retry, not blank void
    rerender(
      <MemoryStudioView initialMode="map" scopeGen={0} refreshTick={1} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('cached-empty refresh 503');
    });
    expect(screen.queryByText('Agent-First Memory Graph')).not.toBeInTheDocument();

    // Retry recovers to populated graph
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await waitFor(() => {
      expect(container.querySelectorAll('g[data-node="true"]').length).toBe(1);
    });

    // Refresh fails while cached overview has populated nodes -> MUST keep graph visible AND show inline alert + Retry
    rerender(
      <MemoryStudioView initialMode="map" scopeGen={0} refreshTick={2} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('cached-populated refresh 502');
    });
    expect(container.querySelectorAll('g[data-node="true"]').length).toBe(1);

    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await waitFor(() => {
      expect(ovSpy).toHaveBeenCalledTimes(6);
      expect(screen.queryByRole('alert')).not.toBeInTheDocument();
    });
  });
});
