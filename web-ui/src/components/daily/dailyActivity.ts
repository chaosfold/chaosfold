import { api } from '../../lib/api';
import type { DailySessionSummary, TranscriptTurn } from '../../types';

export interface CachedTurnSlice {
  turns: TranscriptTurn[];
  coveredUpTo: number;
  totalSessionTurns: number;
}

export const SOURCE_LABELS: Record<string, string> = {
  all: 'All',
  timeline: 'Milestones',
  workstream: 'Workstreams',
  workstream_ref: 'Docs',
  todo: 'Todos',
  learning: 'Learnings',
  memory: 'Memories',
  asset: 'Assets',
  session: 'Sessions',
};

export const SOURCE_BADGE: Record<string, string> = {
  timeline: 'bg-indigo-500/15 text-indigo-700 dark:text-indigo-300',
  workstream: 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300',
  workstream_ref: 'bg-sky-500/15 text-sky-700 dark:text-sky-300',
  todo: 'bg-amber-500/15 text-amber-800 dark:text-amber-300',
  learning: 'bg-violet-500/15 text-violet-700 dark:text-violet-300',
  memory: 'bg-fuchsia-500/15 text-fuchsia-700 dark:text-fuchsia-300',
  asset: 'bg-teal-500/15 text-teal-700 dark:text-teal-300',
  session: 'bg-rose-500/15 text-rose-700 dark:text-rose-300',
};

export function localIsoDate(daysOffset = 0): string {
  const d = new Date();
  d.setDate(d.getDate() + daysOffset);
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, '0');
  const day = String(d.getDate()).padStart(2, '0');
  return `${y}-${m}-${day}`;
}

export function formatTurnStamp(ts: string): string {
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return ts;
  const m = String(d.getMonth() + 1).padStart(2, '0');
  const day = String(d.getDate()).padStart(2, '0');
  const hh = String(d.getHours()).padStart(2, '0');
  const mm = String(d.getMinutes()).padStart(2, '0');
  return `${m}-${day} ${hh}:${mm}`;
}

export async function fetchTurnsInRange(
  sessionId: string,
  startTurn: number,
  expectedCount: number,
  maxTurnInclusive?: number
): Promise<CachedTurnSlice> {
  const collected: TranscriptTurn[] = [];
  let cursor = startTurn;
  let remaining = Math.max(expectedCount, 30);
  let totalSessionTurns = 0;
  while (remaining > 0) {
    const pageLimit = Math.min(remaining, 500);
    const res = await api.getTranscriptSession(sessionId, cursor, pageLimit);
    totalSessionTurns = res.session.turn_count;
    const batch =
      maxTurnInclusive !== undefined
        ? res.turns.filter((t) => t.turn_index <= maxTurnInclusive)
        : res.turns;
    collected.push(...batch);
    if (res.turns.length < pageLimit) break;
    cursor = res.turns[res.turns.length - 1].turn_index + 1;
    remaining -= res.turns.length;
  }
  const lastLoaded = collected.length > 0 ? collected[collected.length - 1].turn_index : -1;
  return { turns: collected, coveredUpTo: lastLoaded, totalSessionTurns };
}

export function computeTotalSessionTurns(
  s: DailySessionSummary,
  daySlice?: CachedTurnSlice,
  fullSlice?: CachedTurnSlice
): number {
  return Math.max(
    s.session_turn_count ?? 0,
    daySlice?.totalSessionTurns ?? 0,
    fullSlice?.totalSessionTurns ?? 0,
    (s.last_turn_index ?? -1) + 1,
    s.turn_count
  );
}
