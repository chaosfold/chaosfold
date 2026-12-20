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
import type { ViewSnapshot, ViewSummary } from '../types';

function makeViewSummary(overrides: Partial<ViewSummary> = {}): ViewSummary {
  return {
    id: 'rcp_1',
    uri: 'view://shared/ops/slo_monitor',
    shorthand: '@shared/ops/slo_monitor',
    name: 'slo_monitor',
    title: 'Service SLO Monitor',
    description: 'Daily SLO radar',
    mount: 'nav',
    version: 2,
    verification_status: 'verified',
    health_status: 'passed',
    fingerprint: 'fp_abc',
    last_run_at: '2026-01-23T04:00:00Z',
    last_run_status: 'passed#fp_abc',
    input_assets: ['data://shared/ops/service_bounds'],
    scope_id: 'personal',
    revision: 'rev_2',
    updated_at: '2026-01-23T04:00:00Z',
    ...overrides,
  };
}

function makeRichSnapshot(overrides: Partial<ViewSnapshot> = {}): ViewSnapshot {
  return {
    uri: 'view://shared/ops/slo_monitor',
    title: 'Service SLO Monitor',
    description: 'Cross-region SLO radar',
    version: 2,
    revision: 'rev_2',
    fingerprint: 'fp_abc',
    passed: true,
    error_failures: 0,
    warn_failures: 1,
    input_versions: { v: 'v3', q: 'v9' },
    generated_at: '2026-01-23T04:00:00Z',
    spec: {
      schema_v: 1,
      title: 'Service SLO Monitor',
      mount: 'nav',
      inputs: { v: 'data://shared/ops/service_bounds', q: 'data://shared/ops/live_metrics' },
      blocks: [
        { id: 'health', type: 'assertion_banner', query: 'main', title: 'Monitor Health' },
        { id: 'missing_q_banner', type: 'assertion_banner', query: 'ghost' },
        {
          id: 'kpis',
          type: 'kpi_strip',
          query: 'main',
          items: [
            { label: 'Below Target', agg: 'count_where', tone: 'emerald' },
            { label: 'Plain Count', agg: 'count' },
          ],
        },
        { id: 'missing_q_table', type: 'data_table', query: 'ghost', row_key: ['service'], columns: [{ key: 'service', label: 'T' }] },
        {
          id: 'grid',
          type: 'data_table',
          query: 'main',
          title: 'Signals Grid',
          row_key: ['service'],
          default_sort: { column: 'vs_low_pct', dir: 'asc' },
          filters: [
            { column: 'signal', kind: 'pills', label: 'Signal' },
            { column: 'region', kind: 'select', label: 'Region' },
            { column: 'service', kind: 'search', label: 'Search', also_columns: ['name'] },
          ],
          columns: [
            { key: 'service', label: 'Service', format: 'mono', align: 'left' },
            { key: 'name', label: 'Owner', align: 'center' },
            { key: 'p99_ms', label: 'P99 (ms)', format: 'number:2', align: 'right' },
            {
              key: 'vs_low_pct',
              label: 'Vs Low',
              format: 'percent:1',
              align: 'right',
              tone_rule: { lt: 0, tone: 'emerald', gt: 0.25, tone_hi: 'rose' },
            },
            {
              key: 'signal',
              label: 'Signal',
              format: 'badge',
              badge_map: {
                BELOW_TARGET: { label: 'Below Target · Watch', tone: 'emerald' },
              },
            },
            { key: 'as_of', label: 'Date', format: 'date' },
            { key: 'metric_ts', label: 'Updated', format: 'datetime' },
          ],
        },
        { id: 'missing_q_chart', type: 'chart', query: 'ghost', chart_type: 'bar', x_field: 'service', y_field: 'vs_low_pct' },
        {
          id: 'gap_chart',
          type: 'chart',
          query: 'main',
          title: 'Latency Gap',
          span: 1,
          chart_type: 'bar',
          x_field: 'service',
          y_field: 'vs_low_pct',
          color_by_sign: true,
        },
        {
          id: 'composed_chart',
          type: 'chart',
          query: 'main',
          title: 'Composed Signal Chart',
          span: 1,
          chart_type: 'composed',
          x_field: 'service',
          group_by: 'region',
          layers: [{ kind: 'bar', y_field: 'p99_ms', color_by_sign: true }],
          ref_lines_query: { query: 'levels', value_field: 'val', label_field: 'lbl' },
          regions_query: { query: 'boxes', y_min_field: 'y0', y_max_field: 'y1', label_field: 'lbl' },
          marginal_y: { query: 'dist', y_low_field: 'lo', y_high_field: 'hi', value_field: 'w' },
        },
      ],
      detail_drawer: {
        query: 'main',
        title_column: 'name',
        subtitle_column: 'service',
        ref_link: { workstream_column: 'ws_slug', ref_id_column: 'ref_id' },
        memory_key_column: 'memory_key',
        actions: [
          {
            when: { column: 'signal', eq: 'BELOW_TARGET' },
            kind: 'copy_prompt',
            label: 'Copy Deep-Dive Prompt',
            template: 'Review {{service}} at {{p99_ms}} (note={{missing_note}})',
          },
          {
            kind: 'copy_prompt',
            label: 'Copy Summary',
            template: 'Summary {{service}}',
          },
        ],
      },
    },
    queries: {
      main: {
        columns: ['service', 'name', 'region', 'p99_ms', 'vs_low_pct', 'signal', 'as_of', 'metric_ts', 'ws_slug', 'ref_id', 'memory_key'],
        rows: [
          {
            service: 'SVC-A',
            name: 'Gateway Inc',
            region: 'US',
            p99_ms: 145.0,
            vs_low_pct: -0.12,
            signal: 'BELOW_TARGET',
            as_of: '2026-01-23T00:00:00Z',
            metric_ts: '2026-01-23T03:50:00Z',
            ws_slug: 'ops-ws',
            ref_id: 'ref_svca',
            memory_key: 'ops.gateway.runbook',
          },
          {
            service: 'SVC-B',
            name: 'AuthEdge Corp',
            region: 'US',
            p99_ms: 450.0,
            vs_low_pct: 0.32,
            signal: 'ABOVE_TARGET',
            as_of: '2026-01-23',
            metric_ts: '2026-01-23T03:50:00Z',
            ws_slug: 'ops-ws',
            ref_id: 'ref_broken',
            memory_key: '',
          },
          {
            service: 'SVC-C',
            name: 'Apex Services',
            region: 'EU',
            p99_ms: null,
            vs_low_pct: null,
            signal: 'MISSING_METRIC',
            as_of: null,
            metric_ts: null,
            ws_slug: null,
            ref_id: null,
            memory_key: null,
          },
          {
            service: 'SVC-D',
            name: 'SearchIndex Corp',
            region: 'US',
            p99_ms: 170.0,
            vs_low_pct: 0.05,
            signal: 'NOMINAL_ZONE',
            as_of: '2026-01-23',
            metric_ts: '2026-01-23T03:50:00Z',
            ws_slug: null,
            ref_id: null,
            memory_key: null,
          },
        ],
        total_rows: 10,
        row_count: 4,
        truncated: true,
        assertions: [
          {
            id: 'auto_row_key_grid',
            severity: 'error',
            target: '__result',
            rule_type: 'row_key_unique',
            passed: true,
            detail: 'unique across 4 rows',
            observed: {},
          },
          {
            id: 'metric_fresh',
            label: 'Data freshness check',
            description: 'Some metric series have not refreshed within 24 hours',
            severity: 'warn',
            target: '__result',
            rule_type: 'freshness_max_hours',
            passed: false,
            detail: '1 missing timestamp',
            observed: null,
          },
        ],
        passed: true,
        error_failures: 0,
        warn_failures: 1,
      },
      levels: {
        columns: ['region', 'val', 'lbl'],
        rows: [
          { region: 'US', val: 200, lbl: 'US Ref 200' },
          { region: 'EU', val: 300, lbl: 'EU Ref 300' },
        ],
        total_rows: 2,
        row_count: 2,
        truncated: false,
        assertions: [],
        passed: true,
        error_failures: 0,
        warn_failures: 0,
      },
      boxes: {
        columns: ['region', 'y0', 'y1', 'lbl'],
        rows: [{ region: 'US', y0: 140, y1: 180, lbl: 'US Band' }],
        total_rows: 1,
        row_count: 1,
        truncated: false,
        assertions: [],
        passed: true,
        error_failures: 0,
        warn_failures: 0,
      },
      dist: {
        columns: ['region', 'lo', 'hi', 'w'],
        rows: [{ region: 'US', lo: 140, hi: 180, w: 60 }],
        total_rows: 1,
        row_count: 1,
        truncated: false,
        assertions: [],
        passed: true,
        error_failures: 0,
        warn_failures: 0,
      },
    },
    block_kpis: {
      kpis: [
        { label: 'Below Target', value: 1, tone: 'emerald' },
        { label: 'Plain Count', value: 4 },
      ],
    },
    ...overrides,
  };
}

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
    expect(screen.getByRole('button', { name: 'Copied!' })).toBeInTheDocument();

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
    expect(screen.getByText(/^Updated \d{4}-\d{2}-\d{2} \d{2}:\d{2}/)).toBeInTheDocument();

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

  it('falls back to hidden textarea execCommand copy in non-HTTPS contexts where navigator.clipboard is undefined', () => {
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
      copyTextWithFallback('Tailscale HTTP copy payload');
      expect(execSpy).toHaveBeenCalledWith('copy');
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
