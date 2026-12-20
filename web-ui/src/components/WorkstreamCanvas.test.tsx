import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, act } from '@testing-library/react';
import { WorkstreamCanvas } from './WorkstreamCanvas';
import { api } from '../lib/api';
import type {
  AssetRecord,
  CanvasCard,
  CanvasLayout,
  GraphOverviewNode,
  Todo,
  Workstream,
  WorkstreamRefMeta,
} from '../types';

function makeWorkstream(overrides: Partial<Workstream> = {}): Workstream {
  return {
    id: 'ws-1',
    scope_id: 'scope-1',
    slug: 'ai-model-feature',
    title: 'Service Reliability Research',
    status: 'active',
    goal: 'Build robust telemetry pipeline',
    current_state: 'Current state fallback text for seeding when goal is blank.',
    repo_refs: [],
    canvas_layout: {},
    revision: 'rev-1',
    created_at: '2026-01-14T00:00:00Z',
    updated_at: '2026-01-16T00:00:00Z',
    ...overrides,
  };
}

function makeRefMeta(overrides: Partial<WorkstreamRefMeta> = {}): WorkstreamRefMeta {
  return {
    id: 'ref-1',
    workstream_id: 'ws-1',
    name: 'architecture.md',
    description: 'Core architecture notes',
    kind: 'markdown',
    content_bytes: 2048,
    created_at: '2026-01-14T00:00:00Z',
    updated_at: '2026-01-15T00:00:00Z',
    ...overrides,
  };
}

function makeTodo(overrides: Partial<Todo> = {}): Todo {
  return {
    id: 'todo-1',
    scope_id: 'scope-1',
    workstream_id: 'ws-1',
    title: 'Run simulation',
    description: '',
    status: 'next',
    priority: 1,
    due_at: null,
    source: 'user',
    blocker_reason: '',
    tags: [],
    revision: 't-rev-1',
    created_at: '2026-01-15T00:00:00Z',
    updated_at: '2026-01-15T00:00:00Z',
    ...overrides,
  };
}

function makeGraphNode(overrides: Partial<GraphOverviewNode> = {}): GraphOverviewNode {
  return {
    id: 'm-1',
    key: 'ops.service.pipeline',
    title: 'Ops Service Pipeline',
    domain: 'ops',
    layer: 'domain',
    status: 'active',
    is_init: false,
    freshness_profile: 'stable',
    description: 'Notes about service reliability research',
    pattern_key: 'model-feature',
    last_updated_at: '2026-01-15T00:00:00Z',
    load_next_count: 1,
    related_count: 1,
    degree: 2,
    linked_assets_count: 0,
    linked_skills_count: 0,
    aliases: [],
    ...overrides,
  };
}

function makeAsset(overrides: Partial<AssetRecord> = {}): AssetRecord {
  return {
    id: 'asset-1',
    scope_id: 'scope-1',
    uri: 's3://bucket/metrics.parquet',
    title: 'Service Metrics Parquet',
    description: 'Daily cross-service latency values',
    kind: 'parquet',
    storage_mode: 'remote',
    source_url: 'https://example.com/metrics.parquet',
    mount_name: 'default',
    remote_prefix: 'metrics/',
    local_blob_sha256: 'abc123',
    mime_type: 'application/octet-stream',
    byte_size: 4096,
    object_count: 1,
    etag: 'etag-1',
    schema: null,
    descriptor: {
      granularity: 'artifact',
      catalog_status: 'described',
      when_to_use: 'Use for latency analysis',
      not_for: '',
      aliases: [],
      entities: [],
      access_recipe: '',
      coverage: '',
    },
    current_version: 'v1',
    tags: [],
    derived_from: [],
    provenance: {},
    verification_status: 'verified',
    revision: 'a-rev-1',
    created_at: '2026-01-14T00:00:00Z',
    updated_at: '2026-01-15T00:00:00Z',
    ...overrides,
  };
}

function firePointer(
  el: Element,
  type: 'pointerdown' | 'pointermove',
  clientX: number,
  clientY: number
) {
  fireEvent(
    el,
    new MouseEvent(type, {
      bubbles: true,
      cancelable: true,
      clientX,
      clientY,
    })
  );
}

