import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { DynamicView, DynamicViewCanvas } from '../DynamicView';
import { api } from '../../lib/api';
import type { ViewSnapshot } from '../../types';
import { makeRichSnapshot, makeViewSummary } from '../../test/dataViews/dynamicViewFixtures';

describe('DynamicView & DynamicViewCanvas SSE & Race Contracts', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    Object.assign(navigator, {
      clipboard: { writeText: vi.fn().mockResolvedValue(undefined) },
    });
  });

  it('preserves open drawer, active filters, and sort across SSE refreshTick while resetting on view switch', async () => {
    let liveP99 = 145.0;
    vi.spyOn(api, 'runView').mockImplementation(async (target) => {
      if (target === 'view://shared/ops/second') {
        const base = makeRichSnapshot({
          uri: 'view://shared/ops/second',
          title: 'Second Monitor',
          spec: {
            ...makeRichSnapshot().spec,
            blocks: [
              {
                id: 'other_grid',
                type: 'data_table',
                query: 'main',
                row_key: ['service'],
                columns: [{ key: 'name', label: 'Owner' }],
              },
            ],
            detail_drawer: {
              query: 'main',
              title_column: 'name',
            },
          },
        });
        return base;
      }
      const snap = makeRichSnapshot();
      snap.queries.main.rows[0].p99_ms = liveP99;
      return snap;
    });
    vi.spyOn(api, 'getWorkstreamRef').mockResolvedValue({
      ref: {
        id: 'ref_svca',
        workstream_id: 'ws_1',
        name: 'gateway-slo.md',
        description: '',
        kind: 'reference',
        content_bytes: 10,
        created_at: '2026-01-23T00:00:00Z',
        updated_at: '2026-01-23T00:00:00Z',
        content_md: ' SLO doc ',
      },
    });

    const { rerender } = render(
      <DynamicViewCanvas
        targetUri="view://shared/ops/slo_monitor"
        refreshTick={1}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('145.00')).toBeInTheDocument();
    });
    const updatedChip = screen.getByTitle(/^Updated \d{4}-\d{2}-\d{2} \d{2}:\d{2}/);
    expect(updatedChip).toHaveTextContent('2026-01-23');
    expect(screen.queryByText(/^Updated \d{4}-\d{2}-\d{2} \d{2}:\d{2}/)).not.toBeInTheDocument();

    // Enter deep interactive state: search filter + custom sort + open DetailDrawer on SVC-A + switch composed chart group pill to EU
    const searchInput = screen.getByRole('textbox', { name: 'Search' }) as HTMLInputElement;
    fireEvent.change(searchInput, { target: { value: 'Gateway' } });
    fireEvent.click(screen.getByRole('button', { name: 'P99 (ms)' }));
    fireEvent.click(screen.getByText('Gateway Inc'));
    const euGroupBtn = screen.getByRole('button', { name: 'EU', pressed: false });
    fireEvent.click(euGroupBtn);
    expect(screen.getByRole('button', { name: 'EU', pressed: true })).toBeInTheDocument();

    await waitFor(() => {
      expect(screen.getByLabelText('Row detail drawer')).toBeInTheDocument();
    });

    // Concurrent SSE refreshTick arrives with updated latency (145 -> 138.25)
    liveP99 = 138.25;
    rerender(
      <DynamicViewCanvas
        targetUri="view://shared/ops/slo_monitor"
        refreshTick={2}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getAllByText('138.25').length).toBeGreaterThanOrEqual(2);
    });
    // Interactive drawer, search filter, AND active chart group_by pill MUST survive SSE refreshTick!
    expect(screen.getByLabelText('Row detail drawer')).toBeInTheDocument();
    expect(searchInput.value).toBe('Gateway');
    expect(screen.getByRole('button', { name: 'EU', pressed: true })).toBeInTheDocument();

    // Contrast assertion: switching targetUri resets open drawer & filters!
    // Also cover row disappearing from query snapshot on subsequent refresh (`?? null` fallback)
    rerender(
      <DynamicViewCanvas
        targetUri="view://shared/ops/second"
        refreshTick={2}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('Second Monitor')).toBeInTheDocument();
    });
    expect(screen.queryByLabelText('Row detail drawer')).not.toBeInTheDocument();

    fireEvent.click(screen.getByText('Gateway Inc'));
    expect(screen.getByLabelText('Row detail drawer')).toBeInTheDocument();

    vi.spyOn(api, 'runView').mockResolvedValueOnce({
      ...makeRichSnapshot({ updated_at: '2026-01-24T09:15:00Z' }),
      uri: 'view://shared/ops/second',
      queries: {},
    });
    rerender(
      <DynamicViewCanvas
        targetUri="view://shared/ops/second"
        refreshTick={3}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.queryByLabelText('Row detail drawer')).not.toBeInTheDocument();
    });
  });

  it('defaults to Recent flat newest-first across nav+ws views, switches to Smart Categories collapsible tree, filters by mount, and preserves state across SSE refreshTick', async () => {
    const wsNewest = makeViewSummary({
      id: 'rcp_ws_new',
      uri: 'view://ws/perf-ws/bench_report',
      shorthand: '@ws/bench_report',
      title: 'Benchmark Report',
      mount: 'ws',
      category: 'Engineering/Benchmarks',
      effective_category: 'Engineering/Benchmarks',
      workstream_slug: 'perf-ws',
      updated_at: '2026-01-29T12:00:00Z',
    });
    const navOlder = makeViewSummary({
      id: 'rcp_nav_old',
      uri: 'view://shared/ops/slo_monitor',
      shorthand: '@shared/ops/slo_monitor',
      title: 'SLO Monitor',
      mount: 'nav',
      category: 'Operations/Reliability',
      effective_category: 'Operations/Reliability',
      workstream_slug: null,
      updated_at: '2026-01-27T08:00:00Z',
    });
    const navUpdated = makeViewSummary({
      ...navOlder,
      version: 2,
      title: 'SLO Monitor v2',
    });

    const listSpy = vi
      .spyOn(api, 'listViews')
      .mockResolvedValueOnce({ status: 'ok', total: 2, items: [navOlder, wsNewest] })
      .mockResolvedValueOnce({ status: 'ok', total: 2, items: [navUpdated, wsNewest] });
    vi.spyOn(api, 'runView').mockImplementation(async (uri) =>
      makeRichSnapshot({
        uri,
        title: uri.includes('bench') ? 'Benchmark Report' : 'SLO Monitor',
        spec: {
          schema_v: 1,
          mount: uri.includes('bench') ? 'ws' : 'nav',
          category: uri.includes('bench') ? 'Engineering/Benchmarks' : 'Operations/Reliability',
          inputs: { v: 'data://shared/ops/slo' },
          blocks: [{ id: 'b1', type: 'assertion_banner', query: 'main' }],
        },
      })
    );

    const { rerender } = render(<DynamicView refreshTick={0} onOpenMemory={vi.fn()} />);

    // 1. Default Recent mode loads scope=all (including mount: ws!) and orders newest-first
    await waitFor(() => {
      expect(screen.getByText('Views (2)')).toBeInTheDocument();
    });
    expect(listSpy).toHaveBeenCalledWith({ scope: 'all' });
    expect(screen.getByRole('button', { name: 'Recent' })).toHaveAttribute('aria-pressed', 'true');
    expect(screen.getByText('WS')).toBeInTheDocument();
    expect(screen.getAllByText('Engineering / Benchmarks').length).toBeGreaterThanOrEqual(1);

    const viewButtons = screen
      .getAllByRole('button')
      .filter((b) => /Benchmark Report|SLO Monitor/.test(b.textContent ?? ''));
    expect(viewButtons[0].textContent).toContain('Benchmark Report');
    expect(viewButtons[1].textContent).toContain('SLO Monitor');

    // 2. Mount filter pills (`Nav`, `WS`, `All`) + empty filter message
    fireEvent.click(screen.getByRole('button', { name: 'Nav (1)' }));
    expect(screen.getByText('Views (1)')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'WS (1)' }));
    expect(screen.getByText('Views (1)')).toBeInTheDocument();
    fireEvent.change(screen.getByPlaceholderText('Filter views or categories…'), {
      target: { value: 'does-not-exist' },
    });
    expect(screen.getByText('No views match the current filter.')).toBeInTheDocument();
    fireEvent.change(screen.getByPlaceholderText('Filter views or categories…'), {
      target: { value: '' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'All (2)' }));

    // 3. Switch to Smart Categories hierarchical tree, collapse & re-expand folders
    fireEvent.click(screen.getByRole('button', { name: 'Smart Categories' }));
    expect(screen.getByRole('button', { name: 'Smart Categories' })).toHaveAttribute(
      'aria-pressed',
      'true'
    );
    const engFolder = screen.getByRole('button', { name: /Engineering\s*1/ });
    expect(engFolder).toHaveAttribute('aria-expanded', 'true');
    expect(screen.getByRole('button', { name: /Benchmarks\s*1/ })).toBeInTheDocument();

    // Collapse Engineering folder -> hides Benchmarks child & Benchmark Report card
    fireEvent.click(engFolder);
    expect(engFolder).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByRole('button', { name: /Benchmarks\s*1/ })).not.toBeInTheDocument();

    // 4. SSE refreshTick revalidates server data WITHOUT resetting Smart Categories mode, collapsed folder, or selection
    rerender(<DynamicView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('SLO Monitor v2')).toBeInTheDocument();
    });
    expect(screen.getByRole('button', { name: 'Smart Categories' })).toHaveAttribute(
      'aria-pressed',
      'true'
    );
    expect(screen.getByRole('button', { name: /Engineering\s*1/ })).toHaveAttribute(
      'aria-expanded',
      'false'
    );

    // Re-expand Engineering folder & switch back to Recent
    fireEvent.click(screen.getByRole('button', { name: /Engineering\s*1/ }));
    expect(screen.getByRole('button', { name: /Benchmarks\s*1/ })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Recent' }));
    expect(screen.getByRole('button', { name: 'Recent' })).toHaveAttribute('aria-pressed', 'true');
  });

  it('honors data_table default_collapsed, preserves user collapse/expand state across SSE refreshTick, and resets on targetUri switch', async () => {
    let liveSecondaryVal = 'ALPHA-v1';
    const buildCollapsibleSnap = (uri: string): ViewSnapshot =>
      makeRichSnapshot({
        uri,
        title: uri.endsWith('/b') ? 'Second Collapsible View' : 'First Collapsible View',
        spec: {
          schema_v: 1,
          mount: 'ws',
          inputs: { d: 'data://ws/demo/d' },
          blocks: [
            {
              id: 'tbl_open',
              type: 'data_table',
              query: 'primary',
              title: 'Primary Table',
              row_key: ['k'],
              columns: [{ key: 'k', label: 'Key' }],
            },
            {
              id: 'tbl_collapsed',
              type: 'data_table',
              query: 'secondary',
              title: 'Secondary Detail',
              default_collapsed: true,
              row_key: ['k'],
              filters: [{ column: 'k', kind: 'pills' }],
              columns: [{ key: 'k', label: 'Detail Key' }],
            },
          ],
        },
        queries: {
          primary: {
            columns: ['k'],
            rows: [{ k: 'PRIMARY_ROW' }],
            total_rows: 1,
            row_count: 1,
            truncated: false,
            assertions: [],
            passed: true,
            error_failures: 0,
            warn_failures: 0,
          },
          secondary: {
            columns: ['k'],
            rows: [{ k: liveSecondaryVal }],
            total_rows: 1,
            row_count: 1,
            truncated: false,
            assertions: [],
            passed: true,
            error_failures: 0,
            warn_failures: 0,
          },
        },
      });

    vi.spyOn(api, 'runView').mockImplementation(async (uri) => buildCollapsibleSnap(uri));

    const { rerender } = render(
      <DynamicViewCanvas
        targetUri="view://ws/demo/a"
        refreshTick={1}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('PRIMARY_ROW')).toBeInTheDocument();
    });

    const primaryToggle = screen.getByRole('button', { name: /Primary Table/ });
    const secondaryToggle = screen.getByRole('button', { name: /Secondary Detail/ });
    expect(primaryToggle).toHaveAttribute('aria-expanded', 'true');
    expect(secondaryToggle).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByText('ALPHA-v1')).not.toBeInTheDocument();

    // Expand secondary table and collapse primary table
    fireEvent.click(secondaryToggle);
    fireEvent.click(primaryToggle);
    expect(secondaryToggle).toHaveAttribute('aria-expanded', 'true');
    expect(primaryToggle).toHaveAttribute('aria-expanded', 'false');
    expect(screen.getAllByText('ALPHA-v1').length).toBeGreaterThanOrEqual(1);
    expect(screen.queryByText('PRIMARY_ROW')).not.toBeInTheDocument();

    // SSE refreshTick updates underlying data WITHOUT resetting collapse/expand toggles!
    liveSecondaryVal = 'ALPHA-v2';
    rerender(
      <DynamicViewCanvas
        targetUri="view://ws/demo/a"
        refreshTick={2}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getAllByText('ALPHA-v2').length).toBeGreaterThanOrEqual(1);
    });
    expect(screen.getByRole('button', { name: /Secondary Detail/ })).toHaveAttribute(
      'aria-expanded',
      'true'
    );
    expect(screen.getByRole('button', { name: /Primary Table/ })).toHaveAttribute(
      'aria-expanded',
      'false'
    );

    // Contrast assertion: switching targetUri resets collapsedTables back to default_collapsed
    rerender(
      <DynamicViewCanvas
        targetUri="view://ws/demo/b"
        refreshTick={2}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('Second Collapsible View')).toBeInTheDocument();
    });
    expect(screen.getByRole('button', { name: /Primary Table/ })).toHaveAttribute(
      'aria-expanded',
      'true'
    );
    expect(screen.getByRole('button', { name: /Secondary Detail/ })).toHaveAttribute(
      'aria-expanded',
      'false'
    );
  });

  it('ignores stale runView resolve/reject and stale getWorkstreamRef responses after switching views', async () => {
    let resolveViewA!: (s: ViewSnapshot) => void;
    let rejectViewB!: (e: Error) => void;
    const viewCSnap = makeRichSnapshot({ uri: 'view://shared/ops/c', title: 'Fresh View C' });
    vi.spyOn(api, 'runView')
      .mockImplementationOnce(
        () =>
          new Promise<ViewSnapshot>((res) => {
            resolveViewA = res;
          })
      )
      .mockImplementationOnce(
        () =>
          new Promise<ViewSnapshot>((_, rej) => {
            rejectViewB = rej;
          })
      )
      .mockResolvedValueOnce(viewCSnap);

    let resolveRef1!: (r: Awaited<ReturnType<typeof api.getWorkstreamRef>>) => void;
    let rejectRef2!: (e: Error) => void;
    vi.spyOn(api, 'getWorkstreamRef')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveRef1 = res;
          })
      )
      .mockImplementationOnce(
        () =>
          new Promise((_, rej) => {
            rejectRef2 = rej;
          })
      );

    const { rerender } = render(
      <DynamicViewCanvas targetUri="view://shared/ops/a" refreshTick={0} onOpenMemory={vi.fn()} />
    );
    // Navigate A -> B -> C while A and B are still in-flight
    rerender(
      <DynamicViewCanvas targetUri="view://shared/ops/b" refreshTick={0} onOpenMemory={vi.fn()} />
    );
    rerender(
      <DynamicViewCanvas targetUri="view://shared/ops/c" refreshTick={0} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByText('Fresh View C')).toBeInTheDocument();
    });

    // Late resolve for A and late reject for B must both be ignored!
    resolveViewA(makeRichSnapshot({ uri: 'view://shared/ops/a', title: 'Stale View A' }));
    rejectViewB(new Error('Stale View B error'));
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.getByText('Fresh View C')).toBeInTheDocument();
    expect(screen.queryByText('Stale View A')).not.toBeInTheDocument();
    expect(screen.queryByText('Stale View B error')).not.toBeInTheDocument();

    // Open drawer -> trigger SSE refresh -> close drawer -> late resolve/reject of ref requests ignored
    fireEvent.click(screen.getByText('Gateway Inc'));
    rerender(
      <DynamicViewCanvas targetUri="view://shared/ops/c" refreshTick={1} onOpenMemory={vi.fn()} />
    );
    rerender(
      <DynamicViewCanvas targetUri="view://shared/ops/d" refreshTick={1} onOpenMemory={vi.fn()} />
    );
    resolveRef1({
      ref: {
        id: 'ref_stale',
        workstream_id: 'ws_1',
        name: 'stale.md',
        description: '',
        kind: 'reference',
        content_bytes: 5,
        created_at: '2026-01-23T00:00:00Z',
        updated_at: '2026-01-23T00:00:00Z',
        content_md: 'stale ref body',
      },
    });
    rejectRef2(new Error('stale ref err'));
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.queryByText('stale ref body')).not.toBeInTheDocument();
  });
});
