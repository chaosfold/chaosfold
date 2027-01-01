import { useEffect, useMemo, useRef, useState } from 'react';
import { compareExactDecimals, parseExactDecimal } from '../../lib/decimalMath';
import { copyTextWithFallback } from './viewFormatters';

export interface ExplorerSortState {
  column: string;
  dir: 'asc' | 'desc';
}

export interface CategoricalColumn {
  column: string;
  options: string[];
}

export function formatExplorerCell(val: unknown): string {
  if (val === null || val === undefined) return '—';
  return String(val);
}

export function compareExplorerCells(a: unknown, b: unknown, dir: 'asc' | 'desc'): number {
  const mul = dir === 'asc' ? 1 : -1;
  const aEmpty = a === null || a === undefined || a === '';
  const bEmpty = b === null || b === undefined || b === '';
  if (aEmpty && bEmpty) return 0;
  if (aEmpty) return 1;
  if (bEmpty) return -1;
  if (typeof a === 'number' && typeof b === 'number' && Number.isFinite(a) && Number.isFinite(b)) {
    const diff = a - b;
    return (Number.isFinite(diff) ? diff : a < b ? -1 : a > b ? 1 : 0) * mul;
  }
  const da = parseExactDecimal(a);
  const db = parseExactDecimal(b);
  if (da && db) {
    return compareExactDecimals(da, db) * mul;
  }
  if (da) return -1 * mul;
  if (db) return 1 * mul;
  return String(a).localeCompare(String(b), undefined, { sensitivity: 'base' }) * mul;
}

export function escapeCsvCell(val: unknown): string {
  const s = val === null || val === undefined ? '' : String(val);
  if (s.includes(',') || s.includes('"') || s.includes('\n') || s.includes('\r')) {
    return `"${s.replace(/"/g, '""')}"`;
  }
  return s;
}

export function detectCategoricalColumns(
  columns: string[],
  rows: Record<string, unknown>[]
): CategoricalColumn[] {
  if (rows.length < 2) return [];
  const found: CategoricalColumn[] = [];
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
      const s = String(raw);
      if (s !== '') distinct.add(s);
    }
    if (allNonNumeric && distinct.size >= 2 && distinct.size <= 12 && distinct.size < rows.length) {
      found.push({ column: col, options: Array.from(distinct).sort() });
    }
  }
  return found;
}

export function filterExplorerRows(
  rows: Record<string, unknown>[],
  columns: string[],
  search: string,
  catFilters: Record<string, string>
): Record<string, unknown>[] {
  const needle = search.trim().toLowerCase();
  return rows.filter((row) => {
    for (const [col, val] of Object.entries(catFilters)) {
      if (!val) continue;
      if (String(row[col] ?? '') !== val) return false;
    }
    if (!needle) return true;
    return columns.some((c) =>
      String(row[c] ?? '')
        .toLowerCase()
        .includes(needle)
    );
  });
}

function nextSortState(prev: ExplorerSortState | null, col: string): ExplorerSortState | null {
  if (!prev || prev.column !== col) return { column: col, dir: 'asc' };
  if (prev.dir === 'asc') return { column: col, dir: 'desc' };
  return null;
}

function formatCsvText(columns: string[], rows: Record<string, unknown>[]): string {
  const header = columns.map(escapeCsvCell).join(',');
  const body = rows.map((r) => columns.map((c) => escapeCsvCell(r[c])).join(',')).join('\n');
  return `${header}\n${body}`;
}

function useScopedCopyKind(datasetKey: string) {
  const [copiedKind, setCopiedKind] = useState<'csv' | 'sql' | null>(null);
  const [copyError, setCopyError] = useState<string | null>(null);
  const copySeqRef = useRef(0);

  useEffect(() => {
    copySeqRef.current += 1;
    setCopiedKind(null);
    setCopyError(null);
    return () => {
      copySeqRef.current += 1;
    };
  }, [datasetKey]);

  const runCopy = async (kind: 'csv' | 'sql', text: string) => {
    const seq = ++copySeqRef.current;
    setCopiedKind(null);
    setCopyError(null);
    const ok = await copyTextWithFallback(text);
    if (copySeqRef.current === seq) {
      if (ok) {
        setCopiedKind(kind);
      } else {
        setCopyError(`Could not copy ${kind.toUpperCase()} to clipboard.`);
      }
    }
  };

  return { copiedKind, copyError, runCopy };
}

function mergeActiveCategoricalCols(
  detected: CategoricalColumn[],
  catFilters: Record<string, string>
): CategoricalColumn[] {
  const map = new Map<string, string[]>(detected.map((c) => [c.column, [...c.options]]));
  for (const [col, activeVal] of Object.entries(catFilters)) {
    if (!activeVal) continue;
    const opts = map.get(col);
    if (!opts) {
      map.set(col, [activeVal]);
    } else if (!opts.includes(activeVal)) {
      opts.unshift(activeVal);
    }
  }
  return Array.from(map.entries()).map(([column, options]) => ({ column, options }));
}

export function useDataTableState(
  datasetKey: string,
  columns: string[],
  rows: Record<string, unknown>[],
  sqlTable?: string
) {
  const [search, setSearch] = useState('');
  const [sortState, setSortState] = useState<ExplorerSortState | null>(null);
  const [catFilters, setCatFilters] = useState<Record<string, string>>({});
  const [page, setPage] = useState(0);
  const [pageSize, setPageSize] = useState(25);
  const { copiedKind, copyError, runCopy } = useScopedCopyKind(datasetKey);

  // Reset interactive filter/sort/page ONLY on explicit dataset/version switch, NEVER on SSE rows refresh!
  useEffect(() => {
    setSearch('');
    setSortState(null);
    setCatFilters({});
    setPage(0);
  }, [datasetKey]);

  const detectedCols = useMemo(() => detectCategoricalColumns(columns, rows), [columns, rows]);
  const categoricalCols = useMemo(
    () => mergeActiveCategoricalCols(detectedCols, catFilters),
    [detectedCols, catFilters]
  );
  const hasActiveFilters = Boolean(search.trim()) || Object.values(catFilters).some(Boolean);
  const resetFilters = () => {
    setSearch('');
    setCatFilters({});
    setPage(0);
  };
  const filteredRows = useMemo(
    () => filterExplorerRows(rows, columns, search, catFilters),
    [rows, columns, search, catFilters]
  );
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

  const toggleSort = (col: string) => {
    setPage(0);
    setSortState((prev) => nextSortState(prev, col));
  };
  const handleCopyCsv = () => runCopy('csv', formatCsvText(columns, sortedRows));
  const handleCopySql = () => runCopy('sql', `SELECT * FROM ${sqlTable} LIMIT 500;`);

  return {
    search, setSearch, sortState, catFilters, setCatFilters, pageSize, setPageSize,
    setPage, copiedKind, copyError, categoricalCols, hasActiveFilters, resetFilters, sortedRows,
    totalPages, safePage, pageStart, visibleRows, toggleSort, handleCopyCsv, handleCopySql,
  };
}
