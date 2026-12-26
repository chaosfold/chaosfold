import type { ReactNode } from 'react';
import type { ChartMarginalYSpec, ChartSubPaneSpec } from '../../types';
import {
  CHART_TONES,
  lineDashArray,
  type GroupOption,
  type ResolvedMarginalBin,
  type ResolvedRefLine,
  type ResolvedRegion,
} from '../chartTransforms';
import { CartesianLayers } from './CartesianLayers';
import { formatAxisNum, type CartesianLayout } from './chartLayout';

interface ChartGroupHeaderProps {
  groups: GroupOption[];
  activeGroupKey: string | null;
  subtitle?: string;
  onSelectGroup: (key: string) => void;
}

export function ChartGroupHeader({
  groups,
  activeGroupKey,
  subtitle,
  onSelectGroup,
}: ChartGroupHeaderProps) {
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
              onClick={() => onSelectGroup(g.key)}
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
      {subtitle && (
        <div className="font-mono-code text-[11px] text-[var(--ink-secondary)]">{subtitle}</div>
      )}
    </div>
  );
}

export function ChartEmptyState({ column, header }: { column: string; header: ReactNode }) {
  return (
    <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 space-y-2">
      {header}
      <div className="rounded-xl border border-dashed border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-4 text-center text-xs text-[var(--ink-muted)]">
        No numeric values found in column <code className="font-mono-code">{column}</code> to render chart.
      </div>
    </div>
  );
}

export function ChartRegionsOverlay({
  regions,
  xLabels,
  layout,
}: {
  regions: ResolvedRegion[];
  xLabels: string[];
  layout: CartesianLayout;
}) {
  return (
    <>
      {regions.map((reg, rIdx) => {
        const pal = CHART_TONES[reg.tone];
        const startIdx = reg.xStart ? xLabels.indexOf(reg.xStart) : -1;
        const endIdx = reg.xEnd ? xLabels.indexOf(reg.xEnd) : -1;
        const rx0 = startIdx >= 0 ? layout.padL + startIdx * layout.slotW + 2 : layout.padL;
        const rx1 = endIdx >= 0 ? layout.padL + (endIdx + 1) * layout.slotW - 2 : layout.mainRight;
        const ry0 = layout.yPos(reg.yMax);
        const ry1 = layout.yPos(reg.yMin);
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
    </>
  );
}

export function ChartMarginalHistogram({
  marginalY,
  bins,
  caption,
  layout,
}: {
  marginalY?: ChartMarginalYSpec;
  bins: ResolvedMarginalBin[];
  caption: string;
  layout: CartesianLayout;
}) {
  if (!layout.hasMarginal) return null;
  return (
    <g>
      <line
        x1={layout.marginalLeft}
        y1={layout.mainTop}
        x2={layout.marginalLeft}
        y2={layout.plotBottom}
        stroke="currentColor"
        strokeOpacity={0.22}
      />
      <text
        x={layout.marginalLeft + 6}
        y={layout.mainTop - 5}
        fontSize="10"
        fontWeight="600"
        fill="currentColor"
      >
        {marginalY?.title || 'Y Distribution'}
      </text>
      {bins.map((bin, bIdx) => {
        const by0 = layout.yPos(bin.yHigh);
        const by1 = layout.yPos(bin.yLow);
        const bw = Math.max(3, (bin.value / layout.maxMarginalVal) * (layout.marginalW - 8));
        const pal = CHART_TONES[bin.tone];
        return (
          <rect
            key={`mbin-${bIdx}`}
            x={layout.marginalLeft + 2}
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
      {caption && (
        <text x={layout.marginalLeft + 6} y={layout.mainBot + 14} fontSize="9.5" fill="currentColor">
          {caption}
        </text>
      )}
    </g>
  );
}

export function ChartRefLinesOverlay({
  refLines,
  layout,
}: {
  refLines: ResolvedRefLine[];
  layout: CartesianLayout;
}) {
  return (
    <>
      {refLines.map((rl, rIdx) => {
        const ry = layout.yPos(rl.value);
        const pal = CHART_TONES[rl.tone];
        const labelY = layout.refLabelYMap.get(rIdx);
        return (
          <g key={`rl-${rIdx}`}>
            <line
              x1={layout.padL}
              y1={ry}
              x2={layout.lineRightEdge}
              y2={ry}
              strokeWidth={rl.style === 'solid' ? 1.5 : 1.2}
              strokeDasharray={lineDashArray(rl.style)}
              className={pal.stroke}
            />
            {rl.label && labelY !== undefined && (
              <text
                x={layout.rightLabelX}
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
    </>
  );
}

export function ChartSubPane({
  subPane,
  rows,
  xLabels,
  layout,
}: {
  subPane: ChartSubPaneSpec;
  rows: Record<string, unknown>[];
  xLabels: string[];
  layout: CartesianLayout;
}) {
  return (
    <g>
      <line x1={layout.padL} y1={layout.subTop} x2={layout.mainRight} y2={layout.subTop} stroke="currentColor" strokeOpacity={0.22} />
      <line x1={layout.padL} y1={layout.subBot} x2={layout.mainRight} y2={layout.subBot} stroke="currentColor" strokeOpacity={0.25} />
      <text x={layout.padL + 4} y={layout.subTop - 5} fontSize="10" fontWeight="600" fill="currentColor">
        {subPane.title || 'Sub-pane'}
      </text>
      <text x={layout.padL - 6} y={layout.subTop + 7} textAnchor="end" fontSize="9" fill="currentColor">
        {formatAxisNum(layout.subYMax)}
      </text>
      <text x={layout.padL - 6} y={layout.subBot} textAnchor="end" fontSize="9" fill="currentColor">
        {formatAxisNum(layout.subYMin)}
      </text>
      {(subPane.ref_lines ?? []).map((rl, rIdx) => {
        const ry = layout.ySubPos(rl.value);
        const pal = CHART_TONES[rl.tone ?? 'slate'];
        return (
          <line
            key={`sub-rl-${rIdx}`}
            x1={layout.padL}
            y1={ry}
            x2={layout.mainRight}
            y2={ry}
            strokeWidth={1.1}
            strokeDasharray={lineDashArray(rl.style ?? 'dashed')}
            className={pal.stroke}
          />
        );
      })}
      <CartesianLayers
        rows={rows}
        xLabels={xLabels}
        layers={subPane.layers}
        padL={layout.padL}
        slotW={layout.slotW}
        top={layout.subTop}
        bottom={layout.subBot}
        yPos={layout.ySubPos}
        zeroY={layout.ySubPos(0)}
        keyPrefix="sub"
      />
    </g>
  );
}
