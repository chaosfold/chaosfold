import { Archive, ArrowUpRight, Check, Copy, Search } from 'lucide-react';
import { formatShortDate } from '../../lib/api';
import { useGuardedCopy } from '../useGuardedCopy';
import type { LearningRecord } from '../../types';
import { HighlightedText } from '../markdown/HighlightedText';
import {
  DREAM_COMMAND,
  LearningsDreamBanner,
  LearningsZeroStateCard,
} from './LearningsBanners';

const PRIMARY_STATUS_FILTERS = ['all', 'inbox', 'promoted', 'archived'] as const;
const LEGACY_STATUS_FILTERS = ['new', 'curated'] as const;

function buildLearningAgentPrompt(l: LearningRecord): string {
  const ref = l.external_dl_id || l.id;
  const targetHint =
    l.suggested_targets.length > 0 ? ` (suggested targets: ${l.suggested_targets.join(', ')})` : '';
  return `Review Chaosfold learning ${ref}: "${l.summary || ref}"${targetHint} and distill it into the right Memory Graph node or run ${DREAM_COMMAND}.`;
}

interface LearningCardProps {
  learning: LearningRecord;
  isOpen: boolean;
  isSelected: boolean;
  busy?: boolean;
  copying?: boolean;
  copied?: boolean;
  highlightQuery?: string | null;
  onToggleSelect: (id: string) => void;
  onToggleOpen: (id: string) => void;
  onOpenMemory: (key: string) => void;
  onCopyForAgent: (item: LearningRecord) => void;
  onArchive: (item: LearningRecord) => void;
}

function LearningCard({
  learning: l,
  isOpen,
  isSelected,
  busy = false,
  copying = false,
  copied = false,
  highlightQuery = null,
  onToggleSelect,
  onToggleOpen,
  onOpenMemory,
  onCopyForAgent,
  onArchive,
}: LearningCardProps) {
  return (
    <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 text-xs">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="flex flex-wrap items-center gap-1.5">
          {l.status !== 'archived' && (
            <input
              type="checkbox"
              aria-label={`Select ${l.external_dl_id || l.id}`}
              checked={isSelected}
              onChange={() => onToggleSelect(l.id)}
              className="h-3.5 w-3.5 rounded border-[var(--border-hairline)] accent-indigo-600"
            />
          )}
          <span className="font-mono-code rounded bg-[var(--bg-subtle)] px-2 py-0.5 text-[11px] text-[var(--ink-secondary)]">
            {l.external_dl_id || l.id}
          </span>
          <span className="rounded-full bg-amber-500/15 px-2 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300">
            {l.learning_type}
          </span>
          <span
            className={`rounded-full px-2 py-0.5 text-[10px] font-medium ${
              l.status === 'promoted' || l.status === 'curated'
                ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)]'
            }`}
          >
            {l.status}
          </span>
          {l.source_slug && (
            <span className="font-mono-code text-[11px] text-[var(--ink-muted)]">
              @{l.source_slug}
            </span>
          )}
        </div>
        <span className="text-[11px] text-[var(--ink-muted)]">{formatShortDate(l.timestamp)}</span>
      </div>

      <p className="mt-2 text-sm font-medium leading-snug">
        <HighlightedText text={l.summary || l.external_dl_id || ''} highlightQuery={highlightQuery} />
      </p>

      {isOpen && (
        <div className="mt-3 space-y-2 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-3 text-xs leading-relaxed">
          {l.details && (
            <div>
              <div className="text-[10px] font-semibold uppercase text-[var(--ink-muted)]">
                Details
              </div>
              <p className="mt-0.5 whitespace-pre-wrap">
                <HighlightedText text={l.details} highlightQuery={highlightQuery} />
              </p>
            </div>
          )}
          {l.why_reusable && (
            <div>
              <div className="text-[10px] font-semibold uppercase text-[var(--ink-muted)]">
                Why Reusable
              </div>
              <p className="mt-0.5">{l.why_reusable}</p>
            </div>
          )}
          {l.related_files.length > 0 && (
            <div className="flex flex-wrap gap-1 pt-1">
              {l.related_files.map((f) => (
                <span
                  key={f}
                  className="font-mono-code rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10px]"
                >
                  {f}
                </span>
              ))}
            </div>
          )}
        </div>
      )}

      <div className="mt-3 flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-hairline)]/60 pt-2">
        <div className="flex flex-wrap items-center gap-1.5">
          <button
            type="button"
            onClick={() => onToggleOpen(l.id)}
            className="text-[11px] font-medium text-indigo-600 hover:underline dark:text-indigo-400"
          >
            {isOpen ? 'Hide details' : 'Show details'}
          </button>
          {l.suggested_targets.map((t) => (
            <button
              key={t}
              type="button"
              onClick={() => onOpenMemory(t)}
              className="font-mono-code inline-flex items-center gap-0.5 rounded bg-indigo-500/10 px-1.5 py-0.5 text-[10px] text-indigo-700 hover:bg-indigo-500/20 dark:text-indigo-300"
            >
              {t} <ArrowUpRight className="h-2.5 w-2.5" />
            </button>
          ))}
        </div>
        <div className="flex items-center gap-1.5">
          <button
            type="button"
            disabled={copying}
            aria-label={`Copy prompt for ${l.external_dl_id || l.id}`}
            onClick={() => onCopyForAgent(l)}
            title="Copy prompt for your coding agent to distill this learning"
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] px-2 py-1 text-[11px] text-[var(--ink-secondary)] hover:border-indigo-400 hover:text-[var(--ink-primary)] disabled:cursor-not-allowed disabled:opacity-50"
          >
            {copied ? <Check className="h-3 w-3 text-emerald-500" /> : <Copy className="h-3 w-3" />}
            {copied ? 'Copied' : 'Copy for Agent'}
          </button>
          {l.status !== 'archived' && (
            <button
              type="button"
              disabled={busy}
              aria-label={`Archive ${l.external_dl_id || l.id}`}
              onClick={() => onArchive(l)}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] px-2 py-1 text-[11px] text-[var(--ink-muted)] hover:bg-[var(--bg-subtle)] disabled:opacity-45"
            >
              <Archive className="h-3 w-3" /> Archive
            </button>
          )}
        </div>
      </div>
    </div>
  );
}

