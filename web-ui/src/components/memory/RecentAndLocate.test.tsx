import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { MemoryStudioView } from '../MemoryStudioView';
import { api } from '../../lib/api';
import type {
  GraphOverviewNode,
  GraphOverviewResponse,
  LocateResponse,
} from '../../types';
import {
  makeCrossEntity,
  makeLocateHit,
  makeLocateResponse,
  makeNavigateResponse,
  makeOverview,
  makeOverviewNode,
} from '../../test/appMemory/memoryFixtures';

describe('MemoryStudioView Recent Updates & White-Box Search Lab', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [],
      total: 0,
      status_counts: { inbox: 0 },
    });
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

    expect(screen.getByText('3 docs')).toBeInTheDocument();
    expect(screen.getByText('0 docs')).toBeInTheDocument();
    expect(screen.getByText(/Transparent OR Relaxation:/)).toBeInTheDocument();
    expect(screen.getByText(/Dropped 0-doc term using OR fallback/)).toBeInTheDocument();

    expect(
      screen.getByText(
        'Guardrail (alpha-service.root): Always use p99 rollup and mode="rollup" for latency telemetry.'
      )
    ).toBeInTheDocument();
    fireEvent.click(screen.getAllByRole('button', { name: 'Inspect Memory' })[0]);
    expect(onOpenMemory).toHaveBeenCalledWith('ops.svc1001.rollup');

    fireEvent.click(screen.getByRole('button', { name: 'ops.metricsapi.auth' }));
    expect(onOpenMemory).toHaveBeenCalledWith('ops.metricsapi.auth');

    expect(screen.getByText('Workstream snippet text')).toBeInTheDocument();
    expect(screen.getByText('Learning snippet text')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Open in ws-alpha/ }));
    expect(onOpenWorkstream).toHaveBeenCalledWith('ws-alpha', 'overview');
    fireEvent.click(screen.getByRole('button', { name: /Open in ws-beta/ }));
    expect(onOpenWorkstream).toHaveBeenCalledWith('ws-beta', 'refs');

    rerender(
      <MemoryStudioView initialQuery="SVC.1001" refreshTick={0} onOpenMemory={onOpenMemory} />
    );
    expect(screen.queryByRole('button', { name: /Open in ws-alpha/ })).not.toBeInTheDocument();

    fireEvent.click(screen.getAllByRole('button', { name: 'Walk Graph' })[1]);
    await waitFor(() => {
      expect(navSpy).toHaveBeenLastCalledWith({
        start_ids: [''],
        depth: 1,
        trace_id: undefined,
      });
    });

    const callsBeforeSwitch = locateSpy.mock.calls.length;
    fireEvent.click(screen.getByRole('button', { name: /White-Box Search Lab/i }));
    expect(locateSpy).toHaveBeenCalledTimes(callsBeforeSwitch);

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

    fireEvent.keyDown(queryInput, { key: 'Escape' });
    expect(locateSpy).toHaveBeenCalledTimes(callsBeforeSwitch);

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

    locateSpy.mockResolvedValueOnce(makeLocateResponse({ hits: [], related_evidence: [] }));
    fireEvent.click(screen.getByRole('button', { name: 'memories' }));
    await waitFor(() => {
      expect(locateSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({ scopes: ['memories'] })
      );
    });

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
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Copied ID' })).toBeInTheDocument();
    });
    vi.unstubAllGlobals();

    locateSpy.mockResolvedValueOnce(makeLocateResponse({ hits: [], related_evidence: [] }));
    fireEvent.click(screen.getByRole('button', { name: 'todos' }));
    await waitFor(() => {
      expect(locateSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({ query: 'architecture', scopes: ['todos'] })
      );
    });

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

    locateSpy.mockResolvedValueOnce(
      makeLocateResponse({
        hits: [makeLocateHit({ title: 'Scoped Revalidated Rule' })],
      })
    );
    rerender(
      <MemoryStudioView initialQuery="SVC.1001" refreshTick={1} onOpenMemory={onOpenMemory} />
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
    expect(locateSpy).not.toHaveBeenCalled();

    rerender(<MemoryStudioView initialMode="navigate" refreshTick={1} onOpenMemory={vi.fn()} />);
    expect(locateSpy).not.toHaveBeenCalled();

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

    expect(screen.getByText('Loading memory timeline…')).toBeInTheDocument();

    resolveOverview(makeOverview(baseNodes));

    await waitFor(() => {
      expect(screen.getByText('Newest Tie A')).toBeInTheDocument();
    });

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
    expect(orderedKeys.length).toBe(60);
    expect(screen.getByText('Showing 60 of 62')).toBeInTheDocument();
    expect(screen.getByText('island')).toBeInTheDocument();
    expect(screen.getByText('act:2.35 · 0d')).toBeInTheDocument();
    expect(screen.getByText('act:1.10 · 4d')).toBeInTheDocument();
    expect(screen.getByText(/2 skills · 3 assets/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Show all (62)' }));
    expect(container.querySelectorAll('[data-recent-key]').length).toBe(62);
    expect(screen.getByText('Empty Timestamp Node')).toBeInTheDocument();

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

    fireEvent.click(screen.getByRole('button', { name: 'Updated (Newest)' }));

    const statusSelect = screen.getByLabelText('Filter recent memories by status');
    fireEvent.change(statusSelect, { target: { value: 'superseded' } });
    expect(screen.getByText('Superseded Rule')).toBeInTheDocument();
    expect(screen.getByText('Edge Superseded Rule')).toBeInTheDocument();
    expect(screen.getByText('superseded → personal.a-tie')).toBeInTheDocument();

    fireEvent.change(statusSelect, { target: { value: 'all' } });
    fireEvent.click(screen.getByRole('button', { name: /personal \(4\)/ }));
    fireEvent.change(screen.getByLabelText('Filter recent memories by layer'), {
      target: { value: 'detailed' },
    });
    const searchInput = screen.getByPlaceholderText(/Filter recent memories/);
    fireEvent.change(searchInput, { target: { value: 'Tie' } });
    expect(container.querySelectorAll('[data-recent-key]').length).toBe(2);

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

    fireEvent.change(searchInput, { target: { value: 'nonexistent-xyz-999' } });
    expect(screen.getByText('No memories match the current recent filters.')).toBeInTheDocument();
    fireEvent.change(searchInput, { target: { value: '' } });
    fireEvent.click(screen.getByRole('button', { name: 'All (65)' }));

    fireEvent.click(screen.getAllByRole('button', { name: /^Inspect$/ })[0]);
    expect(onOpenMemory).toHaveBeenCalledWith('personal.live-tie-sse');

    fireEvent.click(screen.getAllByRole('button', { name: /^Walk$/ })[0]);
    expect(onModeChange).toHaveBeenCalledWith('navigate');
    await waitFor(() => {
      expect(navSpy).toHaveBeenLastCalledWith({
        start_ids: ['personal.live-tie-sse'],
        depth: 1,
        trace_id: undefined,
      });
    });

    fireEvent.click(screen.getByRole('button', { name: /Recent Updates/i }));
    expect(onModeChange).toHaveBeenLastCalledWith('recent');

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

  it('S7_06: background SSE refresh re-runs committed locate query (not unsaved draft) and drops stale graphOverview', async () => {
    vi.spyOn(api, 'navigate').mockResolvedValue(makeNavigateResponse());
    let resolveOv1!: (v: GraphOverviewResponse) => void;
    let resolveOv2!: (v: GraphOverviewResponse) => void;
    vi.spyOn(api, 'graphOverview')
      .mockImplementationOnce(() => new Promise((r) => { resolveOv1 = r; }))
      .mockImplementationOnce(() => new Promise((r) => { resolveOv2 = r; }));
    const locateSpy = vi.spyOn(api, 'locate').mockResolvedValue(
      makeLocateResponse({ hits: [makeLocateHit({ key: 'ops.committed', title: 'Committed Hit' })] })
    );

    const { rerender } = render(
      <MemoryStudioView initialMode="locate" initialQuery="committed-term" refreshTick={0} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => expect(screen.getByText('Committed Hit')).toBeInTheDocument());

    // User types an unsaved draft query without submitting
    const input = screen.getByDisplayValue('committed-term');
    fireEvent.change(input, { target: { value: 'half-typed-unsaved' } });

    // Background SSE refreshTick arrives -> MUST re-run 'committed-term', NOT 'half-typed-unsaved'
    rerender(
      <MemoryStudioView initialMode="locate" initialQuery="committed-term" refreshTick={1} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => expect(locateSpy).toHaveBeenCalledTimes(2));
    expect(locateSpy).toHaveBeenLastCalledWith(expect.objectContaining({ query: 'committed-term' }));

    // Newer overview (tick 1) resolves first, stale tick 0 resolves after -> stale MUST be ignored
    resolveOv2(makeOverview([makeOverviewNode({ key: 'fresh.node', title: 'Fresh Node' })]));
    await Promise.resolve();
    resolveOv1(makeOverview([makeOverviewNode({ key: 'stale.node', title: 'Stale Node' })]));
    rerender(
      <MemoryStudioView initialMode="recent" initialQuery="committed-term" refreshTick={1} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => expect(screen.getByText('Fresh Node')).toBeInTheDocument());
    expect(screen.queryByText('Stale Node')).not.toBeInTheDocument();
  });
});
