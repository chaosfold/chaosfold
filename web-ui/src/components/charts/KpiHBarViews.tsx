import type { ReactNode } from 'react';
import type { ToneRuleSpec, ViewTone } from '../../types';
import {
  CHART_TONES,
  lineDashArray,
  resolvePointTone,
  type ResolvedRefLine,
} from '../chartTransforms';
import { computeExactKpiStats } from '../../lib/decimalMath';
import { formatAxisNum, type SingleMetricPoint } from './chartLayout';

interface KpiSummaryCardProps {
  title?: string;
  points: SingleMetricPoint[];
  header: ReactNode;
}

export function KpiSummaryCard({ title, points, header }: KpiSummaryCardProps) {
  const exactStats = computeExactKpiStats(points.map((p) => p.rawValue ?? p.value));
  const values = points.map((p) => p.value);
  const minVal = Math.min(...values);
  const maxVal = Math.max(...values);
  const avgVal = values.reduce((acc, v, i) => acc + (v / (i + 1) - acc / (i + 1)), 0);
  const latest = points[points.length - 1];
  const latestText =
    exactStats?.latest ?? latest.value.toLocaleString(undefined, { maximumFractionDigits: 4 });
  const avgText =
    exactStats?.average ?? avgVal.toLocaleString(undefined, { maximumFractionDigits: 4 });
  const minText = exactStats?.min ?? formatAxisNum(minVal);
  const maxText = exactStats?.max ?? formatAxisNum(maxVal);

  return (
    <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 space-y-2.5">
      {header}
      {title && <div className="text-xs font-semibold">{title}</div>}
      <div className="grid grid-cols-2 gap-3 sm:grid-cols-4 text-xs">
        <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3">
          <div className="text-[10px] uppercase text-[var(--ink-muted)]">Latest ({latest.label})</div>
          <div className="mt-1 font-mono-code text-lg font-bold text-indigo-600 dark:text-indigo-400">
            {latestText}
          </div>
        </div>
        <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3">
          <div className="text-[10px] uppercase text-[var(--ink-muted)]">Average</div>
          <div className="mt-1 font-mono-code text-lg font-bold">
            {avgText}
          </div>
        </div>
        <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3">
          <div className="text-[10px] uppercase text-[var(--ink-muted)]">Min / Max</div>
          <div className="mt-1 font-mono-code text-sm font-semibold">
            {minText} / {maxText}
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

interface HBarChartCardProps {
  title?: string;
  xField: string;
  targetY: string;
  points: SingleMetricPoint[];
  resolvedRefLines: ResolvedRefLine[];
  tone?: ViewTone;
  toneColumn?: string;
  toneRule?: ToneRuleSpec;
  colorBySign?: boolean;
  header: ReactNode;
}

export function HBarChartCard({
  title,
  xField,
  targetY,
  points,
  resolvedRefLines,
  tone,
  toneColumn,
  toneRule,
  colorBySign,
  header,
}: HBarChartCardProps) {
  const width = 680;
  const rowStep = 26;
  const padL = 112;
  const padR = 54;
  const padT = 18;
  const padB = 22;
  const height = Math.max(150, points.length * rowStep + padT + padB);
  const domainVals = [...points.map((p) => p.value), ...resolvedRefLines.map((l) => l.value)];
  const xMin = Math.min(0, ...domainVals);
  const xMax = Math.max(0, ...domainVals);
  const xSpan = xMax - xMin === 0 ? 1 : xMax - xMin;
  const negPad = xMin < 0 ? 48 : 0;
  const plotLeft = padL + negPad;
  const plotW = width - plotLeft - padR;
  const xPos = (v: number) => plotLeft + ((v - xMin) / xSpan) * plotW;
  const zeroX = xPos(0);

  return (
    <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 space-y-2">
      {header}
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
                <text x={padL - 8} y={y + barH / 2 + 3.5} textAnchor="end" fontSize="10" fill="currentColor">
                  {pt.label.slice(0, 14)}
                </text>
                <rect x={bx} y={y} width={bw} height={barH} rx={3} className={pal.fill}>
                  <title>{`${pt.label}: ${pt.rawValue ?? pt.value}`}</title>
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
