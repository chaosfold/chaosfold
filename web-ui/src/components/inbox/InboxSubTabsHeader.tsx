import { Activity, FlaskConical, Inbox, MessageSquareText, Wand2 } from 'lucide-react';

export type InboxSubTab = 'learnings' | 'reflections' | 'conversations' | 'evals' | 'traces';

interface InboxSubTabsHeaderProps {
  subTab: InboxSubTab;
  learningsCount: number | null;
  proposalsCount: number | null;
  proposalsCapped?: boolean;
  transcriptTotal: number | null;
  evalsTotal: number | null;
  tracesCount: number | null;
  tracesCapped?: boolean;
  onSelectTab: (tab: InboxSubTab) => void;
}

function formatTabBadge(count: number | null, capped = false): string {
  if (count === null) return '';
  return ` (${count}${capped ? '+' : ''})`;
}

export function InboxSubTabsHeader({
  subTab,
  learningsCount,
  proposalsCount,
  proposalsCapped = false,
  transcriptTotal,
  evalsTotal,
  tracesCount,
  tracesCapped = false,
  onSelectTab,
}: InboxSubTabsHeaderProps) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-2.5 border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3.5 py-2.5 sm:gap-3 sm:px-5 sm:py-3">
      <div className="min-w-0">
        <h1 className="text-base font-bold tracking-tight">
          Learning Inbox, Behavior Evals &amp; Traces
        </h1>
        <p className="text-xs text-[var(--ink-secondary)]">
          Append-only raw learnings (isolated from default recall), regression eval gates, and
          recall trace audits
        </p>
      </div>
      <div className="no-scrollbar flex max-w-full items-center gap-1 overflow-x-auto rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-1 text-xs">
        <button
          type="button"
          onClick={() => onSelectTab('learnings')}
          className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium sm:px-3 ${
            subTab === 'learnings' ? 'bg-indigo-600 text-white' : 'text-[var(--ink-secondary)]'
          }`}
        >
          <Inbox className="h-3.5 w-3.5 shrink-0" /> Learning Inbox{formatTabBadge(learningsCount)}
        </button>
        <button
          type="button"
          onClick={() => onSelectTab('reflections')}
          className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium sm:px-3 ${
            subTab === 'reflections' ? 'bg-indigo-600 text-white' : 'text-[var(--ink-secondary)]'
          }`}
        >
          <Wand2 className="h-3.5 w-3.5 shrink-0" /> Reflections
          {formatTabBadge(proposalsCount, proposalsCapped)}
        </button>
        <button
          type="button"
          onClick={() => onSelectTab('conversations')}
          className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium sm:px-3 ${
            subTab === 'conversations' ? 'bg-indigo-600 text-white' : 'text-[var(--ink-secondary)]'
          }`}
        >
          <MessageSquareText className="h-3.5 w-3.5 shrink-0" /> Cold Archive
          {formatTabBadge(transcriptTotal)}
        </button>
        <button
          type="button"
          onClick={() => onSelectTab('evals')}
          className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium sm:px-3 ${
            subTab === 'evals' ? 'bg-indigo-600 text-white' : 'text-[var(--ink-secondary)]'
          }`}
        >
          <FlaskConical className="h-3.5 w-3.5 shrink-0" /> Behavior Evals
          {formatTabBadge(evalsTotal)}
        </button>
        <button
          type="button"
          onClick={() => onSelectTab('traces')}
          className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium sm:px-3 ${
            subTab === 'traces' ? 'bg-indigo-600 text-white' : 'text-[var(--ink-secondary)]'
          }`}
        >
          <Activity className="h-3.5 w-3.5 shrink-0" /> Recall Traces
          {formatTabBadge(tracesCount, tracesCapped)}
        </button>
      </div>
    </div>
  );
}
