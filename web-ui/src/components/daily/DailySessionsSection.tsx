import { ChevronDown, ChevronRight, MessageSquare } from 'lucide-react';
import type { DailySessionSummary, TranscriptTurn } from '../../types';
import { MarkdownView } from '../MarkdownView';
import { computeTotalSessionTurns, formatTurnStamp } from './dailyActivity';
import type { DailySessionsState } from './useDailySessions';

function SessionTurnList({
  session,
  selectedDate,
  turns,
  loading,
  error,
  isMarkdown,
  isAllTurns,
  isOldestFirst,
  hasExtraSessionTurns,
  totalSessionTurns,
  onToggleOldestFirst,
  onToggleAllTurns,
  onRetry,
}: {
  session: DailySessionSummary;
  selectedDate: string;
  turns: TranscriptTurn[];
  loading: boolean;
  error: string | null;
  isMarkdown: boolean;
  isAllTurns: boolean;
  isOldestFirst: boolean;
  hasExtraSessionTurns: boolean;
  totalSessionTurns: number;
  onToggleOldestFirst: () => void;
  onToggleAllTurns: () => void;
  onRetry: () => void;
}) {
  return (
    <div className="mt-3 border-t border-[var(--border-hairline)] pt-2.5">
      <div className="mb-2 flex flex-wrap items-center justify-between gap-2 text-[11px] text-[var(--ink-secondary)]">
        <span className="font-mono-code">
          {loading && turns.length === 0
            ? 'Loading conversation turns…'
            : error && turns.length === 0
              ? 'Failed to load conversation turns'
              : isAllTurns
                ? `Showing all ${turns.length} session turn(s)`
                : `Showing ${turns.length} turn(s) on ${selectedDate}`}
        </span>
        <div className="flex flex-wrap items-center gap-1.5">
          {turns.length > 1 && (
            <button
              type="button"
              aria-pressed={isOldestFirst}
              onClick={onToggleOldestFirst}
              className={`inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[10px] font-medium transition ${
                isOldestFirst
                  ? 'border-indigo-500 bg-indigo-500/12 text-indigo-700 dark:text-indigo-300'
                  : 'border-[var(--border-hairline)] bg-[var(--bg-canvas)] text-[var(--ink-secondary)] hover:border-indigo-400'
              }`}
            >
              Oldest first
            </button>
          )}
          {hasExtraSessionTurns && (
            <button
              type="button"
              onClick={onToggleAllTurns}
              className={`inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[10px] font-medium transition ${
                isAllTurns
                  ? 'border-indigo-500 bg-indigo-500/12 text-indigo-700 dark:text-indigo-300'
                  : 'border-[var(--border-hairline)] bg-[var(--bg-canvas)] text-[var(--ink-secondary)] hover:border-indigo-400'
              }`}
            >
              {isAllTurns
                ? `Selected day only (${session.turn_count})`
                : `Load all turns (${totalSessionTurns})`}
            </button>
          )}
        </div>
      </div>
      {error && (
        <div
          role="alert"
          className="mb-2 flex items-center justify-between gap-2 rounded-lg border border-rose-500/35 bg-rose-500/10 px-2.5 py-1.5 text-[11px] text-rose-700 dark:text-rose-300"
        >
          <span>{error}</span>
          <button
            type="button"
            onClick={onRetry}
            className="shrink-0 rounded border border-rose-500/40 bg-[var(--bg-surface)] px-2 py-0.5 text-[10px] font-medium hover:bg-rose-500/10"
          >
            Retry
          </button>
        </div>
      )}
      {loading && turns.length === 0 ? (
        <p className="py-3 text-center text-[11px] text-[var(--ink-muted)]">
          Loading conversation turns…
        </p>
      ) : (
        <div className="max-h-[32rem] space-y-2.5 overflow-y-auto">
          {turns.map((t) => (
            <div
              key={t.turn_id}
              className={`rounded-xl border border-[var(--border-hairline)] p-3 text-xs ${
                t.role === 'user' ? 'bg-indigo-500/[0.04]' : 'bg-[var(--bg-canvas)]/70'
              }`}
            >
              <div className="mb-1.5 flex items-center justify-between gap-2 text-[10px] text-[var(--ink-muted)]">
                <div className="flex items-center gap-2">
                  <span className="font-semibold uppercase">{t.role}</span>
                  <span>#{t.turn_index}</span>
                </div>
                <span className="font-mono-code">{formatTurnStamp(t.timestamp)}</span>
              </div>
              {isMarkdown ? (
                <MarkdownView content={t.content} parseFrontmatter={false} />
              ) : (
                <p className="whitespace-pre-wrap leading-relaxed text-[var(--ink-primary)]">
                  {t.content}
                </p>
              )}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

function DailySessionCard({
  session,
  selectedDate,
  sessionsState,
  onOpenWorkstream,
}: {
  session: DailySessionSummary;
  selectedDate: string;
  sessionsState: DailySessionsState;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
}) {
  const isOpen = sessionsState.expandedSessionId === session.session_id;
  const isMarkdown = Boolean(sessionsState.markdownSessions[session.session_id]);
  const isAllTurns = Boolean(sessionsState.allTurnsSessions[session.session_id]);
  const isOldestFirst = Boolean(sessionsState.oldestFirstSessions[session.session_id]);
  const dayCacheKey = `${selectedDate}:${session.session_id}`;
  const daySlice = sessionsState.daySessionTurns[dayCacheKey];
  const fullSlice = sessionsState.fullSessionTurns[session.session_id];
  const totalSessionTurns = computeTotalSessionTurns(session, daySlice, fullSlice);
  const hasExtraSessionTurns = totalSessionTurns > session.turn_count;
  const activeSlice = isAllTurns ? fullSlice : daySlice;
  const loading = isAllTurns
    ? Boolean(sessionsState.fullTurnsLoading[session.session_id])
    : Boolean(sessionsState.dayTurnsLoading[dayCacheKey]);
  const error = isAllTurns
    ? (sessionsState.fullTurnsError[session.session_id] ?? null)
    : (sessionsState.dayTurnsError[dayCacheKey] ?? null);
  const rawTurns = activeSlice?.turns ?? [];
  const turns = isOldestFirst ? rawTurns : [...rawTurns].reverse();

  return (
    <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-3.5 text-xs">
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="font-mono-code text-[10px] text-[var(--ink-muted)]">
              {session.local_time}
            </span>
            <span className="rounded bg-rose-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-rose-700 dark:text-rose-300">
              {session.host}
            </span>
            <span className="font-mono-code text-[10px] text-[var(--ink-muted)]">
              {session.turn_count} turns · {session.user_turn_count} user
              {totalSessionTurns > session.turn_count ? ` (of ${totalSessionTurns} total)` : ''}
            </span>
            {session.deep_discussion && (
              <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-amber-800 dark:text-amber-300">
                Deep Discussion · {((session.total_chars ?? 0) / 1000).toFixed(1)}k chars
              </span>
            )}
            {session.workstream_slug && (
              <button
                onClick={() => onOpenWorkstream(session.workstream_slug, 'overview')}
                className="rounded bg-emerald-500/12 px-1.5 py-0.5 text-[10px] font-medium text-emerald-700 hover:underline dark:text-emerald-300"
              >
                {session.workstream_slug}
              </button>
            )}
          </div>
          <div className="mt-1 line-clamp-2 font-medium text-[var(--ink-primary)]">
            {session.latest_preview || session.preview || session.session_id}
          </div>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {isOpen && (
            <button
              type="button"
              aria-pressed={isMarkdown}
              onClick={() => sessionsState.toggleMarkdownSession(session.session_id)}
              className={`inline-flex items-center gap-1 rounded-lg border px-2.5 py-1 text-[11px] font-medium transition ${
                isMarkdown
                  ? 'border-indigo-500 bg-indigo-500/12 text-indigo-700 dark:text-indigo-300'
                  : 'border-[var(--border-hairline)] bg-[var(--bg-canvas)] text-[var(--ink-secondary)] hover:border-indigo-400'
              }`}
            >
              <span>Markdown</span>
            </button>
          )}
          <button
            onClick={() => void sessionsState.handleToggleSession(session)}
            className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-[11px] font-medium hover:border-indigo-400"
          >
            {isOpen ? (
              <ChevronDown className="h-3.5 w-3.5" />
            ) : (
              <ChevronRight className="h-3.5 w-3.5" />
            )}
            <span>{isOpen ? 'Hide turns' : 'Inspect turns'}</span>
          </button>
        </div>
      </div>

      {isOpen && (
        <SessionTurnList
          session={session}
          selectedDate={selectedDate}
          turns={turns}
          loading={loading}
          error={error}
          isMarkdown={isMarkdown}
          isAllTurns={isAllTurns}
          isOldestFirst={isOldestFirst}
          hasExtraSessionTurns={hasExtraSessionTurns}
          totalSessionTurns={totalSessionTurns}
          onToggleOldestFirst={() => sessionsState.toggleOldestFirstSession(session.session_id)}
          onToggleAllTurns={() =>
            void sessionsState.handleToggleAllTurns(session, totalSessionTurns)
          }
          onRetry={() => void sessionsState.handleRetryTurns(session, isAllTurns, totalSessionTurns)}
        />
      )}
    </div>
  );
}

export function DailySessionsSection({
  sessions,
  selectedDate,
  sessionsState,
  onOpenWorkstream,
}: {
  sessions: DailySessionSummary[];
  selectedDate: string;
  sessionsState: DailySessionsState;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
}) {
  return (
    <section className="space-y-2.5">
      <div className="flex items-center gap-2 text-xs font-semibold text-[var(--ink-secondary)]">
        <MessageSquare className="h-4 w-4 text-rose-500" />
        <span>Archived Conversations ({sessions.length})</span>
      </div>
      <div className="space-y-2">
        {sessions.map((s) => (
          <DailySessionCard
            key={s.session_id}
            session={s}
            selectedDate={selectedDate}
            sessionsState={sessionsState}
            onOpenWorkstream={onOpenWorkstream}
          />
        ))}
      </div>
    </section>
  );
}
