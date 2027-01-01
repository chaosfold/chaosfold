import { useEffect, useRef } from 'react';
import { ShieldAlert, Trash2 } from 'lucide-react';
import { CLI_BIN } from '../../branding';
import { formatShortDate } from '../../lib/api';
import { MarkdownView } from '../MarkdownView';
import type {
  CrossEntityHit,
  TranscriptPurgeResult,
  TranscriptSessionSummary,
  TranscriptTurn,
} from '../../types';

function PurgeNoticeBanner({
  purgeNotice,
  purgingSession,
  onRetryPurge,
  onDismiss,
}: {
  purgeNotice: TranscriptPurgeResult;
  purgingSession: boolean;
  onRetryPurge: (sessionId: string) => void;
  onDismiss: () => void;
}) {
  const pendingRechecks = purgeNotice.pending_remote_rechecks ?? 0;
  const hasIncompleteOrPending =
    purgeNotice.unresolved_remote_blobs > 0 ||
    pendingRechecks > 0 ||
    purgeNotice.retained_other_destinations > 0;
  const heading =
    purgeNotice.unresolved_remote_blobs > 0
      ? `Purge incomplete for ${purgeNotice.session_id}`
      : pendingRechecks > 0
        ? `Purged locally · remote cleanup pending for ${purgeNotice.session_id}`
        : purgeNotice.retained_other_destinations > 0
          ? `Purged on active destination · retained elsewhere for ${purgeNotice.session_id}`
          : `Purged ${purgeNotice.session_id}`;
  return (
    <div
      className={`mx-auto mb-4 flex max-w-3xl flex-wrap items-center justify-between gap-3 rounded-2xl border px-4 py-3 text-xs ${
        hasIncompleteOrPending
          ? 'border-amber-500/40 bg-amber-500/10 text-amber-800 dark:text-amber-200'
          : 'border-emerald-500/35 bg-emerald-500/10 text-emerald-800 dark:text-emerald-200'
      }`}
    >
      <div className="space-y-0.5">
        <div className="font-semibold">{heading}</div>
        <div className="text-[11px] opacity-90">
          Local blobs removed: {purgeNotice.removed_blobs} · Remote removed:{' '}
          {purgeNotice.removed_remote_blobs}
          {purgeNotice.unresolved_remote_blobs > 0 &&
            ` · Unresolved remote: ${purgeNotice.unresolved_remote_blobs} (reconnect Data Plane and retry)`}
          {pendingRechecks > 0 &&
            ` · Pending remote rechecks: ${pendingRechecks} (background sweeper monitoring cross-device uploads)`}
          {purgeNotice.retained_other_destinations > 0 &&
            ` · Retained on other destinations: ${purgeNotice.retained_other_destinations}`}
        </div>
      </div>
      <div className="flex items-center gap-2">
        {purgeNotice.unresolved_remote_blobs > 0 && (
          <button
            disabled={purgingSession}
            onClick={() => onRetryPurge(purgeNotice.session_id)}
            className="rounded-lg border border-amber-600/40 bg-amber-500/20 px-2.5 py-1 text-[11px] font-medium hover:bg-amber-500/30 disabled:opacity-50"
          >
            {purgingSession ? 'Retrying…' : 'Retry Purge'}
          </button>
        )}
        <button
          onClick={onDismiss}
          className="rounded-lg border border-current/25 px-2.5 py-1 text-[11px] hover:bg-black/5 dark:hover:bg-white/10"
        >
          Dismiss
        </button>
      </div>
    </div>
  );
}

