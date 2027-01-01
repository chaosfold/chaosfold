import type { ChartKind, ChartLayerSpec, ChartSubPaneSpec } from '../../types';
import {
  collectLayerDomainValues,
  computeAxisTicks,
  deoverlapLabelYs,
  pickSparseTickIndices,
  toNumeric,
  type ResolvedMarginalBin,
  type ResolvedRefLine,
  type ResolvedRegion,
} from '../chartTransforms';

export type LiveChartType = ChartKind;

export interface UiSpecChart {
  chart_type: LiveChartType;
  title?: string;
  sql: string;
  x_field: string;
  y_field: string;
}

export interface SingleMetricPoint {
  label: string;
  value: number;
  rawValue?: unknown;
  row: Record<string, unknown>;
}

export interface CartesianLayout {
  yMin: number;
  yMax: number;
  padL: number;
  mainRight: number;
  marginalLeft: number;
  marginalW: number;
  rightLabelX: number;
  width: number;
  mainTop: number;
  mainBot: number;
  subTop: number;
  subBot: number;
  plotBottom: number;
  height: number;
  slotW: number;
  yPos: (v: number) => number;
  zeroY: number;
  hasMarginal: boolean;
  hasSubPane: boolean;
  subYMin: number;
  subYMax: number;
  ySubPos: (v: number) => number;
  refLabelYMap: Map<number, number>;
  maxMarginalVal: number;
  yTicks: number[];
  xTickIndices: Set<number>;
  lineRightEdge: number;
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

export function rowHasLayerNumeric(row: Record<string, unknown>, layers: ChartLayerSpec[]): boolean {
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

export function formatAxisNum(v: number): string {
  return v.toLocaleString(undefined, { maximumFractionDigits: 2 });
}

export function readCallout(row: Record<string, unknown>, col?: string): string {
  if (!col) return '';
  const raw = row[col];
  return raw === null || raw === undefined ? '' : String(raw).trim();
}

export function extractSingleMetricPoints(
  rows: Record<string, unknown>[],
  xField: string,
  targetY: string
): SingleMetricPoint[] {
  const points: SingleMetricPoint[] = [];
  for (const r of rows) {
    const num = toNumeric(r[targetY]);
    if (num === null) continue;
    const rawX = r[xField];
    const label = rawX === null || rawX === undefined ? '' : String(rawX);
    points.push({ label, value: num, rawValue: r[targetY], row: r });
  }
  return points;
}

function computeMainYBounds(
  plottedRows: Record<string, unknown>[],
  effectiveLayers: ChartLayerSpec[],
  resolvedRefLines: ResolvedRefLine[],
  resolvedRegions: ResolvedRegion[],
  marginalBins: ResolvedMarginalBin[]
) {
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
  return { yMin, yMax, ySpan: yMax - yMin === 0 ? 1 : yMax - yMin };
}

function computeSubPaneScale(
  plottedRows: Record<string, unknown>[],
  subPane: ChartSubPaneSpec | undefined,
  subTop: number,
  subH: number
) {
  const hasSubPane = Boolean(subPane && subPane.layers.length > 0);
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
  return { hasSubPane, subYMin, subYMax, ySubPos };
}

function computeHorizontalGeometry(hasMarginal: boolean, hasRightLabels: boolean) {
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
  const lineRightEdge = hasMarginal ? marginalLeft + marginalW + 4 : mainRight + 4;
  return { padL, mainRight, marginalLeft, marginalW, rightLabelX, width, lineRightEdge };
}

export function computeCartesianLayout(
  plottedRows: Record<string, unknown>[],
  effectiveLayers: ChartLayerSpec[],
  resolvedRefLines: ResolvedRefLine[],
  resolvedRegions: ResolvedRegion[],
  marginalBins: ResolvedMarginalBin[],
  subPane?: ChartSubPaneSpec
): CartesianLayout {
  const { yMin, yMax, ySpan } = computeMainYBounds(
    plottedRows, effectiveLayers, resolvedRefLines, resolvedRegions, marginalBins
  );
  const hasMarginal = marginalBins.length > 0;
  const hasRightLabels = resolvedRefLines.some((r) => Boolean(r.label));
  const horiz = computeHorizontalGeometry(hasMarginal, hasRightLabels);
  const mainTop = 20;
  const mainBot = 222;
  const subTop = 248;
  const subBot = 312;
  const sub = computeSubPaneScale(plottedRows, subPane, subTop, subBot - subTop);
  const plotBottom = sub.hasSubPane ? subBot : mainBot;
  const slotW = (horiz.mainRight - horiz.padL) / plottedRows.length;
  const yPos = (v: number) => mainTop + (mainBot - mainTop) - ((v - yMin) / ySpan) * (mainBot - mainTop);
  const refLabelYMap = deoverlapLabelYs(
    resolvedRefLines
      .map((rl, idx) => ({ rawY: yPos(rl.value), idx, hasLabel: Boolean(rl.label) }))
      .filter((it) => it.hasLabel),
    15, mainTop + 8, mainBot - 4
  );
  return {
    yMin, yMax, ...horiz, mainTop, mainBot, subTop, subBot, plotBottom,
    height: plotBottom + 26, slotW, yPos, zeroY: yPos(0), hasMarginal, ...sub, refLabelYMap,
    maxMarginalVal: hasMarginal ? Math.max(...marginalBins.map((b) => b.value), 1e-9) : 1,
    yTicks: computeAxisTicks(yMin, yMax, 4),
    xTickIndices: pickSparseTickIndices(plottedRows.length, 6),
  };
}
