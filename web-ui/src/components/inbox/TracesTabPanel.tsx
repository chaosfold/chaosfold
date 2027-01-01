import { CLI_BIN } from '../../branding';
import { formatShortDate } from '../../lib/api';
import type { RecallTraceRecord } from '../../types';

interface TracesTabPanelProps {
  traces: RecallTraceRecord[];
  loaded?: boolean;
  error?: string | null;
  onRetry?: () => void;
}

export function TracesTabPanel({ traces, loaded = true, error = null, onRetry }: TracesTabPanelProps) {
  return (
    <div className="flex-1 overflow-y-auto p-6">
      <div className="mx-auto max-w-5xl space-y-3">
        {error && (
          <div
            role="alert"
            className="flex items-center justify-between gap-3 rounded-2xl border border-rose-500/35 bg-rose-500/10 px-4 py-3 text-xs text-rose-700 dark:text-rose-300"
          >
            <span>{error}</span>
            {onRetry && (
              <button
                type="button"
                onClick={onRetry}
                className="rounded-md border border-rose-500/40 bg-[var(--bg-surface)] px-2.5 py-1 font-medium"
              >
                Retry
              </button>
            )}
          </div>
        )}
        {!error && !loaded ? (
          <div className="rounded-2xl border border-dashed border-[var(--border-hairline)] p-12 text-center text-xs text-[var(--ink-muted)]">
            Loading recall traces...
          </div>
        ) : !error && traces.length === 0 ? (
          <div className="rounded-2xl border border-dashed border-[var(--border-hairline)] p-12 text-center text-xs text-[var(--ink-muted)]">
            No recall traces logged yet. Use <strong>Memory Studio → Graph-First Walk</strong> or{' '}
            <strong>White-Box Search Lab</strong> (or the{' '}
            <code className="font-mono-code">{CLI_BIN}</code> CLI) and traces will appear here in
            real time.
          </div>
        ) : (
          traces.map((t) => (
            <div
              key={t.trace_id}
              className="space-y-2 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 text-xs"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <span className="font-mono-code font-semibold">{t.trace_id}</span>
                  <span
                    className={`rounded-full px-2 py-0.5 text-[10px] font-semibold ${
                      t.outcome === 'helpful'
                        ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                        : t.outcome === 'missed'
                          ? 'bg-rose-500/15 text-rose-700 dark:text-rose-300'
                          : t.outcome === 'stale'
                            ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                            : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)]'
                    }`}
                  >
                    {t.outcome}
                  </span>
                </div>
                <span className="text-[var(--ink-muted)]">{formatShortDate(t.updated_at)}</span>
              </div>
              {t.question && <div className="font-medium">Query: {t.question}</div>}
              {t.notes && <div className="text-[var(--ink-secondary)]">{t.notes}</div>}
              <div className="flex flex-wrap gap-1.5">
                {t.steps.map((s, idx) => (
                  <span
                    key={idx}
                    className="font-mono-code rounded border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[10px]"
                  >
                    {JSON.stringify(s).slice(0, 90)}
                  </span>
                ))}
              </div>
            </div>
          ))
        )}
      </div>
    </div>
  );
}