function TranscriptTurnCard({
  turn: t,
  isHighlighted,
  highlightQuery,
  onClearHighlight,
}: {
  turn: TranscriptTurn;
  isHighlighted: boolean;
  highlightQuery?: string | null;
  onClearHighlight?: () => void;
}) {
  const cardRef = useRef<HTMLDivElement | null>(null);
  const scrolledTurnRef = useRef<string | null>(null);

  useEffect(() => {
    if (!isHighlighted) {
      scrolledTurnRef.current = null;
      return;
    }
    if (scrolledTurnRef.current === t.turn_id) return;
    scrolledTurnRef.current = t.turn_id;
    const hasMark = Boolean(cardRef.current?.querySelector('mark[data-search-hit="true"]'));
    if (!hasMark) {
      cardRef.current?.scrollIntoView?.({ block: 'center', inline: 'nearest' });
    }
  }, [isHighlighted, t.turn_id, highlightQuery]);

  return (
    <div
      ref={cardRef}
      data-turn-highlighted={isHighlighted ? 'true' : undefined}
      className={`space-y-2 rounded-2xl border p-4 text-xs ${
        isHighlighted
          ? 'border-indigo-500 bg-indigo-500/[0.06] ring-2 ring-indigo-500/30'
          : t.role === 'user'
            ? 'border-[var(--border-hairline)] bg-[var(--bg-surface)]'
            : 'border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70'
      }`}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-1.5">
          <span
            className={`rounded-full px-2 py-0.5 text-[10px] font-semibold uppercase ${
              t.role === 'user'
                ? 'bg-indigo-500/15 text-indigo-700 dark:text-indigo-300'
                : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)]'
            }`}
          >
            {t.role} #{t.turn_index}
          </span>
          {t.signal_tags.map((tag) => (
            <span
              key={tag}
              className="rounded-full bg-amber-500/15 px-2 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300"
            >
              {tag}
            </span>
          ))}
          {t.redacted && (
            <span className="inline-flex items-center gap-0.5 rounded-full bg-rose-500/15 px-2 py-0.5 text-[10px] font-medium text-rose-700 dark:text-rose-300">
              <ShieldAlert className="h-3 w-3" /> Redacted
            </span>
          )}
        </div>
        <span className="text-[10px] text-[var(--ink-muted)]">{formatShortDate(t.timestamp)}</span>
      </div>
      <MarkdownView
        content={t.content}
        parseFrontmatter={false}
        highlightQuery={isHighlighted ? highlightQuery : null}
        highlightDocId={`turn:${t.turn_id}`}
        onClearHighlight={isHighlighted ? onClearHighlight : undefined}
      />
      {t.tool_calls.length > 0 && (
        <div className="flex flex-wrap gap-1 pt-1">
          {t.tool_calls.map((tc, i) => (
            <span
              key={i}
              className="font-mono-code rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10px] text-[var(--ink-muted)]"
            >
              {tc.name}
              {tc.target ? `: ${tc.target}` : ''}
            </span>
          ))}
        </div>
      )}
    </div>
  );
}

function ColdSearchHitsPane({
  hits,
  searchExecuted,
  onClearHits,
  onOpenTurnRef,
}: {
  hits: CrossEntityHit[];
  searchExecuted: boolean;
  onClearHits: () => void;
  onOpenTurnRef: (tref: string) => void;
}) {
  if (hits.length === 0 && !searchExecuted) return null;
  return (
    <div className="max-h-48 space-y-1 overflow-y-auto border-b border-[var(--border-hairline)] bg-indigo-500/[0.04] p-2">
      <div className="flex items-center justify-between px-1 text-[10px] font-semibold uppercase text-indigo-700 dark:text-indigo-300">
        <span>Cold Search Hits ({hits.length})</span>
        <button onClick={onClearHits} className="hover:underline">
          Clear
        </button>
      </div>
      {hits.length === 0 ? (
        <div className="px-1 py-2 text-[11px] text-[var(--ink-muted)]">
          No archived turns matched your search.
        </div>
      ) : (
        hits.map((h) => (
          <button
            key={h.id}
            onClick={() => onOpenTurnRef(h.id)}
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-2 text-left text-[11px] hover:border-indigo-400"
          >
            <div className="font-mono-code text-[10px] text-indigo-600 dark:text-indigo-400">
              {h.id}
            </div>
            <div className="mt-0.5 line-clamp-2 text-[var(--ink-secondary)]">{h.snippet}</div>
          </button>
        ))
      )}
    </div>
  );
}

function ConversationSessionCard({
  session: s,
  selected,
  onSelect,
}: {
  session: TranscriptSessionSummary;
  selected: boolean;
  onSelect: (sessionId: string) => void;
}) {
  const undreamed = s.dreamed_up_to_turn < s.turn_count - 1;
  return (
    <button
      onClick={() => onSelect(s.session_id)}
      className={`w-full rounded-xl p-2.5 text-left text-xs transition ${
        selected ? 'border border-indigo-500/35 bg-indigo-500/12' : 'hover:bg-[var(--bg-canvas)]'
      }`}
    >
      <div className="flex items-center justify-between gap-2">
        <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] font-semibold uppercase">
          {s.host}
        </span>
        <span
          className={`rounded-full px-1.5 py-0.5 text-[10px] ${
            undreamed
              ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
              : 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
          }`}
        >
          {undreamed ? 'undreamed' : 'dreamed'}
        </span>
      </div>
      <div className="font-mono-code mt-1 truncate text-[11px] font-medium">{s.session_id}</div>
      <div className="mt-1 flex items-center justify-between text-[10px] text-[var(--ink-muted)]">
        <span>
          {s.turn_count} turns · {s.signal_count} signals
        </span>
        <span>{formatShortDate(s.last_ts)}</span>
      </div>
    </button>
  );
}

