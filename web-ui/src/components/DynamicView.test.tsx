import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import {
  DynamicView,
  DynamicViewCanvas,
  compareCells,
  computeRowKey,
  copyTextWithFallback,
  formatCellValue,
  interpolatePrompt,
  resolveCellTone,
} from './DynamicView';
import { api } from '../lib/api';
import { makeRichSnapshot, makeViewSummary } from '../test/dataViews/dynamicViewFixtures';

describe('DynamicView & DynamicViewCanvas', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    Object.assign(navigator, {
      clipboard: { writeText: vi.fn().mockResolvedValue(undefined) },
    });
  });

  it('covers pure formatting, tone, key, and prompt interpolation helpers', () => {
    expect(computeRowKey({ a: 'X', b: null }, ['a', 'b'])).toBe('["X",null]');
    // Composite row keys containing delimiter characters or mixed types must never collide
    expect(computeRowKey({ a: 'x¦y', b: 'z' }, ['a', 'b'])).not.toBe(
      computeRowKey({ a: 'x', b: 'y¦z' }, ['a', 'b'])
    );
    expect(computeRowKey({ a: 1, b: '' }, ['a', 'b'])).not.toBe(
      computeRowKey({ a: '1', b: null }, ['a', 'b'])
    );
    expect(formatCellValue(null, 'number:2')).toBe('—');
    expect(formatCellValue(12.3456, 'number:2')).toBe('12.35');
    expect(formatCellValue(-0.125, 'percent:1')).toBe('-12.5%');
    expect(formatCellValue('2026-01-23T08:00:00Z', 'date')).toBe('2026-01-23');
    expect(resolveCellTone('str', { lt: 0 })).toBeNull();
    expect(resolveCellTone(-1, { lt: 0 })).toBe('emerald');
    expect(resolveCellTone(5, { gt: 2 })).toBe('rose');
    expect(resolveCellTone(1, { lt: 0, gt: 2 })).toBeNull();
    expect(interpolatePrompt('Service={{t}} Null={{n}}', { t: 'SVC-A', n: null })).toBe(
      'Service=SVC-A Null=N/A'
    );
    expect(compareCells(null, null, 'asc')).toBe(0);
    expect(compareCells(null, 5, 'asc')).toBe(1);
    expect(compareCells(5, null, 'asc')).toBe(-1);
    expect(compareCells(2, 5, 'desc')).toBe(3);
    expect(compareCells('b', 'a', 'desc')).toBeLessThan(0);
  });

  it('renders hub empty state, view switcher, filters, sorting, null-safe drawer, and broken archive', async () => {
    const listSpy = vi
      .spyOn(api, 'listViews')
      .mockResolvedValueOnce({ status: 'ok', total: 0, items: [] });

    const { unmount } = render(<DynamicView refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('No Dynamic Views Yet')).toBeInTheDocument();
    });
    unmount();

    const v1 = makeViewSummary();
    const v2 = makeViewSummary({
      id: 'rcp_2',
      uri: 'view://shared/ops/broken_view',
      shorthand: '@shared/ops/broken_view',
      title: 'Broken Metric Monitor',
      health_status: 'failed',
    });
    const v3 = makeViewSummary({
      id: 'rcp_3',
      uri: 'view://shared/ops/unrun_view',
      shorthand: '@shared/ops/unrun_view',
      title: 'Unrun Monitor',
      health_status: '',
    });

    listSpy.mockResolvedValue({ status: 'ok', total: 3, items: [v1, v2, v3] });
    const runSpy = vi.spyOn(api, 'runView').mockImplementation(async (target) => {
      if (target === v2.uri) {
        return makeRichSnapshot({
          uri: v2.uri,
          title: 'Broken Metric Monitor',
          description: '',
          passed: false,
          error_failures: 1,
          warn_failures: 0,
          spec: {
            schema_v: 1,
            mount: 'nav',
            inputs: { v: 'data://shared/ops/service_bounds' },
            blocks: [
              { id: 'b_def', type: 'assertion_banner', query: 'main' },
              { id: 'k_empty', type: 'kpi_strip', query: 'main', items: [] },
              {
                id: 'plain_tbl',
                type: 'data_table',
                query: 'main',
                row_key: ['service'],
                filters: [
                  { column: 'signal', kind: 'pills' },
                  { column: 'region', kind: 'select' },
                  { column: 'service', kind: 'search' },
                ],
                columns: [{ key: 'service', label: 'Service' }],
              },
            ],
          },
          queries: {
            main: {
              columns: ['service', 'signal', 'region'],
              rows: [
                { service: 'SVC-A', signal: 'OK', region: 'US' },
                { service: null, signal: null, region: null },
              ],
              total_rows: 2,
              row_count: 2,
              truncated: false,
              assertions: [
                {
                  id: 'err_rule',
                  severity: 'error',
                  target: '__result',
                  rule_type: 'min_rows',
                  passed: false,
                  detail: 'broken invariant',
                  observed: 0,
                },
              ],
              passed: false,
              error_failures: 1,
              warn_failures: 0,
            },
          },
          block_kpis: {},
        });
      }
      if (target === v3.uri) {
        return makeRichSnapshot({
          uri: v3.uri,
          title: 'Unrun Monitor',
          warn_failures: 0,
          passed: true,
        });
      }
      return makeRichSnapshot();
    });

    vi.spyOn(api, 'getWorkstreamRef').mockImplementation(async (_ws, refId) => {
      if (refId === 'ref_svca') {
        return {
          ref: {
            id: 'ref_svca',
            workstream_id: 'ws_1',
            name: 'gateway-slo.md',
            description: 'SLO runbook note',
            kind: 'reference',
            content_bytes: 128,
            created_at: '2026-01-23T00:00:00Z',
            updated_at: '2026-01-23T00:00:00Z',
            content_md: '# Gateway SLO\n\nLatency budget floor is 165.',
          },
        };
      }
      throw new Error('ref missing');
    });
    const archiveSpy = vi.spyOn(api, 'archiveBrokenView').mockResolvedValue({
      status: 'ok',
      id: 'rcp_2',
      uri: v2.uri,
      verification_status: 'archived',
      archived_snapshot_uri: `${v2.uri}#archived-1`,
    });

    const onSelectView = vi.fn();
    const onOpenMemory = vi.fn();
    const { rerender } = render(
      <DynamicView
        refreshTick={0}
        onSelectView={onSelectView}
        onOpenMemory={onOpenMemory}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Signals Grid')).toBeInTheDocument();
      expect(screen.getByText('Data freshness check')).toBeInTheDocument();
      expect(screen.getByText('(metric_fresh)')).toBeInTheDocument();
      expect(screen.getByText('Some metric series have not refreshed within 24 hours')).toBeInTheDocument();
      expect(screen.getByText('Showing 4 of 10 rows (capped by query max_rows).')).toBeInTheDocument();
    });
    expect(onSelectView).toHaveBeenCalledWith(v1.uri);

    // Filter left rail views
    fireEvent.change(screen.getByPlaceholderText('Filter views or categories…'), {
      target: { value: 'Broken' },
    });
    expect(screen.queryByText('Unrun Monitor')).not.toBeInTheDocument();
    fireEvent.change(screen.getByPlaceholderText('Filter views or categories…'), {
      target: { value: '' },
    });

    // Exercise table pills, select, and search filters (including also_columns match on 'SearchIndex Corp')
    fireEvent.click(screen.getByRole('button', { name: 'BELOW_TARGET' }));
    expect(screen.queryByText('AuthEdge Corp')).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'All' }));

    fireEvent.change(screen.getByRole('combobox', { name: 'Region' }), {
      target: { value: 'EU' },
    });
    expect(screen.getByText('Apex Services')).toBeInTheDocument();
    fireEvent.change(screen.getByRole('combobox', { name: 'Region' }), {
      target: { value: '' },
    });

    fireEvent.change(screen.getByRole('textbox', { name: 'Search' }), {
      target: { value: 'searchindex' },
    });
    expect(screen.getAllByText('SVC-D').length).toBeGreaterThanOrEqual(1);
    fireEvent.change(screen.getByRole('textbox', { name: 'Search' }), {
      target: { value: '' },
    });

    // Exercise sorting: toggle Vs Low (asc -> desc -> asc), then sort by Owner (strings) and P99 (nulls last)
    fireEvent.click(screen.getByRole('button', { name: 'Vs Low' }));
    fireEvent.click(screen.getByRole('button', { name: 'Vs Low' }));
    fireEvent.click(screen.getByRole('button', { name: 'Owner' }));
    fireEvent.click(screen.getByRole('button', { name: 'Date' })); // includes two equal null dates

    // Click SVC-A row -> opens DetailDrawer with Markdown ref, memory button, and copy_prompt
    fireEvent.click(screen.getByText('Gateway Inc'));
    await waitFor(() => {
      expect(screen.getByText('Gateway SLO')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Inspect Memory' }));
    expect(onOpenMemory).toHaveBeenCalledWith('ops.gateway.runbook');

    fireEvent.click(screen.getByRole('button', { name: 'Copy Deep-Dive Prompt' }));
    expect(navigator.clipboard.writeText).toHaveBeenCalledWith(
      'Review SVC-A at 145 (note=N/A)'
    );
    expect(await screen.findByRole('button', { name: 'Copied!' })).toBeInTheDocument();

    // Click SVC-C row -> null ref_id & null memory_key handled safely without crash!
    fireEvent.click(screen.getByText('Apex Services'));
    await waitFor(() => {
      expect(screen.getByText('No linked reference document for this row.')).toBeInTheDocument();
    });
    expect(screen.queryByRole('button', { name: 'Copy Deep-Dive Prompt' })).not.toBeInTheDocument();

    // Click SVC-B row -> getWorkstreamRef rejects -> falls back cleanly!
    fireEvent.click(screen.getByText('AuthEdge Corp'));
    await waitFor(() => {
      expect(screen.getByText('No linked reference document for this row.')).toBeInTheDocument();
    });

    // Close drawer
    fireEvent.click(screen.getByRole('button', { name: 'Close detail drawer' }));
    expect(screen.queryByLabelText('Row detail drawer')).not.toBeInTheDocument();

    // Switch to v3 ('All Checks Green' badge when warn_failures === 0) via initialViewUri prop update
    rerender(
      <DynamicView
        initialViewUri={v3.uri}
        refreshTick={0}
        onSelectView={onSelectView}
        onOpenMemory={onOpenMemory}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('All Checks Green')).toBeInTheDocument();
    });

    // Switch to Broken Metric Monitor (exercising mobile Browse all views toggle) -> test pills/search on null cells + Archive Broken View
    fireEvent.click(screen.getByLabelText('Browse all views'));
    fireEvent.click(screen.getByText('Broken Metric Monitor'));
    await waitFor(() => {
      expect(screen.getByText('1 Error Failure(s)')).toBeInTheDocument();
      expect(screen.getByText('Data & Invariant Health')).toBeInTheDocument();
    });
    fireEvent.change(screen.getByPlaceholderText('Filter service…'), {
      target: { value: 'svca' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'OK' }));
    fireEvent.click(screen.getByRole('button', { name: 'Archive Broken View' }));
    await waitFor(() => {
      expect(archiveSpy).toHaveBeenCalledWith(v2.uri);
    });
    expect(runSpy).toHaveBeenCalled();
  });

  it('renders error banner cleanly when runView rejects with Error or string', async () => {
    const runSpy = vi
      .spyOn(api, 'runView')
      .mockRejectedValueOnce(new Error('SQL compile failed'))
      .mockRejectedValueOnce('raw string failure');

    const { rerender } = render(
      <DynamicViewCanvas targetUri="view://ws/alpha/bad1" refreshTick={0} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByText('SQL compile failed')).toBeInTheDocument();
    });

    rerender(
      <DynamicViewCanvas targetUri="view://ws/alpha/bad2" refreshTick={0} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByText('raw string failure')).toBeInTheDocument();
    });
    expect(runSpy).toHaveBeenCalledTimes(2);
  });

  it('falls back to hidden textarea execCommand copy in non-HTTPS contexts where navigator.clipboard is undefined', async () => {
    const prevClipboard = navigator.clipboard;
    const prevExecCommand = document.execCommand;
    const execSpy = vi.fn().mockReturnValue(true);
    Object.defineProperty(navigator, 'clipboard', {
      value: undefined,
      configurable: true,
    });
    Object.defineProperty(document, 'execCommand', {
      value: execSpy,
      configurable: true,
    });

    try {
      await expect(copyTextWithFallback('Tailscale HTTP copy payload')).resolves.toBe(true);
      expect(execSpy).toHaveBeenCalledWith('copy');
      expect(document.querySelectorAll('textarea').length).toBe(0);

      // Throwing execCommand still cleans up the hidden textarea and resolves false
      execSpy.mockImplementationOnce(() => {
        throw new Error('execCommand blocked');
      });
      await expect(copyTextWithFallback('Blocked payload')).resolves.toBe(false);
      expect(document.querySelectorAll('textarea').length).toBe(0);
    } finally {
      Object.defineProperty(navigator, 'clipboard', {
        value: prevClipboard,
        configurable: true,
      });
      Object.defineProperty(document, 'execCommand', {
        value: prevExecCommand,
        configurable: true,
      });
    }
  });

  it('awaits clipboard result in DynamicViewDetailDrawer before displaying Copied state', async () => {
    const prevClipboard = navigator.clipboard;
    const prevExecCommand = document.execCommand;
    const execSpy = vi.fn().mockReturnValue(false);
    Object.defineProperty(navigator, 'clipboard', { value: undefined, configurable: true });
    Object.defineProperty(document, 'execCommand', { value: execSpy, configurable: true });
    vi.spyOn(api, 'runView').mockResolvedValue(makeRichSnapshot());
    vi.spyOn(api, 'getWorkstreamRef').mockRejectedValue(new Error('no ref'));

    try {
      render(<DynamicViewCanvas targetUri="view://shared/ops/service_bounds" refreshTick={0} onOpenMemory={vi.fn()} />);
      fireEvent.click(await screen.findByText('Gateway Inc'));
      const copyBtn = await screen.findByRole('button', { name: 'Copy Deep-Dive Prompt' });
      // Failed clipboard write must NOT flash "Copied!"
      fireEvent.click(copyBtn);
      await waitFor(() => {
        expect(execSpy).toHaveBeenCalledTimes(1);
      });
      expect(screen.queryByRole('button', { name: 'Copied!' })).not.toBeInTheDocument();

      // Succeeding clipboard write transitions button to "Copied!"
      execSpy.mockReturnValueOnce(true);
      fireEvent.click(copyBtn);
      expect(await screen.findByRole('button', { name: 'Copied!' })).toBeInTheDocument();
    } finally {
      Object.defineProperty(navigator, 'clipboard', { value: prevClipboard, configurable: true });
      Object.defineProperty(document, 'execCommand', { value: prevExecCommand, configurable: true });
    }
  });

  it('ignores stale DynamicViewDetailDrawer clipboard completion after switching rows', async () => {
    let resolveCopy!: () => void;
    const writeText = vi.fn().mockImplementationOnce(
      () => new Promise<void>((res) => { resolveCopy = res; })
    );
    Object.assign(navigator, { clipboard: { writeText } });
    vi.spyOn(api, 'runView').mockResolvedValue(makeRichSnapshot());
    vi.spyOn(api, 'getWorkstreamRef').mockRejectedValue(new Error('no ref'));

    render(<DynamicViewCanvas targetUri="view://shared/ops/service_bounds" refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(await screen.findByText('Gateway Inc'));
    fireEvent.click(await screen.findByRole('button', { name: 'Copy Deep-Dive Prompt' }));
    // Switch to another row BEFORE clipboard promise resolves
    fireEvent.click(screen.getByText('AuthEdge Corp'));
    await waitFor(() => {
      expect(screen.getByText('No linked reference document for this row.')).toBeInTheDocument();
    });
    resolveCopy();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(screen.queryByRole('button', { name: 'Copied!' })).not.toBeInTheDocument();
  });

  it('prevents cross-row stale ref flash (P2-07) and out-of-order listViews clobbering (P2-08)', async () => {
    const v1 = makeViewSummary({
      id: 'rcp_1',
      uri: 'view://shared/ops/v1',
      title: 'View One',
    });
    const v2 = makeViewSummary({
      id: 'rcp_2',
      uri: 'view://shared/ops/v2',
      title: 'View Two',
    });

    let resolveR1!: (v: { status: string; total: number; items: typeof v1[] }) => void;
    let resolveR2!: (v: { status: string; total: number; items: typeof v1[] }) => void;
    const listSpy = vi
      .spyOn(api, 'listViews')
      .mockImplementationOnce(
        () =>
          new Promise((r) => {
            resolveR1 = r;
          })
      )
      .mockImplementationOnce(
        () =>
          new Promise((r) => {
            resolveR2 = r;
          })
      );
    vi.spyOn(api, 'runView').mockResolvedValue(makeRichSnapshot());

    let resolveRefB!: (v: { ref: any }) => void;
    vi.spyOn(api, 'getWorkstreamRef').mockImplementation(async (_ws, refId) => {
      if (refId === 'ref_svca') {
        return {
          ref: {
            id: 'ref_svca',
            workstream_id: 'ws_1',
            name: 'gateway-slo.md',
            description: 'Row A doc',
            kind: 'reference',
            content_bytes: 64,
            created_at: '2026-01-23T00:00:00Z',
            updated_at: '2026-01-23T00:00:00Z',
            content_md: '# Row A Exclusive Content',
          },
        };
      }
      return new Promise((r) => {
        resolveRefB = r;
      });
    });

    const { rerender } = render(<DynamicView refreshTick={0} onOpenMemory={vi.fn()} />);
    // Trigger second overlapping refresh before R1 resolves
    rerender(<DynamicView refreshTick={1} onOpenMemory={vi.fn()} />);
    expect(listSpy).toHaveBeenCalledTimes(2);

    // R2 resolves FIRST with [v1, v2]; user switches to View Two
    resolveR2({ status: 'ok', total: 2, items: [v1, v2] });
    await waitFor(() => {
      expect(screen.getByText('View Two')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByText('View Two'));

    // Stale R1 resolves AFTER with only [v1] -> MUST NOT clobber views or reset View Two selection!
    resolveR1({ status: 'ok', total: 1, items: [v1] });
    await waitFor(() => {
      expect(screen.getByText('View Two')).toBeInTheDocument();
    });

    // P2-07: Open Row A (ref_svca loads), then click Row B (ref_svcb pending) -> Row A content disappears immediately!
    await waitFor(() => {
      expect(screen.getByText('Gateway Inc')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByText('Gateway Inc'));
    await waitFor(() => {
      expect(screen.getByText('Row A Exclusive Content')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByText('AuthEdge Corp'));
    expect(screen.queryByText('Row A Exclusive Content')).not.toBeInTheDocument();

    resolveRefB({
      ref: {
        id: 'ref_svcb',
        workstream_id: 'ws_1',
        name: 'authedge-slo.md',
        description: 'Row B doc',
        kind: 'reference',
        content_bytes: 64,
        created_at: '2026-01-23T00:00:00Z',
        updated_at: '2026-01-23T00:00:00Z',
        content_md: '# Row B Loaded Content',
      },
    });
    await waitFor(() => {
      expect(screen.getByText('Row B Loaded Content')).toBeInTheDocument();
    });
  });
});
