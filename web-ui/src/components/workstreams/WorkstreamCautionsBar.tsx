import { AlertTriangle, ChevronDown, ChevronRight, Trash2 } from 'lucide-react';
import { DREAM_CMD } from '../../branding';
import type { PendingCorrectionBrief, WorkstreamParentRef } from '../../types';

interface WorkstreamCautionsBarProps {
  cautions: string[];
  inheritedCautions: string[];
  parentWorkstream: WorkstreamParentRef | null;
  pendingCorrections: PendingCorrectionBrief[];
  cautionsOpen: boolean;
  newCaution: string;
  addingCaution?: boolean;
  onToggleOpen: () => void;
  onNewCautionChange: (val: string) => void;
  onAddCaution: () => void;
  onRemoveCaution: (caution: string, index: number) => void;
}

export function WorkstreamCautionsBar({
  cautions,
  inheritedCautions,
  parentWorkstream,
  pendingCorrections,
  cautionsOpen,
  newCaution,
  addingCaution = false,
  onToggleOpen,
  onNewCautionChange,
  onAddCaution,
  onRemoveCaution,
}: WorkstreamCautionsBarProps) {
  const cautionSummaryText =
    cautions[0] ??
    inheritedCautions[0] ??
    pendingCorrections[0]?.summary ??
    'No cautions pinned — click to expand & add guardrails';

  return (
    <section
      aria-label="Workstream cautions"
      className="rounded-2xl border border-amber-500/30 bg-amber-500/[0.05] px-3.5 py-2.5 sm:px-4"
    >
      <button
        type="button"
        aria-expanded={cautionsOpen}
        aria-label="Toggle workstream cautions"
        onClick={onToggleOpen}
        className="flex w-full items-center justify-between gap-2 text-left sm:gap-3"
      >
        <div className="flex min-w-0 flex-1 flex-wrap items-center gap-1.5 sm:flex-nowrap sm:gap-2">
          <h2 className="flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wider text-amber-800 sm:shrink-0 dark:text-amber-300">
            <AlertTriangle className="h-3.5 w-3.5 shrink-0" /> Workstream Cautions (
            {cautions.length}/5)
          </h2>
          {inheritedCautions.length > 0 && (
            <span className="shrink-0 rounded-full bg-indigo-500/12 px-2 py-0.5 text-[10px] font-medium text-indigo-700 dark:text-indigo-300">
              +{inheritedCautions.length} inherited
            </span>
          )}
          {pendingCorrections.length > 0 && (
            <span className="shrink-0 rounded-full bg-amber-500/15 px-2 py-0.5 text-[10px] font-medium text-amber-800 dark:text-amber-300">
              +{pendingCorrections.length} pending dream
            </span>
          )}
          {!cautionsOpen && (
            <span className="hidden min-w-0 flex-1 truncate text-xs text-[var(--ink-secondary)] sm:inline">
              {cautionSummaryText}
            </span>
          )}
        </div>
        <span className="inline-flex shrink-0 items-center gap-1 text-[11px] font-medium text-amber-800 dark:text-amber-300">
          {cautionsOpen ? (
            <>
              Collapse <ChevronDown className="h-3.5 w-3.5 rotate-180" />
            </>
          ) : (
            <>
              Expand <ChevronRight className="h-3.5 w-3.5" />
            </>
          )}
        </span>
      </button>

      {cautionsOpen && (
        <div className="mt-2.5 border-t border-amber-500/20 pt-2.5">
          <div className="mb-1.5 flex items-center justify-between text-[11px] text-[var(--ink-muted)]">
            <span>Injected on SessionStart & ws status/bind · curated via {DREAM_CMD}</span>
          </div>

          {(cautions.length > 0 || inheritedCautions.length > 0 || pendingCorrections.length > 0) && (
            <ul className="max-h-44 space-y-1 overflow-y-auto pr-0.5">
              {inheritedCautions.map((ic) => (
                <li
                  key={`inh:${ic}`}
                  className="flex items-start justify-between gap-2 rounded-lg border border-indigo-500/25 bg-indigo-500/[0.06] px-2.5 py-1.5 text-xs text-[var(--ink-primary)]"
                >
                  <span>
                    <span className="mr-1.5 font-mono-code rounded bg-indigo-500/15 px-1.5 py-0.5 text-[10px] font-medium text-indigo-700 dark:text-indigo-300">
                      inherited{parentWorkstream ? `: ${parentWorkstream.slug}` : ''}
                    </span>
                    {ic}
                  </span>
                  <span className="shrink-0 text-[10px] text-[var(--ink-muted)]">read-only</span>
                </li>
              ))}
              {cautions.map((c, idx) => (
                <li
                  key={`${idx}:${c}`}
                  className="flex items-start justify-between gap-2 rounded-lg border border-amber-500/20 bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs text-[var(--ink-primary)]"
                >
                  <span>• {c}</span>
                  <button
                    type="button"
                    aria-label={`Remove caution ${c}`}
                    onClick={() => onRemoveCaution(c, idx)}
                    className="shrink-0 rounded p-0.5 text-[var(--ink-muted)] transition hover:bg-rose-500/10 hover:text-rose-600"
                  >
                    <Trash2 className="h-3 w-3" />
                  </button>
                </li>
              ))}
              {pendingCorrections.map((pc) => (
                <li
                  key={pc.id}
                  className="flex items-center justify-between gap-2 rounded-lg border border-dashed border-amber-500/35 bg-[var(--bg-surface)]/70 px-2.5 py-1.5 text-xs text-[var(--ink-secondary)]"
                >
                  <span>
                    <span className="mr-1.5 font-mono-code rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-medium text-amber-800 dark:text-amber-300">
                      unreviewed {pc.learning_type}
                    </span>
                    {pc.summary}
                  </span>
                  <span className="shrink-0 text-[10px] text-[var(--ink-muted)]">pending dream</span>
                </li>
              ))}
            </ul>
          )}

          <div className="mt-2 flex gap-1.5">
            <input
              value={newCaution}
              disabled={cautions.length >= 5}
              onChange={(e) => onNewCautionChange(e.target.value)}
              placeholder={
                cautions.length >= 5
                  ? `Max 5 cautions reached — remove or consolidate via ${DREAM_CMD}`
                  : 'Add workstream caution (max 5)…'
              }
              className="flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs disabled:opacity-60"
            />
            <button
              type="button"
              disabled={cautions.length >= 5 || !newCaution.trim() || addingCaution}
              onClick={onAddCaution}
              className="rounded-lg bg-amber-600 px-2.5 py-1 text-xs font-medium text-white hover:bg-amber-500 disabled:opacity-50"
            >
              {addingCaution ? 'Adding…' : 'Add Caution'}
            </button>
          </div>
        </div>
      )}
    </section>
  );
}
