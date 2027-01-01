import type { ReactNode } from 'react';
import type { ChartLayerSpec, ChartMarginalYSpec, ChartSubPaneSpec } from '../../types';
import {
  formatHoverSummary,
  type ResolvedMarginalBin,
  type ResolvedRefLine,
  type ResolvedRegion,
} from '../chartTransforms';
import { CartesianLayers } from './CartesianLayers';
import {
  ChartMarginalHistogram,
  ChartRefLinesOverlay,
  ChartRegionsOverlay,
  ChartSubPane,
} from './ChartAnnotations';
import {
  computeCartesianLayout,
  formatAxisNum,
  type CartesianLayout,
  type LiveChartType,
} from './chartLayout';

function ChartGridlines({ layout }: { layout: CartesianLayout }) {
  return (
    <>
      {layout.yTicks.map((val, tIdx) => {
        const ty = layout.yPos(val);
        return (
          <g key={`ytick-${tIdx}`}>
            <line
              x1={layout.padL}
              y1={ty}
              x2={layout.hasMarginal ? layout.marginalLeft + layout.marginalW : layout.mainRight}
              y2={ty}
              stroke="currentColor"
              strokeOpacity={tIdx === 0 ? 0.25 : 0.14}
            />
            <text x={layout.padL - 6} y={ty + 3.5} textAnchor="end" fontSize="9.5" fill="currentColor">
              {formatAxisNum(val)}
            </text>
          </g>
        );
      })}
      {layout.yMin < 0 && layout.yMax > 0 && (
        <line
          x1={layout.padL}
          y1={layout.zeroY}
          x2={layout.mainRight}
          y2={layout.zeroY}
          stroke="currentColor"
          strokeOpacity={0.4}
          strokeDasharray="3 3"
        />
      )}
    </>
  );
}

function ChartXAxisAndCrosshair({
  xLabels,
  slotTitles,
  layout,
  hoverIdx,
  onHoverChange,
}: {
  xLabels: string[];
  slotTitles: string[];
  layout: CartesianLayout;
  hoverIdx: number | null;
  onHoverChange: (idx: number | null) => void;
}) {
  const safeHoverIdx = hoverIdx !== null && hoverIdx >= 0 && hoverIdx < xLabels.length ? hoverIdx : null;
  return (
    <>
      {xLabels.map((lbl, idx) => {
        if (!layout.xTickIndices.has(idx)) return null;
        const cx = layout.padL + (idx + 0.5) * layout.slotW;
        return (
          <text
            key={`xtick-${idx}`}
            x={cx}
            y={layout.plotBottom + 16}
            textAnchor="middle"
            fontSize="9.5"
            fill="currentColor"
          >
            {lbl.slice(0, 12)}
          </text>
        );
      })}
      {safeHoverIdx !== null && (
        <line
          x1={layout.padL + (safeHoverIdx + 0.5) * layout.slotW}
          y1={layout.mainTop}
          x2={layout.padL + (safeHoverIdx + 0.5) * layout.slotW}
          y2={layout.plotBottom}
          stroke="currentColor"
          strokeOpacity={0.45}
          strokeDasharray="3 3"
          pointerEvents="none"
        />
      )}
      {xLabels.map((_, idx) => (
        <rect
          key={`hit-${idx}`}
          x={layout.padL + idx * layout.slotW}
          y={layout.mainTop}
          width={layout.slotW}
          height={layout.plotBottom - layout.mainTop}
          fill="transparent"
          data-testid={`chart-hit-${idx}`}
          onMouseEnter={() => onHoverChange(idx)}
          onMouseLeave={() => onHoverChange(null)}
        >
          {slotTitles[idx] && <title>{slotTitles[idx]}</title>}
        </rect>
      ))}
    </>
  );
}

export interface CartesianChartCardProps {
  title?: string;
  chartType: LiveChartType;
  xField: string;
  yField?: string;
  hasExplicitLayers: boolean;
  effectiveLayers: ChartLayerSpec[];
  plottedRows: Record<string, unknown>[];
  resolvedRefLines: ResolvedRefLine[];
  resolvedRegions: ResolvedRegion[];
  marginalY?: ChartMarginalYSpec;
  marginalBins: ResolvedMarginalBin[];
  marginalCaption: string;
  subPane?: ChartSubPaneSpec;
  hoverIdx: number | null;
  onHoverChange: (idx: number | null) => void;
  header: ReactNode;
}

export function CartesianChartCard({
  title,
  chartType,
  xField,
  yField,
  hasExplicitLayers,
  effectiveLayers,
  plottedRows,
  resolvedRefLines,
  resolvedRegions,
  marginalY,
  marginalBins,
  marginalCaption,
  subPane,
  hoverIdx,
  onHoverChange,
  header,
}: CartesianChartCardProps) {
  const xLabels = plottedRows.map((r) => {
    const rawX = r[xField];
    return rawX === null || rawX === undefined ? '' : String(rawX);
  });

  const layout = computeCartesianLayout(
    plottedRows,
    effectiveLayers,
    resolvedRefLines,
    resolvedRegions,
    marginalBins,
    subPane
  );

  const subLayers = layout.hasSubPane ? subPane!.layers : [];
  const slotTitles = plottedRows.map((row) =>
    formatHoverSummary(row, xField, effectiveLayers, subLayers)
  );
  const safeHoverIdx =
    hoverIdx !== null && hoverIdx >= 0 && hoverIdx < plottedRows.length ? hoverIdx : null;
  const hoverSummary = safeHoverIdx !== null ? slotTitles[safeHoverIdx] : null;
  const badgeLabel = hasExplicitLayers ? `${effectiveLayers.length} layers` : chartType.toUpperCase();
  const fallbackLabel = yField || effectiveLayers[0].y_field || xField;

  return (
    <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 space-y-2">
      {header}
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
        <span className="font-semibold">{title || `${fallbackLabel} by ${xField}`}</span>
        <span className="font-mono-code text-[10px] text-[var(--ink-muted)]">
          {hoverSummary || `${badgeLabel} · ${plottedRows.length} pts · zero-token SQL`}
        </span>
      </div>

      <div className="overflow-x-auto">
        <svg
          viewBox={`0 0 ${layout.width} ${layout.height}`}
          className="w-full h-auto min-w-[520px] overflow-visible text-[var(--ink-muted)]"
          role="img"
          aria-label={title || `${fallbackLabel} chart`}
        >
          <ChartGridlines layout={layout} />
          <ChartRegionsOverlay regions={resolvedRegions} xLabels={xLabels} layout={layout} />
          <ChartMarginalHistogram
            marginalY={marginalY}
            bins={marginalBins}
            caption={marginalCaption}
            layout={layout}
          />
          <ChartRefLinesOverlay refLines={resolvedRefLines} layout={layout} />
          <CartesianLayers
            rows={plottedRows}
            xLabels={xLabels}
            layers={effectiveLayers}
            padL={layout.padL}
            slotW={layout.slotW}
            top={layout.mainTop}
            bottom={layout.mainBot}
            yPos={layout.yPos}
            zeroY={layout.zeroY}
            keyPrefix="main"
          />
          {layout.hasSubPane && (
            <ChartSubPane subPane={subPane!} rows={plottedRows} xLabels={xLabels} layout={layout} />
          )}
          <ChartXAxisAndCrosshair
            xLabels={xLabels}
            slotTitles={slotTitles}
            layout={layout}
            hoverIdx={safeHoverIdx}
            onHoverChange={onHoverChange}
          />
        </svg>
      </div>
    </div>
  );
}
