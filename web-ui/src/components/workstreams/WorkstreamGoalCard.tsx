import { Brain, FileText, Target } from 'lucide-react';
import type { GraphOverviewNode, Workstream, WorkstreamRefMeta } from '../../types';
import { HighlightedText } from '../markdown/HighlightedText';

interface WorkstreamGoalCardProps {
  detail: Workstream;
  goalRefs: WorkstreamRefMeta[];
  linkedMemories: GraphOverviewNode[];
  highlightQuery?: string | null;
  onOpenRef: (refId: string) => void;
  onOpenMemory: (key: string) => void;
}

export function WorkstreamGoalCard({
  detail,
  goalRefs,
  linkedMemories,
  highlightQuery = null,
  onOpenRef,
  onOpenMemory,
}: WorkstreamGoalCardProps) {
  const visibleLinkedMemories = linkedMemories.slice(0, 3);
  const overflowLinkedMemories = linkedMemories.slice(3);

  return (
    <section className="flex flex-col justify-between rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 lg:col-span-7">
      <div>
        <div className="flex items-center justify-between gap-2">
          <h2 className="flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wider text-indigo-600 dark:text-indigo-400">
            <Target className="h-3.5 w-3.5" /> Goal
          </h2>
          <span className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] font-medium capitalize text-[var(--ink-secondary)]">
            {detail.status}
          </span>
        </div>
        <p className="mt-2 text-sm leading-relaxed text-[var(--ink-primary)]">
          <HighlightedText
            text={detail.goal || 'No goal written yet. Click Edit Doc to define one.'}
            highlightQuery={detail.goal ? highlightQuery : null}
          />
        </p>

        {goalRefs.length > 0 && (
          <div className="mt-3 flex flex-wrap items-center gap-1.5">
            <span className="text-[10px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
              Key Docs:
            </span>
            {goalRefs.map((r) => (
              <button
                key={r.id}
                onClick={() => onOpenRef(r.id)}
                className="font-mono-code inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[11px] text-[var(--ink-primary)] transition hover:border-indigo-500/40 hover:text-indigo-600 dark:hover:text-indigo-400"
              >
                <FileText className="h-3 w-3 text-indigo-500" />
                {r.name}
              </button>
            ))}
          </div>
        )}
      </div>

      {linkedMemories.length > 0 && (
        <div className="mt-3 border-t border-[var(--border-hairline)] pt-2.5">
          <div className="inline-flex items-center gap-1 text-[10px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
            <Brain className="h-3 w-3 text-emerald-500" /> Linked Memories
          </div>
          <div className="mt-1.5 flex flex-wrap items-center gap-1.5">
            {visibleLinkedMemories.map((m) => (
              <button
                key={m.key}
                onClick={() => onOpenMemory(m.key)}
                className="rounded-full border border-emerald-500/25 bg-emerald-500/10 px-2.5 py-0.5 text-[11px] font-medium text-emerald-800 transition hover:bg-emerald-500/20 dark:text-emerald-300"
              >
                {m.title}
              </button>
            ))}
            {overflowLinkedMemories.length > 0 && (
              <select
                aria-label="More linked memories"
                value=""
                onChange={(e) => onOpenMemory(e.target.value)}
                className="max-w-[210px] truncate rounded-full border border-emerald-500/25 bg-emerald-500/5 px-2.5 py-0.5 text-[11px] font-medium text-emerald-800 focus:outline-none dark:text-emerald-300"
              >
                <option value="" disabled>
                  +{overflowLinkedMemories.length} more…
                </option>
                {overflowLinkedMemories.map((m) => (
                  <option key={m.key} value={m.key}>
                    {m.title}
                  </option>
                ))}
              </select>
            )}
          </div>
        </div>
      )}
    </section>
  );
}