function ConversationsSidebar({
  tSearchQuery,
  tSearchHits,
  searchExecuted = false,
  tHost,
  tUndreamedOnly,
  transcriptSessions,
  transcriptTotal = 0,
  selectedSessionId,
  hasError = false,
  onSearchQueryChange,
  onSearchSubmit,
  onClearHits,
  onHostChange,
  onUndreamedChange,
  onOpenTurnRef,
  onSelectSession,
  onLoadMoreSessions,
}: {
  tSearchQuery: string;
  tSearchHits: CrossEntityHit[];
  searchExecuted?: boolean;
  tHost: string;
  tUndreamedOnly: boolean;
  transcriptSessions: TranscriptSessionSummary[];
  transcriptTotal?: number;
  selectedSessionId: string | undefined;
  hasError?: boolean;
  onSearchQueryChange: (q: string) => void;
  onSearchSubmit: () => void;
  onClearHits: () => void;
  onHostChange: (host: string) => void;
  onUndreamedChange: (checked: boolean) => void;
  onOpenTurnRef: (tref: string) => void;
  onSelectSession: (sessionId: string) => void;
  onLoadMoreSessions?: () => void;
}) {
  return (
    <div className="flex max-h-64 w-full shrink-0 flex-col border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] md:max-h-none md:w-96 md:border-b-0 md:border-r">
      <div className="space-y-2 border-b border-[var(--border-hairline)] p-3 text-xs">
        <div className="flex gap-1.5">
          <input
            value={tSearchQuery}
            onChange={(e) => onSearchQueryChange(e.target.value)}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing) return;
              if (e.key === 'Enter') onSearchSubmit();
            }}
            placeholder="Opt-in cold archive search (excluded from default recall)…"
            className="flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
          />
          <button
            onClick={onSearchSubmit}
            className="rounded-lg bg-indigo-600 px-2.5 py-1.5 text-[11px] font-medium text-white hover:bg-indigo-500"
          >
            Search
          </button>
        </div>
        <div className="flex items-center justify-between gap-2 text-[11px]">
          <select
            aria-label="Filter host"
            value={tHost}
            onChange={(e) => onHostChange(e.target.value)}
            className="rounded border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5"
          >
            <option value="all">All hosts</option>
            <option value="antigravity">antigravity</option>
            <option value="codex">codex</option>
            <option value="claude-code">claude-code</option>
            <option value="cursor">cursor</option>
            <option value="generic">generic</option>
          </select>
          <label className="inline-flex items-center gap-1.5 text-[var(--ink-secondary)]">
            <input
              type="checkbox"
              checked={tUndreamedOnly}
              onChange={(e) => onUndreamedChange(e.target.checked)}
            />
            Undreamed only
          </label>
        </div>
      </div>

      <ColdSearchHitsPane
        hits={tSearchHits}
        searchExecuted={searchExecuted}
        onClearHits={onClearHits}
        onOpenTurnRef={onOpenTurnRef}
      />

      <div className="flex-1 space-y-1 overflow-y-auto p-2">
        {!hasError && transcriptSessions.length === 0 ? (
          <div className="p-6 text-center text-xs text-[var(--ink-muted)]">
            No archived conversations yet. Sessions auto-archive on agent Stop hook or via{' '}
            <code className="font-mono-code">{CLI_BIN} ingest-transcript</code>.
          </div>
        ) : (
          <>
            {transcriptSessions.map((s) => (
              <ConversationSessionCard
                key={s.session_id}
                session={s}
                selected={selectedSessionId === s.session_id}
                onSelect={onSelectSession}
              />
            ))}
            {transcriptTotal > transcriptSessions.length && onLoadMoreSessions && (
              <button
                type="button"
                onClick={onLoadMoreSessions}
                className="w-full rounded-lg border border-[var(--border-hairline)] py-1.5 text-[11px] font-medium text-[var(--ink-secondary)] hover:bg-[var(--bg-canvas)]"
              >
                Load more ({transcriptSessions.length} of {transcriptTotal})
              </button>
            )}
          </>
        )}
      </div>
    </div>
  );
}

interface ConversationsTabPanelProps {
  tSearchQuery: string;
  tSearchHits: CrossEntityHit[];
  searchExecuted?: boolean;
  tHost: string;
  tUndreamedOnly: boolean;
  transcriptSessions: TranscriptSessionSummary[];
  transcriptTotal?: number;
  selectedSession: TranscriptSessionSummary | null;
  sessionTurns: TranscriptTurn[];
  highlightTurnIdx: number | null;
  highlightQuery?: string | null;
  purgingSession: boolean;
  purgeNotice: TranscriptPurgeResult | null;
  error?: string | null;
  onRetry?: () => void;
  onDismissError?: () => void;
  onLoadMoreSessions?: () => void;
  onLoadMoreTurns?: () => void;
  onSearchQueryChange: (q: string) => void;
  onSearchSubmit: () => void;
  onClearHits: () => void;
  onClearHighlight?: () => void;
  onHostChange: (host: string) => void;
  onUndreamedChange: (checked: boolean) => void;
  onOpenTurnRef: (tref: string) => void;
  onSelectSession: (sessionId: string) => void;
  onPurgeSession: (sessionId: string) => void;
  onDismissPurgeNotice: () => void;
}

