import { useState } from 'react';
import type {
  ChartKind,
  ChartLayerSpec,
  ChartMarginalYSpec,
  ChartRefLineSpec,
  ChartRefLinesQuerySpec,
  ChartRegionSpec,
  ChartRegionsQuerySpec,
  ChartSubPaneSpec,
  ToneRuleSpec,
  ViewTone,
} from '../types';
import {
  CHART_TONES,
  collectLayerDomainValues,
  computeAxisTicks,
  deoverlapLabelYs,
  extractGroupOptions,
  filterRowsByGroup,
  formatHoverSummary,
  lineDashArray,
  parseToneValue,
  pickSparseTickIndices,
  resolveMarginalBins,
  resolvePointTone,
  resolveRefLines,
  resolveRegions,
  toNumeric,
} from './chartHelpers';

export type LiveChartType = ChartKind;

export interface UiSpecChart {
  chart_type: LiveChartType;
  title?: string;
  sql: string;
  x_field: string;
  y_field: string;
}

export function parseUiSpec(raw: string): UiSpecChart | null {
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed !== 'object') return null;
    const sql = typeof parsed.sql === 'string' ? parsed.sql.trim() : '';
    const xField = typeof parsed.x_field === 'string' ? parsed.x_field.trim() : '';
    const yField = typeof parsed.y_field === 'string' ? parsed.y_field.trim() : '';
    const rawType = typeof parsed.chart_type === 'string' ? parsed.chart_type.toLowerCase() : 'bar';
    const chartType: LiveChartType =
      rawType === 'line' || rawType === 'area' || rawType === 'kpi' || rawType === 'hbar'
        ? rawType
        : 'bar';
    if (!sql || !xField || !yField) return null;
    return {
      chart_type: chartType,
      title: typeof parsed.title === 'string' ? parsed.title : undefined,
      sql,
      x_field: xField,
      y_field: yField,
    };
  } catch {
    return null;
  }
}

export interface LiveChartViewProps {
  title?: string;
  chartType: LiveChartType;
  xField: string;
  yField?: string;
  rows: Record<string, unknown>[];
  tone?: ViewTone;
  toneColumn?: string;
  toneRule?: ToneRuleSpec;
  colorBySign?: boolean;
  groupBy?: string;
  groupLabelColumn?: string;
  subtitleColumn?: string;
  layers?: ChartLayerSpec[];
  refLines?: ChartRefLineSpec[];
  refLinesQuery?: ChartRefLinesQuerySpec;
  refLineRows?: Record<string, unknown>[];
  regions?: ChartRegionSpec[];
  regionsQuery?: ChartRegionsQuerySpec;
  regionRows?: Record<string, unknown>[];
  subPane?: ChartSubPaneSpec;
  marginalY?: ChartMarginalYSpec;
  marginalRows?: Record<string, unknown>[];
}

function rowHasLayerNumeric(row: Record<string, unknown>, layers: ChartLayerSpec[]): boolean {
  return layers.some((layer) => {
    if (layer.kind === 'ohlc') {
      return (
        toNumeric(row[layer.open_field!]) !== null &&
        toNumeric(row[layer.high_field!]) !== null &&
        toNumeric(row[layer.low_field!]) !== null &&
        toNumeric(row[layer.close_field!]) !== null
      );
    }
    return toNumeric(row[layer.y_field!]) !== null;
  });
}

function formatAxisNum(v: number): string {
  return v.toLocaleString(undefined, { maximumFractionDigits: 2 });
}

function readCallout(row: Record<string, unknown>, col?: string): string {
  if (!col) return '';
  const raw = row[col];
  return raw === null || raw === undefined ? '' : String(raw).trim();
}

interface PaneRenderOpts {
  rows: Record<string, unknown>[];
  xLabels: string[];
  layers: ChartLayerSpec[];
  padL: number;
  slotW: number;
  top: number;
  bottom: number;
  yPos: (v: number) => number;
  zeroY: number;
  keyPrefix: string;
}

