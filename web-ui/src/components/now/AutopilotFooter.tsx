import { useState } from 'react';
import { CLI_BIN } from '../../branding';
import { Activity, Brain, Database, Inbox, Terminal } from 'lucide-react';
import type {
  ActivityItem,
  AssetRecord,
  DailyDaySummary,
  GraphOverviewResponse,
  SessionRecord,
  StatusResponse,
} from '../../types';
import {
  ACTIVE_AGENTS_COLLAPSED_LIMIT,
  build14DayHeatmap,
  computeDomainBars,
  DOMAIN_PALETTE,
  formatCadenceTooltip,
  heatTileClass,
  sortActiveSessions,
} from './nowSelectors';

function ActiveAgentsStrip({ sessions }: { sessions: SessionRecord[] }) {
  const [agentsExpanded, setAgentsExpanded] = useState(false);
  const sortedActiveSessions = sortActiveSessions(sessions);
  const hiddenAgentsCount = Math.max(
    0,
    sortedActiveSessions.length - ACTIVE_AGENTS_COLLAPSED_LIMIT
  );
  const visibleActiveSessions = agentsExpanded
    ? sortedActiveSessions
    : sortedActiveSessions.slice(0, ACTIVE_AGENTS_COLLAPSED_LIMIT);

  return (
    <div className="mt-3 border-t border-[var(--border-hairline)]/70 pt-2.5 text-[11px]">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 font-medium text-[var(--ink-secondary)]">
          <Terminal className="h-3.5 w-3.5 text-emerald-500" />
          Active Agents ({sortedActiveSessions.length})
        </div>
        {hiddenAgentsCount > 0 ? (
          <button
            type="button"
            aria-expanded={agentsExpanded}
            aria-label={agentsExpanded ? 'Collapse active agents' : 'Show all active agents'}
            onClick={() => setAgentsExpanded((prev) => !prev)}
            className="inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[10px] font-medium text-[var(--ink-secondary)] transition hover:border-indigo-400 hover:text-indigo-600 dark:hover:text-indigo-400"
          >
            {agentsExpanded ? 'Show fewer' : `Show all (${sortedActiveSessions.length})`}
          </button>
        ) : (
          sortedActiveSessions.length === 0 && (
            <code className="font-mono-code text-[10px] text-[var(--ink-muted)]">
              {CLI_BIN} install --claude --codex --antigravity --cursor
            </code>
          )
        )}
      </div>
      {sortedActiveSessions.length > 0 && (
        <div className="mt-2 flex flex-wrap gap-1.5">
          {visibleActiveSessions.map((s) => {
            const location = s.cwd || s.repo_root || 'no project';
            return (
              <span
                key={s.session_id}
                title={`${s.client_name} · ${location} · ${s.touched_files.length} edits`}
                className="inline-flex max-w-full items-center gap-1.5 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[10px]"
              >
                <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-emerald-500" />
                <span className="shrink-0 font-medium">{s.client_name}</span>
                <span className="font-mono-code truncate text-[var(--ink-muted)]">
                  {location} · {s.touched_files.length} edits
                </span>
              </span>
            );
          })}
          {!agentsExpanded && hiddenAgentsCount > 0 && (
            <button
              type="button"
              onClick={() => setAgentsExpanded(true)}
              className="inline-flex items-center rounded-full border border-dashed border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[10px] font-medium text-[var(--ink-secondary)] transition hover:border-indigo-400 hover:text-indigo-600 dark:hover:text-indigo-400"
            >
              +{hiddenAgentsCount} more
            </button>
          )}
        </div>
      )}
    </div>
  );
}

