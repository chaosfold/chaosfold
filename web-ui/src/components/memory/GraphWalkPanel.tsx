import {
  AlertTriangle,
  ArrowRight,
  ArrowUp,
  Check,
  Clock,
  Eye,
  GitBranch,
  RotateCcw,
  Sparkles,
  ThumbsDown,
  ThumbsUp,
} from 'lucide-react';
import type { NavigateNodeView } from '../../types';

interface GraphWalkNodeCardProps {
  node: NavigateNodeView;
  onWalkParent: (parentKey: string) => void;
  onDrillDown: (key: string) => void;
  onOpenMemory: (key: string) => void;
}

function GraphWalkNodeCard({
  node: n,
  onWalkParent,
  onDrillDown,
  onOpenMemory,
}: GraphWalkNodeCardProps) {
  const navAct = n.activation_score ?? 0;
  const navCiteDays = n.citation_days ?? 0;

  return (
    <div className="flex flex-col justify-between rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 transition hover:border-indigo-400/60 hover:shadow-sm">
      <div>
        <div className="flex flex-wrap items-center justify-between gap-1.5 text-[11px]">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="font-mono-code rounded bg-[var(--bg-subtle)] px-2 py-0.5 text-[var(--ink-secondary)]">
              {n.key}
            </span>
            {n.is_init && (
              <span className="inline-flex items-center gap-0.5 rounded-full bg-indigo-500/15 px-2 py-0.5 font-medium text-indigo-700 dark:text-indigo-300">
                <Sparkles className="h-2.5 w-2.5" /> root
              </span>
            )}
            <span className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[var(--ink-muted)]">
              {n.layer} · d{n.depth}
            </span>
            {navAct > 0 && (
              <span className="font-mono-code rounded-full bg-amber-500/12 px-2 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300">
                act:{navAct.toFixed(2)} · {navCiteDays}d
              </span>
            )}
            {n.superseded_by && n.superseded_by.length > 0 && (
              <span className="font-mono-code rounded-full bg-rose-500/15 px-2 py-0.5 text-[10px] font-medium text-rose-700 dark:text-rose-300">
                superseded → {n.superseded_by[0]}
              </span>
            )}
          </div>
          <span
            className={`rounded-full px-2 py-0.5 text-[10px] font-medium ${
              n.freshness?.freshness === 'stale'
                ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                : n.freshness?.freshness === 'fresh'
                  ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                  : 'bg-sky-500/10 text-sky-700 dark:text-sky-300'
            }`}
          >
            {n.freshness?.profile || 'workflow'} · {n.freshness?.freshness || 'fresh'}
          </span>
        </div>

        <h3 className="mt-2 text-sm font-semibold leading-snug">{n.title}</h3>
        <p className="mt-1 text-xs leading-relaxed text-[var(--ink-secondary)]">{n.description}</p>

        {(n.freshness?.freshness === 'stale' || n.freshness?.use_posture === 'skeptical') &&
          n.freshness?.guidance && (
            <div className="mt-2 rounded-lg bg-amber-500/10 px-2.5 py-1 text-[11px] text-amber-800 dark:text-amber-200">
              {n.freshness.guidance}
            </div>
          )}

        {n.reverse_load_next.length > 0 && (
          <div className="mt-3">
            <div className="text-[10px] font-semibold uppercase tracking-wider text-emerald-700 dark:text-emerald-400">
              parents ({n.reverse_load_next.length})
            </div>
            <div className="mt-1 flex flex-wrap gap-1">
              {n.reverse_load_next.map((parentKey) => (
                <button
                  key={parentKey}
                  onClick={() => onWalkParent(parentKey)}
                  title={`Walk upward to parent ${parentKey}`}
                  className="font-mono-code inline-flex items-center gap-1 rounded-md border border-emerald-500/25 bg-emerald-500/8 px-2 py-0.5 text-[11px] text-emerald-800 hover:bg-emerald-500/20 dark:text-emerald-300"
                >
                  <ArrowUp className="h-2.5 w-2.5" /> {parentKey}
                </button>
              ))}
            </div>
          </div>
        )}

        {n.load_next.length > 0 && (
          <div className="mt-3">
            <div className="text-[10px] font-semibold uppercase tracking-wider text-indigo-600 dark:text-indigo-400">
              load_next ({n.load_next.length})
            </div>
            <div className="mt-1 flex flex-wrap gap-1">
              {n.load_next.slice(0, 6).map((child) => (
                <button
                  key={child}
                  onClick={() => onDrillDown(child)}
                  className="font-mono-code inline-flex items-center gap-1 rounded-md border border-indigo-500/25 bg-indigo-500/8 px-2 py-0.5 text-[11px] text-indigo-700 hover:bg-indigo-500/20 dark:text-indigo-300"
                >
                  <ArrowRight className="h-2.5 w-2.5" /> {child}
                </button>
              ))}
              {n.load_next.length > 6 && (
                <span className="px-1 text-[11px] text-[var(--ink-muted)]">
                  +{n.load_next.length - 6} more
                </span>
              )}
              {(n.folded_cold_count ?? 0) > 0 && (
                <span className="rounded bg-amber-500/10 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300">
                  +{n.folded_cold_count} cold folded
                </span>
              )}
            </div>
          </div>
        )}
      </div>

      <div className="mt-3 flex items-center justify-between border-t border-[var(--border-hairline)]/70 pt-2.5 text-xs">
        <span className="text-[11px] text-[var(--ink-muted)]">
          {n.related.length} related · {n.linked_assets.length} assets
        </span>
        <div className="flex items-center gap-1.5">
          {n.load_next.length > 0 && (
            <button
              onClick={() => onDrillDown(n.key)}
              className="inline-flex items-center gap-1 rounded-lg bg-indigo-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-indigo-500"
            >
              <GitBranch className="h-3 w-3" /> Expand ({n.load_next.length})
            </button>
          )}
          <button
            onClick={() => onOpenMemory(n.key)}
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-[11px] font-medium hover:border-indigo-400"
          >
            <Eye className="h-3 w-3" /> Full Details
          </button>
        </div>
      </div>
    </div>
  );
}

