import { CLI_BIN } from '../branding';
import { useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  Archive,
  ArrowUpDown,
  BarChart3,
  Brain,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Clock,
  Copy,
  FileText,
  Folder,
  FolderOpen,
  FolderTree,
  Search,
  X,
} from 'lucide-react';
import { api, formatShortDate, formatUpdatedMeta } from '../lib/api';
import {
  buildViewCategoryTree,
  effectiveViewCategory,
  sortViewsRecent,
  type ViewCategoryNode,
} from '../lib/viewTree';
import type {
  TableColumnSpec,
  TableFilterSpec,
  ToneRuleSpec,
  ViewBlockSpec,
  ViewSnapshot,
  ViewSummary,
  ViewTone,
  WorkstreamRef,
} from '../types';
import { LiveChartView } from './LiveChartView';
import { MarkdownView } from './MarkdownView';

const TONE_BADGE_CLASSES: Record<ViewTone, string> = {
  slate: 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)] border-[var(--border-hairline)]',
  indigo: 'bg-indigo-500/12 text-indigo-700 dark:text-indigo-300 border-indigo-500/25',
  emerald: 'bg-emerald-500/12 text-emerald-700 dark:text-emerald-300 border-emerald-500/25',
  amber: 'bg-amber-500/15 text-amber-800 dark:text-amber-300 border-amber-500/25',
  rose: 'bg-rose-500/12 text-rose-700 dark:text-rose-300 border-rose-500/25',
};

const TONE_TEXT_CLASSES: Record<ViewTone, string> = {
  slate: 'text-[var(--ink-primary)]',
  indigo: 'text-indigo-600 dark:text-indigo-400 font-semibold',
  emerald: 'text-emerald-600 dark:text-emerald-400 font-semibold',
  amber: 'text-amber-600 dark:text-amber-400 font-semibold',
  rose: 'text-rose-600 dark:text-rose-400 font-semibold',
};

export function copyTextWithFallback(text: string): void {
  if (navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
    void navigator.clipboard.writeText(text);
    return;
  }
  const textarea = document.createElement('textarea');
  textarea.value = text;
  textarea.setAttribute('readonly', '');
  textarea.style.position = 'fixed';
  textarea.style.opacity = '0';
  document.body.appendChild(textarea);
  textarea.select();
  document.execCommand('copy');
  document.body.removeChild(textarea);
}

export function computeRowKey(row: Record<string, unknown>, rowKeyCols: string[]): string {
  return JSON.stringify(rowKeyCols.map((c) => row[c] ?? null));
}

