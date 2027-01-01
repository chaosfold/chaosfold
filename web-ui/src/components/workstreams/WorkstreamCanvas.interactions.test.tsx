import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, act } from '@testing-library/react';
import { WorkstreamCanvas } from '../WorkstreamCanvas';
import { api, ApiError } from '../../lib/api';
import type { CanvasLayout } from '../../types';
import { makeWorkstream, makeRefMeta, makeGraphNode, makeAsset, firePointer } from '../../test/workstreams/canvasFixtures';

describe('WorkstreamCanvas interactions & OCC', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  afterEach(() => {
    vi.useRealTimers();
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

  it('S7_05 R1: Reload Latest preserves draft on reload failure and never advances loadedRevRef if user edits during async graphOverview', async () => {
    let resolveReloadGraph!: (v: Awaited<ReturnType<typeof api.graphOverview>>) => void;
    const graphSpy = vi
      .spyOn(api, 'graphOverview')
      .mockResolvedValueOnce({ init_keys: [], domain_counts: {}, edges: [], nodes: [] })
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveReloadGraph = res;
          })
      );
    const saveRevs: (string | undefined)[] = [];
    const onSave = vi
      .fn()
      .mockImplementationOnce((_layout: CanvasLayout, rev?: string) => {
        saveRevs.push(rev);
        return Promise.reject(
          new ApiError(409, 'revision_conflict', { error: 'revision_conflict', actual: 'rev-2' })
        );
      })
      .mockImplementationOnce((_layout: CanvasLayout, rev?: string) => {
        saveRevs.push(rev);
        return Promise.reject(
          new ApiError(409, 'revision_conflict', { error: 'revision_conflict', actual: 'rev-2' })
        );
      });
    const onReloadLatest = vi
      .fn()
      .mockResolvedValueOnce(undefined) // background refresh after 1st 409
      .mockRejectedValueOnce(new Error('reload network failed'))
      .mockResolvedValueOnce(undefined);

    const wsV1 = makeWorkstream({ id: 'ws-reload-r1', revision: 'rev-1', canvas_layout: {} });
    const { rerender } = render(
      <WorkstreamCanvas
        workstream={wsV1}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={onSave}
        onReloadLatest={onReloadLatest}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByRole('button', { name: 'Save Canvas' })).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: /Sticky Note/i }));
    fireEvent.click(screen.getByRole('button', { name: /Save Canvas\*/ }));
    await waitFor(() =>
      expect(screen.getByRole('button', { name: 'Reload Latest' })).toBeInTheDocument()
    );

    // 1. Failing Reload Latest keeps local draft & conflict banner intact and surfaces error
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    await waitFor(() =>
      expect(screen.getByText('reload network failed')).toBeInTheDocument()
    );
    expect(screen.getByRole('button', { name: 'Reload Latest' })).toBeInTheDocument();
    expect(screen.getByDisplayValue('Synthesis Note')).toBeInTheDocument();

    // 2. Remote updates to rev-2 with empty layout; Reload Latest starts async graphOverview,
    // user edits BEFORE graphOverview resolves -> loadedRevRef MUST stay 'rev-1' (never silently save old draft under 'rev-2')!
    rerender(
      <WorkstreamCanvas
        workstream={makeWorkstream({ id: 'ws-reload-r1', revision: 'rev-2', canvas_layout: {} })}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={onSave}
        onReloadLatest={onReloadLatest}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    await waitFor(() => expect(graphSpy).toHaveBeenCalledTimes(2));
    // User adds another note while async auto-seed graphOverview is still pending
    fireEvent.click(screen.getByRole('button', { name: /Sticky Note/i }));
    resolveReloadGraph({ init_keys: [], domain_counts: {}, edges: [], nodes: [] });
    await Promise.resolve();
    await Promise.resolve();

    // Saving now MUST still send 'rev-1' (not 'rev-2')
    fireEvent.click(screen.getByRole('button', { name: /Save Canvas\*/ }));
    await waitFor(() => expect(saveRevs).toEqual(['rev-1', 'rev-1']));

    // 3. Regression: when Reload Latest is superseded by SSE (returns false),
    // local draft & conflict banner MUST remain intact instead of discarding draft onto stale R1!
    onReloadLatest.mockResolvedValueOnce(false);
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    await waitFor(() =>
      expect(screen.getByText(/Reload was superseded by a live refresh/)).toBeInTheDocument()
    );
    expect(screen.getByRole('button', { name: 'Reload Latest' })).toBeInTheDocument();
  });

  it('editing after a 409 conflict preserves conflict banner and Overwrite succeeds with fresh revision', async () => {
    const saveCalls: Array<{ expectedRev?: string; cardCount: number }> = [];
    const onSaveLayout = vi
      .fn()
      .mockImplementationOnce((layout: CanvasLayout, expectedRev?: string) => {
        saveCalls.push({ expectedRev, cardCount: (layout.cards ?? []).length });
        return Promise.reject(
          new ApiError(409, 'revision_conflict', { error: 'revision_conflict', actual: 'rev-2' })
        );
      })
      .mockImplementationOnce((layout: CanvasLayout, expectedRev?: string) => {
        saveCalls.push({ expectedRev, cardCount: (layout.cards ?? []).length });
        return Promise.resolve();
      });

    const wsV1 = makeWorkstream({
      id: 'ws-a10-conflict',
      revision: 'rev-1',
      canvas_layout: {
        cards: [{ id: 'c1', kind: 'goal', x: 50, y: 50, w: 300, h: 140, title: 'Base Card' }],
        edges: [],
        viewport: { x: 0, y: 0, zoom: 0.92 },
      },
    });

    render(
      <WorkstreamCanvas
        workstream={wsV1}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={onSaveLayout}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByText('Base Card')).toBeInTheDocument());

    // First edit + Save triggers 409 with authoritative actual revision `rev-2`.
    fireEvent.click(screen.getByRole('button', { name: /Sticky Note/i }));
    fireEvent.click(screen.getByRole('button', { name: /Save Canvas\*/ }));
    await waitFor(() =>
      expect(screen.getByRole('button', { name: 'Overwrite' })).toBeInTheDocument()
    );

    // User edits canvas again AFTER 409 -> conflict banner & Overwrite MUST remain intact!
    fireEvent.click(screen.getByRole('button', { name: /Sticky Note/i }));
    expect(screen.getByRole('button', { name: 'Overwrite' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Reload Latest' })).toBeInTheDocument();

    // Clicking Overwrite commits the updated draft (3 cards) using authoritative `rev-2`.
    fireEvent.click(screen.getByRole('button', { name: 'Overwrite' }));
    await waitFor(() => {
      expect(saveCalls).toEqual([
        { expectedRev: 'rev-1', cardCount: 2 },
        { expectedRev: 'rev-2', cardCount: 3 },
      ]);
    });
    expect(screen.queryByRole('button', { name: 'Overwrite' })).not.toBeInTheDocument();
  });
});
