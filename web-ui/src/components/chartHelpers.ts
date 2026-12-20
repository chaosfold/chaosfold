import type {
  ChartLayerSpec,
  ChartLineStyle,
  ChartMarginalYSpec,
  ChartRefLineSpec,
  ChartRefLinesQuerySpec,
  ChartRegionSpec,
  ChartRegionsQuerySpec,
  ToneRuleSpec,
  ViewTone,
} from '../types';

export interface TonePalette {
  fill: string;
  softFill: string;
  stroke: string;
  text: string;
  dot: string;
}

export const CHART_TONES: Record<ViewTone, TonePalette> = {
  slate: {
    fill: 'fill-slate-500/80 hover:fill-slate-400',
    softFill: 'fill-slate-500/15',
    stroke: 'stroke-slate-500',
    text: 'fill-slate-600 dark:fill-slate-300',
    dot: 'fill-slate-600 dark:fill-slate-300',
  },
  indigo: {
    fill: 'fill-indigo-500/85 hover:fill-indigo-400',
    softFill: 'fill-indigo-500/15',
    stroke: 'stroke-indigo-500',
    text: 'fill-indigo-600 dark:fill-indigo-400',
    dot: 'fill-indigo-600 dark:fill-indigo-400',
  },
  emerald: {
    fill: 'fill-emerald-500/85 hover:fill-emerald-400',
    softFill: 'fill-emerald-500/18',
    stroke: 'stroke-emerald-500',
    text: 'fill-emerald-600 dark:fill-emerald-400',
    dot: 'fill-emerald-600 dark:fill-emerald-400',
  },
  amber: {
    fill: 'fill-amber-500/85 hover:fill-amber-400',
    softFill: 'fill-amber-500/18',
    stroke: 'stroke-amber-500',
    text: 'fill-amber-600 dark:fill-amber-400',
    dot: 'fill-amber-600 dark:fill-amber-400',
  },
  rose: {
    fill: 'fill-rose-500/85 hover:fill-rose-400',
    softFill: 'fill-rose-500/18',
    stroke: 'stroke-rose-500',
    text: 'fill-rose-600 dark:fill-rose-400',
    dot: 'fill-rose-600 dark:fill-rose-400',
  },
};

export function toNumeric(val: unknown): number | null {
  if (typeof val === 'number' && Number.isFinite(val)) return val;
  if (typeof val === 'string' && val.trim() !== '') {
    const n = Number(val);
    if (Number.isFinite(n)) return n;
  }
  return null;
}

export function parseToneValue(val: unknown): ViewTone | null {
  if (val === 'slate' || val === 'indigo' || val === 'emerald' || val === 'amber' || val === 'rose') {
    return val;
  }
  return null;
}

export function parseLineStyle(val: unknown): ChartLineStyle | undefined {
  if (val === 'solid' || val === 'dashed' || val === 'dotted') return val;
  return undefined;
}

export function lineDashArray(style?: ChartLineStyle): string | undefined {
  if (style === 'dashed') return '5 3';
  if (style === 'dotted') return '2 2';
  return undefined;
}

export function resolvePointTone(
  value: number,
  row: Record<string, unknown>,
  opts: {
    tone?: ViewTone;
    toneColumn?: string;
    toneRule?: ToneRuleSpec;
    colorBySign?: boolean;
  }
): ViewTone {
  if (opts.toneColumn) {
    const fromCol = parseToneValue(row[opts.toneColumn]);
    if (fromCol) return fromCol;
  }
  if (opts.toneRule) {
    if (opts.toneRule.lt !== undefined && value < opts.toneRule.lt) {
      return opts.toneRule.tone ?? 'emerald';
    }
    if (opts.toneRule.gt !== undefined && value > opts.toneRule.gt) {
      return opts.toneRule.tone_hi ?? 'rose';
    }
  }
  if (opts.colorBySign) {
    return value < 0 ? 'rose' : 'emerald';
  }
  return opts.tone ?? 'indigo';
}

export interface GroupOption {
  key: string;
  label: string;
  subtitle: string;
}