describe('WorkstreamCanvas', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('loads saved canvas layout with all card kinds, color fallbacks, dangling edges, todo statuses, and action callbacks', async () => {
    const graphSpy = vi.spyOn(api, 'graphOverview');
    const onOpenMemory = vi.fn();
    const onOpenRef = vi.fn();

    const savedCards: CanvasCard[] = [
      {
        id: 'c-goal',
        kind: 'goal',
        x: 40,
        y: 40,
        w: 320,
        h: 160,
        title: 'Primary Goal',
        body: 'Deliver deterministic pipeline',
        color: 'indigo',
      },
      {
        id: 'c-mem-full',
        kind: 'memory',
        x: 400,
        y: 40,
        w: 300,
        h: 150,
        title: 'Linked Memory',
        body: 'Memory body text',
        entity_key: 'mem.ops.core',
        color: 'emerald',
      },
      {
        id: 'c-mem-bare',
        kind: 'memory',
        x: 400,
        y: 220,
        w: 300,
        h: 150,
        title: 'Bare Memory Card',
      },
      {
        id: 'c-ref',
        kind: 'ref',
        x: 750,
        y: 40,
        w: 300,
        h: 150,
        title: 'design.md',
        body: 'Ref description',
        entity_key: 'ref-42',
        color: 'paper',
      },
      {
        id: 'c-asset',
        kind: 'asset',
        x: 750,
        y: 220,
        w: 300,
        h: 150,
        title: 'Dataset Asset',
        body: 's3://bucket/data',
        entity_key: 'asset-9',
        color: 'unknown-color' as CanvasCard['color'],
      },
      {
        id: 'c-todo',
        kind: 'todo',
        x: 40,
        y: 240,
        w: 320,
        h: 180,
        title: 'Active Todos',
        color: 'amber',
      },
      {
        id: 'c-note',
        kind: 'note',
        x: 40,
        y: 460,
        w: 280,
        h: 150,
        title: 'Empty Body Note',
        color: 'rose',
      },
    ];

    const ws = makeWorkstream({
      canvas_layout: {
        cards: savedCards,
        edges: [
          { id: 'e-valid', from: 'c-goal', to: 'c-mem-full' },
          { id: 'e-missing-from', from: 'nonexistent-from', to: 'c-mem-full' },
          { id: 'e-missing-to', from: 'c-goal', to: 'nonexistent-to' },
        ],
        viewport: { x: 15, y: 25, zoom: 1.1 },
      },
    });

    const todos: Todo[] = [
      makeTodo({ id: 't1', title: 'Done Task', status: 'done' }),
      makeTodo({ id: 't2', title: 'Blocked Task', status: 'blocked' }),
      makeTodo({ id: 't3', title: 'Next Task', status: 'next' }),
    ];

    const { container, rerender } = render(
      <WorkstreamCanvas
        workstream={ws}
        refsPreview={[]}
        todos={todos}
        onSaveLayout={vi.fn().mockResolvedValue(undefined)}
        onOpenMemory={onOpenMemory}
        onOpenRef={onOpenRef}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Primary Goal')).toBeInTheDocument();
    });
    expect(graphSpy).not.toHaveBeenCalled();

    // Viewport applied from saved layout
    expect(screen.getByText('110%')).toBeInTheDocument();

    // Only 1 valid edge path rendered (dangling edges skipped)
    const svgPaths = container.querySelectorAll('path[marker-end="url(#wb-arrow)"]');
    expect(svgPaths.length).toBe(1);

    // Todos rendered with distinct statuses
    expect(screen.getByText('Done Task')).toHaveClass('line-through');
    expect(screen.getByText('Blocked Task')).toBeInTheDocument();
    expect(screen.getByText('Next Task')).toBeInTheDocument();

    // Bare memory card has no Inspect Memory button; full memory card does
    expect(screen.getByText('Bare Memory Card')).toBeInTheDocument();
    expect(screen.getByText('mem.ops.core')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Inspect Memory/i }));
    expect(onOpenMemory).toHaveBeenCalledWith('mem.ops.core');

    // Ref card opens ref
    fireEvent.click(screen.getByRole('button', { name: /Read Document/i }));
    expect(onOpenRef).toHaveBeenCalledWith('ref-42');

    // Note card with undefined body falls back to ''
    const noteTextarea = screen.getByDisplayValue('Empty Body Note')
      .parentElement!.querySelector('textarea')!;
    expect(noteTextarea.value).toBe('');

    // Empty todos branch
    rerender(
      <WorkstreamCanvas
        workstream={ws}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={vi.fn().mockResolvedValue(undefined)}
        onOpenMemory={onOpenMemory}
        onOpenRef={onOpenRef}
      />
    );
    expect(screen.getByText('No todos bound to this workstream yet.')).toBeInTheDocument();
  });

  it('handles saved canvas layout without edges/viewport and with partial undefined viewport fields', async () => {
    const wsNoViewport = makeWorkstream({
      id: 'ws-no-vp',
      canvas_layout: {
        cards: [
          {
            id: 'c1',
            kind: 'goal',
            x: 10,
            y: 20,
            w: 200,
            h: 120,
            title: 'Card Without Viewport',
          },
        ],
      },
    });

    const { rerender } = render(
      <WorkstreamCanvas
        workstream={wsNoViewport}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={vi.fn().mockResolvedValue(undefined)}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Card Without Viewport')).toBeInTheDocument();
    });
    expect(screen.getByText('92%')).toBeInTheDocument();

    // Rerender with new workstream id and partial viewport (undefined x/y/zoom)
    const wsPartialVp = makeWorkstream({
      id: 'ws-partial-vp',
      canvas_layout: {
        cards: [
          {
            id: 'c2',
            kind: 'goal',
            x: 10,
            y: 20,
            w: 200,
            h: 120,
            title: 'Card Partial Viewport',
          },
        ],
        edges: [],
        viewport: {} as CanvasLayout['viewport'],
      },
    });

    rerender(
      <WorkstreamCanvas
        workstream={wsPartialVp}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={vi.fn().mockResolvedValue(undefined)}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Card Partial Viewport')).toBeInTheDocument();
    });
    expect(screen.getByText('92%')).toBeInTheDocument();
  });

  it('auto-seeds layout from graphOverview with refs, without refs + blank goal fallback, and gracefully on API error', async () => {
    const graphSpy = vi.spyOn(api, 'graphOverview').mockResolvedValueOnce({
      init_keys: ['init.node'],
      domain_counts: { ops: 3 },
      edges: [],
      nodes: [
        makeGraphNode({
          id: 'm1',
          key: 'ops.service.telemetry',
          title: 'Ops Service Telemetry',
          description: 'Matches both tokens',
          is_init: false,
        }),
        makeGraphNode({
          id: 'm2',
          key: 'init.node',
          title: 'Init Memory',
          description: 'General entry node',
          is_init: true,
        }),
        makeGraphNode({
          id: 'm3',
          key: 'pipeline.only',
          title: 'Pipeline Node',
          description: 'Matches one token',
          is_init: true,
        }),
        makeGraphNode({
          id: 'm4',
          key: 'unrelated.node',
          title: 'Unrelated',
          description: 'No match',
          is_init: false,
        }),
      ],
    });

    const refs = [
      makeRefMeta({ id: 'r1', name: 'ref-1.md', description: 'Ref 1' }),
      makeRefMeta({ id: 'r2', name: 'ref-2.md', description: 'Ref 2' }),
    ];

    const { rerender } = render(
      <WorkstreamCanvas
        workstream={makeWorkstream({ id: 'ws-seed-1', canvas_layout: {} })}
        refsPreview={refs}
        todos={[]}
        onSaveLayout={vi.fn().mockResolvedValue(undefined)}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Ops Service Telemetry')).toBeInTheDocument();
    });
    expect(screen.getByText('ref-1.md')).toBeInTheDocument();
    expect(screen.getByText('ref-2.md')).toBeInTheDocument();
    expect(screen.getByText('Init Memory')).toBeInTheDocument();
    expect(screen.queryByText('Unrelated')).not.toBeInTheDocument();

    // Case 2: No refs + empty goal falls back to current_state, connects memories to goal
    graphSpy.mockResolvedValueOnce({
      init_keys: [],
      domain_counts: {},
      edges: [],
      nodes: [
        makeGraphNode({
          id: 'm5',
          key: 'reliability.only',
          title: 'Reliability Connected To Goal',
          description: 'Reliability details',
          is_init: false,
        }),
      ],
    });

    rerender(
      <WorkstreamCanvas
        workstream={makeWorkstream({
          id: 'ws-seed-2',
          goal: '',
          current_state: 'Fallback state snippet',
          canvas_layout: { cards: [] },
        })}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={vi.fn().mockResolvedValue(undefined)}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Reliability Connected To Goal')).toBeInTheDocument();
    });
    expect(screen.getByText('Fallback state snippet')).toBeInTheDocument();

    // Case 3: graphOverview rejects -> falls back to goal + todo cards
    graphSpy.mockRejectedValueOnce(new Error('network error'));

    rerender(
      <WorkstreamCanvas
        workstream={makeWorkstream({
          id: 'ws-seed-3',
          title: 'Error Fallback WS',
          canvas_layout: {},
        })}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={vi.fn().mockResolvedValue(undefined)}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Error Fallback WS')).toBeInTheDocument();
    });
  });

  it('aborts state updates if unmounted before auto-seed resolves or rejects', async () => {
    // Unmount before resolve
    let resolveGraph!: (v: Awaited<ReturnType<typeof api.graphOverview>>) => void;
    const graphSpy = vi.spyOn(api, 'graphOverview').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveGraph = res;
        })
    );

    const { unmount } = render(
      <WorkstreamCanvas
        workstream={makeWorkstream({ id: 'ws-cancel-resolve', canvas_layout: {} })}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={vi.fn().mockResolvedValue(undefined)}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );
    unmount();
    resolveGraph({ init_keys: [], domain_counts: {}, nodes: [], edges: [] });
    await Promise.resolve();

    // Unmount before reject
    let rejectGraph!: (err: Error) => void;
    graphSpy.mockImplementationOnce(
      () =>
        new Promise((_, rej) => {
          rejectGraph = rej;
        })
    );

    const view2 = render(
      <WorkstreamCanvas
        workstream={makeWorkstream({ id: 'ws-cancel-reject', canvas_layout: {} })}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={vi.fn().mockResolvedValue(undefined)}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );
    view2.unmount();
    rejectGraph(new Error('aborted'));
    await Promise.resolve();
    expect(graphSpy).toHaveBeenCalledTimes(2);
  });

  it('supports panning, dragging cards, ignoring idle moves and non-target pointerDown, and zoom controls', async () => {
    const ws = makeWorkstream({
      canvas_layout: {
        cards: [
          { id: 'c1', kind: 'goal', x: 80, y: 80, w: 300, h: 140, title: 'Card One' },
          { id: 'c2', kind: 'note', x: 420, y: 80, w: 280, h: 140, title: 'Card Two', body: 'Body' },
        ],
        edges: [],
        viewport: { x: 0, y: 0, zoom: 1 },
      },
    });

    const { container } = render(
      <WorkstreamCanvas
        workstream={ws}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={vi.fn().mockResolvedValue(undefined)}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Card One')).toBeInTheDocument();
    });

    const dotGrid = container.querySelector('.canvas-dot-grid') as HTMLDivElement;
    const transformLayer = dotGrid.firstElementChild as HTMLDivElement;

    // Idle pointerMove does nothing
    firePointer(dotGrid, 'pointermove', 50, 50);
    expect(transformLayer.style.transform).toBe('translate(0px, 0px) scale(1)');

    // PointerDown on inner child (e.target !== e.currentTarget) does not start pan
    firePointer(transformLayer, 'pointerdown', 10, 10);
    firePointer(dotGrid, 'pointermove', 60, 60);
    expect(transformLayer.style.transform).toBe('translate(0px, 0px) scale(1)');

    // Pan canvas via background pointerDown -> pointerMove -> pointerUp / pointerLeave
    firePointer(dotGrid, 'pointerdown', 100, 100);
    firePointer(dotGrid, 'pointermove', 145, 130);
    expect(transformLayer.style.transform).toBe('translate(45px, 30px) scale(1)');
    fireEvent.pointerUp(dotGrid);
    fireEvent.pointerLeave(dotGrid);

    // Drag Card One via its header
    const cardOneHeader = screen.getByText('goal').closest('.cursor-move')!;
    firePointer(cardOneHeader, 'pointerdown', 200, 200);
    firePointer(dotGrid, 'pointermove', 224, 216);
    fireEvent.pointerUp(dotGrid);

    // Snapped to 8px grid: (80 + 24) = 104, (80 + 16) = 96; dirty indicator shown
    const cardOneEl = screen.getByText('Card One').closest('.absolute.flex') as HTMLDivElement;
    expect(cardOneEl.style.left).toBe('104px');
    expect(cardOneEl.style.top).toBe('96px');
    expect(screen.getByRole('button', { name: 'Save Canvas*' })).toBeInTheDocument();

    // Zoom out and zoom in with clamping + reset view
    const zoomOutBtn = screen.getByTitle('Zoom out');
    const zoomInBtn = screen.getByTitle('Zoom in');
    const resetBtn = screen.getByTitle('Reset view');

    for (let i = 0; i < 8; i++) fireEvent.click(zoomOutBtn);
    expect(screen.getByText('50%')).toBeInTheDocument();

    for (let i = 0; i < 12; i++) fireEvent.click(zoomInBtn);
    expect(screen.getByText('150%')).toBeInTheDocument();

    fireEvent.click(resetBtn);
    expect(screen.getByText('92%')).toBeInTheDocument();
    expect(transformLayer.style.transform).toBe('translate(0px, 0px) scale(0.92)');
  });

  it('adds sticky notes, edits title and body, and deletes selected and unselected cards with edge cleanup', async () => {
    const ws = makeWorkstream({
      canvas_layout: {
        cards: [
          { id: 'c1', kind: 'goal', x: 50, y: 50, w: 300, h: 140, title: 'Goal A' },
          { id: 'c2', kind: 'goal', x: 400, y: 50, w: 300, h: 140, title: 'Goal B' },
          { id: 'c3', kind: 'goal', x: 750, y: 50, w: 300, h: 140, title: 'Goal C' },
        ],
        edges: [
          { id: 'e1', from: 'c1', to: 'c2' },
          { id: 'e2', from: 'c2', to: 'c1' },
          { id: 'e3', from: 'c2', to: 'c3' },
        ],
        viewport: { x: 0, y: 0, zoom: 1 },
      },
    });

    render(
      <WorkstreamCanvas
        workstream={ws}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={vi.fn().mockResolvedValue(undefined)}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Goal A')).toBeInTheDocument();
    });

    // Add sticky note (automatically becomes selectedCardId)
    fireEvent.click(screen.getByRole('button', { name: /Sticky Note/i }));
    const noteTitleInput = screen.getByDisplayValue('Synthesis Note');
    fireEvent.change(noteTitleInput, { target: { value: 'Updated Note Title' } });
    expect(screen.getByDisplayValue('Updated Note Title')).toBeInTheDocument();

    const noteBodyTextarea = screen.getByDisplayValue(/Capture a key decision/i);
    fireEvent.change(noteBodyTextarea, { target: { value: 'Updated Note Body' } });
    expect(screen.getByDisplayValue('Updated Note Body')).toBeInTheDocument();

    // Delete unselected card (Goal A) while note is selected -> selectedCardId !== id branch
    const removeButtons = screen.getAllByTitle('Remove card');
    fireEvent.click(removeButtons[0]);
    expect(screen.queryByText('Goal A')).not.toBeInTheDocument();

    // Delete currently selected card (note) -> selectedCardId === id branch
    const remainingRemoveBtns = screen.getAllByTitle('Remove card');
    fireEvent.click(remainingRemoveBtns[remainingRemoveBtns.length - 1]);
    expect(screen.queryByDisplayValue('Updated Note Title')).not.toBeInTheDocument();
  });

  it('connects cards in connect mode, avoids duplicates, cancels on self-click, preserves connectFrom highlight on backdrop click, and toggles mode off', async () => {
    const ws = makeWorkstream({
      canvas_layout: {
        cards: [
          { id: 'c1', kind: 'goal', x: 50, y: 50, w: 300, h: 140, title: 'Source Card' },
          { id: 'c2', kind: 'goal', x: 420, y: 50, w: 300, h: 140, title: 'Target Card' },
        ],
        edges: [],
        viewport: { x: 0, y: 0, zoom: 1 },
      },
    });

    const { container } = render(
      <WorkstreamCanvas
        workstream={ws}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={vi.fn().mockResolvedValue(undefined)}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Source Card')).toBeInTheDocument();
    });

    // Clicking card when connectMode is false simply selects it
    fireEvent.click(screen.getByText('Source Card'));
    const sourceCardEl = screen.getByText('Source Card').closest('.absolute.flex')!;
    expect(sourceCardEl).toHaveClass('ring-2');

    // Enable connect mode
    fireEvent.click(screen.getByRole('button', { name: /Connect Cards/i }));
    expect(screen.getByRole('button', { name: /Connect: pick source/i })).toBeInTheDocument();

    // Pick source card
    fireEvent.click(screen.getByText('Source Card'));
    expect(screen.getByRole('button', { name: /Click target card/i })).toBeInTheDocument();

    // Click background to clear selectedCardId while keeping connectFrom === 'c1'
    const dotGrid = container.querySelector('.canvas-dot-grid')!;
    firePointer(dotGrid, 'pointerdown', 5, 5);
    fireEvent.pointerUp(dotGrid);
    expect(sourceCardEl).toHaveClass('ring-2');

    // Click target card -> creates edge c1 -> c2
    fireEvent.click(screen.getByText('Target Card'));
    expect(container.querySelectorAll('path[marker-end="url(#wb-arrow)"]').length).toBe(1);
    expect(screen.getByRole('button', { name: /Connect: pick source/i })).toBeInTheDocument();

    // Attempt duplicate edge c1 -> c2 -> no second edge added
    fireEvent.click(screen.getByText('Source Card'));
    fireEvent.click(screen.getByText('Target Card'));
    expect(container.querySelectorAll('path[marker-end="url(#wb-arrow)"]').length).toBe(1);

    // Click same card twice -> cancels connectFrom
    fireEvent.click(screen.getByText('Source Card'));
    expect(screen.getByRole('button', { name: /Click target card/i })).toBeInTheDocument();
    fireEvent.click(screen.getByText('Source Card'));
    expect(screen.getByRole('button', { name: /Connect: pick source/i })).toBeInTheDocument();

    // Toggle connect mode off
    fireEvent.click(screen.getByRole('button', { name: /Connect: pick source/i }));
    expect(screen.getByRole('button', { name: /Connect Cards/i })).toBeInTheDocument();
  });

  it('opens pin modal, lazy-loads libraries once, filters and pins memories/refs/assets, and closes via X and backdrop', async () => {
    const graphSpy = vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: [],
      domain_counts: {},
      edges: [],
      nodes: [
        makeGraphNode({
          id: 'm1',
          key: 'alpha.key',
          title: 'Alpha Mem Title',
          description: 'Alpha desc',
        }),
        makeGraphNode({
          id: 'm2',
          key: 'beta.key',
          title: 'Beta Mem Title',
          description: 'UniqueDescKeyword',
        }),
      ],
    });
    const assetsSpy = vi.spyOn(api, 'listAssets').mockResolvedValue({
      assets: [
        makeAsset({ id: 'a1', title: 'Alpha Asset', uri: 's3://bucket/alpha.parquet' }),
        makeAsset({ id: 'a2', title: 'Beta Asset', uri: 's3://bucket/beta.parquet' }),
      ],
    });

    const ws = makeWorkstream({
      canvas_layout: {
        cards: [{ id: 'c1', kind: 'goal', x: 50, y: 50, w: 300, h: 140, title: 'Goal' }],
        edges: [],
        viewport: { x: 0, y: 0, zoom: 1 },
      },
    });
    const refs = [
      makeRefMeta({ id: 'r1', name: 'plan.md', description: 'Plan doc' }),
      makeRefMeta({ id: 'r2', name: 'notes.md', description: 'Notes doc' }),
    ];

    render(
      <WorkstreamCanvas
        workstream={ws}
        refsPreview={refs}
        todos={[]}
        onSaveLayout={vi.fn().mockResolvedValue(undefined)}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Goal')).toBeInTheDocument();
    });

    // Open pin modal -> lazy loads memories and assets
    fireEvent.click(screen.getByRole('button', { name: /Pin Memory \/ Ref \/ Asset/i }));
    await waitFor(() => {
      expect(screen.getByText('Alpha Mem Title')).toBeInTheDocument();
    });
    expect(graphSpy).toHaveBeenCalledTimes(1);
    expect(assetsSpy).toHaveBeenCalledWith({ limit: 100, exclude_skills: true });

    // Filter memories by key, title, description, then no match, then clear
    const filterInput = screen.getByPlaceholderText('Filter memorys…');
    fireEvent.change(filterInput, { target: { value: 'alpha.key' } });
    expect(screen.getByText('Alpha Mem Title')).toBeInTheDocument();
    expect(screen.queryByText('Beta Mem Title')).not.toBeInTheDocument();

    fireEvent.change(filterInput, { target: { value: 'Beta Mem Title' } });
    expect(screen.getByText('Beta Mem Title')).toBeInTheDocument();

    fireEvent.change(filterInput, { target: { value: 'UniqueDescKeyword' } });
    expect(screen.getByText('Beta Mem Title')).toBeInTheDocument();

    fireEvent.change(filterInput, { target: { value: 'nomatch-xyz' } });
    expect(screen.queryByText('Beta Mem Title')).not.toBeInTheDocument();

    fireEvent.change(filterInput, { target: { value: '' } });
    fireEvent.click(screen.getByText('Alpha Mem Title'));
    // Modal closes and card pinned
    expect(screen.queryByText('Pin Knowledge Card to Canvas')).not.toBeInTheDocument();
    expect(screen.getByText('Alpha Mem Title')).toBeInTheDocument();

    // Reopen modal -> does NOT re-fetch memories or assets
    fireEvent.click(screen.getByRole('button', { name: /Pin Memory \/ Ref \/ Asset/i }));
    expect(graphSpy).toHaveBeenCalledTimes(1);
    expect(assetsSpy).toHaveBeenCalledWith({ limit: 100, exclude_skills: true });

    // Switch to refs tab, filter, and pin a ref
    fireEvent.click(screen.getByRole('button', { name: 'refs' }));
    const refFilter = screen.getByPlaceholderText('Filter refs…');
    expect(screen.getByText('plan.md')).toBeInTheDocument();
    expect(screen.getByText('notes.md')).toBeInTheDocument();
    fireEvent.change(refFilter, { target: { value: 'plan' } });
    expect(screen.getByText('plan.md')).toBeInTheDocument();
    expect(screen.queryByText('notes.md')).not.toBeInTheDocument();
    fireEvent.click(screen.getByText('plan.md'));
    expect(screen.queryByText('Pin Knowledge Card to Canvas')).not.toBeInTheDocument();

    // Reopen modal -> switch to assets tab, clear filter, filter, and pin asset
    fireEvent.click(screen.getByRole('button', { name: /Pin Memory \/ Ref \/ Asset/i }));
    fireEvent.click(screen.getByRole('button', { name: 'assets' }));
    const assetFilter = screen.getByPlaceholderText('Filter assets…');
    fireEvent.change(assetFilter, { target: { value: '' } });
    expect(screen.getByText('Alpha Asset')).toBeInTheDocument();
    expect(screen.getByText('Beta Asset')).toBeInTheDocument();
    fireEvent.change(assetFilter, { target: { value: 'Beta' } });
    expect(screen.queryByText('Alpha Asset')).not.toBeInTheDocument();
    fireEvent.click(screen.getByText('Beta Asset'));
    expect(screen.queryByText('Pin Knowledge Card to Canvas')).not.toBeInTheDocument();

    // Reopen modal -> inner click stops propagation, X button closes, backdrop closes
    fireEvent.click(screen.getByRole('button', { name: /Pin Memory \/ Ref \/ Asset/i }));
    fireEvent.click(screen.getByText('Pin Knowledge Card to Canvas'));
    expect(screen.getByText('Pin Knowledge Card to Canvas')).toBeInTheDocument();

    const closeBtn = screen
      .getByText('Pin Knowledge Card to Canvas')
      .parentElement!.querySelector('button')!;
    fireEvent.click(closeBtn);
    expect(screen.queryByText('Pin Knowledge Card to Canvas')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Pin Memory \/ Ref \/ Asset/i }));
    const backdrop = screen.getByText('Pin Knowledge Card to Canvas').closest('.fixed')!;
    fireEvent.click(backdrop);
    expect(screen.queryByText('Pin Knowledge Card to Canvas')).not.toBeInTheDocument();
  });

  it('saves canvas layout with pending Saving state, Saved to OpLog toast, and 2s timer reset', async () => {
    vi.useFakeTimers();
    let resolveSave!: () => void;
    const onSaveLayout = vi.fn(
      () =>
        new Promise<void>((res) => {
          resolveSave = res;
        })
    );

    const ws = makeWorkstream({
      canvas_layout: {
        cards: [{ id: 'c1', kind: 'goal', x: 50, y: 50, w: 300, h: 140, title: 'Saved Card' }],
        edges: [],
        viewport: { x: 10, y: 20, zoom: 0.92 },
      },
    });

    render(
      <WorkstreamCanvas
        workstream={ws}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={onSaveLayout}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );

    await act(async () => {
      await Promise.resolve();
    });

    expect(screen.getByText('Saved Card')).toBeInTheDocument();

    const saveBtn = screen.getByRole('button', { name: 'Save Canvas' });
    fireEvent.click(saveBtn);

    expect(screen.getByRole('button', { name: 'Saving…' })).toBeDisabled();
    expect(onSaveLayout).toHaveBeenCalledWith(
      {
        cards: ws.canvas_layout.cards,
        edges: [],
        viewport: { x: 10, y: 20, zoom: 0.92 },
      },
      'rev-1'
    );

    await act(async () => {
      resolveSave();
      await Promise.resolve();
    });

    expect(screen.getByRole('button', { name: /Saved to OpLog/i })).toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(2000);
    });

    expect(screen.getByRole('button', { name: 'Save Canvas' })).toBeInTheDocument();
  });

  it('revalidates clean canvas on revision change, preserves dirty draft & empty saved canvas, handles in-flight edits and OCC save errors', async () => {
    let resolveSave!: () => void;
    const onSaveLayout = vi
      .fn()
      .mockImplementationOnce(
        () =>
          new Promise<void>((res) => {
            resolveSave = res;
          })
      )
      .mockRejectedValueOnce(new Error('409 Conflict: modified remotely'))
      .mockRejectedValueOnce('raw save error');

    const wsV1 = makeWorkstream({
      id: 'ws-occ',
      revision: 'rev-1',
      canvas_layout: {
        cards: [{ id: 'c1', kind: 'goal', x: 50, y: 50, w: 300, h: 140, title: 'Rev 1 Card' }],
        edges: [],
        viewport: { x: 0, y: 0, zoom: 0.92 },
      },
    });
    const wsV2 = makeWorkstream({
      id: 'ws-occ',
      revision: 'rev-2',
      canvas_layout: {
        cards: [{ id: 'c1', kind: 'goal', x: 50, y: 50, w: 300, h: 140, title: 'Rev 2 Card' }],
        edges: [],
        viewport: { x: 0, y: 0, zoom: 0.92 },
      },
    });

    const { rerender } = render(
      <WorkstreamCanvas
        workstream={wsV1}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={onSaveLayout}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByText('Rev 1 Card')).toBeInTheDocument());

    // Clean canvas revalidates when same-workstream revision advances
    rerender(
      <WorkstreamCanvas
        workstream={wsV2}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={onSaveLayout}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByText('Rev 2 Card')).toBeInTheDocument());

    // Local edit makes canvas dirty -> background revision change MUST preserve local draft!
    fireEvent.click(screen.getByRole('button', { name: /Sticky Note/i }));
    expect(screen.getByDisplayValue('Synthesis Note')).toBeInTheDocument();

    const wsV3 = makeWorkstream({
      id: 'ws-occ',
      revision: 'rev-3',
      canvas_layout: {
        cards: [{ id: 'c1', kind: 'goal', x: 50, y: 50, w: 300, h: 140, title: 'Rev 3 Card' }],
        edges: [],
        viewport: { x: 0, y: 0, zoom: 0.92 },
      },
    });
    rerender(
      <WorkstreamCanvas
        workstream={wsV3}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={onSaveLayout}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );
    expect(screen.getByDisplayValue('Synthesis Note')).toBeInTheDocument();
    expect(screen.queryByText('Rev 3 Card')).not.toBeInTheDocument();

    // Start save, make another edit while save is in-flight -> dirty MUST remain true after save resolves!
    fireEvent.click(screen.getByRole('button', { name: /Save Canvas/ }));
    expect(onSaveLayout).toHaveBeenCalledWith(expect.any(Object), 'rev-2');
    fireEvent.click(screen.getByRole('button', { name: /Sticky Note/i }));
    resolveSave();
    await waitFor(() => expect(screen.getByRole('button', { name: /Saved to OpLog/i })).toBeInTheDocument());
    // Still dirty because of edit during save -> button keeps indigo dirty styling
    expect(screen.getByRole('button', { name: /Saved to OpLog/i }).className).toContain('bg-indigo-600');

    // Error & non-Error save rejections display alert banner
    fireEvent.click(screen.getByRole('button', { name: /Saved to OpLog/i }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('409 Conflict: modified remotely');
    });
    fireEvent.click(screen.getByRole('button', { name: /Saved to OpLog/i }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('Failed to save canvas');
    });

    // Intentionally saved empty canvas (`cards: []` WITH `viewport`) is preserved without auto-seeding
    const graphSpy = vi.spyOn(api, 'graphOverview');
    rerender(
      <WorkstreamCanvas
        workstream={makeWorkstream({
          id: 'ws-empty-saved',
          revision: 'rev-e1',
          canvas_layout: { cards: [], edges: [], viewport: { x: 0, y: 0, zoom: 1 } },
        })}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={onSaveLayout}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByText('100%')).toBeInTheDocument());
    expect(graphSpy).not.toHaveBeenCalled();
  });

  it('advances revision across consecutive dirty saves and never wipes notes created during async auto-seed', async () => {
    // User adds a sticky note while async graphOverview() auto-seed is still in-flight -> note MUST survive!
    let resolveGraph!: (v: Awaited<ReturnType<typeof api.graphOverview>>) => void;
    vi.spyOn(api, 'graphOverview').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveGraph = res;
        })
    );
    const saveCalls: (string | undefined)[] = [];
    let resolveFirstSave!: (rev: string) => void;
    const onSave = vi
      .fn()
      .mockImplementationOnce((_layout: CanvasLayout, rev?: string) => {
        saveCalls.push(rev);
        return new Promise<string>((res) => {
          resolveFirstSave = res;
        });
      })
      .mockImplementationOnce((_layout: CanvasLayout, rev?: string) => {
        saveCalls.push(rev);
        return Promise.resolve('rev-3');
      });

    const wsInit = makeWorkstream({ id: 'ws-occ-seed', revision: 'rev-1', canvas_layout: {} });
    const { rerender } = render(
      <WorkstreamCanvas
        workstream={wsInit}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={onSave}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );

    // User creates a sticky note BEFORE graphOverview finishes
    fireEvent.click(screen.getByRole('button', { name: /Sticky Note/i }));
    expect(screen.getByDisplayValue('Synthesis Note')).toBeInTheDocument();

    // Now async auto-seed resolves -> MUST NOT overwrite user's newly created sticky note!
    resolveGraph({
      init_keys: [],
      domain_counts: {},
      edges: [],
      nodes: [makeGraphNode({ key: 'seed.node', title: 'Auto Seed Node', is_init: true })],
    });
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.getByDisplayValue('Synthesis Note')).toBeInTheDocument();
    expect(screen.queryByText('Auto Seed Node')).not.toBeInTheDocument();

    // Save #1 sends rev-1; user keeps editing while Save #1 is in-flight; parent refreshes to rev-2;
    // Save #2 MUST send rev-2 (not stale rev-1)!
    fireEvent.click(screen.getByRole('button', { name: /Save Canvas/ }));
    expect(saveCalls).toEqual(['rev-1']);
    fireEvent.click(screen.getByRole('button', { name: /Sticky Note/i }));
    resolveFirstSave('rev-2');
    await waitFor(() => expect(screen.getByRole('button', { name: /Saved to OpLog/i })).toBeInTheDocument());

    rerender(
      <WorkstreamCanvas
        workstream={makeWorkstream({ id: 'ws-occ-seed', revision: 'rev-2', canvas_layout: {} })}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={onSave}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );
    fireEvent.click(screen.getByRole('button', { name: /Saved to OpLog/i }));
    await waitFor(() => expect(saveCalls).toEqual(['rev-1', 'rev-2']));
  });
});
