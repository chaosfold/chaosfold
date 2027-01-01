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
import { api, ApiError } from '../lib/api';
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

    // Click SVC-B row -> getWorkstreamRef rejects -> surfaces explicit alert instead of empty state!
    fireEvent.click(screen.getByText('AuthEdge Corp'));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('ref missing');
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
      expect(archiveSpy).toHaveBeenCalledWith(v2.uri, undefined, 'rev_2');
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
      expect(screen.getByRole('alert')).toHaveTextContent('no ref');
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

  it('SEAM_01 & S7_10: exposes Archive Broken View strictly on structured 422 with view_revision, hides it on 5xx/auth/network errors, and enforces drawerSpec.query', async () => {
    const archiveSpy = vi
      .spyOn(api, 'archiveBrokenView')
      .mockRejectedValueOnce(new ApiError(409, 'revision_conflict'))
      .mockResolvedValueOnce({
        status: 'ok',
        id: 'rcp_broken',
        uri: 'view://shared/ops/broken_sql',
        verification_status: 'archived',
      });
    const onArchived = vi.fn();
    const runSpy = vi
      .spyOn(api, 'runView')
      .mockRejectedValueOnce(
        new ApiError(422, 'HTTP 422', {
          ok: false,
          view_uri: 'view://shared/ops/broken_sql',
          view_revision: 'rev-422-broken',
          archivable: true,
          diagnostics: [
            {
              severity: 'error',
              code: 'INACTIVE_INPUT_DATASET',
              path: '$.inputs.m',
              message: 'Input dataset is disabled.',
              fix_hint: 'Re-enable or replace the dataset.',
            },
          ],
        })
      )
      // Re-run triggered automatically after 409 conflict refreshes the view revision
      .mockRejectedValueOnce(
        new ApiError(422, 'HTTP 422', {
          ok: false,
          view_uri: 'view://shared/ops/broken_sql',
          view_revision: 'rev-422-broken-v2',
          archivable: true,
          diagnostics: [
            {
              severity: 'error',
              code: 'INACTIVE_INPUT_DATASET',
              path: '$.inputs.m',
              message: 'Input dataset is still disabled.',
              fix_hint: 'Re-enable or replace the dataset.',
            },
          ],
        })
      )
      .mockRejectedValueOnce(new ApiError(500, 'internal server error'))
      .mockRejectedValueOnce(new ApiError(401, 'unauthorized'))
      .mockResolvedValueOnce(
        makeRichSnapshot({
          uri: 'view://shared/ops/multi_tbl',
          spec: {
            schema_v: 1,
            mount: 'nav',
            inputs: { a: 'data://shared/ops/a', b: 'data://shared/ops/b' },
            detail_drawer: {
              query: 'primary',
              title_column: 'service',
            },
            blocks: [
              {
                id: 'tbl_primary',
                type: 'data_table',
                query: 'primary',
                title: 'Primary Table',
                row_key: ['service'],
                columns: [{ key: 'service', label: 'Service' }],
              },
              {
                id: 'tbl_secondary',
                type: 'data_table',
                query: 'secondary',
                title: 'Secondary Table',
                row_key: ['metric'],
                columns: [{ key: 'metric', label: 'Metric' }],
              },
            ],
          },
          queries: {
            primary: {
              columns: ['service'],
              rows: [{ service: 'SVC-PRIMARY' }],
              total_rows: 1,
              row_count: 1,
              truncated: false,
              assertions: [],
              passed: true,
              error_failures: 0,
              warn_failures: 0,
            },
            secondary: {
              columns: ['metric'],
              rows: [{ metric: 'OTHER-SCHEMA-ROW' }],
              total_rows: 1,
              row_count: 1,
              truncated: false,
              assertions: [],
              passed: true,
              error_failures: 0,
              warn_failures: 0,
            },
          },
        })
      );

    const { rerender } = render(
      <DynamicViewCanvas
        targetUri="view://shared/ops/broken_sql"
        refreshTick={0}
        onOpenMemory={vi.fn()}
        onArchived={onArchived}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('INACTIVE_INPUT_DATASET')).toBeInTheDocument();
      expect(screen.getByText('Hint: Re-enable or replace the dataset.')).toBeInTheDocument();
    });
    // 1st click hits 409 -> surfaces archive error cleanly, re-runs view for rev-422-broken-v2, does not call onArchived
    fireEvent.click(screen.getByRole('button', { name: 'Archive Broken View' }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('revision_conflict');
      expect(screen.getAllByText('Input dataset is still disabled.').length).toBeGreaterThan(0);
    });
    expect(archiveSpy).toHaveBeenCalledWith(
      'view://shared/ops/broken_sql',
      undefined,
      'rev-422-broken'
    );
    expect(onArchived).not.toHaveBeenCalled();

    // 2nd click uses refreshed revision rev-422-broken-v2 and succeeds
    fireEvent.click(screen.getByRole('button', { name: 'Archive Broken View' }));
    await waitFor(() => expect(onArchived).toHaveBeenCalledTimes(1));
    expect(archiveSpy).toHaveBeenLastCalledWith(
      'view://shared/ops/broken_sql',
      undefined,
      'rev-422-broken-v2'
    );

    // 500 error MUST NOT render Archive Broken View
    rerender(
      <DynamicViewCanvas
        targetUri="view://shared/ops/err_500"
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByText('internal server error')).toBeInTheDocument());
    expect(screen.queryByRole('button', { name: 'Archive Broken View' })).not.toBeInTheDocument();

    // 401 error MUST NOT render Archive Broken View
    rerender(
      <DynamicViewCanvas
        targetUri="view://shared/ops/err_401"
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByText('unauthorized')).toBeInTheDocument());
    expect(screen.queryByRole('button', { name: 'Archive Broken View' })).not.toBeInTheDocument();

    // S7_10: clicking a row in Secondary Table (query !== drawerSpec.query) MUST NOT open Detail Drawer
    rerender(
      <DynamicViewCanvas
        targetUri="view://shared/ops/multi_tbl"
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByText('OTHER-SCHEMA-ROW')).toBeInTheDocument());
    fireEvent.click(screen.getByText('OTHER-SCHEMA-ROW'));
    expect(screen.queryByLabelText('Row detail drawer')).not.toBeInTheDocument();

    // Clicking a row in Primary Table opens Detail Drawer cleanly
    fireEvent.click(screen.getByText('SVC-PRIMARY'));
    await waitFor(() => expect(screen.getByLabelText('Row detail drawer')).toBeInTheDocument());
    expect(runSpy).toHaveBeenCalledTimes(5);
  });

  it('SEAM_01 R1: hides Archive Broken View when archivable=false, guards cross-view archive errors, and avoids SSE runView 409 on archived URI', async () => {
    // 1. archivable: false (transient INPUT_HYDRATION_FAILED) renders diagnostics WITHOUT Archive button
    vi.spyOn(api, 'runView').mockRejectedValueOnce(
      new ApiError(422, 'HTTP 422', {
        ok: false,
        view_uri: 'view://shared/ops/transient_err',
        view_revision: 'rev-transient',
        archivable: false,
        diagnostics: [
          {
            severity: 'error',
            code: 'INPUT_HYDRATION_FAILED',
            path: '$.inputs.m',
            message: 'Temporary storage timeout.',
          },
        ],
      })
    );
    const { unmount } = render(
      <DynamicViewCanvas
        targetUri="view://shared/ops/transient_err"
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByText('INPUT_HYDRATION_FAILED')).toBeInTheDocument());
    expect(screen.queryByRole('button', { name: 'Archive Broken View' })).not.toBeInTheDocument();
    unmount();

    // 2. Archiving View A in DynamicView removes it synchronously so SSE refreshTick does NOT re-run A
    const brokenA = makeViewSummary({
      id: 'rcp_a',
      uri: 'view://shared/ops/broken_a',
      title: 'Broken View A',
    });
    const healthyB = makeViewSummary({
      id: 'rcp_b',
      uri: 'view://shared/ops/healthy_b',
      title: 'Healthy View B',
    });
    let activeList = [brokenA, healthyB];
    vi.spyOn(api, 'listViews').mockImplementation(async () => ({
      status: 'ok',
      total: activeList.length,
      items: activeList,
    }));
    const runHubSpy = vi.spyOn(api, 'runView').mockImplementation(async (target) => {
      if (target === brokenA.uri) {
        throw new ApiError(422, 'HTTP 422', {
          ok: false,
          view_uri: brokenA.uri,
          view_revision: 'rev-a1',
          archivable: true,
          diagnostics: [
            {
              severity: 'error',
              code: 'INACTIVE_INPUT_DATASET',
              path: '$.inputs.m',
              message: 'Dataset disabled.',
            },
          ],
        });
      }
      return makeRichSnapshot({ uri: healthyB.uri, title: 'Healthy View B' });
    });
    vi.spyOn(api, 'archiveBrokenView').mockImplementation(async () => {
      activeList = [healthyB];
      return { status: 'ok', id: 'rcp_a', uri: brokenA.uri, verification_status: 'archived' };
    });

    const { rerender } = render(
      <DynamicView initialViewUri={brokenA.uri} refreshTick={0} onOpenMemory={vi.fn()} />
    );
    await waitFor(() =>
      expect(screen.getByRole('button', { name: 'Archive Broken View' })).toBeInTheDocument()
    );
    const callsToBrokenBefore = runHubSpy.mock.calls.filter((c) => c[0] === brokenA.uri).length;
    fireEvent.click(screen.getByRole('button', { name: 'Archive Broken View' }));
    // Simulate SSE view_updated tick arriving immediately during/after archive
    rerender(<DynamicView initialViewUri={brokenA.uri} refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() =>
      expect(screen.getByRole('heading', { name: 'Healthy View B' })).toBeInTheDocument()
    );
    const callsToBrokenAfter = runHubSpy.mock.calls.filter((c) => c[0] === brokenA.uri).length;
    expect(callsToBrokenAfter).toBe(callsToBrokenBefore);

    // Regression: re-publishing brokenA under the SAME URI and
    // selecting it again MUST runView(brokenA.uri) cleanly (never stuck on Evaluating view snapshot...)
    const republishedA = makeViewSummary({
      id: 'rcp_a',
      uri: 'view://shared/ops/broken_a',
      title: 'Republished View A',
    });
    activeList = [republishedA, healthyB];
    runHubSpy.mockImplementation(async (target) =>
      target === brokenA.uri
        ? makeRichSnapshot({ uri: brokenA.uri, title: 'Republished View A' })
        : makeRichSnapshot({ uri: healthyB.uri, title: 'Healthy View B' })
    );
    rerender(<DynamicView initialViewUri={null} refreshTick={2} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByText('Republished View A')).toBeInTheDocument());
    fireEvent.click(screen.getByText('Republished View A'));
    await waitFor(() =>
      expect(screen.getByRole('heading', { name: 'Republished View A' })).toBeInTheDocument()
    );
  });
});
