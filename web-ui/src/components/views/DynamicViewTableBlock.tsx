import { ArrowUpDown, ChevronDown, ChevronRight, Search } from 'lucide-react';
import type {
  QuerySnapshot,
  TableColumnSpec,
  TableFilterSpec,
  ViewBlockSpec,
  ViewTone,
} from '../../types';
import type { SelectedRowState, SortOverride } from './useDynamicViewCanvas';
import {
  collectDistinctColumnValues,
  computeRowKey,
  filterViewTableRows,
  formatCellValue,
  resolveCellTone,
  sortViewTableRows,
  TONE_BADGE_CLASSES,
  TONE_TEXT_CLASSES,
} from './viewFormatters';

type DataTableBlockSpec = Extract<ViewBlockSpec, { type: 'data_table' }>;

function alignClass(align?: TableColumnSpec['align']): string {
  if (align === 'right') return 'text-right';
  if (align === 'center') return 'text-center';
  return 'text-left';
}

function TableFilterControls({
  blockId,
  filters,
  rows,
  filterValues,
  onFilterChange,
}: {
  blockId: string;
  filters: TableFilterSpec[];
  rows: Record<string, unknown>[];
  filterValues: Record<string, string>;
  onFilterChange: (key: string, value: string) => void;
}) {
  return (
    <div className="flex flex-wrap items-center gap-2">
      {filters.map((flt) => {
        const fKey = `${blockId}:${flt.column}:${flt.kind}`;
        const cur = filterValues[fKey] ?? '';
        const distinct = collectDistinctColumnValues(rows, flt.column);
        const options = cur && !distinct.includes(cur) ? [cur, ...distinct] : distinct;
        if (flt.kind === 'search') {
          return (
            <div key={fKey} className="relative">
              <Search className="pointer-events-none absolute left-2 top-1.5 h-3.5 w-3.5 text-[var(--ink-muted)]" />
              <input
                aria-label={flt.label || `Search ${flt.column}`}
                value={cur}
                onChange={(e) => onFilterChange(fKey, e.target.value)}
                placeholder={flt.label || `Filter ${flt.column}…`}
                className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1 pl-7 pr-2.5 text-xs"
              />
            </div>
          );
        }
        if (flt.kind === 'select') {
          return (
            <select
              key={fKey}
              aria-label={flt.label || flt.column}
              value={cur}
              onChange={(e) => onFilterChange(fKey, e.target.value)}
              className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs"
            >
              <option value="">{flt.label || flt.column}: All</option>
              {options.map((opt) => (
                <option key={opt} value={opt}>
                  {opt}
                </option>
              ))}
            </select>
          );
        }
        return (
          <div key={fKey} className="flex flex-wrap items-center gap-1">
            <button
              onClick={() => onFilterChange(fKey, '')}
              className={`rounded-full px-2.5 py-0.5 text-[11px] font-medium transition ${
                cur === ''
                  ? 'bg-indigo-600 text-white'
                  : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)]'
              }`}
            >
              All
            </button>
            {options.map((opt) => (
              <button
                key={opt}
                onClick={() => onFilterChange(fKey, opt)}
                className={`rounded-full px-2.5 py-0.5 text-[11px] font-medium transition ${
                  cur === opt
                    ? 'bg-indigo-600 text-white'
                    : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)]'
                }`}
              >
                {opt}
              </button>
            ))}
          </div>
        );
      })}
    </div>
  );
}

function DataTableCell({ col, raw }: { col: TableColumnSpec; raw: unknown }) {
  const alignCls = alignClass(col.align);
  const monoCls =
    col.format === 'mono' ||
    col.format?.startsWith('number:') ||
    col.format?.startsWith('percent:')
      ? 'font-mono-code'
      : '';
  const cellTone = resolveCellTone(raw, col.tone_rule);
  const toneCls = cellTone ? TONE_TEXT_CLASSES[cellTone] : '';

  if (col.format === 'badge' && raw !== null && raw !== undefined) {
    const rawStr = String(raw);
    const mapped = col.badge_map?.[rawStr];
    const badgeTone: ViewTone = mapped ? mapped.tone : 'slate';
    const badgeLabel = mapped ? mapped.label : rawStr;
    return (
      <td className={`px-3.5 py-2.5 ${alignCls}`}>
        <span
          className={`inline-flex rounded-full border px-2 py-0.5 text-[11px] font-medium ${TONE_BADGE_CLASSES[badgeTone]}`}
        >
          {badgeLabel}
        </span>
      </td>
    );
  }

  return (
    <td className={`px-3.5 py-2.5 ${alignCls} ${monoCls} ${toneCls}`}>
      {formatCellValue(raw, col.format)}
    </td>
  );
}