function AgentAutopilotCard({
  status,
  graph,
  assets,
  onNavigateTab,
}: {
  status: StatusResponse | null;
  graph: GraphOverviewResponse | null;
  assets: AssetRecord[];
  onNavigateTab: (tab: string) => void;
}) {
  const counts = status?.counts ?? {};
  const describedAssetsCount = assets.filter(
    (a) => a.descriptor.catalog_status === 'described'
  ).length;
  const { domainBars, totalGraphNodes } = computeDomainBars(graph);

  return (
    <section className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 lg:col-span-7">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2 text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
          <Brain className="h-3.5 w-3.5 text-indigo-500" />
          Agent Memory &amp; Catalog Autopilot
        </div>
        <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
          <button
            onClick={() => onNavigateTab('memory')}
            className="inline-flex items-center gap-1 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 hover:border-indigo-400"
          >
            <Brain className="h-3 w-3 text-indigo-500" />
            {counts.memories ?? 0} memories
          </button>
          <button
            onClick={() => onNavigateTab('assets')}
            className="inline-flex items-center gap-1 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 hover:border-sky-400"
          >
            <Database className="h-3 w-3 text-sky-500" />
            {describedAssetsCount}/{assets.length} Data Cards
          </button>
          <button
            onClick={() => onNavigateTab('inbox')}
            className="inline-flex items-center gap-1 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 hover:border-amber-400"
          >
            <Inbox className="h-3 w-3 text-amber-500" />
            {counts.learnings ?? 0} learnings · {counts.eval_cases ?? 0} evals
          </button>
        </div>
      </div>

      {domainBars.length > 0 ? (
        <div className="mt-3 space-y-1.5">
          <div className="flex h-2 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
            {domainBars.map(([domain, count], idx) => (
              <button
                key={domain}
                onClick={() => onNavigateTab('memory')}
                title={`${domain}: ${count} memories`}
                style={{ width: `${Math.max(4, (count / Math.max(1, totalGraphNodes)) * 100)}%` }}
                className={`${DOMAIN_PALETTE[idx % DOMAIN_PALETTE.length]} transition-opacity hover:opacity-85`}
              />
            ))}
          </div>
          <div className="flex flex-wrap gap-2 text-[10px]">
            {domainBars.map(([domain, count], idx) => (
              <button
                key={domain}
                onClick={() => onNavigateTab('memory')}
                className="inline-flex items-center gap-1 text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]"
              >
                <span
                  className={`h-2 w-2 rounded-full ${DOMAIN_PALETTE[idx % DOMAIN_PALETTE.length]}`}
                />
                <span className="font-mono-code">{domain}</span>
                <span className="font-semibold tabular-nums">{count}</span>
              </button>
            ))}
          </div>
        </div>
      ) : (
        <div className="mt-2.5 text-xs text-[var(--ink-muted)]">No memory domains indexed yet.</div>
      )}

      <ActiveAgentsStrip sessions={status?.active_sessions ?? []} />
    </section>
  );
}

function CadenceHeatmapCard({
  dailyDays,
  activity,
  onNavigateTab,
  onOpenDailyDate,
}: {
  dailyDays: DailyDaySummary[] | null;
  activity: ActivityItem[];
  onNavigateTab: (tab: string) => void;
  onOpenDailyDate?: (date: string) => void;
}) {
  const heatmap = build14DayHeatmap(dailyDays, activity);
  const total14d = heatmap.reduce((acc, b) => acc + b.count, 0);
  const activeDays14d = heatmap.filter((b) => b.count > 0).length;
  const maxDayCount = heatmap.reduce((max, b) => Math.max(max, b.count), 0);

  return (
    <section className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 lg:col-span-5">
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-2 text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
          <Activity className="h-3.5 w-3.5 text-indigo-500" />
          14-Day Cadence
        </div>
        <span className="text-xs font-semibold tabular-nums text-indigo-600 dark:text-indigo-400">
          {total14d} events · {activeDays14d}/14d
        </span>
      </div>
      <p className="mt-1 text-[10px] text-[var(--ink-muted)]">
        Daily milestones, sessions, memories &amp; updates · click a day to inspect
      </p>
      <div className="mt-2.5 grid grid-cols-7 gap-1.5 sm:grid-cols-14">
        {heatmap.map((bucket) => (
          <button
            key={bucket.date}
            type="button"
            aria-label={`Inspect ${bucket.date} (${bucket.count} events)`}
            title={formatCadenceTooltip(bucket)}
            onClick={() =>
              onOpenDailyDate ? onOpenDailyDate(bucket.date) : onNavigateTab('daily')
            }
            className={`h-7 rounded-md border transition hover:ring-2 hover:ring-indigo-400/60 ${heatTileClass(bucket.count, maxDayCount)}`}
          />
        ))}
      </div>
      <div className="mt-2 flex items-center justify-between text-[10px] text-[var(--ink-muted)]">
        <span>{heatmap[0].date.slice(5)}</span>
        <div className="flex items-center gap-1">
          <span>Quiet</span>
          <span className="h-2 w-2 rounded-xs border border-[var(--border-hairline)] bg-[var(--bg-subtle)]" />
          <span className="h-2 w-2 rounded-xs bg-indigo-300/75" />
          <span className="h-2 w-2 rounded-xs bg-indigo-500/80" />
          <span className="h-2 w-2 rounded-xs bg-indigo-600" />
          <span>Active</span>
        </div>
        <span>Today</span>
      </div>
    </section>
  );
}

export function AutopilotFooter({
  status,
  graph,
  assets,
  dailyDays,
  activity,
  onNavigateTab,
  onOpenDailyDate,
}: {
  status: StatusResponse | null;
  graph: GraphOverviewResponse | null;
  assets: AssetRecord[];
  dailyDays: DailyDaySummary[] | null;
  activity: ActivityItem[];
  onNavigateTab: (tab: string) => void;
  onOpenDailyDate?: (date: string) => void;
}) {
  return (
    <div className="grid gap-4 lg:grid-cols-12">
      <AgentAutopilotCard
        status={status}
        graph={graph}
        assets={assets}
        onNavigateTab={onNavigateTab}
      />
      <CadenceHeatmapCard
        dailyDays={dailyDays}
        activity={activity}
        onNavigateTab={onNavigateTab}
        onOpenDailyDate={onOpenDailyDate}
      />
    </div>
  );
}
