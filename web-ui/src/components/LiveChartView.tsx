import { useState } from 'react';
import type {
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
  extractGroupOptions,
  filterRowsByGroup,
  resolveMarginalBins,
  resolveRefLines,
  resolveRegions,
} from './chartTransforms';
import { CartesianChartCard } from './charts/CartesianChartCard';
import { ChartEmptyState, ChartGroupHeader } from './charts/ChartAnnotations';
import {
  extractSingleMetricPoints,
  rowHasLayerNumeric,
  type LiveChartType,
} from './charts/chartLayout';
import { HBarChartCard, KpiSummaryCard } from './charts/KpiHBarViews';

export { parseUiSpec, type LiveChartType, type UiSpecChart } from './charts/chartLayout';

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
  const activeGroupObj = groups.find((g) => g.key === selectedGroup) ?? groups[0] ?? null;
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

  const headerControls = (
    <ChartGroupHeader
      groups={groups}
      activeGroupKey={activeGroupKey}
      subtitle={activeGroupObj?.subtitle}
      onSelectGroup={(key) => {
        setSelectedGroup(key);
        setHoverIdx(null);
      }}
    />
  );

  if (chartType === 'kpi' || chartType === 'hbar') {
    const targetY = yField!;
    const points = extractSingleMetricPoints(scopedRows, xField, targetY);
    if (points.length === 0) {
      return <ChartEmptyState column={targetY} header={headerControls} />;
    }
    if (chartType === 'kpi') {
      return <KpiSummaryCard title={title} points={points} header={headerControls} />;
    }
    return (
      <HBarChartCard
        title={title}
        xField={xField}
        targetY={targetY}
        points={points}
        resolvedRefLines={resolvedRefLines}
        tone={tone}
        toneColumn={toneColumn}
        toneRule={toneRule}
        colorBySign={colorBySign}
        header={headerControls}
      />
    );
  }

  const hasExplicitLayers = Boolean(layers && layers.length > 0);
  const effectiveLayers: ChartLayerSpec[] = hasExplicitLayers
    ? layers!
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
      <ChartEmptyState
        column={yField || effectiveLayers[0].y_field || xField}
        header={headerControls}
      />
    );
  }

  return (
    <CartesianChartCard
      title={title}
      chartType={chartType}
      xField={xField}
      yField={yField}
      hasExplicitLayers={hasExplicitLayers}
      effectiveLayers={effectiveLayers}
      plottedRows={plottedRows}
      resolvedRefLines={resolvedRefLines}
      resolvedRegions={resolvedRegions}
      marginalY={marginalY}
      marginalBins={marginalBins}
      marginalCaption={marginalCaption}
      subPane={subPane}
      hoverIdx={hoverIdx}
      onHoverChange={setHoverIdx}
      header={headerControls}
    />
  );
}
