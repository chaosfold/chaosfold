import { describe, it, expect } from 'vitest';
import { render, screen, fireEvent } from '@testing-library/react';
import { LiveChartView, parseUiSpec } from './LiveChartView';
import {
  collectLayerDomainValues,
  deoverlapLabelYs,
  extractGroupOptions,
  filterRowsByGroup,
  formatHoverSummary,
  lineDashArray,
  parseLineStyle,
  parseToneValue,
  pickSparseTickIndices,
  resolveMarginalBins,
  resolvePointTone,
  resolveRefLines,
  resolveRegions,
} from './chartTransforms';

describe('LiveChartView, chartTransforms & parseUiSpec', () => {
  it('parses valid and invalid declarative ui_spec JSON cleanly', () => {
    expect(
      parseUiSpec(
        JSON.stringify({
          chart_type: 'line',
          title: 'Latency Trend',
          sql: 'SELECT dt, p99_ms FROM samples',
          x_field: 'dt',
          y_field: 'p99_ms',
        })
      )
    ).toEqual({
      chart_type: 'line',
      title: 'Latency Trend',
      sql: 'SELECT dt, p99_ms FROM samples',
      x_field: 'dt',
      y_field: 'p99_ms',
    });

    expect(
      parseUiSpec(
        JSON.stringify({
          chart_type: 'area',
          sql: 'SELECT x, y FROM t',
          x_field: 'x',
          y_field: 'y',
        })
      )?.chart_type
    ).toBe('area');

    expect(
      parseUiSpec(
        JSON.stringify({
          chart_type: 'kpi',
          sql: 'SELECT x, y FROM t',
          x_field: 'x',
          y_field: 'y',
        })
      )?.chart_type
    ).toBe('kpi');

    expect(
      parseUiSpec(
        JSON.stringify({
          chart_type: 'hbar',
          sql: 'SELECT x, y FROM t',
          x_field: 'x',
          y_field: 'y',
        })
      )?.chart_type
    ).toBe('hbar');

    // Unknown or missing chart_type defaults to bar
    expect(
      parseUiSpec(
        JSON.stringify({
          chart_type: 'pie',
          sql: 'SELECT x, y FROM t',
          x_field: 'x',
          y_field: 'y',
        })
      )?.chart_type
    ).toBe('bar');
    expect(
      parseUiSpec(
        JSON.stringify({
          sql: 'SELECT x, y FROM t',
          x_field: 'x',
          y_field: 'y',
        })
      )?.chart_type
    ).toBe('bar');

    // Invalid JSON, non-object, or missing required fields return null
    expect(parseUiSpec('not json')).toBeNull();
    expect(parseUiSpec('null')).toBeNull();
    expect(parseUiSpec('123')).toBeNull();
    expect(parseUiSpec(JSON.stringify({ sql: '', x_field: 'x', y_field: 'y' }))).toBeNull();
    expect(parseUiSpec(JSON.stringify({ sql: 123, x_field: 'x', y_field: 'y' }))).toBeNull();
    expect(parseUiSpec(JSON.stringify({ sql: 'SELECT 1', x_field: 1, y_field: 2 }))).toBeNull();
  });

  it('covers pure chartTransforms branches cleanly', () => {
    expect(parseToneValue('slate')).toBe('slate');
    expect(parseToneValue('indigo')).toBe('indigo');
    expect(parseToneValue('emerald')).toBe('emerald');
    expect(parseToneValue('amber')).toBe('amber');
    expect(parseToneValue('rose')).toBe('rose');
    expect(parseToneValue('purple')).toBeNull();

    expect(parseLineStyle('solid')).toBe('solid');
    expect(parseLineStyle('dashed')).toBe('dashed');
    expect(parseLineStyle('dotted')).toBe('dotted');
    expect(parseLineStyle('wavy')).toBeUndefined();

    expect(lineDashArray('solid')).toBeUndefined();
    expect(lineDashArray('dashed')).toBe('5 3');
    expect(lineDashArray('dotted')).toBe('2 2');

    // Tone precedence: toneColumn > toneRule > colorBySign > tone > default indigo
    expect(resolvePointTone(-5, { t: 'amber' }, { toneColumn: 't', colorBySign: true })).toBe('amber');
    expect(resolvePointTone(-5, { t: 'invalid' }, { toneColumn: 't', toneRule: { lt: 0 } })).toBe('emerald');
    expect(resolvePointTone(10, {}, { toneRule: { lt: 0, tone: 'rose', gt: 5 } })).toBe('rose');
    expect(resolvePointTone(10, {}, { toneRule: { gt: 5, tone_hi: 'amber' } })).toBe('amber');
    expect(resolvePointTone(2, {}, { toneRule: { lt: 0, gt: 5 }, colorBySign: true })).toBe('emerald');
    expect(resolvePointTone(-2, {}, { colorBySign: true })).toBe('rose');
    expect(resolvePointTone(2, {}, { tone: 'slate' })).toBe('slate');
    expect(resolvePointTone(2, {}, {})).toBe('indigo');

    // Group extraction & filtering
    expect(extractGroupOptions([{ g: 'A' }], undefined)).toEqual([]);
    expect(
      extractGroupOptions(
        [
          { g: null, lbl: 'skip' },
          { g: '  ', lbl: 'skip2' },
          { g: 'A', lbl: 'Alpha', sub: 'Summary A' },
          { g: 'A', lbl: 'Dup' },
          { g: 'B', lbl: '', sub: null },
        ],
        'g',
        'lbl',
        'sub'
      )
    ).toEqual([
      { key: 'A', label: 'Alpha', subtitle: 'Summary A' },
      { key: 'B', label: 'B', subtitle: '' },
    ]);
    expect(extractGroupOptions([{ g: 'X' }], 'g')).toEqual([
      { key: 'X', label: 'X', subtitle: '' },
    ]);
    expect(filterRowsByGroup([{ a: 1 }], undefined, 'A')).toEqual([{ a: 1 }]);
    expect(filterRowsByGroup([{ a: 1 }], 'g', 'A')).toEqual([{ a: 1 }]);
    expect(filterRowsByGroup([{ g: 'A' }, { g: 'B' }, { g: null }], 'g', 'A')).toEqual([{ g: 'A' }]);

    // Ref lines, regions, marginal bins resolution
    expect(
      resolveRefLines(
        [{ value: 10 }, { value: 20, label: 'Cap', tone: 'rose', style: 'solid' }],
        { query: 'q', value_field: 'v', label_field: 'l', tone_field: 't', style_field: 's' },
        [
          { v: 'bad' },
          { v: 15, l: 'Mid', t: 'amber', s: 'dotted' },
          { v: 18, l: '', t: 'nope', s: 'nope' },
        ]
      )
    ).toEqual([
      { value: 10, label: undefined, tone: 'slate', style: 'dashed' },
      { value: 20, label: 'Cap', tone: 'rose', style: 'solid' },
      { value: 15, label: 'Mid', tone: 'amber', style: 'dotted' },
      { value: 18, label: undefined, tone: 'slate', style: 'dashed' },
    ]);
    expect(
      resolveRefLines(undefined, { query: 'q', value_field: 'v' }, [{ v: 5 }])
    ).toEqual([{ value: 5, label: undefined, tone: 'slate', style: 'dashed' }]);

    expect(
      resolveRegions(
        [{ y_min: 20, y_max: 10 }, { x_start: 'd1', x_end: 'd2', y_min: 1, y_max: 5, label: 'R', tone: 'amber' }],
        {
          query: 'q',
          x_start_field: 'xs',
          x_end_field: 'xe',
          y_min_field: 'lo',
          y_max_field: 'hi',
          label_field: 'lbl',
          tone_field: 't',
        },
        [
          { lo: null, hi: 5 },
          { xs: 'd1', xe: 'd3', lo: 50, hi: 40, lbl: 'Box', t: 'emerald' },
          { xs: null, xe: null, lo: 1, hi: 2, lbl: '', t: 'bad' },
        ]
      )
    ).toEqual([
      { xStart: undefined, xEnd: undefined, yMin: 10, yMax: 20, label: undefined, tone: 'indigo' },
      { xStart: 'd1', xEnd: 'd2', yMin: 1, yMax: 5, label: 'R', tone: 'amber' },
      { xStart: 'd1', xEnd: 'd3', yMin: 40, yMax: 50, label: 'Box', tone: 'emerald' },
      { xStart: undefined, xEnd: undefined, yMin: 1, yMax: 2, label: undefined, tone: 'indigo' },
    ]);
    expect(
      resolveRegions(undefined, { query: 'q', y_min_field: 'lo', y_max_field: 'hi' }, [{ lo: 1, hi: 3 }])
    ).toEqual([{ xStart: undefined, xEnd: undefined, yMin: 1, yMax: 3, label: undefined, tone: 'indigo' }]);

    expect(resolveMarginalBins(undefined, [])).toEqual({ bins: [], caption: '' });
    expect(
      resolveMarginalBins(
        {
          query: 'm',
          y_low_field: 'lo',
          y_high_field: 'hi',
          value_field: 'val',
          tone_field: 't',
          caption_field: 'cap',
        },
        [
          { lo: null, hi: 2, val: 5, cap: 'FirstCap' },
          { lo: 10, hi: 5, val: 25, t: 'amber', cap: 'IgnoredSecondCap' },
          { lo: 10, hi: 15, val: 10, t: 'bad', cap: '' },
        ]
      )
    ).toEqual({
      bins: [
        { yLow: 5, yHigh: 10, value: 25, tone: 'amber' },
        { yLow: 10, yHigh: 15, value: 10, tone: 'indigo' },
      ],
      caption: 'FirstCap',
    });
    expect(
      resolveMarginalBins(
        { query: 'm', y_low_field: 'lo', y_high_field: 'hi', value_field: 'val', caption_field: 'cap' },
        [{ lo: 1, hi: 2, val: 3, cap: null }]
      )
    ).toEqual({ bins: [{ yLow: 1, yHigh: 2, value: 3, tone: 'indigo' }], caption: '' });

    // De-overlap & tick selection & hover summary
    const placed = deoverlapLabelYs(
      [
        { rawY: 100, idx: 0 },
        { rawY: 103, idx: 1 },
        { rawY: 160, idx: 2 },
      ],
      15,
      10,
      200
    );
    expect(placed.get(1)! - placed.get(0)!).toBeGreaterThanOrEqual(15);
    expect(placed.get(2)).toBe(160);

    expect(pickSparseTickIndices(4, 6).size).toBe(4);
    expect(pickSparseTickIndices(20, 6).has(0)).toBe(true);
    expect(pickSparseTickIndices(20, 6).has(19)).toBe(true);

    expect(
      collectLayerDomainValues(
        [{ o: 1, h: 3, l: 0.5, c: 2, v: 9 }, { o: null, h: 1, l: 1, c: 1, v: null }],
        [
          { kind: 'ohlc', open_field: 'o', high_field: 'h', low_field: 'l', close_field: 'c' },
          { kind: 'bar', y_field: 'v' },
        ]
      )
    ).toEqual([1, 3, 0.5, 2, 9]);

    expect(
      formatHoverSummary(
        { d: null, o: 10, h: 12, l: 9, c: 11, v: 50, miss: null },
        'd',
        [
          { kind: 'ohlc', open_field: 'o', high_field: 'h', low_field: 'l', close_field: 'c' },
          { kind: 'line', y_field: 'miss' },
        ],
        [
          { kind: 'bar', y_field: 'v', label: 'Reqs' },
          { kind: 'line', y_field: 'v' },
          { kind: 'ohlc', open_field: 'miss', high_field: 'miss', low_field: 'miss', close_field: 'miss' },
        ]
      )
    ).toContain('O:10 H:12 L:9 C:11 · Reqs:50 · v:50');
  });

  it('renders bar, hbar, line, area, kpi, and empty states cleanly', () => {
    const rows = [
      { svc: 'SVC-A', val: 142.5 },
      { svc: 'SVC-B', val: '195.0' },
      { svc: null, val: 142.5 },
      { svc: 'BAD', val: 'not-a-num' },
    ];

    const { rerender } = render(
      <LiveChartView title="Top Latencies" chartType="bar" xField="svc" yField="val" rows={rows} />
    );
    expect(screen.getByText('Top Latencies')).toBeInTheDocument();
    expect(screen.getByRole('img', { name: 'Top Latencies' })).toBeInTheDocument();

    // Line & Area & single-point & constant-value span
    rerender(
      <LiveChartView chartType="area" xField="sym" yField="val" rows={[{ sym: 'ONLY', val: 10 }]} />
    );
    expect(screen.getByText('val by sym')).toBeInTheDocument();

    rerender(
      <LiveChartView title="Line View" chartType="line" xField="sym" yField="val" rows={rows} />
    );
    expect(screen.getByText(/LINE · 3 pts/)).toBeInTheDocument();

    // KPI summary card
    rerender(
      <LiveChartView title="KPI Summary" chartType="kpi" xField="sym" yField="val" rows={rows} />
    );
    expect(screen.getByText('KPI Summary')).toBeInTheDocument();
    expect(screen.getByText('Points')).toBeInTheDocument();

    // Horizontal bar (`hbar`) with negative/positive values, colorBySign, refLines, and empty fallback
    rerender(
      <LiveChartView
        chartType="hbar"
        xField="sym"
        yField="val"
        colorBySign
        refLines={[{ value: 0.1, label: 'Target', tone: 'amber', style: 'dashed' }, { value: -0.05 }]}
        rows={[
          { sym: 'UNDER', val: -0.18 },
          { sym: 'OVER', val: 0.32 },
          { sym: null, val: 0.05 },
          { sym: 'SKIP', val: 'bad' },
        ]}
      />
    );
    expect(screen.getByText(/HBAR · 3 pts/)).toBeInTheDocument();
    expect(screen.getByText('Target')).toBeInTheDocument();

    // HBar zero-span constant (val=0)
    rerender(
      <LiveChartView title="Zero HBar" chartType="hbar" xField="sym" yField="val" rows={[{ sym: 'Z', val: 0 }]} />
    );
    expect(screen.getByText('Zero HBar')).toBeInTheDocument();

    // HBar empty fallback
    rerender(
      <LiveChartView chartType="hbar" xField="sym" yField="val" rows={[{ sym: 'X', val: null }]} />
    );
    expect(screen.getByText(/No numeric values found/)).toBeInTheDocument();

    // Large bar chart (>24 points shrinks dot radius & sparsifies X labels)
    const many = Array.from({ length: 26 }, (_, i) => ({ sym: `S${i}`, val: i + 1 }));
    rerender(<LiveChartView chartType="line" xField="sym" yField="val" rows={many} />);
    expect(screen.getByText(/LINE · 26 pts/)).toBeInTheDocument();

    // Mixed negative & positive bar chart with colorBySign
    rerender(
      <LiveChartView
        title="Latency Gap"
        chartType="bar"
        xField="sym"
        yField="val"
        colorBySign
        rows={[
          { sym: 'UNDER', val: -0.18 },
          { sym: 'OVER', val: 0.32 },
        ]}
      />
    );
    expect(screen.getByText('UNDER: -0.18')).toBeInTheDocument();
    expect(screen.getByText('OVER: 0.32')).toBeInTheDocument();

    // All-negative bar chart (yMax clamps to 0)
    rerender(
      <LiveChartView
        chartType="bar"
        xField="sym"
        yField="val"
        rows={[{ sym: 'NEG', val: -5 }]}
      />
    );
    expect(screen.getByText('NEG: -5')).toBeInTheDocument();

    // Empty numeric values fallback on cartesian chart
    rerender(
      <LiveChartView
        chartType="bar"
        xField="svc"
        yField="val"
        rows={[{ svc: 'X', val: '' }, { svc: 'Y', val: null }]}
      />
    );
    expect(screen.getByText(/No numeric values found/)).toBeInTheDocument();
  });

  it('renders full composed chart with OHLC, overlays, regions, ref_lines, sub_pane, marginal_y, group pills, and synchronized crosshair hover', () => {
    const sampleRows = [
      {
        svc: 'G1',
        svc_lbl: 'Group One',
        sub_txt: 'Metric A · Active',
        dt: '01-15',
        o: 100,
        h: 112,
        l: 96,
        c: 108,
        ref: 104,
        reqs: 40,
        rmed: 35,
        bar_t: 'rose',
        co: 'EarlyMark',
        lco: 'Start',
      },
      {
        svc: 'G1',
        svc_lbl: 'Group One',
        sub_txt: 'Metric A · Active',
        dt: '01-16',
        o: 108,
        h: 110,
        l: 94,
        c: 95,
        ref: 102,
        reqs: 28,
        rmed: 36,
        bar_t: 'emerald',
        co: 'Shift',
        lco: null,
      },
      {
        svc: 'G1',
        svc_lbl: 'Group One',
        sub_txt: 'Metric A · Active',
        dt: '01-17',
        o: null,
        h: null,
        l: null,
        c: null,
        ref: 101,
        reqs: null,
        rmed: 36,
        bar_t: 'slate',
        co: null,
        lco: '',
      },
      {
        svc: 'G2',
        svc_lbl: 'Group Two',
        sub_txt: 'Metric B · Standby',
        dt: '01-16',
        o: 200,
        h: 215,
        l: 195,
        c: 202,
        ref: 205,
        reqs: 12,
        rmed: 15,
        bar_t: 'indigo',
        co: 'G2Hit',
        lco: '',
      },
    ];
    const refRows = [
      { svc: 'G1', val: 112, lbl: 'Upper 112', tone: 'rose', style: 'dashed' },
      { svc: 'G1', val: 111.5, lbl: 'UpperBound 111.5', tone: 'amber', style: 'dotted' },
      { svc: 'G1', val: 95, lbl: 'Current 95', tone: 'emerald', style: 'solid' },
      { svc: 'G2', val: 210, lbl: 'G2 Cap 210', tone: 'rose', style: 'dashed' },
    ];
    const regionRows = [
      { svc: 'G1', x0: '01-15', x1: '01-16', y0: 96, y1: 110, lbl: 'Operating Band', tone: 'indigo' },
      { svc: 'G1', x0: null, x1: null, y0: 98, y1: 103, lbl: 'Mid Band', tone: 'slate' },
      { svc: 'G2', x0: 'missing_x', x1: 'missing_x2', y0: 198, y1: 212, lbl: 'G2 Band', tone: 'amber' },
    ];
    const marginalRows = [
      { svc: 'G1', lo: 95, hi: 102, w: 30, tone: 'emerald', cap: 'Distribution Summary' },
      { svc: 'G1', lo: 102, hi: 110, w: 70, tone: 'amber', cap: '' },
      { svc: 'G2', lo: 195, hi: 215, w: 100, tone: 'indigo', cap: '' },
    ];

    const { rerender } = render(
      <LiveChartView
        chartType="composed"
        xField="dt"
        rows={sampleRows}
        groupBy="svc"
        groupLabelColumn="svc_lbl"
        subtitleColumn="sub_txt"
        layers={[
          {
            kind: 'ohlc',
            open_field: 'o',
            high_field: 'h',
            low_field: 'l',
            close_field: 'c',
            up_tone: 'indigo',
            down_tone: 'amber',
            tone_column: 'bar_t',
            callout_column: 'co',
          },
          {
            kind: 'line',
            label: 'Ref20',
            y_field: 'ref',
            tone: 'indigo',
            style: 'solid',
            callout_column: 'lco',
          },
          {
            kind: 'bar',
            y_field: 'reqs',
            callout_column: 'lco',
          },
        ]}
        refLinesQuery={{
          query: 'levels',
          value_field: 'val',
          label_field: 'lbl',
          tone_field: 'tone',
          style_field: 'style',
        }}
        refLineRows={refRows}
        regionsQuery={{
          query: 'boxes',
          x_start_field: 'x0',
          x_end_field: 'x1',
          y_min_field: 'y0',
          y_max_field: 'y1',
          label_field: 'lbl',
          tone_field: 'tone',
        }}
        regionRows={regionRows}
        subPane={{
          title: 'Requests vs Median',
          layers: [
            { kind: 'bar', label: 'Reqs', y_field: 'reqs', tone_column: 'bar_t' },
            { kind: 'line', label: 'Med', y_field: 'rmed', tone: 'amber', style: 'dashed' },
          ],
          ref_lines: [{ value: 30, tone: 'slate', style: 'dotted' }, { value: 45 }],
        }}
        marginalY={{
          query: 'dist',
          title: 'Y Density',
          y_low_field: 'lo',
          y_high_field: 'hi',
          value_field: 'w',
          tone_field: 'tone',
          caption_field: 'cap',
        }}
        marginalRows={marginalRows}
      />
    );

    // Group 1 renders by default with subtitle, callouts, regions, ref lines, sub_pane, and marginal_y
    expect(screen.getByText('Metric A · Active')).toBeInTheDocument();
    expect(screen.getByText('Operating Band')).toBeInTheDocument();
    expect(screen.getByText('Upper 112')).toBeInTheDocument();
    expect(screen.getByText('Shift')).toBeInTheDocument();
    expect(screen.getByText('Requests vs Median')).toBeInTheDocument();
    expect(screen.getByText('Y Density')).toBeInTheDocument();
    expect(screen.getByText('Distribution Summary')).toBeInTheDocument();

    // Hover triggers synchronized crosshair summary in header (and hit rect carries SVG <title>) and mouseLeave clears header summary
    const hit0 = screen.getByTestId('chart-hit-0');
    expect(hit0.querySelector('title')?.textContent).toContain('01-15 · O:100 H:112 L:96 C:108');
    fireEvent.mouseEnter(hit0);
    expect(screen.getAllByText(/01-15 · O:100 H:112 L:96 C:108/)).toHaveLength(2);
    fireEvent.mouseLeave(hit0);
    expect(screen.getByText(/3 layers · 3 pts/)).toBeInTheDocument();

    // Click Group Two pill -> switches all linked datasets cleanly
    fireEvent.click(screen.getByRole('button', { name: 'Group Two' }));
    expect(screen.getByText('Metric B · Standby')).toBeInTheDocument();
    expect(screen.getByText('G2 Cap 210')).toBeInTheDocument();
    expect(screen.getByText('G2 Band')).toBeInTheDocument();
    expect(screen.getByText('G2Hit')).toBeInTheDocument();

    // Also cover: default OHLC tones (no up_tone/down_tone/tone_column), empty line layer,
    // sub_pane with empty numeric domain & no title, marginal_y default title, right labels without marginal_y,
    // and empty composed layers fallback
    rerender(
      <LiveChartView
        chartType="composed"
        xField="dt"
        rows={[
          { dt: 'd1', o: 10, h: 10, l: 10, c: 10, empty_line: null },
          { dt: 'd2', o: 12, h: 12, l: 10, c: 10, empty_line: null },
        ]}
        layers={[
          { kind: 'ohlc', open_field: 'o', high_field: 'h', low_field: 'l', close_field: 'c' },
          { kind: 'line', y_field: 'empty_line' },
        ]}
        refLines={[{ value: 11, label: 'Flat Ref' }]}
        subPane={{
          layers: [{ kind: 'line', y_field: 'empty_line' }],
        }}
      />
    );
    expect(screen.getByText('Flat Ref')).toBeInTheDocument();
    expect(screen.getByText('Sub-pane')).toBeInTheDocument();

    // Composed with marginal_y default title, constant sub_pane, and hover without subPane
    rerender(
      <LiveChartView
        chartType="composed"
        xField="dt"
        rows={[{ dt: 'd1', v: 10, s: 5 }]}
        layers={[{ kind: 'line', y_field: 'v' }]}
        subPane={{ title: 'Const Sub', layers: [{ kind: 'line', y_field: 's' }] }}
        marginalY={{ query: 'm', y_low_field: 'lo', y_high_field: 'hi', value_field: 'w' }}
        marginalRows={[{ lo: 10, hi: 10, w: 5 }]}
      />
    );
    expect(screen.getByText('Y Distribution')).toBeInTheDocument();

    // Hover on a chart without subPane
    rerender(
      <LiveChartView
        chartType="line"
        xField="dt"
        yField="v"
        rows={[{ dt: 'd1', v: 10 }]}
      />
    );
    fireEvent.mouseEnter(screen.getByTestId('chart-hit-0'));
    expect(screen.getAllByText(/d1 · v:10/)).toHaveLength(2);

    // Empty composed fallback when OHLC has no valid numeric rows
    rerender(
      <LiveChartView
        chartType="composed"
        xField="dt"
        rows={[{ dt: 'd1', o: null, h: null, l: null, c: null }]}
        layers={[{ kind: 'ohlc', open_field: 'o', high_field: 'h', low_field: 'l', close_field: 'c' }]}
      />
    );
    expect(screen.getByText(/No numeric values found/)).toBeInTheDocument();
  });

  it('preserves exact Decimal precision in KPI chart summary without Number rounding', () => {
    render(
      <LiveChartView
        chartType="kpi"
        title="Exact Decimal KPI"
        xField="dt"
        yField="amt"
        rows={[
          { dt: 't1', amt: '-9007199254740992.00' },
          { dt: 't2', amt: '9007199254740993.00' },
        ]}
      />
    );
    expect(screen.getByText('Latest (t2)')).toBeInTheDocument();
    expect(screen.getByText('9,007,199,254,740,993')).toBeInTheDocument();
    expect(screen.getByText('0.5')).toBeInTheDocument();
    expect(screen.getByText('-9,007,199,254,740,992 / 9,007,199,254,740,993')).toBeInTheDocument();
  });
});
