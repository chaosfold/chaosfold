import { CalendarDays, RefreshCw, Sparkles, X } from 'lucide-react';
import type { DailyDaySummary } from '../../types';

function DailyRollupCard({
  day,
  active,
  maxDayEvents,
  onSelect,
}: {
  day: DailyDaySummary;
  active: boolean;
  maxDayEvents: number;
  onSelect: () => void;
}) {
  const barPct = Math.max(8, Math.round((day.total_events / maxDayEvents) * 100));
  return (
    <button
      onClick={onSelect}
      className={`w-full rounded-xl border p-2.5 text-left transition ${
        active
          ? 'border-indigo-500 bg-indigo-500/8 shadow-xs'
          : 'border-[var(--border-hairline)] bg-[var(--bg-canvas)]/60 hover:border-indigo-400/60'
      }`}
    >
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-1.5">
          <span className="font-mono-code text-xs font-semibold">{day.date}</span>
          <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.2 text-[10px] text-[var(--ink-muted)]">
            {day.weekday}
          </span>
          {day.has_note && (
            <Sparkles className="h-3 w-3 text-amber-500" aria-label="Has Daily Note" />
          )}
        </div>
        <span className="text-[10px] tabular-nums text-[var(--ink-muted)]">
          {day.total_events} events
        </span>
      </div>
      {day.headline && (
        <div className="mt-1 truncate text-[11px] font-medium text-[var(--ink-primary)]">
          {day.headline}
        </div>
      )}
      <div className="mt-1.5 h-1 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
        <div className="h-full rounded-full bg-indigo-500/75" style={{ width: `${barPct}%` }} />
      </div>
      <div className="mt-1 flex flex-wrap items-center gap-1 text-[10px] text-[var(--ink-muted)]">
        {day.session_count > 0 && (
          <span className="rounded bg-rose-500/12 px-1.5 py-0.2 text-rose-700 dark:text-rose-300">
            {day.session_count} chat{day.session_count > 1 ? 's' : ''}
          </span>
        )}
        {day.workstreams.slice(0, 2).map((ws) => (
          <span
            key={ws}
            className="max-w-[110px] truncate rounded bg-[var(--bg-subtle)] px-1.5 py-0.2"
          >
            {ws}
          </span>
        ))}
      </div>
    </button>
  );
}

function DailySyncControls({
  demoMode,
  statusPending,
  syncing,
  syncMessage,
  syncError,
  onSyncSessions,
}: {
  demoMode?: boolean;
  statusPending?: boolean;
  syncing: boolean;
  syncMessage: string | null;
  syncError: string | null;
  onSyncSessions: () => void;
}) {
  const syncTitle = demoMode
    ? 'Host chat sync is disabled in Sandbox Demo so your real chats stay isolated.'
    : statusPending
      ? 'Waiting for daemon status before syncing local host chats.'
      : undefined;
  return (
    <>
      <div className="flex items-center justify-end gap-2 text-[11px]">
        <button
          onClick={onSyncSessions}
          disabled={syncing || demoMode || statusPending}
          title={syncTitle}
          className="inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[10px] font-medium text-[var(--ink-secondary)] hover:border-indigo-400 disabled:opacity-50"
        >
          <RefreshCw className={`h-3 w-3 ${syncing ? 'animate-spin' : ''}`} />
          <span>Sync Chats</span>
        </button>
      </div>
      {syncMessage && (
        <div className="rounded-lg bg-emerald-500/10 px-2 py-1 text-[10px] text-emerald-700 dark:text-emerald-300">
          {syncMessage}
        </div>
      )}
      {syncError && (
        <div
          role="alert"
          className="rounded-lg bg-rose-500/10 px-2 py-1 text-[10px] text-rose-700 dark:text-rose-300"
        >
          {syncError}
        </div>
      )}
    </>
  );
}

function DailyRollupList({
  days,
  rangeDays,
  selectedDate,
  maxDayEvents,
  rollupError,
  onRetryRollup,
  onSelectDate,
  onCloseMobileDays,
}: {
  days: DailyDaySummary[];
  rangeDays: number;
  selectedDate: string;
  maxDayEvents: number;
  rollupError: string | null;
  onRetryRollup?: () => void;
  onSelectDate: (date: string) => void;
  onCloseMobileDays: () => void;
}) {
  return (
    <div className="flex-1 space-y-1.5 overflow-y-auto p-2.5">
      {rollupError && (
        <div
          role="alert"
          className="flex items-center justify-between gap-2 rounded-xl border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-[11px] text-rose-700 dark:text-rose-300"
        >
          <span>{rollupError}</span>
          {onRetryRollup && (
            <button type="button" onClick={onRetryRollup} className="shrink-0 font-semibold underline">
              Retry
            </button>
          )}
        </div>
      )}
      {days.length === 0 ? (
        !rollupError && (
          <div className="rounded-xl border border-dashed border-[var(--border-hairline)] p-6 text-center text-xs text-[var(--ink-muted)]">
            No recorded activity in the last {rangeDays} days.
          </div>
        )
      ) : (
        days.map((d) => (
          <DailyRollupCard
            key={d.date}
            day={d}
            active={d.date === selectedDate}
            maxDayEvents={maxDayEvents}
            onSelect={() => {
              onSelectDate(d.date);
              onCloseMobileDays();
            }}
          />
        ))
      )}
    </div>
  );
}