interface GraphWalkPanelProps {
  traceId: string | null;
  navHistory: { label: string; startIds: string[] }[];
  navNodes: NavigateNodeView[];
  navWarnings: string[];
  navHint: string;
  foldedColdCount?: number;
  navLoading: boolean;
  navError?: string | null;
  feedbackToast: string | null;
  feedbackError?: string | null;
  feedbackBusy?: boolean;
  onReset: () => void;
  onJumpBreadcrumb: (index: number, startIds: string[]) => void;
  onSendFeedback: (outcome: 'helpful' | 'missed' | 'stale') => void;
  onWalkParent: (parentKey: string) => void;
  onDrillDown: (key: string) => void;
  onOpenMemory: (key: string) => void;
}

export function GraphWalkPanel({
  traceId,
  navHistory,
  navNodes,
  navWarnings,
  navHint,
  foldedColdCount = 0,
  navLoading,
  navError = null,
  feedbackToast,
  feedbackError = null,
  feedbackBusy = false,
  onReset,
  onJumpBreadcrumb,
  onSendFeedback,
  onWalkParent,
  onDrillDown,
  onOpenMemory,
}: GraphWalkPanelProps) {
  const feedbackDisabled = !traceId || feedbackBusy;
  return (
    <div className="flex-1 overflow-y-auto p-6">
      <div className="mx-auto max-w-6xl space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-4 py-3">
          <div className="flex flex-wrap items-center gap-1.5 text-xs">
            <button
              onClick={onReset}
              className="inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-1 font-medium hover:border-indigo-400"
            >
              <RotateCcw className="h-3 w-3" /> Reset
            </button>
            {navHistory.map((step, i) => (
              <span key={i} className="inline-flex items-center gap-1">
                {i > 0 && <ArrowRight className="h-3 w-3 text-[var(--ink-muted)]" />}
                <button
                  onClick={() => onJumpBreadcrumb(i, step.startIds)}
                  className={`font-mono-code rounded px-2 py-0.5 ${
                    i === navHistory.length - 1
                      ? 'bg-indigo-500/15 font-semibold text-indigo-700 dark:text-indigo-300'
                      : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
                  }`}
                >
                  {step.label}
                </button>
              </span>
            ))}
          </div>

          <div className="flex items-center gap-2 text-xs">
            {traceId && (
              <span className="font-mono-code hidden text-[11px] text-[var(--ink-muted)] sm:inline">
                {traceId}
              </span>
            )}
            <button
              disabled={feedbackDisabled}
              onClick={() => onSendFeedback('helpful')}
              className="inline-flex items-center gap-1 rounded-lg border border-emerald-500/30 bg-emerald-500/10 px-2.5 py-1 font-medium text-emerald-700 hover:bg-emerald-500/20 disabled:cursor-not-allowed disabled:opacity-45 dark:text-emerald-300"
            >
              <ThumbsUp className="h-3 w-3" /> Helpful
            </button>
            <button
              disabled={feedbackDisabled}
              onClick={() => onSendFeedback('missed')}
              className="inline-flex items-center gap-1 rounded-lg border border-rose-500/30 bg-rose-500/10 px-2.5 py-1 font-medium text-rose-700 hover:bg-rose-500/20 disabled:cursor-not-allowed disabled:opacity-45 dark:text-rose-300"
            >
              <ThumbsDown className="h-3 w-3" /> Missed
            </button>
            <button
              disabled={feedbackDisabled}
              onClick={() => onSendFeedback('stale')}
              className="inline-flex items-center gap-1 rounded-lg border border-amber-500/30 bg-amber-500/10 px-2.5 py-1 font-medium text-amber-700 hover:bg-amber-500/20 disabled:cursor-not-allowed disabled:opacity-45 dark:text-amber-300"
            >
              <Clock className="h-3 w-3" /> Stale
            </button>
          </div>
        </div>

        {(navError || feedbackError) && (
          <div
            role="alert"
            className="flex items-center gap-2 rounded-xl border border-rose-500/35 bg-rose-500/10 px-4 py-2 text-xs text-rose-700 dark:text-rose-300"
          >
            <AlertTriangle className="h-4 w-4 shrink-0" />
            <span>{navError || feedbackError}</span>
          </div>
        )}

        {feedbackToast && (
          <div className="flex items-center gap-2 rounded-xl border border-emerald-500/30 bg-emerald-500/10 px-4 py-2 text-xs text-emerald-800 dark:text-emerald-200">
            <Check className="h-4 w-4" /> {feedbackToast}
          </div>
        )}

        {navWarnings.length > 0 && (
          <div className="rounded-xl border border-amber-500/35 bg-amber-500/10 px-4 py-2.5 text-xs text-amber-800 dark:text-amber-200">
            <div className="flex items-center gap-1.5 font-semibold">
              <AlertTriangle className="h-3.5 w-3.5" /> Freshness Advisories
            </div>
            <ul className="mt-1 list-disc space-y-0.5 pl-5">
              {navWarnings.map((w, i) => (
                <li key={i}>{w}</li>
              ))}
            </ul>
          </div>
        )}

        {(navHint || foldedColdCount > 0) && (
          <div className="flex flex-wrap items-center gap-2 text-xs text-[var(--ink-muted)]">
            {navHint && <span>{navHint}</span>}
            {foldedColdCount > 0 && (
              <span className="rounded bg-amber-500/10 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300">
                +{foldedColdCount} cold folded
              </span>
            )}
          </div>
        )}

        {navLoading ? (
          <div className="py-12 text-center text-sm text-[var(--ink-muted)]">
            Traversing memory graph…
          </div>
        ) : (
          <div className="grid gap-3.5 md:grid-cols-2">
            {navNodes.map((n) => (
              <GraphWalkNodeCard
                key={n.key}
                node={n}
                onWalkParent={onWalkParent}
                onDrillDown={onDrillDown}
                onOpenMemory={onOpenMemory}
              />
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