export function extractGroupOptions(
  rows: Record<string, unknown>[],
  groupBy?: string,
  groupLabelColumn?: string,
  subtitleColumn?: string
): GroupOption[] {
  if (!groupBy) return [];
  const seen = new Map<string, GroupOption>();
  for (const row of rows) {
    const raw = row[groupBy];
    if (raw === null || raw === undefined) continue;
    const key = String(raw).trim();
    if (!key || seen.has(key)) continue;
    const rawLabel = groupLabelColumn ? row[groupLabelColumn] : null;
    const label = rawLabel !== null && rawLabel !== undefined && String(rawLabel).trim() !== ''
      ? String(rawLabel).trim()
      : key;
    const rawSub = subtitleColumn ? row[subtitleColumn] : null;
    const subtitle = rawSub !== null && rawSub !== undefined ? String(rawSub).trim() : '';
    seen.set(key, { key, label, subtitle });
  }
  return Array.from(seen.values());
}

export function filterRowsByGroup(
  rows: Record<string, unknown>[],
  groupBy: string | undefined,
  activeGroup: string | null
): Record<string, unknown>[] {
  if (!groupBy || !activeGroup) return rows;
  const hasGroupCol = rows.some((r) => Object.prototype.hasOwnProperty.call(r, groupBy));
  if (!hasGroupCol) return rows;
  return rows.filter((r) => String(r[groupBy] ?? '').trim() === activeGroup);
}

export interface ResolvedRefLine {
  value: number;
  label?: string;
  tone: ViewTone;
  style: ChartLineStyle;
}

export function resolveRefLines(
  staticLines: ChartRefLineSpec[] | undefined,
  querySpec: ChartRefLinesQuerySpec | undefined,
  queryRows: Record<string, unknown>[]
): ResolvedRefLine[] {
  const out: ResolvedRefLine[] = [];
  for (const l of staticLines ?? []) {
    out.push({
      value: l.value,
      label: l.label,
      tone: l.tone ?? 'slate',
      style: l.style ?? 'dashed',
    });
  }
  if (querySpec) {
    for (const r of queryRows) {
      const val = toNumeric(r[querySpec.value_field]);
      if (val === null) continue;
      const rawLbl = querySpec.label_field ? r[querySpec.label_field] : undefined;
      const label =
        rawLbl !== null && rawLbl !== undefined && String(rawLbl).trim() !== ''
          ? String(rawLbl).trim()
          : undefined;
      out.push({
        value: val,
        label,
        tone: (querySpec.tone_field ? parseToneValue(r[querySpec.tone_field]) : null) ?? 'slate',
        style: (querySpec.style_field ? parseLineStyle(r[querySpec.style_field]) : undefined) ?? 'dashed',
      });
    }
  }
  return out;
}

export interface ResolvedRegion {
  xStart?: string;
  xEnd?: string;
  yMin: number;
  yMax: number;
  label?: string;
  tone: ViewTone;
}

export function resolveRegions(
  staticRegions: ChartRegionSpec[] | undefined,
  querySpec: ChartRegionsQuerySpec | undefined,
  queryRows: Record<string, unknown>[]
): ResolvedRegion[] {
  const out: ResolvedRegion[] = [];
  for (const reg of staticRegions ?? []) {
    out.push({
      xStart: reg.x_start,
      xEnd: reg.x_end,
      yMin: Math.min(reg.y_min, reg.y_max),
      yMax: Math.max(reg.y_min, reg.y_max),
      label: reg.label,
      tone: reg.tone ?? 'indigo',
    });
  }
  if (querySpec) {
    for (const r of queryRows) {
      const y0 = toNumeric(r[querySpec.y_min_field]);
      const y1 = toNumeric(r[querySpec.y_max_field]);
      if (y0 === null || y1 === null) continue;
      const rawStart = querySpec.x_start_field ? r[querySpec.x_start_field] : undefined;
      const rawEnd = querySpec.x_end_field ? r[querySpec.x_end_field] : undefined;
      const rawLbl = querySpec.label_field ? r[querySpec.label_field] : undefined;
      out.push({
        xStart: rawStart !== null && rawStart !== undefined ? String(rawStart) : undefined,
        xEnd: rawEnd !== null && rawEnd !== undefined ? String(rawEnd) : undefined,
        yMin: Math.min(y0, y1),
        yMax: Math.max(y0, y1),
        label: rawLbl !== null && rawLbl !== undefined && String(rawLbl).trim() !== '' ? String(rawLbl).trim() : undefined,
        tone: (querySpec.tone_field ? parseToneValue(r[querySpec.tone_field]) : null) ?? 'indigo',
      });
    }
  }
  return out;
}

export interface ResolvedMarginalBin {
  yLow: number;
  yHigh: number;
  value: number;
  tone: ViewTone;
}

