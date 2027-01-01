import type { QuerySnapshot, ViewBlockSpec, ViewSnapshot, ViewTone } from '../../types';
import { LiveChartView } from '../LiveChartView';
import { DynamicViewTableBlock } from './DynamicViewTableBlock';
import type { SelectedRowState, SortOverride } from './useDynamicViewCanvas';
import { formatCellValue, TONE_BADGE_CLASSES, TONE_TEXT_CLASSES } from './viewFormatters';

type AssertionBannerSpec = Extract<ViewBlockSpec, { type: 'assertion_banner' }>;
type ChartBlockSpec = Extract<ViewBlockSpec, { type: 'chart' }>;

function AssertionBannerBlock({
  block,
  qsnap,
  spanCls,
}: {
  block: AssertionBannerSpec;
  qsnap: QuerySnapshot;
  spanCls: string;
}) {
  return (
    <div
      className={`${spanCls} rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 space-y-2`}
    >
      <div className="text-xs font-semibold">{block.title || 'Data & Invariant Health'}</div>
      <div className="grid gap-1.5 sm:grid-cols-2">
        {qsnap.assertions.map((a) => {
          const tone: ViewTone = a.passed ? 'emerald' : a.severity === 'warn' ? 'amber' : 'rose';
          return (
            <div
              key={a.id}
              className={`flex items-start justify-between gap-2 rounded-xl border px-3 py-2 text-xs ${TONE_BADGE_CLASSES[tone]}`}
            >
              <div className="min-w-0 space-y-0.5">
                <div className="flex flex-wrap items-baseline gap-1.5">
                  <span className={a.label ? 'font-semibold' : 'font-mono-code font-semibold'}>
                    {a.label || a.id}
                  </span>
                  {a.label && (
                    <span className="font-mono-code text-[10px] opacity-65">({a.id})</span>
                  )}
                </div>
                {a.description && <div className="text-[11px] opacity-95">{a.description}</div>}
                <div className="font-mono-code text-[11px] opacity-85">{a.detail}</div>
              </div>
              <span className="shrink-0 font-mono-code text-[10px] uppercase">
                {a.passed ? 'PASS' : a.severity}
              </span>
            </div>
          );
        })}
      </div>
    </div>
  );
}

function KpiStripBlock({
  kpis,
  spanCls,
}: {
  kpis: ViewSnapshot['block_kpis'][string];
  spanCls: string;
}) {
  return (
    <div className={`${spanCls} grid grid-cols-2 gap-3 sm:grid-cols-4`}>
      {kpis.map((kpi, idx) => {
        const tone = kpi.tone ?? 'slate';
        return (
          <div
            key={`${kpi.label}-${idx}`}
            className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-3.5"
          >
            <div className="text-[11px] font-medium text-[var(--ink-muted)]">{kpi.label}</div>
            <div className={`mt-1 font-mono-code text-xl font-bold ${TONE_TEXT_CLASSES[tone]}`}>
              {formatCellValue(kpi.value, kpi.format)}
            </div>
          </div>
        );
      })}
    </div>
  );
}

function ChartBlock({
  block,
  snapshot,
  spanCls,
}: {
  block: ChartBlockSpec;
  snapshot: ViewSnapshot;
  spanCls: string;
}) {
  const qsnap = snapshot.queries[block.query];
  if (!qsnap) return null;
  return (
    <div className={spanCls}>
      <LiveChartView
        title={block.title}
        chartType={block.chart_type}
        xField={block.x_field}
        yField={block.y_field}
        rows={qsnap.rows}
        tone={block.tone}
        toneColumn={block.tone_column}
        toneRule={block.tone_rule}
        colorBySign={block.color_by_sign}
        groupBy={block.group_by}
        groupLabelColumn={block.group_label_column}
        subtitleColumn={block.subtitle_column}
        layers={block.layers}
        refLines={block.ref_lines}
        refLinesQuery={block.ref_lines_query}
        refLineRows={
          block.ref_lines_query ? snapshot.queries[block.ref_lines_query.query]?.rows : undefined
        }
        regions={block.regions}
        regionsQuery={block.regions_query}
        regionRows={
          block.regions_query ? snapshot.queries[block.regions_query.query]?.rows : undefined
        }
        subPane={block.sub_pane}
        marginalY={block.marginal_y}
        marginalRows={block.marginal_y ? snapshot.queries[block.marginal_y.query]?.rows : undefined}
      />
    </div>
  );
}

export interface DynamicViewBlockListProps {
  targetUri: string;
  snapshot: ViewSnapshot;
  filterValues: Record<string, string>;
  sortOverrides: Record<string, SortOverride>;
  selectedRowState: SelectedRowState | null;
  collapsedTables: Record<string, boolean>;
  onFilterChange: (key: string, value: string) => void;
  onSortChange: (next: SortOverride) => void;
  onSelectRow: (next: SelectedRowState) => void;
  onToggleCollapse: (blockId: string, nextCollapsed: boolean) => void;
}

export function DynamicViewBlockList({
  targetUri,
  snapshot,
  filterValues,
  sortOverrides,
  selectedRowState,
  collapsedTables,
  onFilterChange,
  onSortChange,
  onSelectRow,
  onToggleCollapse,
}: DynamicViewBlockListProps) {
  return (
    <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
      {snapshot.spec.blocks.map((block) => {
        const spanCls = block.span === 1 ? 'lg:col-span-1 min-w-0' : 'lg:col-span-2 min-w-0';
        if (block.type === 'assertion_banner') {
          const qsnap = snapshot.queries[block.query];
          if (!qsnap) return null;
          return <AssertionBannerBlock key={block.id} block={block} qsnap={qsnap} spanCls={spanCls} />;
        }
        if (block.type === 'kpi_strip') {
          return (
            <KpiStripBlock
              key={block.id}
              kpis={snapshot.block_kpis[block.id] ?? []}
              spanCls={spanCls}
            />
          );
        }
        if (block.type === 'data_table') {
          const qsnap = snapshot.queries[block.query];
          if (!qsnap) return null;
          const isCollapsed = collapsedTables[block.id] ?? Boolean(block.default_collapsed);
          const drawerQuery = snapshot.spec.detail_drawer?.query;
          const selectable =
            Boolean(snapshot.spec.detail_drawer) && (!drawerQuery || drawerQuery === block.query);
          return (
            <div key={block.id} className={spanCls}>
              <DynamicViewTableBlock
                block={block}
                qsnap={qsnap}
                filterValues={filterValues}
                sortOverride={sortOverrides[block.id] ?? null}
                selectedRowState={selectedRowState}
                selectable={selectable}
                isCollapsed={isCollapsed}
                onFilterChange={onFilterChange}
                onSortChange={onSortChange}
                onSelectRow={onSelectRow}
                onToggleCollapse={() => onToggleCollapse(block.id, !isCollapsed)}
              />
            </div>
          );
        }
        return (
          <ChartBlock
            key={`${targetUri}:${block.id}`}
            block={block}
            snapshot={snapshot}
            spanCls={spanCls}
          />
        );
      })}
    </div>
  );
}