interface LearningsTabPanelProps {
  scopeGen?: number;
  loaded?: boolean;
  loadFailed?: boolean;
  learnings: LearningRecord[];
  learningsTotal: number;
  statusCounts: Record<string, number>;
  totalLearningsAll: number;
  lQuery: string;
  lStatus: string;
  lPage: number;
  expandedLearning: string | null;
  highlightQuery?: string | null;
  error?: string | null;
  busyLearningIds?: Set<string>;
  selectedLearningIds: string[];
  archivableCount: number;
  allPageSelected: boolean;
  archivingBatch: boolean;
  onQueryChange: (q: string) => void;
  onStatusChange: (st: string) => void;
  onPageChange: (nextPage: number) => void;
  onClearHighlight?: () => void;
  onRetry?: () => void;
  onDismissError?: () => void;
  onToggleExpand: (id: string) => void;
  onToggleSelect: (id: string) => void;
  onToggleSelectPage: () => void;
  onBatchArchive: () => void;
  onOpenMemory: (key: string) => void;
  onArchive: (item: LearningRecord) => void;
}

function LearningsFilterBar(props: {
  loaded: boolean;
  lQuery: string;
  lStatus: string;
  highlightQuery?: string | null;
  statusCounts: Record<string, number>;
  totalLearningsAll: number;
  selectedLearningIds: string[];
  archivableCount: number;
  allPageSelected: boolean;
  archivingBatch: boolean;
  onQueryChange: (q: string) => void;
  onStatusChange: (st: string) => void;
  onClearHighlight?: () => void;
  onToggleSelectPage: () => void;
  onBatchArchive: () => void;
}) {
  const visibleStatusFilters = [
    ...PRIMARY_STATUS_FILTERS,
    ...LEGACY_STATUS_FILTERS.filter((st) => (props.statusCounts[st] ?? 0) > 0 || props.lStatus === st),
  ];
  return (
    <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-3.5">
      <div className="relative min-w-[220px] flex-1">
        <Search className="pointer-events-none absolute left-3 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
        <input
          value={props.lQuery}
          onChange={(e) => props.onQueryChange(e.target.value)}
          placeholder="Search daily learnings by summary, ID, slug, or pattern_key…"
          className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-3 text-xs"
        />
      </div>
      {props.highlightQuery?.trim() && props.onClearHighlight && (
        <button
          type="button"
          onClick={props.onClearHighlight}
          className="inline-flex items-center gap-1 rounded-full border border-amber-500/40 bg-amber-500/10 px-2.5 py-1 text-[11px] font-medium text-amber-900 hover:bg-amber-500/20 dark:text-amber-200"
        >
          <span>Highlight: {props.highlightQuery.trim()}</span>
          <span aria-hidden="true">×</span>
        </button>
      )}
      <div className="flex flex-wrap gap-1 text-[11px]">
        {visibleStatusFilters.map((st) => (
          <button
            key={st}
            type="button"
            onClick={() => props.onStatusChange(st)}
            className={`rounded-full px-2.5 py-1 capitalize ${
              props.lStatus === st
                ? 'bg-[var(--ink-primary)] font-medium text-[var(--bg-surface)]'
                : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)]'
            }`}
          >
            {st}
            {st === 'all'
              ? props.loaded
                ? ` (${props.totalLearningsAll})`
                : ''
              : props.loaded && props.statusCounts[st]
                ? ` (${props.statusCounts[st]})`
                : ''}
          </button>
        ))}
      </div>
      {props.archivableCount > 0 && (
        <div className="flex w-full flex-wrap items-center justify-between gap-2 border-t border-[var(--border-hairline)]/60 pt-2 text-[11px]">
          <button
            type="button"
            onClick={props.onToggleSelectPage}
            className="rounded-lg border border-[var(--border-hairline)] px-2.5 py-1 font-medium text-[var(--ink-secondary)] hover:bg-[var(--bg-subtle)]"
          >
            {props.allPageSelected ? 'Clear selection' : `Select page (${props.archivableCount})`}
          </button>
          {props.selectedLearningIds.length > 0 && (
            <button
              type="button"
              disabled={props.archivingBatch}
              onClick={props.onBatchArchive}
              className="inline-flex items-center gap-1 rounded-lg bg-amber-600 px-3 py-1 font-semibold text-white hover:bg-amber-500 disabled:opacity-50"
            >
              <Archive className="h-3 w-3" />
              {props.archivingBatch
                ? 'Archiving…'
                : `Archive Selected (${props.selectedLearningIds.length})`}
            </button>
          )}
        </div>
      )}
    </div>
  );
}