function renderCartesianLayers({
  rows,
  xLabels,
  layers,
  padL,
  slotW,
  top,
  bottom,
  yPos,
  zeroY,
  keyPrefix,
}: PaneRenderOpts) {
  const barWidth = Math.max(4, Math.min(36, slotW * 0.64));
  const clampedZeroY = Math.max(top, Math.min(bottom, zeroY));

  return layers.map((layer, lIdx) => {
    const lKey = `${keyPrefix}-l${lIdx}`;
    if (layer.kind === 'ohlc') {
      const upTone: ViewTone = layer.up_tone ?? 'emerald';
      const downTone: ViewTone = layer.down_tone ?? 'rose';
      return (
        <g key={lKey}>
          {rows.map((row, idx) => {
            const o = toNumeric(row[layer.open_field!]);
            const h = toNumeric(row[layer.high_field!]);
            const l = toNumeric(row[layer.low_field!]);
            const c = toNumeric(row[layer.close_field!]);
            if (o === null || h === null || l === null || c === null) return null;
            const cx = padL + (idx + 0.5) * slotW;
            const overrideTone = layer.tone_column ? parseToneValue(row[layer.tone_column]) : null;
            const tone: ViewTone = overrideTone ?? (c >= o ? upTone : downTone);
            const pal = CHART_TONES[tone];
            const yO = yPos(o);
            const yC = yPos(c);
            const yH = yPos(h);
            const yL = yPos(l);
            const callout = readCallout(row, layer.callout_column);
            return (
              <g key={`${lKey}-${idx}`}>
                <line x1={cx} y1={yH} x2={cx} y2={yL} strokeWidth={1.5} className={pal.stroke} />
                <rect
                  x={cx - barWidth / 2}
                  y={Math.min(yO, yC)}
                  width={barWidth}
                  height={Math.max(2.5, Math.abs(yC - yO))}
                  rx={1.5}
                  className={pal.fill}
                >
                  <title>{`${xLabels[idx]}: O=${o} H=${h} L=${l} C=${c}`}</title>
                </rect>
                {callout && (
                  <text
                    x={cx}
                    y={Math.max(top + 10, yH - 5)}
                    textAnchor={idx >= rows.length - 2 ? 'end' : 'middle'}
                    fontSize="10"
                    fontWeight="600"
                    className={pal.text}
                  >
                    {callout}
                  </text>
                )}
              </g>
            );
          })}
        </g>
      );
    }

    if (layer.kind === 'bar') {
      return (
        <g key={lKey}>
          {rows.map((row, idx) => {
            const val = toNumeric(row[layer.y_field!]);
            if (val === null) return null;
            const cx = padL + (idx + 0.5) * slotW;
            const valY = yPos(val);
            const y = val >= 0 ? valY : clampedZeroY;
            const barH = Math.max(2, Math.abs(clampedZeroY - valY));
            const tone = resolvePointTone(val, row, {
              tone: layer.tone,
              toneColumn: layer.tone_column,
              toneRule: layer.tone_rule,
              colorBySign: layer.color_by_sign,
            });
            const pal = CHART_TONES[tone];
            const callout = readCallout(row, layer.callout_column);
            return (
              <g key={`${lKey}-${idx}`}>
                <rect
                  x={cx - barWidth / 2}
                  y={y}
                  width={barWidth}
                  height={barH}
                  rx={2.5}
                  className={pal.fill}
                >
                  <title>{`${xLabels[idx]}: ${val}`}</title>
                </rect>
                {callout && (
                  <text
                    x={cx}
                    y={Math.max(top + 10, y - 4)}
                    textAnchor="middle"
                    fontSize="10"
                    fontWeight="600"
                    className={pal.text}
                  >
                    {callout}
                  </text>
                )}
              </g>
            );
          })}
        </g>
      );
    }

    // line or area
    const basePal = CHART_TONES[layer.tone ?? 'indigo'];
    const dash = lineDashArray(layer.style);
    const pts: { idx: number; cx: number; cy: number; val: number; row: Record<string, unknown> }[] = [];
    rows.forEach((row, idx) => {
      const val = toNumeric(row[layer.y_field!]);
      if (val === null) return;
      pts.push({ idx, cx: padL + (idx + 0.5) * slotW, cy: yPos(val), val, row });
    });
    if (pts.length === 0) return null;
    const polyPts = pts.map((p) => `${p.cx},${p.cy}`).join(' ');

    return (
      <g key={lKey}>
        {layer.kind === 'area' && (
          <polygon
            points={[
              `${pts[0].cx},${bottom}`,
              ...pts.map((p) => `${p.cx},${p.cy}`),
              `${pts[pts.length - 1].cx},${bottom}`,
            ].join(' ')}
            className={basePal.softFill}
          />
        )}
        <polyline
          fill="none"
          strokeWidth={2}
          strokeDasharray={dash}
          className={basePal.stroke}
          points={polyPts}
        />
        {pts.map((p) => {
          const ptTone = resolvePointTone(p.val, p.row, {
            tone: layer.tone,
            toneColumn: layer.tone_column,
            toneRule: layer.tone_rule,
            colorBySign: layer.color_by_sign,
          });
          const ptPal = CHART_TONES[ptTone];
          const callout = readCallout(p.row, layer.callout_column);
          return (
            <g key={`${lKey}-pt-${p.idx}`}>
              <circle cx={p.cx} cy={p.cy} r={pts.length <= 24 ? 3 : 2} className={ptPal.dot}>
                <title>{`${xLabels[p.idx]}: ${p.val}`}</title>
              </circle>
              {callout && (
                <text
                  x={p.cx}
                  y={Math.max(top + 10, p.cy - 6)}
                  textAnchor="middle"
                  fontSize="10"
                  fontWeight="600"
                  className={ptPal.text}
                >
                  {callout}
                </text>
              )}
            </g>
          );
        })}
      </g>
    );
  });
}