export function resolveMarginalBins(
  spec: ChartMarginalYSpec | undefined,
  rows: Record<string, unknown>[]
): { bins: ResolvedMarginalBin[]; caption: string } {
  if (!spec) return { bins: [], caption: '' };
  const bins: ResolvedMarginalBin[] = [];
  let caption = '';
  for (const r of rows) {
    const yLow = toNumeric(r[spec.y_low_field]);
    const yHigh = toNumeric(r[spec.y_high_field]);
    const value = toNumeric(r[spec.value_field]);
    if (yLow !== null && yHigh !== null && value !== null) {
      bins.push({
        yLow: Math.min(yLow, yHigh),
        yHigh: Math.max(yLow, yHigh),
        value,
        tone: (spec.tone_field ? parseToneValue(r[spec.tone_field]) : null) ?? 'indigo',
      });
    }
    if (!caption && spec.caption_field) {
      const rawCap = r[spec.caption_field];
      if (rawCap !== null && rawCap !== undefined && String(rawCap).trim() !== '') {
        caption = String(rawCap).trim();
      }
    }
  }
  return { bins, caption };
}

export function deoverlapLabelYs(
  items: { rawY: number; idx: number }[],
  minGap: number,
  minY: number,
  maxY: number
): Map<number, number> {
  const sorted = [...items].sort((a, b) => a.rawY - b.rawY);
  const placed: number[] = sorted.map((it) => Math.max(minY, Math.min(maxY, it.rawY)));
  for (let i = 1; i < placed.length; i++) {
    if (placed[i] - placed[i - 1] < minGap) {
      placed[i] = placed[i - 1] + minGap;
    }
  }
  const map = new Map<number, number>();
  for (let i = 0; i < sorted.length; i++) {
    map.set(sorted[i].idx, placed[i]);
  }
  return map;
}

export function computeAxisTicks(minVal: number, maxVal: number, count: number): number[] {
  const ticks: number[] = [];
  for (let i = 0; i <= count; i++) {
    ticks.push(minVal + ((maxVal - minVal) * i) / count);
  }
  return ticks;
}

export function pickSparseTickIndices(length: number, maxTicks: number): Set<number> {
  const out = new Set<number>();
  if (length <= maxTicks) {
    for (let i = 0; i < length; i++) out.add(i);
    return out;
  }
  out.add(0);
  out.add(length - 1);
  const step = Math.ceil((length - 1) / (maxTicks - 1));
  for (let i = step; i < length - 1; i += step) {
    out.add(i);
  }
  return out;
}

export function collectLayerDomainValues(
  rows: Record<string, unknown>[],
  layers: ChartLayerSpec[]
): number[] {
  const vals: number[] = [];
  for (const layer of layers) {
    if (layer.kind === 'ohlc') {
      for (const r of rows) {
        const o = toNumeric(r[layer.open_field!]);
        const h = toNumeric(r[layer.high_field!]);
        const l = toNumeric(r[layer.low_field!]);
        const c = toNumeric(r[layer.close_field!]);
        if (o !== null && h !== null && l !== null && c !== null) {
          vals.push(o, h, l, c);
        }
      }
    } else {
      for (const r of rows) {
        const v = toNumeric(r[layer.y_field!]);
        if (v !== null) vals.push(v);
      }
    }
  }
  return vals;
}

export function formatHoverSummary(
  row: Record<string, unknown>,
  xField: string,
  mainLayers: ChartLayerSpec[],
  subLayers: ChartLayerSpec[]
): string {
  const xLabel = String(row[xField] ?? '');
  const parts: string[] = [xLabel];
  for (const layer of [...mainLayers, ...subLayers]) {
    if (layer.kind === 'ohlc') {
      const o = toNumeric(row[layer.open_field!]);
      const h = toNumeric(row[layer.high_field!]);
      const l = toNumeric(row[layer.low_field!]);
      const c = toNumeric(row[layer.close_field!]);
      if (o !== null && h !== null && l !== null && c !== null) {
        parts.push(`O:${o} H:${h} L:${l} C:${c}`);
      }
    } else {
      const v = toNumeric(row[layer.y_field!]);
      if (v !== null) {
        const lbl = layer.label ?? layer.y_field!;
        parts.push(`${lbl}:${v.toLocaleString(undefined, { maximumFractionDigits: 4 })}`);
      }
    }
  }
  return parts.join(' · ');
}