function LearningsPaginationBar({
  loaded,
  loadFailed,
  learningsCount,
  learningsTotal,
  lPage,
  onPageChange,
}: {
  loaded: boolean;
  loadFailed: boolean;
  learningsCount: number;
  learningsTotal: number;
  lPage: number;
  onPageChange: (nextPage: number) => void;
}) {
  return (
    <div className="flex items-center justify-between text-xs text-[var(--ink-muted)]">
      <span>
        {loadFailed && learningsCount === 0
          ? 'Learnings unavailable'
          : !loaded
            ? 'Loading learnings…'
            : learningsTotal === 0
              ? 'Showing 0 of 0'
              : `Showing ${lPage * 30 + 1}–${Math.min((lPage + 1) * 30, learningsTotal)} of ${learningsTotal}`}
      </span>
      <div className="flex gap-2">
        <button
          type="button"
          disabled={!loaded || lPage === 0}
          onClick={() => onPageChange(Math.max(0, lPage - 1))}
          className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1 disabled:opacity-40"
        >
          Previous
        </button>
        <button
          type="button"
          disabled={!loaded || (lPage + 1) * 30 >= learningsTotal}
          onClick={() => onPageChange(lPage + 1)}
          className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1 disabled:opacity-40"
        >
          Next
        </button>
      </div>
    </div>
  );
}