export interface DynamicViewTableBlockProps {
  block: DataTableBlockSpec;
  qsnap: QuerySnapshot;
  filterValues: Record<string, string>;
  sortOverride: SortOverride | null;
  selectedRowState: SelectedRowState | null;
  selectable?: boolean;
  isCollapsed: boolean;
  onFilterChange: (key: string, value: string) => void;
  onSortChange: (next: SortOverride) => void;
  onSelectRow: (next: SelectedRowState) => void;
  onToggleCollapse: () => void;
}

export function DynamicViewTableBlock({
  block,
  qsnap,
  filterValues,
  sortOverride,
  selectedRowState,
  selectable = true,
  isCollapsed,
  onFilterChange,
  onSortChange,
  onSelectRow,
  onToggleCollapse,
}: DynamicViewTableBlockProps) {
  const filters: TableFilterSpec[] = block.filters ?? [];
  const activeSort =
    sortOverride && sortOverride.blockId === block.id ? sortOverride : block.default_sort;
  const filteredRows = filterViewTableRows(qsnap.rows, block.id, filters, filterValues);
  const sortedRows = sortViewTableRows(filteredRows, activeSort);

  const toggleSort = (colKey: string) => {
    const dir =
      activeSort && activeSort.column === colKey && activeSort.dir === 'asc' ? 'desc' : 'asc';
    onSortChange({ blockId: block.id, column: colKey, dir });
  };

  const rowBadge =
    sortedRows.length !== qsnap.rows.length
      ? `${sortedRows.length}/${qsnap.rows.length} rows`
      : `${qsnap.rows.length} rows`;

  return (
    <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] overflow-hidden">
      <div
        className={`flex flex-wrap items-center justify-between gap-2 px-4 py-3 ${
          isCollapsed ? '' : 'border-b border-[var(--border-hairline)]'
        }`}
      >
        <button
          type="button"
          aria-expanded={!isCollapsed}
          onClick={onToggleCollapse}
          className="inline-flex items-center gap-1.5 text-left text-xs font-semibold hover:text-indigo-600 dark:hover:text-indigo-400"
        >
          {isCollapsed ? (
            <ChevronRight className="h-3.5 w-3.5 text-[var(--ink-muted)]" />
          ) : (
            <ChevronDown className="h-3.5 w-3.5 text-[var(--ink-muted)]" />
          )}
          <span>{block.title || block.id}</span>
          <span className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] font-medium text-[var(--ink-muted)]">
            {rowBadge}
          </span>
        </button>
        {!isCollapsed && filters.length > 0 && (
          <TableFilterControls
            blockId={block.id}
            filters={filters}
            rows={qsnap.rows}
            filterValues={filterValues}
            onFilterChange={onFilterChange}
          />
        )}
      </div>

      {!isCollapsed && (
        <>
          <div className="overflow-x-auto">
            <table className="w-full border-collapse text-left text-xs">
              <thead>
                <tr className="border-b border-[var(--border-hairline)] bg-[var(--bg-canvas)] text-[11px] uppercase tracking-wider text-[var(--ink-muted)]">
                  {block.columns.map((col: TableColumnSpec) => (
                    <th key={col.key} className={`px-3.5 py-2.5 font-semibold ${alignClass(col.align)}`}>
                      <button
                        onClick={() => toggleSort(col.key)}
                        className="inline-flex items-center gap-1 hover:text-[var(--ink-primary)]"
                      >
                        <span>{col.label}</span>
                        <ArrowUpDown className="h-3 w-3 opacity-60" />
                      </button>
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody className="divide-y divide-[var(--border-hairline)]">
                {sortedRows.map((row) => {
                  const rKey = computeRowKey(row, block.row_key);
                  const isSelected =
                    selectable &&
                    selectedRowState?.query === block.query &&
                    selectedRowState.key === rKey;
                  return (
                    <tr
                      key={rKey}
                      onClick={
                        selectable
                          ? () =>
                              onSelectRow({ query: block.query, keyCols: block.row_key, key: rKey })
                          : undefined
                      }
                      className={`transition ${
                        selectable ? 'cursor-pointer' : ''
                      } ${isSelected ? 'bg-indigo-500/10' : 'hover:bg-[var(--bg-canvas)]'}`}
                    >
                      {block.columns.map((col: TableColumnSpec) => (
                        <DataTableCell key={col.key} col={col} raw={row[col.key]} />
                      ))}
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>

          {qsnap.truncated && (
            <div className="border-t border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-4 py-2 text-[11px] text-[var(--ink-muted)]">
              Showing {qsnap.row_count} of {qsnap.total_rows} rows (capped by query max_rows).
            </div>
          )}
        </>
      )}
    </div>
  );
}