export function LiveChartView({
  title,
  chartType,
  xField,
  yField,
  rows,
  tone,
  toneColumn,
  toneRule,
  colorBySign,
  groupBy,
  groupLabelColumn,
  subtitleColumn,
  layers,
  refLines,
  refLinesQuery,
  refLineRows,
  regions,
  regionsQuery,
  regionRows,
  subPane,
  marginalY,
  marginalRows,
}: LiveChartViewProps) {
  const [selectedGroup, setSelectedGroup] = useState<string | null>(null);
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);

  const groups = extractGroupOptions(rows, groupBy, groupLabelColumn, subtitleColumn);
  const activeGroupObj =
    groups.find((g) => g.key === selectedGroup) ?? groups[0] ?? null;
  const activeGroupKey = activeGroupObj ? activeGroupObj.key : null;

  const scopedRows = filterRowsByGroup(rows, groupBy, activeGroupKey);
  const scopedRefLineRows = filterRowsByGroup(refLineRows ?? [], groupBy, activeGroupKey);
  const scopedRegionRows = filterRowsByGroup(regionRows ?? [], groupBy, activeGroupKey);
  const scopedMarginalRows = filterRowsByGroup(marginalRows ?? [], groupBy, activeGroupKey);

  const resolvedRefLines = resolveRefLines(refLines, refLinesQuery, scopedRefLineRows);
  const resolvedRegions = resolveRegions(regions, regionsQuery, scopedRegionRows);
  const { bins: marginalBins, caption: marginalCaption } = resolveMarginalBins(
    marginalY,
    scopedMarginalRows
  );

  const renderHeaderControls = () => {
    if (groups.length === 0) return null;
    return (
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-hairline)] pb-2">
        <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="Chart group selector">
          {groups.map((g) => {
            const active = g.key === activeGroupKey;
            return (
              <button
                key={g.key}
                type="button"
                aria-pressed={active}
                onClick={() => {
                  setSelectedGroup(g.key);
                  setHoverIdx(null);
                }}
                className={`rounded-lg px-2.5 py-1 text-xs font-medium transition ${
                  active
                    ? 'bg-indigo-600 text-white'
                    : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
                }`}
              >
                {g.label}
              </button>
            );
          })}
        </div>
        {activeGroupObj?.subtitle && (
          <div className="font-mono-code text-[11px] text-[var(--ink-secondary)]">
            {activeGroupObj.subtitle}
          </div>
        )}
      </div>
    );
  };

  // KPI & HBar use single yField
  if (chartType === 'kpi' || chartType === 'hbar') {
    const targetY = yField!;
    const points: { label: string; value: number; row: Record<string, unknown> }[] = [];
    for (const r of scopedRows) {
      const num = toNumeric(r[targetY]);
      if (num === null) continue;
      const rawX = r[xField];
      const label = rawX === null || rawX === undefined ? '' : String(rawX);
      points.push({ label, value: num, row: r });
    }

    if (points.length === 0) {
      return (
        <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 space-y-2">
          {renderHeaderControls()}
          <div className="rounded-xl border border-dashed border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-4 text-center text-xs text-[var(--ink-muted)]">
            No numeric values found in column <code className="font-mono-code">{targetY}</code> to render chart.
          </div>
        </div>
      );
    }

    const values = points.map((p) => p.value);
    const minVal = Math.min(...values);
    const maxVal = Math.max(...values);

    if (chartType === 'kpi') {
      const avgVal = values.reduce((a, b) => a + b, 0) / values.length;
      const latest = points[points.length - 1];
      return (
        <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 space-y-2.5">
          {renderHeaderControls()}
          {title && <div className="text-xs font-semibold">{title}</div>}
          <div className="grid grid-cols-2 gap-3 sm:grid-cols-4 text-xs">
            <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3">
              <div className="text-[10px] uppercase text-[var(--ink-muted)]">Latest ({latest.label})</div>
              <div className="mt-1 font-mono-code text-lg font-bold text-indigo-600 dark:text-indigo-400">
                {latest.value.toLocaleString(undefined, { maximumFractionDigits: 4 })}
              </div>
            </div>
            <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3">
              <div className="text-[10px] uppercase text-[var(--ink-muted)]">Average</div>
              <div className="mt-1 font-mono-code text-lg font-bold">
                {avgVal.toLocaleString(undefined, { maximumFractionDigits: 4 })}
              </div>
            </div>
            <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3">
              <div className="text-[10px] uppercase text-[var(--ink-muted)]">Min / Max</div>
              <div className="mt-1 font-mono-code text-sm font-semibold">
                {formatAxisNum(minVal)} / {formatAxisNum(maxVal)}
              </div>
            </div>
            <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3">
              <div className="text-[10px] uppercase text-[var(--ink-muted)]">Points</div>
              <div className="mt-1 font-mono-code text-lg font-bold">{points.length}</div>
            </div>
          </div>
        </div>
      );
    }

    // Horizontal Bar Chart (`hbar`)
    const width = 680;
    const rowStep = 26;
    const padL = 112;
    const padR = 54;
    const padT = 18;
    const padB = 22;
    const height = Math.max(150, points.length * rowStep + padT + padB);
    const plotW = width - padL - padR;
    const domainVals = [...values, ...resolvedRefLines.map((l) => l.value)];
    const xMin = Math.min(0, ...domainVals);
    const xMax = Math.max(0, ...domainVals);
    const xSpan = xMax - xMin === 0 ? 1 : xMax - xMin;
    const xPos = (v: number) => padL + ((v - xMin) / xSpan) * plotW;
    const zeroX = xPos(0);

    return (
      <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 space-y-2">
        {renderHeaderControls()}
        <div className="flex items-center justify-between text-xs">
          <span className="font-semibold">{title || `${targetY} by ${xField}`}</span>
          <span className="font-mono-code text-[10px] text-[var(--ink-muted)]">
            HBAR · {points.length} pts · zero-token SQL
          </span>
        </div>
        <div className="overflow-x-auto">
          <svg
            viewBox={`0 0 ${width} ${height}`}
            className="w-full h-auto min-w-[420px] text-[var(--ink-muted)]"
            role="img"
            aria-label={title || `${targetY} chart`}
          >
            <line x1={zeroX} y1={padT} x2={zeroX} y2={height - padB} stroke="currentColor" strokeOpacity={0.35} />
            {resolvedRefLines.map((rl, rIdx) => {
              const rx = xPos(rl.value);
              const pal = CHART_TONES[rl.tone];
              return (
                <g key={`hbar-rl-${rIdx}`}>
                  <line
                    x1={rx}
                    y1={padT}
                    x2={rx}
                    y2={height - padB}
                    strokeWidth={1.2}
                    strokeDasharray={lineDashArray(rl.style)}
                    className={pal.stroke}
                  />
                  {rl.label && (
                    <text x={rx + 3} y={padT + 9} fontSize="9" fontWeight="600" className={pal.text}>
                      {rl.label}
                    </text>
                  )}
                </g>
              );
            })}
            {points.map((pt, idx) => {
              const y = padT + idx * rowStep + 4;
              const barH = rowStep - 8;
              const valX = xPos(pt.value);
              const bx = pt.value >= 0 ? zeroX : valX;
              const bw = Math.max(2, Math.abs(valX - zeroX));
              const ptTone = resolvePointTone(pt.value, pt.row, {
                tone,
                toneColumn,
                toneRule,
                colorBySign,
              });
              const pal = CHART_TONES[ptTone];
              return (
                <g key={`hbar-${pt.label}-${idx}`}>
                  <text
                    x={padL - 8}
                    y={y + barH / 2 + 3.5}
                    textAnchor="end"
                    fontSize="10"
                    fill="currentColor"
                  >
                    {pt.label.slice(0, 14)}
                  </text>
                  <rect x={bx} y={y} width={bw} height={barH} rx={3} className={pal.fill}>
                    <title>{`${pt.label}: ${pt.value}`}</title>
                  </rect>
                  <text
                    x={pt.value >= 0 ? bx + bw + 5 : bx - 5}
                    y={y + barH / 2 + 3.5}
                    textAnchor={pt.value >= 0 ? 'start' : 'end'}
                    fontSize="9"
                    className={pal.text}
                  >
                    {formatAxisNum(pt.value)}
                  </text>
                </g>
              );
            })}
          </svg>
        </div>
      </div>
    );
  }

  // Unified Cartesian / Composed Mode (`bar` | `line` | `area` | `composed`)
  const effectiveLayers: ChartLayerSpec[] =
    layers && layers.length > 0
      ? layers
      : [
          {
            kind: chartType === 'line' || chartType === 'area' ? chartType : 'bar',
            y_field: yField!,
            tone,
            tone_column: toneColumn,
            tone_rule: toneRule,
            color_by_sign: colorBySign,
          },
        ];

  const plottedRows = scopedRows.filter((r) => rowHasLayerNumeric(r, effectiveLayers));
  if (plottedRows.length === 0) {
    return (
      <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 space-y-2">
        {renderHeaderControls()}
        <div className="rounded-xl border border-dashed border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-4 text-center text-xs text-[var(--ink-muted)]">
          No numeric values found in column <code className="font-mono-code">{yField || effectiveLayers[0].y_field || xField}</code> to render chart.
        </div>
      </div>
    );
  }

  const xLabels = plottedRows.map((r) => {
    const rawX = r[xField];
    return rawX === null || rawX === undefined ? '' : String(rawX);
  });

  // Main Y-domain spans main layers + ref_lines + regions + marginal_y bins
  const domainValues = [
    ...collectLayerDomainValues(plottedRows, effectiveLayers),
    ...resolvedRefLines.map((l) => l.value),
    ...resolvedRegions.flatMap((reg) => [reg.yMin, reg.yMax]),
    ...marginalBins.flatMap((b) => [b.yLow, b.yHigh]),
  ];
  const rawMin = Math.min(...domainValues);
  const rawMax = Math.max(...domainValues);
  const hasBarLayer = effectiveLayers.some((l) => l.kind === 'bar');
  const hasOhlcOrMarginal =
    effectiveLayers.some((l) => l.kind === 'ohlc') || marginalBins.length > 0;
  let yMin = hasBarLayer && !hasOhlcOrMarginal ? Math.min(0, rawMin) : rawMin;
  let yMax = hasBarLayer && !hasOhlcOrMarginal ? Math.max(0, rawMax) : rawMax;
  if (hasOhlcOrMarginal && yMax > yMin) {
    const pad = (yMax - yMin) * 0.05;
    yMin -= pad;
    yMax += pad;
  }
  const ySpan = yMax - yMin === 0 ? 1 : yMax - yMin;

  const hasMarginal = marginalBins.length > 0;
  const hasRightLabels = resolvedRefLines.some((r) => Boolean(r.label));
  const hasSubPane = Boolean(subPane && subPane.layers.length > 0);

  const padL = 52;
  const mainRight = hasMarginal ? 520 : hasRightLabels ? 612 : 712;
  const marginalLeft = 532;
  const marginalW = 132;
  const rightLabelX = hasMarginal ? marginalLeft + marginalW + 8 : mainRight + 8;
  const width = hasRightLabels
    ? rightLabelX + 150
    : hasMarginal
      ? marginalLeft + marginalW + 16
      : 728;

  const mainTop = 20;
  const mainBot = 222;
  const mainH = mainBot - mainTop;
  const subTop = 248;
  const subBot = 312;
  const subH = subBot - subTop;
  const plotBottom = hasSubPane ? subBot : mainBot;
  const height = plotBottom + 26;

  const plotW = mainRight - padL;
  const slotW = plotW / plottedRows.length;
  const yPos = (v: number) => mainTop + mainH - ((v - yMin) / ySpan) * mainH;
  const zeroY = yPos(0);

  // Sub-pane Y scale
  const subDomainVals = hasSubPane
    ? [
        ...collectLayerDomainValues(plottedRows, subPane!.layers),
        ...(subPane!.ref_lines ?? []).map((l) => l.value),
      ]
    : [];
  const subHasBar = hasSubPane && subPane!.layers.some((l) => l.kind === 'bar');
  const subMinRaw = subDomainVals.length > 0 ? Math.min(...subDomainVals) : 0;
  const subMaxRaw = subDomainVals.length > 0 ? Math.max(...subDomainVals) : 1;
  const subYMin = subHasBar ? Math.min(0, subMinRaw) : subMinRaw;
  const subYMax = subHasBar ? Math.max(0, subMaxRaw) : subMaxRaw;
  const subYSpan = subYMax - subYMin === 0 ? 1 : subYMax - subYMin;
  const ySubPos = (v: number) => subTop + subH - ((v - subYMin) / subYSpan) * subH;

  const refLabelYMap = deoverlapLabelYs(
    resolvedRefLines
      .map((rl, idx) => ({ rawY: yPos(rl.value), idx, hasLabel: Boolean(rl.label) }))
      .filter((it) => it.hasLabel),
    15,
    mainTop + 8,
    mainBot - 4
  );

  const maxMarginalVal = hasMarginal ? Math.max(...marginalBins.map((b) => b.value), 1e-9) : 1;
  const yTicks = computeAxisTicks(yMin, yMax, 4);
  const xTickIndices = pickSparseTickIndices(plottedRows.length, 6);
  const lineRightEdge = hasMarginal ? marginalLeft + marginalW + 4 : mainRight + 4;
  const hoveredRow = hoverIdx !== null ? plottedRows[hoverIdx] : undefined;
  const hoverSummary = hoveredRow
    ? formatHoverSummary(hoveredRow, xField, effectiveLayers, hasSubPane ? subPane!.layers : [])
    : null;

  const badgeLabel =
    layers && layers.length > 0 ? `${effectiveLayers.length} layers` : chartType.toUpperCase();

  return (
    <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 space-y-2">
      {renderHeaderControls()}
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
        <span className="font-semibold">{title || `${yField || effectiveLayers[0].y_field || xField} by ${xField}`}</span>
        <span className="font-mono-code text-[10px] text-[var(--ink-muted)]">
          {hoverSummary || `${badgeLabel} · ${plottedRows.length} pts · zero-token SQL`}
        </span>
      </div>

      <div className="overflow-x-auto">
        <svg
          viewBox={`0 0 ${width} ${height}`}
          className="w-full h-auto min-w-[520px] overflow-visible text-[var(--ink-muted)]"
          role="img"
          aria-label={title || `${yField || effectiveLayers[0].y_field || xField} chart`}
        >
          {/* Main Horizontal Gridlines & Left Y-Axis Labels */}
          {yTicks.map((val, tIdx) => {
            const ty = yPos(val);
            return (
              <g key={`ytick-${tIdx}`}>
                <line
                  x1={padL}
                  y1={ty}
                  x2={hasMarginal ? marginalLeft + marginalW : mainRight}
                  y2={ty}
                  stroke="currentColor"
                  strokeOpacity={tIdx === 0 ? 0.25 : 0.14}
                />
                <text x={padL - 6} y={ty + 3.5} textAnchor="end" fontSize="9.5" fill="currentColor">
                  {formatAxisNum(val)}
                </text>
              </g>
            );
          })}

          {/* Zero Baseline when chart spans negative and positive */}
          {yMin < 0 && yMax > 0 && (
            <line
              x1={padL}
              y1={zeroY}
              x2={mainRight}
              y2={zeroY}
              stroke="currentColor"
              strokeOpacity={0.4}
              strokeDasharray="3 3"
            />
          )}

          {/* 2D Highlight Regions / Horizontal Bands */}
          {resolvedRegions.map((reg, rIdx) => {
            const pal = CHART_TONES[reg.tone];
            const startIdx = reg.xStart ? xLabels.indexOf(reg.xStart) : -1;
            const endIdx = reg.xEnd ? xLabels.indexOf(reg.xEnd) : -1;
            const rx0 = startIdx >= 0 ? padL + startIdx * slotW + 2 : padL;
            const rx1 = endIdx >= 0 ? padL + (endIdx + 1) * slotW - 2 : mainRight;
            const ry0 = yPos(reg.yMax);
            const ry1 = yPos(reg.yMin);
            return (
              <g key={`reg-${rIdx}`}>
                <rect
                  x={rx0}
                  y={ry0}
                  width={Math.max(6, rx1 - rx0)}
                  height={Math.max(6, ry1 - ry0)}
                  rx={4}
                  strokeWidth={1.1}
                  strokeDasharray="4 3"
                  className={`${pal.softFill} ${pal.stroke}`}
                />
                {reg.label && (
                  <text x={rx0 + 6} y={ry1 - 5} fontSize="10" fontWeight="500" className={pal.text}>
                    {reg.label}
                  </text>
                )}
              </g>
            );
          })}

          {/* Shared-Y Right Marginal Distribution Histogram */}
          {hasMarginal && (
            <g>
              <line
                x1={marginalLeft}
                y1={mainTop}
                x2={marginalLeft}
                y2={plotBottom}
                stroke="currentColor"
                strokeOpacity={0.22}
              />
              <text
                x={marginalLeft + 6}
                y={mainTop - 5}
                fontSize="10"
                fontWeight="600"
                fill="currentColor"
              >
                {marginalY?.title || 'Y Distribution'}
              </text>
              {marginalBins.map((bin, bIdx) => {
                const by0 = yPos(bin.yHigh);
                const by1 = yPos(bin.yLow);
                const bw = Math.max(3, (bin.value / maxMarginalVal) * (marginalW - 8));
                const pal = CHART_TONES[bin.tone];
                return (
                  <rect
                    key={`mbin-${bIdx}`}
                    x={marginalLeft + 2}
                    y={by0 + 0.6}
                    width={bw}
                    height={Math.max(2, by1 - by0 - 1.2)}
                    rx={2}
                    className={pal.fill}
                  >
                    <title>{`${formatAxisNum(bin.yLow)}–${formatAxisNum(bin.yHigh)}: ${formatAxisNum(bin.value)}`}</title>
                  </rect>
                );
              })}
              {marginalCaption && (
                <text x={marginalLeft + 6} y={mainBot + 14} fontSize="9.5" fill="currentColor">
                  {marginalCaption}
                </text>
              )}
            </g>
          )}

          {/* Horizontal Reference Lines & De-Overlapped Right Labels */}
          {resolvedRefLines.map((rl, rIdx) => {
            const ry = yPos(rl.value);
            const pal = CHART_TONES[rl.tone];
            const labelY = refLabelYMap.get(rIdx);
            return (
              <g key={`rl-${rIdx}`}>
                <line
                  x1={padL}
                  y1={ry}
                  x2={lineRightEdge}
                  y2={ry}
                  strokeWidth={rl.style === 'solid' ? 1.5 : 1.2}
                  strokeDasharray={lineDashArray(rl.style)}
                  className={pal.stroke}
                />
                {rl.label && labelY !== undefined && (
                  <text
                    x={rightLabelX}
                    y={labelY + 3.5}
                    fontSize="10"
                    fontWeight="600"
                    className={pal.text}
                  >
                    {rl.label}
                  </text>
                )}
              </g>
            );
          })}

          {/* Main Pane Layers */}
          {renderCartesianLayers({
            rows: plottedRows,
            xLabels,
            layers: effectiveLayers,
            padL,
            slotW,
            top: mainTop,
            bottom: mainBot,
            yPos,
            zeroY,
            keyPrefix: 'main',
          })}

          {/* Synchronized Shared-X Lower Sub-Pane */}
          {hasSubPane && (
            <g>
              <line x1={padL} y1={subTop} x2={mainRight} y2={subTop} stroke="currentColor" strokeOpacity={0.22} />
              <line x1={padL} y1={subBot} x2={mainRight} y2={subBot} stroke="currentColor" strokeOpacity={0.25} />
              <text x={padL + 4} y={subTop - 5} fontSize="10" fontWeight="600" fill="currentColor">
                {subPane!.title || 'Sub-pane'}
              </text>
              <text x={padL - 6} y={subTop + 7} textAnchor="end" fontSize="9" fill="currentColor">
                {formatAxisNum(subYMax)}
              </text>
              <text x={padL - 6} y={subBot} textAnchor="end" fontSize="9" fill="currentColor">
                {formatAxisNum(subYMin)}
              </text>
              {(subPane!.ref_lines ?? []).map((rl, rIdx) => {
                const ry = ySubPos(rl.value);
                const pal = CHART_TONES[rl.tone ?? 'slate'];
                return (
                  <line
                    key={`sub-rl-${rIdx}`}
                    x1={padL}
                    y1={ry}
                    x2={mainRight}
                    y2={ry}
                    strokeWidth={1.1}
                    strokeDasharray={lineDashArray(rl.style ?? 'dashed')}
                    className={pal.stroke}
                  />
                );
              })}
              {renderCartesianLayers({
                rows: plottedRows,
                xLabels,
                layers: subPane!.layers,
                padL,
                slotW,
                top: subTop,
                bottom: subBot,
                yPos: ySubPos,
                zeroY: ySubPos(0),
                keyPrefix: 'sub',
              })}
            </g>
          )}

          {/* Sparse X-Axis Labels */}
          {xLabels.map((lbl, idx) => {
            if (!xTickIndices.has(idx)) return null;
            const cx = padL + (idx + 0.5) * slotW;
            return (
              <text
                key={`xtick-${idx}`}
                x={cx}
                y={plotBottom + 16}
                textAnchor="middle"
                fontSize="9.5"
                fill="currentColor"
              >
                {lbl.slice(0, 12)}
              </text>
            );
          })}

          {/* Synchronized Crosshair & Hover Hit Columns */}
          {hoverIdx !== null && (
            <line
              x1={padL + (hoverIdx + 0.5) * slotW}
              y1={mainTop}
              x2={padL + (hoverIdx + 0.5) * slotW}
              y2={plotBottom}
              stroke="currentColor"
              strokeOpacity={0.45}
              strokeDasharray="3 3"
              pointerEvents="none"
            />
          )}
          {plottedRows.map((_, idx) => (
            <rect
              key={`hit-${idx}`}
              x={padL + idx * slotW}
              y={mainTop}
              width={slotW}
              height={plotBottom - mainTop}
              fill="transparent"
              data-testid={`chart-hit-${idx}`}
              onMouseEnter={() => setHoverIdx(idx)}
              onMouseLeave={() => setHoverIdx(null)}
            />
          ))}
        </svg>
      </div>
    </div>
  );
}