export function DailySidebar({
  mobileShowDays,
  rangeDays,
  days,
  rollupError = null,
  onRetryRollup,
  selectedDate,
  todayStr,
  yesterdayStr,
  maxDayEvents,
  demoMode,
  statusPending,
  syncing,
  syncMessage,
  syncError,
  onSelectRangeDays,
  onSelectDate,
  onCloseMobileDays,
  onSyncSessions,
}: {
  mobileShowDays: boolean;
  rangeDays: number;
  days: DailyDaySummary[];
  rollupError?: string | null;
  onRetryRollup?: () => void;
  selectedDate: string;
  todayStr: string;
  yesterdayStr: string;
  maxDayEvents: number;
  demoMode?: boolean;
  statusPending?: boolean;
  syncing: boolean;
  syncMessage: string | null;
  syncError: string | null;
  onSelectRangeDays: (days: number) => void;
  onSelectDate: (date: string) => void;
  onCloseMobileDays: () => void;
  onSyncSessions: () => void;
}) {
  return (
    <aside
      className={`${
        mobileShowDays ? 'flex' : 'hidden md:flex'
      } w-full shrink-0 flex-col border-r border-[var(--border-hairline)] bg-[var(--bg-surface)] md:w-76`}
    >
      <div className="space-y-2.5 border-b border-[var(--border-hairline)] p-3.5">
        <div className="flex items-center justify-between">
          <div className="flex items-center gap-1.5 text-xs font-semibold">
            <CalendarDays className="h-4 w-4 text-indigo-600 dark:text-indigo-400" />
            <span>Daily Episodic Log</span>
          </div>
          <div className="flex items-center gap-1.5">
            <div className="flex rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-[10px]">
              {[14, 30, 90].map((d) => (
                <button
                  key={d}
                  onClick={() => onSelectRangeDays(d)}
                  className={`rounded px-1.5 py-0.5 font-medium transition ${
                    rangeDays === d
                      ? 'bg-[var(--bg-surface)] text-[var(--ink-primary)] shadow-xs'
                      : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                  }`}
                >
                  {d}d
                </button>
              ))}
            </div>
            <button
              type="button"
              aria-label="Close days sidebar"
              onClick={onCloseMobileDays}
              className="rounded-md p-1 text-[var(--ink-muted)] hover:bg-[var(--bg-subtle)] hover:text-[var(--ink-primary)] md:hidden"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
        </div>

        <div className="flex items-center gap-1.5">
          <button
            onClick={() => {
              onSelectDate(todayStr);
              onCloseMobileDays();
            }}
            className={`flex-1 rounded-lg border px-2 py-1 text-[11px] font-medium transition ${
              selectedDate === todayStr
                ? 'border-indigo-500 bg-indigo-500/10 text-indigo-700 dark:text-indigo-300'
                : 'border-[var(--border-hairline)] bg-[var(--bg-canvas)] text-[var(--ink-secondary)] hover:border-indigo-400'
            }`}
          >
            Today
          </button>
          <button
            onClick={() => {
              onSelectDate(yesterdayStr);
              onCloseMobileDays();
            }}
            className={`flex-1 rounded-lg border px-2 py-1 text-[11px] font-medium transition ${
              selectedDate === yesterdayStr
                ? 'border-indigo-500 bg-indigo-500/10 text-indigo-700 dark:text-indigo-300'
                : 'border-[var(--border-hairline)] bg-[var(--bg-canvas)] text-[var(--ink-secondary)] hover:border-indigo-400'
            }`}
          >
            Yesterday
          </button>
        </div>

        <input
          type="date"
          aria-label="Jump to date"
          value={selectedDate}
          onChange={(e) => {
            if (e.target.value) {
              onSelectDate(e.target.value);
              onCloseMobileDays();
            }
          }}
          className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs"
        />

        <DailySyncControls
          demoMode={demoMode}
          statusPending={statusPending}
          syncing={syncing}
          syncMessage={syncMessage}
          syncError={syncError}
          onSyncSessions={onSyncSessions}
        />
      </div>

      <DailyRollupList
        days={days}
        rangeDays={rangeDays}
        selectedDate={selectedDate}
        maxDayEvents={maxDayEvents}
        rollupError={rollupError}
        onRetryRollup={onRetryRollup}
        onSelectDate={onSelectDate}
        onCloseMobileDays={onCloseMobileDays}
      />
    </aside>
  );
}
