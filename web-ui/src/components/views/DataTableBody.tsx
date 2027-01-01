import {
  ArrowDown,
  ArrowUp,
  ArrowUpDown,
  Check,
  ChevronLeft,
  ChevronRight,
  Copy,
  Maximize2,
  Search,
  Terminal,
} from 'lucide-react';
import {
  formatExplorerCell,
  type CategoricalColumn,
  type ExplorerSortState,
} from './useDataTableState';

interface DataTableToolbarProps {
  title: string;
  formatLabel?: string;
  columnsCount: number;
  loadedCount: number;
  sortedCount: number;
  effectiveTotal: number;
  truncated: boolean;
  sqlTable?: string;
  inModal: boolean;
  search: string;
  categoricalCols: CategoricalColumn[];
  catFilters: Record<string, string>;
  hasActiveFilters?: boolean;
  copiedKind: 'csv' | 'sql' | null;
  onSearchChange: (val: string) => void;
  onFilterChange: (col: string, val: string) => void;
  onResetFilters?: () => void;
  onCopyCsv: () => void;
  onCopySql: () => void;
  onExpand: () => void;
}

function DataTableToolbar({
  title,
  formatLabel,
  columnsCount,
  loadedCount,
  sortedCount,
  effectiveTotal,
  truncated,
  sqlTable,
  inModal,
  search,
  categoricalCols,
  catFilters,
  hasActiveFilters,
  copiedKind,
  onSearchChange,
  onFilterChange,
  onResetFilters,
  onCopyCsv,
  onCopySql,
  onExpand,
}: DataTableToolbarProps) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-2 text-[11px]">
      <div className="flex flex-wrap items-center gap-1.5">
        <div className="relative">
          <Search className="pointer-events-none absolute left-2 top-1.5 h-3.5 w-3.5 text-[var(--ink-muted)]" />
          <input
            aria-label={`Search ${title}`}
            value={search}
            onChange={(e) => onSearchChange(e.target.value)}
            placeholder="Search rows…"
            className="w-40 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1 pl-7 pr-2 text-xs"
          />
        </div>

        {categoricalCols.map(({ column, options }) => (
          <select
            key={column}
            aria-label={`Filter ${column}`}
            value={catFilters[column] ?? ''}
            onChange={(e) => onFilterChange(column, e.target.value)}
            className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-1 text-xs"
          >
            <option value="">{column}: All</option>
            {options.map((opt) => (
              <option key={opt} value={opt}>
                {opt}
              </option>
            ))}
          </select>
        ))}
        {hasActiveFilters && onResetFilters && (
          <button
            type="button"
            onClick={onResetFilters}
            className="rounded-lg border border-indigo-500/35 bg-indigo-500/10 px-2 py-1 text-[11px] font-medium text-indigo-700 hover:bg-indigo-500/15 dark:text-indigo-300"
          >
            Reset filters
          </button>
        )}
      </div>

      <div className="flex flex-wrap items-center gap-1.5 text-[var(--ink-muted)]">
        <span>
          {formatLabel ? `${formatLabel} · ` : ''}
          {sortedCount}
          {sortedCount !== loadedCount ? `/${loadedCount}` : ''} loaded
          {effectiveTotal > loadedCount || truncated ? ` (${effectiveTotal} total)` : ''} ·{' '}
          {columnsCount} cols
        </span>
        <button
          type="button"
          onClick={onCopyCsv}
          className="inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[11px] font-medium text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]"
        >
          {copiedKind === 'csv' ? <Check className="h-3 w-3 text-emerald-500" /> : <Copy className="h-3 w-3" />}
          <span>{copiedKind === 'csv' ? 'CSV Copied' : 'Copy CSV'}</span>
        </button>
        {sqlTable && (
          <button
            type="button"
            onClick={onCopySql}
            className="inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[11px] font-medium text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]"
          >
            {copiedKind === 'sql' ? <Check className="h-3 w-3 text-emerald-500" /> : <Terminal className="h-3 w-3" />}
            <span>{copiedKind === 'sql' ? 'SQL Copied' : 'Copy SQL'}</span>
          </button>
        )}
        {!inModal && (
          <button
            type="button"
            aria-label={`Expand ${title}`}
            onClick={onExpand}
            className="inline-flex items-center gap-1 rounded-md border border-teal-500/30 bg-[var(--bg-canvas)] px-2 py-0.5 text-[11px] font-medium text-teal-700 hover:bg-teal-500/10 dark:text-teal-300"
          >
            <Maximize2 className="h-3 w-3" />
            <span>Expand</span>
          </button>
        )}
      </div>
    </div>
  );
}

