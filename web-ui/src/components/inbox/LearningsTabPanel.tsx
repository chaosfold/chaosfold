import { Archive, ArrowUpRight, Check, Search, Sparkles } from 'lucide-react';
import { formatShortDate } from '../../lib/api';
import type { LearningRecord } from '../../types';

const STATUS_FILTERS = ['all', 'inbox', 'new', 'curated', 'promoted', 'archived'] as const;

interface LearningCardProps {
  learning: LearningRecord;
  isOpen: boolean;
  isSelected: boolean;
  onToggleSelect: (id: string) => void;
  onToggleOpen: (id: string) => void;
  onOpenMemory: (key: string) => void;
  onOpenPromote: (item: LearningRecord) => void;
  onSetStatus: (item: LearningRecord, status: string) => void;
}

function LearningCard({
  learning: l,
  isOpen,
  isSelected,
  onToggleSelect,
  onToggleOpen,
  onOpenMemory,
  onOpenPromote,
  onSetStatus,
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

      <p className="mt-2 text-sm font-medium leading-snug">{l.summary || l.external_dl_id}</p>

      {isOpen && (
        <div className="mt-3 space-y-2 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-3 text-xs leading-relaxed">
          {l.details && (
            <div>
              <div className="text-[10px] font-semibold uppercase text-[var(--ink-muted)]">
                Details
              </div>
              <p className="mt-0.5 whitespace-pre-wrap">{l.details}</p>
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
            onClick={() => onToggleOpen(l.id)}
            className="text-[11px] font-medium text-indigo-600 hover:underline dark:text-indigo-400"
          >
            {isOpen ? 'Hide details' : 'Show details'}
          </button>
          {l.suggested_targets.map((t) => (
            <button
              key={t}
              onClick={() => onOpenMemory(t)}
              className="font-mono-code inline-flex items-center gap-0.5 rounded bg-indigo-500/10 px-1.5 py-0.5 text-[10px] text-indigo-700 hover:bg-indigo-500/20 dark:text-indigo-300"
            >
              {t} <ArrowUpRight className="h-2.5 w-2.5" />
            </button>
          ))}
        </div>
        <div className="flex items-center gap-1.5">
          <button
            onClick={() => onOpenPromote(l)}
            className="inline-flex items-center gap-1 rounded-lg bg-indigo-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-indigo-500"
          >
            <Sparkles className="h-3 w-3" /> Promote to Memory
          </button>
          {l.status !== 'curated' && (
            <button
              onClick={() => onSetStatus(l, 'curated')}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] px-2 py-1 text-[11px] hover:bg-[var(--bg-subtle)]"
            >
              <Check className="h-3 w-3" /> Curated
            </button>
          )}
          {l.status !== 'archived' && (
            <button
              onClick={() => onSetStatus(l, 'archived')}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] px-2 py-1 text-[11px] text-[var(--ink-muted)] hover:bg-[var(--bg-subtle)]"
            >
              <Archive className="h-3 w-3" />
            </button>
          )}
        </div>
      </div>
    </div>
  );
}

interface LearningsTabPanelProps {
  learnings: LearningRecord[];
  learningsTotal: number;
  statusCounts: Record<string, number>;
  totalLearningsAll: number;
  lQuery: string;
  lStatus: string;
  lPage: number;
  expandedLearning: string | null;
  selectedLearningIds: string[];
  archivableCount: number;
  allPageSelected: boolean;
  archivingBatch: boolean;
  onQueryChange: (q: string) => void;
  onStatusChange: (st: string) => void;
  onPageChange: (nextPage: number) => void;
  onToggleExpand: (id: string) => void;
  onToggleSelect: (id: string) => void;
  onToggleSelectPage: () => void;
  onBatchArchive: () => void;
  onOpenMemory: (key: string) => void;
  onOpenPromote: (item: LearningRecord) => void;
  onSetStatus: (item: LearningRecord, status: string) => void;
}

export function LearningsTabPanel(props: LearningsTabPanelProps) {
  return (
    <div className="flex-1 overflow-y-auto p-6">
      <div className="mx-auto max-w-6xl space-y-4">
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
          <div className="flex flex-wrap gap-1 text-[11px]">
            {STATUS_FILTERS.map((st) => (
              <button
                key={st}
                onClick={() => props.onStatusChange(st)}
                className={`rounded-full px-2.5 py-1 capitalize ${
                  props.lStatus === st
                    ? 'bg-[var(--ink-primary)] font-medium text-[var(--bg-surface)]'
                    : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)]'
                }`}
              >
                {st}{' '}
                {st === 'all'
                  ? `(${props.totalLearningsAll})`
                  : props.statusCounts[st]
                    ? `(${props.statusCounts[st]})`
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
                {props.allPageSelected
                  ? 'Clear selection'
                  : `Select page (${props.archivableCount})`}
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

        <div className="space-y-2.5">
          {props.learnings.map((l) => (
            <LearningCard
              key={l.id}
              learning={l}
              isOpen={props.expandedLearning === l.id}
              isSelected={props.selectedLearningIds.includes(l.id)}
              onToggleSelect={props.onToggleSelect}
              onToggleOpen={props.onToggleExpand}
              onOpenMemory={props.onOpenMemory}
              onOpenPromote={props.onOpenPromote}
              onSetStatus={props.onSetStatus}
            />
          ))}
        </div>

        <div className="flex items-center justify-between text-xs text-[var(--ink-muted)]">
          <span>
            Showing {props.lPage * 30 + 1}–{Math.min((props.lPage + 1) * 30, props.learningsTotal)}{' '}
            of {props.learningsTotal}
          </span>
          <div className="flex gap-2">
            <button
              disabled={props.lPage === 0}
              onClick={() => props.onPageChange(Math.max(0, props.lPage - 1))}
              className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1 disabled:opacity-40"
            >
              Previous
            </button>
            <button
              disabled={(props.lPage + 1) * 30 >= props.learningsTotal}
              onClick={() => props.onPageChange(props.lPage + 1)}
              className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1 disabled:opacity-40"
            >
              Next
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
