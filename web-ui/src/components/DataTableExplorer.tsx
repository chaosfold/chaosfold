import { useEffect, useState } from 'react';
import { X } from 'lucide-react';
import { DataTableBody } from './views/DataTableBody';
import { useDataTableState } from './views/useDataTableState';

export {
  compareExplorerCells,
  escapeCsvCell,
  formatExplorerCell,
} from './views/useDataTableState';

export interface DataTableExplorerProps {
  datasetKey: string;
  title: string;
  formatLabel?: string;
  columns: string[];
  rows: Record<string, unknown>[];
  totalRows?: number;
  truncated?: boolean;
  sqlTable?: string;
  compact?: boolean;
}

export function DataTableExplorer({
  datasetKey,
  title,
  formatLabel,
  columns,
  rows,
  totalRows,
  truncated = false,
  sqlTable,
  compact = false,
}: DataTableExplorerProps) {
  const [expanded, setExpanded] = useState(false);

  useEffect(() => {
    if (!expanded) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing || e.key !== 'Escape') return;
      e.preventDefault();
      e.stopPropagation();
      setExpanded(false);
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [expanded]);
  const state = useDataTableState(datasetKey, columns, rows, sqlTable);
  const effectiveTotal = totalRows ?? rows.length;

  const sharedBodyProps = {
    title,
    formatLabel,
    columns,
    loadedCount: rows.length,
    effectiveTotal,
    truncated,
    sqlTable,
    compact,
    search: state.search,
    sortState: state.sortState,
    categoricalCols: state.categoricalCols,
    catFilters: state.catFilters,
    hasActiveFilters: state.hasActiveFilters,
    copiedKind: state.copiedKind,
    copyError: state.copyError,
    sortedCount: state.sortedRows.length,
    visibleRows: state.visibleRows,
    pageStart: state.pageStart,
    pageSize: state.pageSize,
    safePage: state.safePage,
    totalPages: state.totalPages,
    onSearchChange: (val: string) => {
      state.setSearch(val);
      state.setPage(0);
    },
    onFilterChange: (col: string, val: string) => {
      state.setCatFilters((prev) => ({ ...prev, [col]: val }));
      state.setPage(0);
    },
    onResetFilters: state.resetFilters,
    onToggleSort: state.toggleSort,
    onCopyCsv: state.handleCopyCsv,
    onCopySql: state.handleCopySql,
    onExpand: () => setExpanded(true),
    onPageSizeChange: (size: number) => {
      state.setPageSize(size);
      state.setPage(0);
    },
    onPrevPage: () => state.setPage((p) => Math.max(0, Math.min(p, state.totalPages - 1) - 1)),
    onNextPage: () =>
      state.setPage((p) => Math.min(state.totalPages - 1, Math.min(p, state.totalPages - 1) + 1)),
  };

  return (
    <>
      <DataTableBody {...sharedBodyProps} inModal={false} />
      {expanded && (
        <div
          role="dialog"
          aria-modal="true"
          aria-label={`Table explorer: ${title}`}
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4 backdrop-blur-xs"
        >
          <div className="flex max-h-[90vh] w-full max-w-6xl flex-col overflow-hidden rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] shadow-2xl">
            <div className="flex items-center justify-between border-b border-[var(--border-hairline)] px-4 py-3">
              <div className="font-mono-code text-xs font-semibold">{title}</div>
              <button
                type="button"
                aria-label="Close table explorer"
                onClick={() => setExpanded(false)}
                className="rounded-lg p-1 text-[var(--ink-muted)] hover:bg-[var(--bg-subtle)]"
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <div className="overflow-auto p-4">
              <DataTableBody {...sharedBodyProps} inModal={true} />
            </div>
          </div>
        </div>
      )}
    </>
  );
}
