import { ChevronDown, ChevronUp, Code2, Search, X } from 'lucide-react';

interface DocumentHighlightBarProps {
  query: string;
  matchCount: number;
  activeIndex: number;
  truncated?: boolean;
  isFallback?: boolean;
  rawFallbackCount?: number;
  onPrev: () => void;
  onNext: () => void;
  onSwitchToRaw?: () => void;
  onClear?: () => void;
}

export function DocumentHighlightBar({
  query,
  matchCount,
  activeIndex,
  truncated = false,
  isFallback = false,
  rawFallbackCount = 0,
  onPrev,
  onNext,
  onSwitchToRaw,
  onClear,
}: DocumentHighlightBarProps) {
  const trimmed = query.trim();
  if (!trimmed) return null;

  const countLabel =
    matchCount === 0
      ? '0 matches'
      : `${activeIndex + 1} / ${matchCount}${truncated ? '+' : ''}`;

  return (
    <div
      data-testid="doc-highlight-bar"
      className="sticky top-0 z-10 mb-3 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-amber-500/35 bg-[var(--bg-surface)]/95 px-3 py-1.5 text-xs shadow-xs backdrop-blur-xs"
    >
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <Search className="h-3.5 w-3.5 shrink-0 text-amber-600 dark:text-amber-400" />
        <span className="font-mono-code max-w-[220px] truncate rounded bg-amber-500/15 px-1.5 py-0.5 text-[11px] font-medium text-amber-900 dark:text-amber-200">
          {trimmed}
        </span>
        <span className="font-mono-code text-[11px] text-[var(--ink-secondary)]">
          {countLabel}
        </span>
        {isFallback && matchCount > 0 && (
          <span className="text-[10px] text-[var(--ink-muted)]">(token match)</span>
        )}
        {matchCount === 0 && rawFallbackCount > 0 && onSwitchToRaw && (
          <button
            type="button"
            onClick={onSwitchToRaw}
            className="inline-flex items-center gap-1 rounded-md border border-indigo-500/35 bg-indigo-500/10 px-2 py-0.5 text-[11px] font-medium text-indigo-700 hover:bg-indigo-500/20 dark:text-indigo-300"
          >
            <Code2 className="h-3 w-3" />
            <span>Matched in raw source ({rawFallbackCount}) · View Raw</span>
          </button>
        )}
      </div>

      <div className="flex shrink-0 items-center gap-1">
        <button
          type="button"
          disabled={matchCount <= 1}
          onClick={onPrev}
          aria-label="Previous match"
          title="Previous match"
          className="rounded-md border border-[var(--border-hairline)] p-1 text-[var(--ink-secondary)] hover:border-indigo-400 hover:text-[var(--ink-primary)] disabled:cursor-not-allowed disabled:opacity-40"
        >
          <ChevronUp className="h-3.5 w-3.5" />
        </button>
        <button
          type="button"
          disabled={matchCount <= 1}
          onClick={onNext}
          aria-label="Next match"
          title="Next match"
          className="rounded-md border border-[var(--border-hairline)] p-1 text-[var(--ink-secondary)] hover:border-indigo-400 hover:text-[var(--ink-primary)] disabled:cursor-not-allowed disabled:opacity-40"
        >
          <ChevronDown className="h-3.5 w-3.5" />
        </button>
        {onClear && (
          <button
            type="button"
            onClick={onClear}
            aria-label="Clear search highlight"
            title="Clear highlight"
            className="ml-0.5 rounded-md p-1 text-[var(--ink-muted)] hover:bg-[var(--bg-subtle)] hover:text-[var(--ink-primary)]"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        )}
      </div>
    </div>
  );
}
