import { AlertTriangle, Archive, CheckCircle2, Clock } from 'lucide-react';
import { formatUpdatedMeta } from '../../lib/api';
import type { ViewSnapshot } from '../../types';
import { TONE_BADGE_CLASSES } from './viewFormatters';

interface DynamicViewHeaderProps {
  snapshot: ViewSnapshot;
  archiving?: boolean;
  onArchiveBroken: (uri: string, revision?: string) => void;
}

export function DynamicViewHeader({
  snapshot,
  archiving = false,
  onArchiveBroken,
}: DynamicViewHeaderProps) {
  const updatedMeta = formatUpdatedMeta(snapshot.updated_at || snapshot.generated_at);

  return (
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
            title={updatedMeta.full}
            className="inline-flex items-center gap-1 rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] font-medium text-[var(--ink-muted)]"
          >
            <Clock className="h-3 w-3 shrink-0" />
            {updatedMeta.short}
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
          type="button"
          disabled={archiving}
          onClick={() => onArchiveBroken(snapshot.uri, snapshot.revision)}
          className="inline-flex items-center gap-1.5 rounded-xl border border-rose-500/35 bg-rose-500/12 px-3 py-1.5 text-xs font-semibold text-rose-700 dark:text-rose-300 hover:bg-rose-500/20 disabled:cursor-not-allowed disabled:opacity-50"
        >
          <Archive className="h-3.5 w-3.5" />
          {archiving ? 'Archiving…' : 'Archive Broken View'}
        </button>
      )}
    </div>
  );
}
