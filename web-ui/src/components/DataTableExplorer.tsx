import { useEffect, useMemo, useState } from 'react';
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
  X,
} from 'lucide-react';
import { copyTextWithFallback } from './DynamicView';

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

export function formatExplorerCell(val: unknown): string {
  if (val === null || val === undefined) return '—';
  return String(val);
}

export function compareExplorerCells(a: unknown, b: unknown, dir: 'asc' | 'desc'): number {
  const mul = dir === 'asc' ? 1 : -1;
  if (a === b) return 0;
  if (a === null || a === undefined || a === '') return 1;
  if (b === null || b === undefined || b === '') return -1;
  const na = Number(a);
  const nb = Number(b);
  if (Number.isFinite(na) && Number.isFinite(nb)) {
    return (na - nb) * mul;
  }
  return String(a).localeCompare(String(b), undefined, { sensitivity: 'base' }) * mul;
}

export function escapeCsvCell(val: unknown): string {
  const s = val === null || val === undefined ? '' : String(val);
  if (s.includes(',') || s.includes('"') || s.includes('\n')) {
    return `"${s.replace(/"/g, '""')}"`;
  }
  return s;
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
  const [search, setSearch] = useState('');
  const [sortState, setSortState] = useState<{ column: string; dir: 'asc' | 'desc' } | null>(null);
  const [catFilters, setCatFilters] = useState<Record<string, string>>({});
  const [page, setPage] = useState(0);
  const [pageSize, setPageSize] = useState(25);
  const [expanded, setExpanded] = useState(false);
  const [copiedKind, setCopiedKind] = useState<'csv' | 'sql' | null>(null);

  // Reset interactive filter/sort/page ONLY on explicit dataset/version switch, NEVER on SSE rows refresh!
  useEffect(() => {
    setSearch('');
    setSortState(null);
    setCatFilters({});
    setPage(0);
    setCopiedKind(null);
  }, [datasetKey]);

  const categoricalCols = useMemo(() => {
    if (rows.length < 2) return [];
    const found: { column: string; options: string[] }[] = [];
    for (const col of columns) {
      if (found.length >= 3) break;
      const distinct = new Set<string>();
      let allNonNumeric = true;
      for (const row of rows) {
        const raw = row[col];
        if (raw === null || raw === undefined) continue;
        if (typeof raw === 'number' || typeof raw === 'boolean') {
          allNonNumeric = false;
          break;
        }
        const s = String(raw).trim();
        if (s !== '') distinct.add(s);
      }
      if (allNonNumeric && distinct.size >= 2 && distinct.size <= 12 && distinct.size < rows.length) {
        found.push({ column: col, options: Array.from(distinct).sort() });
      }
    }
    return found;
  }, [columns, rows]);

  const filteredRows = useMemo(() => {
    const needle = search.trim().toLowerCase();
    return rows.filter((row) => {
      for (const [col, val] of Object.entries(catFilters)) {
        if (!val) continue;
        if (String(row[col] ?? '').trim() !== val) return false;
      }
      if (!needle) return true;
      return columns.some((c) =>
        String(row[c] ?? '')
          .toLowerCase()
          .includes(needle)
      );
    });
  }, [rows, columns, search, catFilters]);

  const sortedRows = useMemo(() => {
    if (!sortState) return filteredRows;
    return [...filteredRows].sort((a, b) =>
      compareExplorerCells(a[sortState.column], b[sortState.column], sortState.dir)
    );
  }, [filteredRows, sortState]);

  const totalPages = Math.max(1, Math.ceil(sortedRows.length / pageSize));
  const safePage = Math.min(page, totalPages - 1);
  const pageStart = safePage * pageSize;
  const visibleRows = sortedRows.slice(pageStart, pageStart + pageSize);
  const effectiveTotal = totalRows ?? rows.length;

  const toggleSort = (col: string) => {
    setPage(0);
    setSortState((prev) => {
      if (!prev || prev.column !== col) return { column: col, dir: 'asc' };
      if (prev.dir === 'asc') return { column: col, dir: 'desc' };
      return null;
    });
  };

  const handleCopyCsv = () => {
    const header = columns.map(escapeCsvCell).join(',');
    const body = sortedRows.map((r) => columns.map((c) => escapeCsvCell(r[c])).join(',')).join('\n');
    copyTextWithFallback(`${header}\n${body}`);
    setCopiedKind('csv');
  };

  const handleCopySql = () => {
    copyTextWithFallback(`SELECT * FROM ${sqlTable} LIMIT 500;`);
    setCopiedKind('sql');
  };

  const renderExplorerBody = (inModal: boolean) => (
    <div className="space-y-2">
      {/* Toolbar: Search, low-cardinality filters, row count & actions */}
      <div className="flex flex-wrap items-center justify-between gap-2 text-[11px]">
        <div className="flex flex-wrap items-center gap-1.5">
          <div className="relative">
            <Search className="pointer-events-none absolute left-2 top-1.5 h-3.5 w-3.5 text-[var(--ink-muted)]" />
            <input
              aria-label={`Search ${title}`}
              value={search}
              onChange={(e) => {
                setSearch(e.target.value);
                setPage(0);
              }}
              placeholder="Search rows…"
              className="w-40 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1 pl-7 pr-2 text-xs"
            />
          </div>

          {categoricalCols.map(({ column, options }) => (
            <select
              key={column}
              aria-label={`Filter ${column}`}
              value={catFilters[column] ?? ''}
              onChange={(e) => {
                const v = e.target.value;
                setCatFilters((prev) => ({ ...prev, [column]: v }));
                setPage(0);
              }}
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
        </div>

        <div className="flex flex-wrap items-center gap-1.5 text-[var(--ink-muted)]">
          <span>
            {formatLabel ? `${formatLabel} · ` : ''}
            {sortedRows.length}
            {sortedRows.length !== rows.length ? `/${rows.length}` : ''} loaded
            {effectiveTotal > rows.length || truncated ? ` (${effectiveTotal} total)` : ''} ·{' '}
            {columns.length} cols
          </span>
          <button
            type="button"
            onClick={handleCopyCsv}
            className="inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[11px] font-medium text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]"
          >
            {copiedKind === 'csv' ? <Check className="h-3 w-3 text-emerald-500" /> : <Copy className="h-3 w-3" />}
            <span>{copiedKind === 'csv' ? 'CSV Copied' : 'Copy CSV'}</span>
          </button>
          {sqlTable && (
            <button
              type="button"
              onClick={handleCopySql}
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
              onClick={() => setExpanded(true)}
              className="inline-flex items-center gap-1 rounded-md border border-teal-500/30 bg-[var(--bg-canvas)] px-2 py-0.5 text-[11px] font-medium text-teal-700 hover:bg-teal-500/10 dark:text-teal-300"
            >
              <Maximize2 className="h-3 w-3" />
              <span>Expand</span>
            </button>
          )}
        </div>
      </div>

      {/* Scrollable Data Grid */}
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
                      onClick={() => toggleSort(col)}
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

      {/* Pagination Bar */}
      <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-[var(--ink-muted)]">
        <span>
          {sortedRows.length === 0
            ? '0 rows'
            : `Rows ${pageStart + 1}–${Math.min(pageStart + pageSize, sortedRows.length)} of ${sortedRows.length}`}
        </span>
        <div className="flex items-center gap-2">
          <select
            aria-label="Rows per page"
            value={pageSize}
            onChange={(e) => {
              setPageSize(Number(e.target.value));
              setPage(0);
            }}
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
            onClick={() => setPage((p) => Math.max(0, p - 1))}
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
            onClick={() => setPage((p) => Math.min(totalPages - 1, p + 1))}
            className="rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-1 disabled:opacity-40"
          >
            <ChevronRight className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>
    </div>
  );

  return (
    <>
      {renderExplorerBody(false)}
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
            <div className="overflow-auto p-4">{renderExplorerBody(true)}</div>
          </div>
        </div>
      )}
    </>
  );
}