interface DataTableGridProps {
  columns: string[];
  visibleRows: Record<string, unknown>[];
  pageStart: number;
  sortState: ExplorerSortState | null;
  inModal: boolean;
  compact: boolean;
  onToggleSort: (col: string) => void;
}

function DataTableGrid({
  columns,
  visibleRows,
  pageStart,
  sortState,
  inModal,
  compact,
  onToggleSort,
}: DataTableGridProps) {
  return (
    <div
      className={`overflow-auto rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] ${
        inModal ? 'max-h-[70vh]' : compact ? 'max-h-[320px]' : 'max-h-[460px]'
      }`}
    >
      <table className="w-full border-collapse text-left font-mono-code text-[11px]">
        <thead className="sticky top-0 bg-[var(--bg-subtle)] text-[10px] uppercase text-[var(--ink-secondary)]">
          <tr>
            {columns.map((col) => {
              const isSorted = sortState?.column === col;
              return (
                <th key={col} className="whitespace-nowrap px-2.5 py-1.5 font-semibold">
                  <button
                    type="button"
                    onClick={() => onToggleSort(col)}
                    className="inline-flex items-center gap-1 hover:text-[var(--ink-primary)]"
                  >
                    <span>{col}</span>
                    {isSorted ? (
                      sortState.dir === 'asc' ? (
                        <ArrowUp className="h-3 w-3 text-indigo-500" />
                      ) : (
                        <ArrowDown className="h-3 w-3 text-indigo-500" />
                      )
                    ) : (
                      <ArrowUpDown className="h-3 w-3 opacity-45" />
                    )}
                  </button>
                </th>
              );
            })}
          </tr>
        </thead>
        <tbody className="divide-y divide-[var(--border-hairline)]">
          {visibleRows.length === 0 ? (
            <tr>
              <td colSpan={Math.max(1, columns.length)} className="px-3 py-6 text-center text-[var(--ink-muted)]">
                No matching rows.
              </td>
            </tr>
          ) : (
            visibleRows.map((row, rIdx) => (
              <tr key={pageStart + rIdx} className="hover:bg-[var(--bg-surface)]">
                {columns.map((col) => (
                  <td key={col} className="whitespace-nowrap px-2.5 py-1">
                    {formatExplorerCell(row[col])}
                  </td>
                ))}
              </tr>
            ))
          )}
        </tbody>
      </table>
    </div>
  );
}

interface DataTablePaginationProps {
  sortedCount: number;
  pageStart: number;
  pageSize: number;
  safePage: number;
  totalPages: number;
  onPageSizeChange: (size: number) => void;
  onPrevPage: () => void;
  onNextPage: () => void;
}

