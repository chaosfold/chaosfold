import { AlertTriangle, Clock, Compass, Inbox, Network, Search } from 'lucide-react';
import type { GraphOverviewResponse } from '../../types';
import type { MemoryStudioMode } from './useMemoryStudio';

interface MemoryStudioHeaderProps {
  mode: MemoryStudioMode;
  overview: GraphOverviewResponse | null;
  pendingInboxCount: number;
  onChangeMode: (mode: MemoryStudioMode) => void;
  onShowIslands: () => void;
  onOpenInbox?: () => void;
}

export function MemoryStudioHeader({
  mode,
  overview,
  pendingInboxCount,
  onChangeMode,
  onShowIslands,
  onOpenInbox,
}: MemoryStudioHeaderProps) {
  const initRootCount = overview?.init_keys.length ?? 0;

  return (
    <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] px-5 py-3">
      <div>
        <h1 className="text-base font-bold tracking-tight">
          Memory Graph & White-Box Search Studio
        </h1>
        <p className="text-xs text-[var(--ink-secondary)]">
          Graph-First Reasoning Navigation ({initRootCount} init roots ·{' '}
          {overview?.nodes.length ?? 0} memories · {overview?.edges.length ?? 0} typed edges)
        </p>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        {(overview?.unreachable_count ?? 0) > 0 && (
          <button
            onClick={onShowIslands}
            className="inline-flex items-center gap-1.5 rounded-xl border border-amber-500/40 bg-amber-500/12 px-3 py-1.5 text-xs font-semibold text-amber-800 transition hover:bg-amber-500/20 dark:text-amber-200"
          >
            <AlertTriangle className="h-3.5 w-3.5" />
            <span>Islands ({overview?.unreachable_count})</span>
          </button>
        )}
        {pendingInboxCount > 0 && onOpenInbox && (
          <button
            onClick={onOpenInbox}
            className="inline-flex items-center gap-1.5 rounded-xl border border-amber-500/35 bg-amber-500/10 px-3 py-1.5 text-xs font-semibold text-amber-800 transition hover:bg-amber-500/20 dark:text-amber-300"
          >
            <Inbox className="h-3.5 w-3.5" />
            <span>Inbox ({pendingInboxCount})</span>
          </button>
        )}
        <div className="no-scrollbar flex max-w-full items-center gap-1 overflow-x-auto rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-1 text-xs">
          <button
            onClick={() => onChangeMode('navigate')}
            className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium transition sm:px-3 ${
              mode === 'navigate'
                ? 'bg-indigo-600 text-white'
                : 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
            }`}
          >
            <Compass className="h-3.5 w-3.5 shrink-0" /> Graph-First Walk
          </button>
          <button
            onClick={() => onChangeMode('map')}
            className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium transition sm:px-3 ${
              mode === 'map'
                ? 'bg-indigo-600 text-white'
                : 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
            }`}
          >
            <Network className="h-3.5 w-3.5 shrink-0" /> Full Constellation (
            {overview?.nodes.length ?? 0})
          </button>
          <button
            onClick={() => onChangeMode('recent')}
            className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium transition sm:px-3 ${
              mode === 'recent'
                ? 'bg-indigo-600 text-white'
                : 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
            }`}
          >
            <Clock className="h-3.5 w-3.5 shrink-0" /> Recent Updates
          </button>
          <button
            onClick={() => onChangeMode('locate')}
            className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium transition sm:px-3 ${
              mode === 'locate'
                ? 'bg-indigo-600 text-white'
                : 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
            }`}
          >
            <Search className="h-3.5 w-3.5 shrink-0" /> White-Box Search Lab
          </button>
        </div>
      </div>
    </div>
  );
}