export function ConversationsTabPanel(props: ConversationsTabPanelProps) {
  return (
    <div className="flex flex-1 flex-col overflow-y-auto md:flex-row md:overflow-hidden">
      <ConversationsSidebar
        tSearchQuery={props.tSearchQuery}
        tSearchHits={props.tSearchHits}
        searchExecuted={props.searchExecuted}
        tHost={props.tHost}
        tUndreamedOnly={props.tUndreamedOnly}
        transcriptSessions={props.transcriptSessions}
        transcriptTotal={props.transcriptTotal}
        selectedSessionId={props.selectedSession?.session_id}
        hasError={Boolean(props.error)}
        onSearchQueryChange={props.onSearchQueryChange}
        onSearchSubmit={props.onSearchSubmit}
        onClearHits={props.onClearHits}
        onHostChange={props.onHostChange}
        onUndreamedChange={props.onUndreamedChange}
        onOpenTurnRef={props.onOpenTurnRef}
        onSelectSession={props.onSelectSession}
        onLoadMoreSessions={props.onLoadMoreSessions}
      />

      <div className="flex-1 overflow-y-auto p-6">
        {props.error && (
          <div
            role="alert"
            className="mx-auto mb-4 flex max-w-3xl flex-wrap items-center justify-between gap-2 rounded-2xl border border-rose-500/35 bg-rose-500/10 px-4 py-2.5 text-xs text-rose-700 dark:text-rose-300"
          >
            <span>{props.error}</span>
            <div className="flex items-center gap-2">
              {props.onRetry && (
                <button
                  type="button"
                  onClick={props.onRetry}
                  className="rounded-md border border-rose-500/40 bg-[var(--bg-surface)] px-2.5 py-0.5 font-medium"
                >
                  Retry
                </button>
              )}
              {props.onDismissError && (
                <button type="button" onClick={props.onDismissError} className="underline">
                  Dismiss
                </button>
              )}
            </div>
          </div>
        )}
        {props.purgeNotice && (
          <PurgeNoticeBanner
            purgeNotice={props.purgeNotice}
            purgingSession={props.purgingSession}
            onRetryPurge={props.onPurgeSession}
            onDismiss={props.onDismissPurgeNotice}
          />
        )}
        {props.selectedSession ? (
          <div className="mx-auto max-w-3xl space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 text-xs">
              <div>
                <div className="flex items-center gap-2">
                  <span className="font-mono-code text-sm font-bold">
                    {props.selectedSession.session_id}
                  </span>
                  <span className="rounded bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] uppercase">
                    {props.selectedSession.host}
                  </span>
                </div>
                <div className="mt-1 text-[11px] text-[var(--ink-muted)]">
                  {props.selectedSession.cwd || '—'} · dreamed watermark:{' '}
                  {props.selectedSession.dreamed_up_to_turn < 0
                    ? 'undreamed'
                    : `#${props.selectedSession.dreamed_up_to_turn}`}
                </div>
              </div>
              <button
                disabled={props.purgingSession}
                onClick={() => props.onPurgeSession(props.selectedSession!.session_id)}
                className="inline-flex items-center gap-1 rounded-lg border border-rose-500/35 px-3 py-1.5 text-[11px] font-medium text-rose-600 hover:bg-rose-500/10 disabled:opacity-50"
              >
                <Trash2 className="h-3.5 w-3.5" />
                {props.purgingSession ? 'Purging…' : 'Purge Session'}
              </button>
            </div>

            <div className="space-y-3">
              {props.sessionTurns.map((t) => (
                <TranscriptTurnCard
                  key={t.turn_id}
                  turn={t}
                  isHighlighted={props.highlightTurnIdx === t.turn_index}
                  highlightQuery={props.highlightQuery}
                  onClearHighlight={props.onClearHighlight}
                />
              ))}
              {props.selectedSession.turn_count > props.sessionTurns.length && props.onLoadMoreTurns && (
                <button
                  type="button"
                  onClick={props.onLoadMoreTurns}
                  className="w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] py-2 text-xs font-medium text-[var(--ink-secondary)] hover:border-indigo-400"
                >
                  Load more turns (showing {props.sessionTurns.length} of{' '}
                  {props.selectedSession.turn_count})
                </button>
              )}
            </div>
          </div>
        ) : (
          <div className="flex h-full items-center justify-center text-sm text-[var(--ink-muted)]">
            Select an archived conversation session on the left.
          </div>
        )}
      </div>
    </div>
  );
}