function DataTablePagination({
  sortedCount,
  pageStart,
  pageSize,
  safePage,
  totalPages,
  onPageSizeChange,
  onPrevPage,
  onNextPage,
}: DataTablePaginationProps) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-[var(--ink-muted)]">
      <span>
        {sortedCount === 0
          ? '0 rows'
          : `Rows ${pageStart + 1}–${Math.min(pageStart + pageSize, sortedCount)} of ${sortedCount}`}
      </span>
      <div className="flex items-center gap-2">
        <select
          aria-label="Rows per page"
          value={pageSize}
          onChange={(e) => onPageSizeChange(Number(e.target.value))}
          className="rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-1.5 py-0.5 text-[11px]"
        >
          <option value={25}>25 / page</option>
          <option value={50}>50 / page</option>
          <option value={100}>100 / page</option>
        </select>
        <button
          type="button"
          aria-label="Previous page"
          disabled={safePage <= 0}
          onClick={onPrevPage}
          className="rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-1 disabled:opacity-40"
        >
          <ChevronLeft className="h-3.5 w-3.5" />
        </button>
        <span>
          {safePage + 1} / {totalPages}
        </span>
        <button
          type="button"
          aria-label="Next page"
          disabled={safePage >= totalPages - 1}
          onClick={onNextPage}
          className="rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-1 disabled:opacity-40"
        >
          <ChevronRight className="h-3.5 w-3.5" />
        </button>
      </div>
    </div>
  );
}

export interface DataTableBodyProps {
  title: string;
  formatLabel?: string;
  columns: string[];
  loadedCount: number;
  effectiveTotal: number;
  truncated: boolean;
  sqlTable?: string;
  compact: boolean;
  inModal: boolean;
  search: string;
  sortState: ExplorerSortState | null;
  categoricalCols: CategoricalColumn[];
  catFilters: Record<string, string>;
  hasActiveFilters?: boolean;
  copiedKind: 'csv' | 'sql' | null;
  copyError?: string | null;
  sortedCount: number;
  visibleRows: Record<string, unknown>[];
  pageStart: number;
  pageSize: number;
  safePage: number;
  totalPages: number;
  onSearchChange: (val: string) => void;
  onFilterChange: (col: string, val: string) => void;
  onResetFilters?: () => void;
  onToggleSort: (col: string) => void;
  onCopyCsv: () => void;
  onCopySql: () => void;
  onExpand: () => void;
  onPageSizeChange: (size: number) => void;
  onPrevPage: () => void;
  onNextPage: () => void;
}

export function DataTableBody(props: DataTableBodyProps) {
  return (
    <div className="space-y-2">
      <DataTableToolbar
        title={props.title}
        formatLabel={props.formatLabel}
        columnsCount={props.columns.length}
        loadedCount={props.loadedCount}
        sortedCount={props.sortedCount}
        effectiveTotal={props.effectiveTotal}
        truncated={props.truncated}
        sqlTable={props.sqlTable}
        inModal={props.inModal}
        search={props.search}
        categoricalCols={props.categoricalCols}
        catFilters={props.catFilters}
        hasActiveFilters={props.hasActiveFilters}
        copiedKind={props.copiedKind}
        onSearchChange={props.onSearchChange}
        onFilterChange={props.onFilterChange}
        onResetFilters={props.onResetFilters}
        onCopyCsv={props.onCopyCsv}
        onCopySql={props.onCopySql}
        onExpand={props.onExpand}
      />
      {props.copyError && (
        <div
          role="alert"
          className="rounded-lg border border-rose-500/35 bg-rose-500/10 px-2.5 py-1.5 text-[11px] text-rose-700 dark:text-rose-300"
        >
          {props.copyError}
        </div>
      )}
      <DataTableGrid
        columns={props.columns}
        visibleRows={props.visibleRows}
        pageStart={props.pageStart}
        sortState={props.sortState}
        inModal={props.inModal}
        compact={props.compact}
        onToggleSort={props.onToggleSort}
      />
      <DataTablePagination
        sortedCount={props.sortedCount}
        pageStart={props.pageStart}
        pageSize={props.pageSize}
        safePage={props.safePage}
        totalPages={props.totalPages}
        onPageSizeChange={props.onPageSizeChange}
        onPrevPage={props.onPrevPage}
        onNextPage={props.onNextPage}
      />
    </div>
  );
}