export function formatCellValue(val: unknown, format?: string): string {
  if (val === null || val === undefined) return '—';
  if (typeof val === 'number') {
    if (format && format.startsWith('number:')) {
      const prec = Number(format.slice(7));
      return val.toFixed(prec);
    }
    if (format && format.startsWith('percent:')) {
      const prec = Number(format.slice(8));
      return `${(val * 100).toFixed(prec)}%`;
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
  if (!rule || typeof val !== 'number') return null;
  if (rule.lt !== undefined && val < rule.lt) {
    return rule.tone ?? 'emerald';
  }
  if (rule.gt !== undefined && val > rule.gt) {
    return rule.tone_hi ?? 'rose';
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
  if (typeof a === 'number' && typeof b === 'number') {
    return (a - b) * mult;
  }
  return String(a).localeCompare(String(b)) * mult;
}

interface DynamicViewCanvasProps {
  targetUri: string;
  workstreamSlug?: string;
  refreshTick: number;
  onOpenMemory: (key: string) => void;
  onArchived?: () => void;
}

export function DynamicViewCanvas({
  targetUri,
  workstreamSlug,
  refreshTick,
  onOpenMemory,
  onArchived,
}: DynamicViewCanvasProps) {
  const [snapshot, setSnapshot] = useState<ViewSnapshot | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [selectedRowState, setSelectedRowState] = useState<{
    query: string;
    keyCols: string[];
    key: string;
  } | null>(null);
  const [filterValues, setFilterValues] = useState<Record<string, string>>({});
  const [sortOverride, setSortOverride] = useState<{
    blockId: string;
    column: string;
    dir: 'asc' | 'desc';
  } | null>(null);
  const [drawerRef, setDrawerRef] = useState<WorkstreamRef | null>(null);
  const [copiedIdx, setCopiedIdx] = useState<number | null>(null);
  const [collapsedTables, setCollapsedTables] = useState<Record<string, boolean>>({});

  // Reset interactive UI state ONLY on explicit targetUri switch, NEVER on SSE `refreshTick`
  useEffect(() => {
    setSnapshot(null);
    setSelectedRowState(null);
    setFilterValues({});
    setSortOverride(null);
    setDrawerRef(null);
    setCopiedIdx(null);
    setCollapsedTables({});
    setError(null);
  }, [targetUri]);

  // Background SSE revalidation refreshes ViewSnapshot without clearing open drawer/filters/sort
  useEffect(() => {
    let cancelled = false;
    api
      .runView(targetUri, workstreamSlug)
      .then((snap) => {
        if (cancelled) return;
        setSnapshot(snap);
        setError(null);
      })
      .catch((e: unknown) => {
        if (cancelled) return;
        setError(e instanceof Error ? e.message : String(e));
      });
    return () => {
      cancelled = true;
    };
  }, [targetUri, workstreamSlug, refreshTick]);

  const drawerSpec = snapshot?.spec.detail_drawer;

  const selectedRow = useMemo(() => {
    if (!snapshot || !drawerSpec || !selectedRowState) return null;
    const rows = snapshot.queries[selectedRowState.query]?.rows ?? [];
    return (
      rows.find((r) => computeRowKey(r, selectedRowState.keyCols) === selectedRowState.key) ?? null
    );
  }, [snapshot, drawerSpec, selectedRowState]);

  const linkedWsSlug =
    selectedRow && drawerSpec?.ref_link
      ? String(selectedRow[drawerSpec.ref_link.workstream_column] ?? '').trim()
      : '';
  const linkedRefId =
    selectedRow && drawerSpec?.ref_link
      ? String(selectedRow[drawerSpec.ref_link.ref_id_column] ?? '').trim()
      : '';
  const activeMemoryKey =
    selectedRow && drawerSpec?.memory_key_column
      ? String(selectedRow[drawerSpec.memory_key_column] ?? '').trim()
      : '';

  useEffect(() => {
    if (!linkedWsSlug || !linkedRefId) {
      setDrawerRef(null);
      return;
    }
    let cancelled = false;
    api
      .getWorkstreamRef(linkedWsSlug, linkedRefId)
      .then((res) => {
        if (!cancelled) setDrawerRef(res.ref);
      })
      .catch(() => {
        if (!cancelled) setDrawerRef(null);
      });
    return () => {
      cancelled = true;
    };
  }, [linkedWsSlug, linkedRefId, refreshTick]);

  const handleArchiveBroken = async (uri: string) => {
    await api.archiveBrokenView(uri);
    onArchived?.();
  };

  if (error) {
    return (
      <div className="p-6">
        <div className="rounded-2xl border border-rose-500/35 bg-rose-500/8 p-4 text-xs text-rose-700 dark:text-rose-300">
          <div className="font-semibold">Failed to evaluate view ({targetUri})</div>
          <div className="mt-1 font-mono-code">{error}</div>
        </div>
      </div>
    );
  }

  if (!snapshot) {
    return (
      <div className="flex h-full items-center justify-center p-8 text-xs text-[var(--ink-muted)]">
        Evaluating view snapshot…
      </div>
    );
  }

  const renderDataTable = (block: Extract<ViewBlockSpec, { type: 'data_table' }>) => {
    const qsnap = snapshot.queries[block.query];
    if (!qsnap) return null;
    const filters: TableFilterSpec[] = block.filters ?? [];
    const activeSort =
      sortOverride && sortOverride.blockId === block.id ? sortOverride : block.default_sort;

    const filteredRows = qsnap.rows.filter((row) => {
      for (const flt of filters) {
        const fKey = `${block.id}:${flt.column}:${flt.kind}`;
        const fVal = (filterValues[fKey] ?? '').trim();
        if (!fVal) continue;
        if (flt.kind === 'search') {
          const needle = fVal.toLowerCase();
          const cols = [flt.column, ...(flt.also_columns ?? [])];
          const hit = cols.some((c) =>
            String(row[c] ?? '')
              .toLowerCase()
              .includes(needle)
          );
          if (!hit) return false;
        } else if (String(row[flt.column] ?? '') !== fVal) {
          return false;
        }
      }
      return true;
    });

    const sortedRows = activeSort
      ? [...filteredRows].sort((a, b) =>
          compareCells(a[activeSort.column], b[activeSort.column], activeSort.dir)
        )
      : filteredRows;

    const toggleSort = (colKey: string) => {
      if (activeSort && activeSort.column === colKey) {
        setSortOverride({
          blockId: block.id,
          column: colKey,
          dir: activeSort.dir === 'asc' ? 'desc' : 'asc',
        });
      } else {
        setSortOverride({ blockId: block.id, column: colKey, dir: 'asc' });
      }
    };

    const isCollapsed = collapsedTables[block.id] ?? Boolean(block.default_collapsed);
    const toggleCollapsed = () => {
      setCollapsedTables((prev) => ({ ...prev, [block.id]: !isCollapsed }));
    };
    const rowBadge =
      sortedRows.length !== qsnap.rows.length
        ? `${sortedRows.length}/${qsnap.rows.length} rows`
        : `${qsnap.rows.length} rows`;

    return (
      <div
        key={block.id}
        className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] overflow-hidden"
      >
        <div
          className={`flex flex-wrap items-center justify-between gap-2 px-4 py-3 ${
            isCollapsed ? '' : 'border-b border-[var(--border-hairline)]'
          }`}
        >
          <button
            type="button"
            aria-expanded={!isCollapsed}
            onClick={toggleCollapsed}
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
            <div className="flex flex-wrap items-center gap-2">
              {filters.map((flt) => {
                const fKey = `${block.id}:${flt.column}:${flt.kind}`;
                const cur = filterValues[fKey] ?? '';
                const distinct = Array.from(
                  new Set(
                    qsnap.rows
                      .map((r) => r[flt.column])
                      .filter((v) => v !== null && v !== undefined && String(v) !== '')
                      .map(String)
                  )
                );
                if (flt.kind === 'search') {
                  return (
                    <div key={fKey} className="relative">
                      <Search className="pointer-events-none absolute left-2 top-1.5 h-3.5 w-3.5 text-[var(--ink-muted)]" />
                      <input
                        aria-label={flt.label || `Search ${flt.column}`}
                        value={cur}
                        onChange={(e) =>
                          setFilterValues((prev) => ({ ...prev, [fKey]: e.target.value }))
                        }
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
                      onChange={(e) =>
                        setFilterValues((prev) => ({ ...prev, [fKey]: e.target.value }))
                      }
                      className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs"
                    >
                      <option value="">{flt.label || flt.column}: All</option>
                      {distinct.map((opt) => (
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
                      onClick={() => setFilterValues((prev) => ({ ...prev, [fKey]: '' }))}
                      className={`rounded-full px-2.5 py-0.5 text-[11px] font-medium transition ${
                        cur === ''
                          ? 'bg-indigo-600 text-white'
                          : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)]'
                      }`}
                    >
                      All
                    </button>
                    {distinct.map((opt) => (
                      <button
                        key={opt}
                        onClick={() => setFilterValues((prev) => ({ ...prev, [fKey]: opt }))}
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
          )}
        </div>

        {!isCollapsed && (
          <>
            <div className="overflow-x-auto">
          <table className="w-full border-collapse text-left text-xs">
            <thead>
              <tr className="border-b border-[var(--border-hairline)] bg-[var(--bg-canvas)] text-[11px] uppercase tracking-wider text-[var(--ink-muted)]">
                {block.columns.map((col: TableColumnSpec) => {
                  const alignCls =
                    col.align === 'right'
                      ? 'text-right'
                      : col.align === 'center'
                        ? 'text-center'
                        : 'text-left';
                  return (
                    <th key={col.key} className={`px-3.5 py-2.5 font-semibold ${alignCls}`}>
                      <button
                        onClick={() => toggleSort(col.key)}
                        className="inline-flex items-center gap-1 hover:text-[var(--ink-primary)]"
                      >
                        <span>{col.label}</span>
                        <ArrowUpDown className="h-3 w-3 opacity-60" />
                      </button>
                    </th>
                  );
                })}
              </tr>
            </thead>
            <tbody className="divide-y divide-[var(--border-hairline)]">
              {sortedRows.map((row) => {
                const rKey = computeRowKey(row, block.row_key);
                const isSelected =
                  selectedRowState?.query === block.query && selectedRowState.key === rKey;
                return (
                  <tr
                    key={rKey}
                    onClick={() =>
                      setSelectedRowState({
                        query: block.query,
                        keyCols: block.row_key,
                        key: rKey,
                      })
                    }
                    className={`cursor-pointer transition ${
                      isSelected ? 'bg-indigo-500/10' : 'hover:bg-[var(--bg-canvas)]'
                    }`}
                  >
                    {block.columns.map((col: TableColumnSpec) => {
                      const raw = row[col.key];
                      const alignCls =
                        col.align === 'right'
                          ? 'text-right'
                          : col.align === 'center'
                            ? 'text-center'
                            : 'text-left';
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
                          <td key={col.key} className={`px-3.5 py-2.5 ${alignCls}`}>
                            <span
                              className={`inline-flex rounded-full border px-2 py-0.5 text-[11px] font-medium ${TONE_BADGE_CLASSES[badgeTone]}`}
                            >
                              {badgeLabel}
                            </span>
                          </td>
                        );
                      }

                      return (
                        <td
                          key={col.key}
                          className={`px-3.5 py-2.5 ${alignCls} ${monoCls} ${toneCls}`}
                        >
                          {formatCellValue(raw, col.format)}
                        </td>
                      );
                    })}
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
  };

  const updatedMeta = formatUpdatedMeta(snapshot.updated_at || snapshot.generated_at);

  return (
    <div className="relative flex h-full overflow-hidden">
      <div className="flex-1 space-y-4 overflow-y-auto p-5">
        {/* Snapshot Header */}
        <div className="flex flex-wrap items-start justify-between gap-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
          <div className="space-y-1">
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="text-base font-bold tracking-tight">{snapshot.title}</h2>
              <span className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[11px] text-[var(--ink-muted)]">
                v{snapshot.version}
              </span>
              {snapshot.passed ? (
                <span
                  className={`inline-flex items-center gap-1 rounded-full border px-2.5 py-0.5 text-[11px] font-medium ${
                    snapshot.warn_failures > 0
                      ? TONE_BADGE_CLASSES.amber
                      : TONE_BADGE_CLASSES.emerald
                  }`}
                >
                  <CheckCircle2 className="h-3 w-3" />
                  {snapshot.warn_failures > 0
                    ? `${snapshot.warn_failures} Warning(s)`
                    : 'All Checks Green'}
                </span>
              ) : (
                <span
                  className={`inline-flex items-center gap-1 rounded-full border px-2.5 py-0.5 text-[11px] font-medium ${TONE_BADGE_CLASSES.rose}`}
                >
                  <AlertTriangle className="h-3 w-3" />
                  {snapshot.error_failures} Error Failure(s)
                </span>
              )}
              <span
                title={updatedMeta.exact}
                className="inline-flex items-center gap-1 rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] font-medium text-[var(--ink-muted)]"
              >
                <Clock className="h-3 w-3 shrink-0" />
                {updatedMeta.full}
              </span>
            </div>
            {snapshot.description && (
              <p className="text-xs text-[var(--ink-secondary)]">{snapshot.description}</p>
            )}
            <div className="flex flex-wrap items-center gap-1.5 pt-0.5 text-[10px] text-[var(--ink-muted)]">
              <span className="font-mono-code">{snapshot.uri}</span>
              {snapshot.spec.category && (
                <span className="rounded bg-indigo-500/10 px-1.5 py-0.5 font-medium text-indigo-700 dark:text-indigo-300 border border-indigo-500/20">
                  {snapshot.spec.category.replace(/\//g, ' / ')}
                </span>
              )}
              {Object.entries(snapshot.input_versions).map(([alias, ver]) => (
                <span
                  key={alias}
                  className="font-mono-code rounded bg-[var(--bg-canvas)] px-1.5 py-0.5 border border-[var(--border-hairline)]"
                >
                  {alias}@{ver}
                </span>
              ))}
            </div>
          </div>

          {!snapshot.passed && (
            <button
              onClick={() => void handleArchiveBroken(snapshot.uri)}
              className="inline-flex items-center gap-1.5 rounded-xl border border-rose-500/35 bg-rose-500/12 px-3 py-1.5 text-xs font-semibold text-rose-700 dark:text-rose-300 hover:bg-rose-500/20"
            >
              <Archive className="h-3.5 w-3.5" />
              Archive Broken View
            </button>
          )}
        </div>

        {/* Declarative Blocks (Responsive 2-Col Desktop Grid via optional block.span: 1 | 2) */}
        <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
          {snapshot.spec.blocks.map((block) => {
            const spanCls = block.span === 1 ? 'lg:col-span-1 min-w-0' : 'lg:col-span-2 min-w-0';

            if (block.type === 'assertion_banner') {
              const qsnap = snapshot.queries[block.query];
              if (!qsnap) return null;
              return (
                <div
                  key={block.id}
                  className={`${spanCls} rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 space-y-2`}
                >
                  <div className="text-xs font-semibold">
                    {block.title || 'Data & Invariant Health'}
                  </div>
                  <div className="grid gap-1.5 sm:grid-cols-2">
                    {qsnap.assertions.map((a) => {
                      const tone: ViewTone = a.passed
                        ? 'emerald'
                        : a.severity === 'warn'
                          ? 'amber'
                          : 'rose';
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
                            {a.description && (
                              <div className="text-[11px] opacity-95">{a.description}</div>
                            )}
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

            if (block.type === 'kpi_strip') {
              const kpis = snapshot.block_kpis[block.id] ?? [];
              return (
                <div key={block.id} className={`${spanCls} grid grid-cols-2 gap-3 sm:grid-cols-4`}>
                  {kpis.map((kpi, idx) => {
                    const tone = kpi.tone ?? 'slate';
                    return (
                      <div
                        key={`${kpi.label}-${idx}`}
                        className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-3.5"
                      >
                        <div className="text-[11px] font-medium text-[var(--ink-muted)]">
                          {kpi.label}
                        </div>
                        <div className={`mt-1 font-mono-code text-xl font-bold ${TONE_TEXT_CLASSES[tone]}`}>
                          {formatCellValue(kpi.value, kpi.format)}
                        </div>
                      </div>
                    );
                  })}
                </div>
              );
            }

            if (block.type === 'data_table') {
              const rendered = renderDataTable(block);
              if (!rendered) return null;
              return (
                <div key={block.id} className={spanCls}>
                  {rendered}
                </div>
              );
            }

            const qsnap = snapshot.queries[block.query];
            if (!qsnap) return null;
            return (
              <div key={`${targetUri}:${block.id}`} className={spanCls}>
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
                    block.ref_lines_query
                      ? snapshot.queries[block.ref_lines_query.query]?.rows
                      : undefined
                  }
                  regions={block.regions}
                  regionsQuery={block.regions_query}
                  regionRows={
                    block.regions_query
                      ? snapshot.queries[block.regions_query.query]?.rows
                      : undefined
                  }
                  subPane={block.sub_pane}
                  marginalY={block.marginal_y}
                  marginalRows={
                    block.marginal_y ? snapshot.queries[block.marginal_y.query]?.rows : undefined
                  }
                />
              </div>
            );
          })}
        </div>
      </div>

      {/* Null-Safe Detail Drawer */}
      {drawerSpec && selectedRow && (
        <aside
          aria-label="Row detail drawer"
          className="fixed inset-0 z-40 flex w-full flex-col bg-[var(--bg-surface)] shadow-xl md:static md:inset-auto md:z-auto md:w-96 md:shrink-0 md:border-l md:border-[var(--border-hairline)]"
        >
          <div className="flex items-start justify-between gap-2 border-b border-[var(--border-hairline)] p-4">
            <div className="min-w-0">
              <div className="truncate text-sm font-bold">
                {formatCellValue(selectedRow[drawerSpec.title_column])}
              </div>
              {drawerSpec.subtitle_column && (
                <div className="font-mono-code text-xs text-[var(--ink-muted)]">
                  {formatCellValue(selectedRow[drawerSpec.subtitle_column])}
                </div>
              )}
            </div>
            <button
              aria-label="Close detail drawer"
              onClick={() => setSelectedRowState(null)}
              className="rounded-lg p-1 text-[var(--ink-muted)] hover:bg-[var(--bg-subtle)]"
            >
              <X className="h-4 w-4" />
            </button>
          </div>

          <div className="flex-1 space-y-4 overflow-y-auto p-4 text-xs">
            {/* Row Actions (`copy_prompt` + Memory Graph bridge) */}
            <div className="flex flex-wrap gap-2">
              {activeMemoryKey !== '' && (
                <button
                  onClick={() => onOpenMemory(activeMemoryKey)}
                  className="inline-flex items-center gap-1.5 rounded-xl border border-indigo-500/35 bg-indigo-500/12 px-3 py-1.5 text-xs font-medium text-indigo-700 dark:text-indigo-300"
                >
                  <Brain className="h-3.5 w-3.5" />
                  Inspect Memory
                </button>
              )}

              {(drawerSpec.actions ?? []).map((act, idx) => {
                const matches = !act.when || selectedRow[act.when.column] === act.when.eq;
                if (!matches) return null;
                return (
                  <button
                    key={`${act.label}-${idx}`}
                    onClick={() => {
                      const prompt = interpolatePrompt(act.template, selectedRow);
                      copyTextWithFallback(prompt);
                      setCopiedIdx(idx);
                    }}
                    className="inline-flex items-center gap-1.5 rounded-xl bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-indigo-500"
                  >
                    <Copy className="h-3.5 w-3.5" />
                    {copiedIdx === idx ? 'Copied!' : act.label}
                  </button>
                );
              })}
            </div>

            {/* Key-Value Row Fields */}
            <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3 space-y-1.5">
              {Object.entries(selectedRow).map(([k, v]) => (
                <div key={k} className="flex items-center justify-between gap-3">
                  <span className="font-mono-code text-[11px] text-[var(--ink-muted)]">{k}</span>
                  <span className="font-mono-code truncate font-medium">
                    {formatCellValue(v)}
                  </span>
                </div>
              ))}
            </div>

            {/* Linked Workstream Reference Markdown */}
            {drawerSpec.ref_link && (
              <div className="space-y-2">
                <div className="flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
                  <FileText className="h-3.5 w-3.5" />
                  Linked Reference Document
                </div>
                {drawerRef ? (
                  <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3.5">
                    <div className="mb-2 font-mono-code text-xs font-semibold">
                      {drawerRef.name}
                    </div>
                    <MarkdownView content={drawerRef.content_md} parseFrontmatter />
                  </div>
                ) : (
                  <div className="rounded-xl border border-dashed border-[var(--border-hairline)] p-3 text-[11px] text-[var(--ink-muted)]">
                    No linked reference document for this row.
                  </div>
                )}
              </div>
            )}
          </div>
        </aside>
      )}
    </div>
  );
}

interface DynamicViewProps {
  initialViewUri?: string | null;
  refreshTick: number;
  onSelectView?: (uri: string) => void;
  onOpenMemory: (key: string) => void;
}

export function DynamicView({
  initialViewUri,
  refreshTick,
  onSelectView,
  onOpenMemory,
}: DynamicViewProps) {
  const onSelectRef = useRef(onSelectView);
  onSelectRef.current = onSelectView;
  const [views, setViews] = useState<ViewSummary[]>([]);
  const [search, setSearch] = useState('');
  const [viewMode, setViewMode] = useState<'recent' | 'categories'>('recent');
  const [mountFilter, setMountFilter] = useState<'all' | 'nav' | 'ws'>('all');
  const [collapsedPaths, setCollapsedPaths] = useState<Set<string>>(() => new Set());
  const [selectedUri, setSelectedUri] = useState<string | null>(initialViewUri ?? null);
  const [mobileShowViews, setMobileShowViews] = useState(false);

  const loadViews = async () => {
    const res = await api.listViews({ scope: 'all' });
    const sorted = sortViewsRecent(res.items);
    setViews(sorted);
    setSelectedUri((prev) => {
      if (prev && sorted.some((v) => v.uri === prev)) return prev;
      return sorted[0]?.uri ?? null;
    });
  };

  useEffect(() => {
    void loadViews();
  }, [refreshTick]);

  useEffect(() => {
    if (initialViewUri) {
      setSelectedUri(initialViewUri);
    }
  }, [initialViewUri]);

  useEffect(() => {
    if (selectedUri) {
      onSelectRef.current?.(selectedUri);
    }
  }, [selectedUri]);

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    return views.filter((v) => {
      if (mountFilter !== 'all' && v.mount !== mountFilter) return false;
      if (!q) return true;
      const hay = `${v.title} ${v.shorthand} ${v.uri} ${effectiveViewCategory(v)} ${v.workstream_slug ?? ''}`.toLowerCase();
      return hay.includes(q);
    });
  }, [views, search, mountFilter]);

  const categoryTree = useMemo(() => buildViewCategoryTree(filtered), [filtered]);
  const navCount = useMemo(() => views.filter((v) => v.mount === 'nav').length, [views]);
  const wsCount = views.length - navCount;

  const toggleFolder = (path: string) => {
    setCollapsedPaths((prev) => {
      const next = new Set(prev);
      if (next.has(path)) next.delete(path);
      else next.add(path);
      return next;
    });
  };

  const renderViewCard = (v: ViewSummary, hideCategoryPill: boolean) => {
    const active = v.uri === selectedUri;
    const dotCls =
      v.health_status === 'passed'
        ? 'bg-emerald-500'
        : v.health_status === 'failed'
          ? 'bg-rose-500'
          : 'bg-slate-400';
    const cat = effectiveViewCategory(v);
    return (
      <button
        key={v.id}
        type="button"
        onClick={() => {
          setSelectedUri(v.uri);
          setMobileShowViews(false);
        }}
        className={`w-full rounded-xl p-2.5 text-left transition ${
          active
            ? 'border border-indigo-500/35 bg-indigo-500/12'
            : 'border border-transparent hover:bg-[var(--bg-canvas)]'
        }`}
      >
        <div className="flex items-center justify-between gap-2">
          <span className="truncate text-xs font-semibold">{v.title}</span>
          <span className={`h-2 w-2 shrink-0 rounded-full ${dotCls}`} />
        </div>
        {(!hideCategoryPill || v.mount === 'ws') && (
          <div className="mt-1 flex flex-wrap items-center gap-1">
            {v.mount === 'ws' && (
              <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[9px] font-semibold uppercase tracking-wide text-amber-800 dark:text-amber-300">
                WS
              </span>
            )}
            {!hideCategoryPill && (
              <span className="truncate rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--ink-secondary)]">
                {cat.replace(/\//g, ' / ')}
              </span>
            )}
          </div>
        )}
        <div className="mt-1 flex items-center justify-between gap-2 font-mono-code text-[10px] text-[var(--ink-muted)]">
          <span className="truncate">
            {v.shorthand} · v{v.version}
          </span>
          <span
            title={formatUpdatedMeta(v.updated_at).full}
            className="shrink-0"
          >
            Updated {formatUpdatedMeta(v.updated_at).short}
          </span>
        </div>
      </button>
    );
  };

  const renderCategoryNode = (node: ViewCategoryNode, depth: number) => {
    const collapsed = collapsedPaths.has(node.path);
    return (
      <div key={node.path} className="space-y-0.5">
        <button
          type="button"
          onClick={() => toggleFolder(node.path)}
          aria-expanded={!collapsed}
          style={{ paddingLeft: `${depth * 12 + 8}px` }}
          className="flex w-full items-center justify-between gap-1.5 rounded-lg py-1.5 pr-2 text-left text-xs font-medium text-[var(--ink-secondary)] transition hover:bg-[var(--bg-canvas)] hover:text-[var(--ink-primary)]"
        >
          <span className="flex min-w-0 items-center gap-1.5">
            {collapsed ? (
              <ChevronRight className="h-3.5 w-3.5 shrink-0 text-[var(--ink-muted)]" />
            ) : (
              <ChevronDown className="h-3.5 w-3.5 shrink-0 text-[var(--ink-muted)]" />
            )}
            {collapsed ? (
              <Folder className="h-3.5 w-3.5 shrink-0 text-indigo-500/80" />
            ) : (
              <FolderOpen className="h-3.5 w-3.5 shrink-0 text-indigo-500" />
            )}
            <span className="truncate">{node.name}</span>
          </span>
          <span className="shrink-0 rounded-full bg-[var(--bg-subtle)] px-1.5 py-0.5 font-mono-code text-[10px] text-[var(--ink-muted)]">
            {node.totalCount}
          </span>
        </button>
        {!collapsed && (
          <div className="space-y-0.5">
            {node.children.map((child) => renderCategoryNode(child, depth + 1))}
            {node.views.length > 0 && (
              <div style={{ paddingLeft: `${(depth + 1) * 12}px` }} className="space-y-1">
                {node.views.map((v) => renderViewCard(v, true))}
              </div>
            )}
          </div>
        )}
      </div>
    );
  };

  if (views.length === 0) {
    return (
      <div className="flex h-full items-center justify-center p-8">
        <div className="max-w-lg space-y-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-6 text-center">
          <div className="mx-auto flex h-10 w-10 items-center justify-center rounded-xl bg-indigo-500/12 text-indigo-600 dark:text-indigo-400">
            <BarChart3 className="h-5 w-5" />
          </div>
          <h2 className="text-sm font-bold">No Dynamic Views Yet</h2>
          <p className="text-xs leading-relaxed text-[var(--ink-secondary)]">
            Generate and publish assertion-guarded views over{' '}
            <code className="font-mono-code">{CLI_BIN} data</code> tables via{' '}
            <code className="font-mono-code">{CLI_BIN} view scaffold @ws/&lt;name&gt; --mount ws</code> and{' '}
            <code className="font-mono-code">{CLI_BIN} view put --category &quot;Domain/Topic&quot;</code>.
          </p>
        </div>
      </div>
    );
  }

  return (
    <div className="flex h-full overflow-hidden">
      <aside
        className={`${
          mobileShowViews ? 'flex' : 'hidden md:flex'
        } w-full shrink-0 flex-col border-r border-[var(--border-hairline)] bg-[var(--bg-surface)] md:w-72`}
      >
        <div className="space-y-2 border-b border-[var(--border-hairline)] p-3">
          <div className="flex items-center justify-between gap-2">
            <div className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
              Views ({filtered.length})
            </div>
            <div
              role="group"
              aria-label="View list organization"
              className="inline-flex items-center rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-[10px] font-medium"
            >
              <button
                type="button"
                aria-pressed={viewMode === 'recent'}
                onClick={() => setViewMode('recent')}
                className={`inline-flex items-center gap-1 rounded-md px-2 py-0.5 transition ${
                  viewMode === 'recent'
                    ? 'bg-indigo-500/15 text-indigo-700 dark:text-indigo-300'
                    : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                }`}
              >
                <Clock className="h-3 w-3" />
                Recent
              </button>
              <button
                type="button"
                aria-label="Smart Categories"
                aria-pressed={viewMode === 'categories'}
                onClick={() => setViewMode('categories')}
                className={`inline-flex items-center gap-1 rounded-md px-2 py-0.5 transition ${
                  viewMode === 'categories'
                    ? 'bg-indigo-500/15 text-indigo-700 dark:text-indigo-300'
                    : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                }`}
              >
                <FolderTree className="h-3 w-3" />
                Categories
              </button>
            </div>
          </div>

          <div className="relative">
            <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
            <input
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Filter views or categories…"
              className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-2.5 text-xs"
            />
          </div>

          <div className="flex items-center gap-1 text-[10px]">
            {(
              [
                ['all', `All (${views.length})`],
                ['nav', `Nav (${navCount})`],
                ['ws', `WS (${wsCount})`],
              ] as const
            ).map(([key, label]) => (
              <button
                key={key}
                type="button"
                aria-pressed={mountFilter === key}
                onClick={() => setMountFilter(key)}
                className={`rounded-md px-2 py-0.5 font-medium transition ${
                  mountFilter === key
                    ? 'bg-[var(--ink-primary)] text-[var(--bg-canvas)]'
                    : 'bg-[var(--bg-canvas)] text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
                }`}
              >
                {label}
              </button>
            ))}
          </div>
        </div>

        <div className="flex-1 space-y-1 overflow-y-auto p-2">
          {filtered.length === 0 ? (
            <div className="px-2 py-6 text-center text-xs text-[var(--ink-muted)]">
              No views match the current filter.
            </div>
          ) : viewMode === 'recent' ? (
            filtered.map((v) => renderViewCard(v, false))
          ) : (
            categoryTree.map((node) => renderCategoryNode(node, 0))
          )}
        </div>
      </aside>

      <div
        className={`${
          mobileShowViews ? 'hidden md:flex' : 'flex'
        } min-w-0 flex-1 flex-col overflow-hidden`}
      >
        <div className="border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3.5 py-2 md:hidden">
          <button
            type="button"
            aria-label="Browse all views"
            onClick={() => setMobileShowViews(true)}
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs font-medium text-[var(--ink-secondary)]"
          >
            ← All Views ({filtered.length})
          </button>
        </div>
        <div className="min-w-0 flex-1 overflow-hidden">
          {selectedUri && (
            <DynamicViewCanvas
              targetUri={selectedUri}
              refreshTick={refreshTick}
              onOpenMemory={onOpenMemory}
              onArchived={() => void loadViews()}
            />
          )}
        </div>
      </div>
    </div>
  );
}
