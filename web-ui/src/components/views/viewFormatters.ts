import { formatShortDate } from '../../lib/api';
import { copyTextWithFallback } from '../../lib/clipboard';
import type { TableFilterSpec, ToneRuleSpec, ViewTone } from '../../types';
import { compareExactDecimals, formatExactDecimal, parseExactDecimal } from '../../lib/decimalMath';

export { copyTextWithFallback };

export const TONE_BADGE_CLASSES: Record<ViewTone, string> = {
  slate: 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)] border-[var(--border-hairline)]',
  indigo: 'bg-indigo-500/12 text-indigo-700 dark:text-indigo-300 border-indigo-500/25',
  emerald: 'bg-emerald-500/12 text-emerald-700 dark:text-emerald-300 border-emerald-500/25',
  amber: 'bg-amber-500/15 text-amber-800 dark:text-amber-300 border-amber-500/25',
  rose: 'bg-rose-500/12 text-rose-700 dark:text-rose-300 border-rose-500/25',
};

export const TONE_TEXT_CLASSES: Record<ViewTone, string> = {
  slate: 'text-[var(--ink-primary)]',
  indigo: 'text-indigo-600 dark:text-indigo-400 font-semibold',
  emerald: 'text-emerald-600 dark:text-emerald-400 font-semibold',
  amber: 'text-amber-600 dark:text-amber-400 font-semibold',
  rose: 'text-rose-600 dark:text-rose-400 font-semibold',
};

export function computeRowKey(row: Record<string, unknown>, rowKeyCols: string[]): string {
  return JSON.stringify(rowKeyCols.map((c) => row[c] ?? null));
}

export function formatCellValue(val: unknown, format?: string): string {
  if (val === null || val === undefined) return '—';
  if (format && (format.startsWith('number:') || format.startsWith('percent:'))) {
    const dec = parseExactDecimal(val);
    if (dec) {
      if (format.startsWith('number:')) {
        const prec = Number(format.slice(7));
        const formatted = formatExactDecimal(dec, prec, 0);
        if (formatted !== null) return formatted;
      } else {
        const prec = Number(format.slice(8));
        const formatted = formatExactDecimal(dec, prec, 2);
        if (formatted !== null) return `${formatted}%`;
      }
    }
  }
  if (format === 'date') {
    return String(val).slice(0, 10);
  }
  if (format === 'datetime') {
    return formatShortDate(String(val));
  }
  return String(val);
}

export function resolveCellTone(val: unknown, rule?: ToneRuleSpec): ViewTone | null {
  if (!rule) return null;
  const dec = parseExactDecimal(val);
  if (!dec) return null;
  if (rule.lt !== undefined) {
    const ltDec = parseExactDecimal(rule.lt);
    if (ltDec && compareExactDecimals(dec, ltDec) < 0) {
      return rule.tone ?? 'emerald';
    }
  }
  if (rule.gt !== undefined) {
    const gtDec = parseExactDecimal(rule.gt);
    if (gtDec && compareExactDecimals(dec, gtDec) > 0) {
      return rule.tone_hi ?? 'rose';
    }
  }
  return null;
}

export function interpolatePrompt(template: string, row: Record<string, unknown>): string {
  return template.replace(/\{\{(\w+)\}\}/g, (_, key: string) => {
    const raw = row[key];
    return raw === null || raw === undefined ? 'N/A' : String(raw);
  });
}

export function compareCells(a: unknown, b: unknown, dir: 'asc' | 'desc'): number {
  const aNull = a === null || a === undefined;
  const bNull = b === null || b === undefined;
  if (aNull && bNull) return 0;
  if (aNull) return 1;
  if (bNull) return -1;
  const mult = dir === 'asc' ? 1 : -1;
  if (typeof a === 'number' && typeof b === 'number' && Number.isFinite(a) && Number.isFinite(b)) {
    const diff = a - b;
    return (Number.isFinite(diff) ? diff : a < b ? -1 : a > b ? 1 : 0) * mult;
  }
  const da = parseExactDecimal(a);
  const db = parseExactDecimal(b);
  if (da && db) {
    return compareExactDecimals(da, db) * mult;
  }
  if (da) return -1 * mult;
  if (db) return 1 * mult;
  return String(a).localeCompare(String(b)) * mult;
}

export function filterViewTableRows(
  rows: Record<string, unknown>[],
  blockId: string,
  filters: TableFilterSpec[],
  filterValues: Record<string, string>
): Record<string, unknown>[] {
  return rows.filter((row) => {
    for (const flt of filters) {
      const fKey = `${blockId}:${flt.column}:${flt.kind}`;
      const rawVal = filterValues[fKey] ?? '';
      if (flt.kind === 'search') {
        const needle = rawVal.trim().toLowerCase();
        if (!needle) continue;
        const cols = [flt.column, ...(flt.also_columns ?? [])];
        const hit = cols.some((c) =>
          String(row[c] ?? '')
            .toLowerCase()
            .includes(needle)
        );
        if (!hit) return false;
      } else {
        if (!rawVal) continue;
        if (String(row[flt.column] ?? '') !== rawVal) {
          return false;
        }
      }
    }
    return true;
  });
}

export function sortViewTableRows(
  rows: Record<string, unknown>[],
  activeSort?: { column: string; dir: 'asc' | 'desc' }
): Record<string, unknown>[] {
  if (!activeSort) return rows;
  return [...rows].sort((a, b) =>
    compareCells(a[activeSort.column], b[activeSort.column], activeSort.dir)
  );
}

export function collectDistinctColumnValues(
  rows: Record<string, unknown>[],
  column: string
): string[] {
  return Array.from(
    new Set(
      rows
        .map((r) => r[column])
        .filter((v) => v !== null && v !== undefined && String(v) !== '')
        .map(String)
    )
  );
}
