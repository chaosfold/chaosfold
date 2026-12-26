import { BookOpen } from 'lucide-react';
import { formatUpdatedMeta } from '../../lib/api';
import type { Todo, Workstream } from '../../types';
import { extractDoingSummary } from './workstreamModel';

interface WorkstreamStatusStripProps {
  detail: Workstream;
  doneCount: number;
  openCount: number;
  inProgressTodos: Todo[];
  showFullDoc: boolean;
  onToggleFullDoc: () => void;
}

export function WorkstreamStatusStrip({
  detail,
  doneCount,
  openCount,
  inProgressTodos,
  showFullDoc,
  onToggleFullDoc,
}: WorkstreamStatusStripProps) {
  const decisions = detail.decisions ?? [];
  const nextSteps = detail.next_steps ?? [];
  const openQuestions = detail.open_questions ?? [];
  const doingSummary = extractDoingSummary(detail.current_state);

  return (
    <div className="grid gap-3 md:grid-cols-3">
      <section className="rounded-2xl border border-emerald-500/25 bg-emerald-500/[0.04] p-4 text-xs">
        <div className="flex items-center justify-between">
          <span className="text-[11px] font-semibold uppercase tracking-wider text-emerald-700 dark:text-emerald-400">
            Done
          </span>
          <span className="text-[10px] text-[var(--ink-muted)]">
            {decisions.length} decisions · {doneCount} todos
          </span>
        </div>
        {decisions.length > 0 ? (
          <ul className="mt-2 list-disc space-y-1.5 pl-4 text-[var(--ink-primary)]">
            {decisions.slice(0, 5).map((d, i) => (
              <li key={i} className="leading-snug">
                {d}
              </li>
            ))}
          </ul>
        ) : (
          <p className="mt-2 text-[var(--ink-muted)]">No completed decisions recorded yet.</p>
        )}
      </section>

      <section className="flex flex-col justify-between rounded-2xl border border-indigo-500/25 bg-indigo-500/[0.04] p-4 text-xs">
        <div>
          <div className="flex items-center justify-between">
            <span className="text-[11px] font-semibold uppercase tracking-wider text-indigo-700 dark:text-indigo-400">
              Doing
            </span>
            <span
              title={formatUpdatedMeta(detail.updated_at).full}
              className="text-[10px] text-[var(--ink-muted)]"
            >
              {formatUpdatedMeta(detail.updated_at).short}
            </span>
          </div>
          <p className="mt-2 line-clamp-4 leading-relaxed text-[var(--ink-primary)]">
            {doingSummary || 'No active state summary recorded yet.'}
          </p>
          {inProgressTodos.length > 0 && (
            <div className="mt-2 space-y-1">
              {inProgressTodos.map((t) => (
                <div
                  key={t.id}
                  className="rounded-md bg-indigo-500/10 px-2 py-1 text-[11px] font-medium text-indigo-800 dark:text-indigo-200"
                >
                  In progress: {t.title}
                </div>
              ))}
            </div>
          )}
        </div>
        <button
          onClick={onToggleFullDoc}
          className="mt-3 inline-flex items-center gap-1 self-start rounded-lg border border-indigo-500/30 bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-indigo-700 hover:bg-indigo-500/10 dark:text-indigo-300"
        >
          <BookOpen className="h-3 w-3" />
          {showFullDoc ? 'Hide Full State Doc' : 'Read Full State Doc'}
        </button>
      </section>

      <section className="rounded-2xl border border-violet-500/25 bg-violet-500/[0.04] p-4 text-xs">
        <div className="flex items-center justify-between">
          <span className="text-[11px] font-semibold uppercase tracking-wider text-violet-700 dark:text-violet-400">
            Next
          </span>
          <span className="text-[10px] text-[var(--ink-muted)]">
            {nextSteps.length} steps · {openCount} open
          </span>
        </div>
        {nextSteps.length > 0 ? (
          <ul className="mt-2 list-disc space-y-1.5 pl-4 text-[var(--ink-primary)]">
            {nextSteps.slice(0, 5).map((s, i) => (
              <li key={i} className="leading-snug">
                {s}
              </li>
            ))}
          </ul>
        ) : (
          <p className="mt-2 text-[var(--ink-muted)]">No next steps recorded yet.</p>
        )}
        {openQuestions.length > 0 && (
          <div className="mt-2.5 rounded-lg border border-amber-500/30 bg-amber-500/[0.07] p-2">
            <div className="text-[10px] font-semibold uppercase tracking-wider text-amber-700 dark:text-amber-400">
              Open Questions ({openQuestions.length})
            </div>
            <ul className="mt-1 list-disc space-y-0.5 pl-4 text-[11px]">
              {openQuestions.slice(0, 3).map((q, i) => (
                <li key={i}>{q}</li>
              ))}
            </ul>
          </div>
        )}
      </section>
    </div>
  );
}