export function LearningsTabPanel(props: LearningsTabPanelProps) {
  const loaded = props.loaded ?? true;
  const loadFailed = props.loadFailed ?? false;
  const pendingInboxCount = (props.statusCounts.inbox ?? 0) + (props.statusCounts.new ?? 0);
  const statusCountsTotal = Object.values(props.statusCounts).reduce(
    (sum, count) => sum + (typeof count === 'number' && Number.isFinite(count) && count > 0 ? count : 0),
    0
  );
  const hasVisiblePending = props.learnings.some(
    (l) => l.status === 'inbox' || l.status === 'new'
  );
  const inboxAuthoritativelyClear =
    props.totalLearningsAll > 0 &&
    pendingInboxCount === 0 &&
    statusCountsTotal >= props.totalLearningsAll &&
    !hasVisiblePending;
  const copyState = useGuardedCopy(props.scopeGen);

  return (
    <div className="flex-1 overflow-y-auto p-6">
      <div className="mx-auto max-w-6xl space-y-4">
        <LearningsDreamBanner
          loaded={loaded}
          loadFailed={loadFailed}
          totalLearningsAll={props.totalLearningsAll}
          inboxAuthoritativelyClear={inboxAuthoritativelyClear}
          copying={copyState.copying}
          copied={copyState.copiedId === '__dream__'}
          onCopyDream={() => void copyState.runCopy('__dream__', DREAM_COMMAND, DREAM_COMMAND)}
        />

        {copyState.copyError && (
          <div
            role="alert"
            className="flex items-center justify-between gap-2 rounded-xl border border-amber-500/35 bg-amber-500/10 px-4 py-2 text-xs text-amber-900 dark:text-amber-200"
          >
            <span>{copyState.copyError}</span>
            <button type="button" onClick={copyState.dismissCopyError} className="underline">
              Dismiss
            </button>
          </div>
        )}

        <LearningsFilterBar
          loaded={loaded} lQuery={props.lQuery} lStatus={props.lStatus}
          highlightQuery={props.highlightQuery} statusCounts={props.statusCounts}
          totalLearningsAll={props.totalLearningsAll}
          selectedLearningIds={props.selectedLearningIds}
          archivableCount={props.archivableCount}
          allPageSelected={props.allPageSelected}
          archivingBatch={props.archivingBatch}
          onQueryChange={props.onQueryChange} onStatusChange={props.onStatusChange}
          onClearHighlight={props.onClearHighlight}
          onToggleSelectPage={props.onToggleSelectPage} onBatchArchive={props.onBatchArchive}
        />

        {props.error && (
          <div
            role="alert"
            className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-rose-500/35 bg-rose-500/10 px-4 py-2.5 text-xs text-rose-700 dark:text-rose-300"
          >
            <span>{props.error}</span>
            <div className="flex items-center gap-2">
              {props.onRetry && (
                <button
                  type="button"
                  onClick={props.onRetry}
                  className="rounded-md border border-rose-500/40 bg-[var(--bg-surface)] px-2.5 py-0.5 font-medium"
                >
                  Retry
                </button>
              )}
              {props.onDismissError && (
                <button type="button" onClick={props.onDismissError} className="underline">
                  Dismiss
                </button>
              )}
            </div>
          </div>
        )}

        <div className="space-y-2.5">
          {props.learnings.length === 0 ? (
            loadFailed ? (
              <div className="rounded-2xl border border-dashed border-[var(--border-hairline)] p-10 text-center text-xs text-[var(--ink-muted)]">
                <p className="font-medium text-[var(--ink-secondary)]">Unable to load learnings</p>
                {props.onRetry && (
                  <button
                    type="button"
                    onClick={props.onRetry}
                    className="mt-2 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1 font-medium text-[var(--ink-primary)] hover:border-indigo-400"
                  >
                    Retry
                  </button>
                )}
              </div>
            ) : !loaded ? (
              <div className="rounded-2xl border border-dashed border-[var(--border-hairline)] p-10 text-center text-xs text-[var(--ink-muted)]">
                Loading learnings…
              </div>
            ) : props.totalLearningsAll === 0 ? (
              <LearningsZeroStateCard />
            ) : (
              <div className="rounded-2xl border border-dashed border-[var(--border-hairline)] p-10 text-center text-xs text-[var(--ink-muted)]">
                No learnings match the current filter.
              </div>
            )
          ) : (
            props.learnings.map((l) => (
              <LearningCard
                key={l.id}
                learning={l}
                isOpen={props.expandedLearning === l.id}
                isSelected={props.selectedLearningIds.includes(l.id)}
                busy={props.busyLearningIds?.has(l.id) ?? false}
                copying={copyState.copying}
                copied={copyState.copiedId === l.id}
                highlightQuery={props.highlightQuery}
                onToggleSelect={props.onToggleSelect}
                onToggleOpen={props.onToggleExpand}
                onOpenMemory={props.onOpenMemory}
                onCopyForAgent={(item) =>
                  void copyState.runCopy(
                    item.id,
                    buildLearningAgentPrompt(item),
                    `prompt for ${item.external_dl_id || item.id}`
                  )
                }
                onArchive={props.onArchive}
              />
            ))
          )}
        </div>

        <LearningsPaginationBar
          loaded={loaded}
          loadFailed={loadFailed}
          learningsCount={props.learnings.length}
          learningsTotal={props.learningsTotal}
          lPage={props.lPage}
          onPageChange={props.onPageChange}
        />
      </div>
    </div>
  );
}
