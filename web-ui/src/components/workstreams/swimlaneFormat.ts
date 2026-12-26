/** Pure formatting, color palette, and waterfall geometry helpers for Workstream Swimlanes. */
import type { SwimlaneActivitySegment, SwimlaneSpan } from '../../types';

export function formatDurationMs(ms: number): string {
  const safe = Math.max(0, Math.round(ms));
  if (safe < 60_000) {
    if (safe === 0) return '0m';
    const secs = Math.max(1, Math.round(safe / 1000));
    return secs < 60 ? `${secs}s` : '1m';
  }
  const totalMins = Math.round(safe / 60_000);
  if (totalMins < 60) return `${totalMins}m`;
  const hours = Math.floor(totalMins / 60);
  const mins = totalMins % 60;
  if (hours < 24) return mins > 0 ? `${hours}h ${mins}m` : `${hours}h`;
  const days = Math.floor(hours / 24);
  const remHours = hours % 24;
  return remHours > 0 ? `${days}d ${remHours}h` : `${days}d`;
}

export function formatPercent(ratio: number): string {
  const clamped = Math.max(0, Math.min(1, Number.isFinite(ratio) ? ratio : 0));
  return `${Math.round(clamped * 100)}%`;
}

export function formatAxisLabel(ms: number, spanMs: number): string {
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, '0');
  const hhmm = `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  if (spanMs < 24 * 3_600_000) return hhmm;
  const mmdd = `${pad(d.getMonth() + 1)}/${pad(d.getDate())}`;
  if (spanMs < 10 * 24 * 3_600_000) return `${mmdd} ${hhmm}`;
  return mmdd;
}

export function computeAxisTicks(
  startMs: number,
  endMs: number,
  count = 4
): { pct: number; label: string }[] {
  const span = Math.max(1, endMs - startMs);
  const n = Math.max(2, count);
  const ticks: { pct: number; label: string }[] = [];
  for (let i = 0; i < n; i++) {
    const frac = i / (n - 1);
    ticks.push({
      pct: frac * 100,
      label: formatAxisLabel(startMs + span * frac, span),
    });
  }
  return ticks;
}

export function spanGeometry(
  spanStart: number,
  spanEnd: number,
  winStart: number,
  winEnd: number
): { leftPct: number; widthPct: number } {
  const total = Math.max(1, winEnd - winStart);
  const left = ((spanStart - winStart) / total) * 100;
  const rawWidth = ((Math.max(spanEnd, spanStart) - spanStart) / total) * 100;
  const clampedLeft = Math.max(0, Math.min(98.5, left));
  const widthPct = Math.max(1.4, Math.min(100 - clampedLeft, rawWidth));
  return { leftPct: clampedLeft, widthPct };
}

export interface ClippedActiveSlice {
  leftPct: number;
  widthPct: number;
  durationMs: number;
  source: string;
}

/** Clip workstream active segments into 0..100% coordinates relative to a single stage span. */
export function clipActivityToSpan(
  segments: SwimlaneActivitySegment[],
  spanStart: number,
  spanEnd: number
): ClippedActiveSlice[] {
  const spanDur = spanEnd - spanStart;
  if (spanDur <= 0 || segments.length === 0) return [];
  const out: ClippedActiveSlice[] = [];
  for (const seg of segments) {
    const cs = Math.max(spanStart, seg.started_ms);
    const ce = Math.min(spanEnd, seg.ended_ms);
    if (ce <= cs) continue;
    const leftPct = ((cs - spanStart) / spanDur) * 100;
    const widthPct = Math.max(1.5, ((ce - cs) / spanDur) * 100);
    out.push({
      leftPct: Math.max(0, Math.min(98.5, leftPct)),
      widthPct: Math.min(100 - Math.max(0, leftPct), widthPct),
      durationMs: ce - cs,
      source: seg.source,
    });
  }
  return out;
}

/** Return the span ID with the largest wall_ms when there are >= 2 stages (bottleneck). */
export function findBottleneckSpanId(spans: SwimlaneSpan[]): string | null {
  if (spans.length < 2) return null;
  let best: SwimlaneSpan | null = null;
  for (const sp of spans) {
    if (sp.wall_ms > 0 && (!best || sp.wall_ms > best.wall_ms)) {
      best = sp;
    }
  }
  return best ? best.id : null;
}

export interface StatusTone {
  bar: string;
  activeFill: string;
  barSelected: string;
  chip: string;
  dot: string;
  badge: string;
  isBlocked: boolean;
}

const STAGE_HUES: readonly StatusTone[] = [
  {
    bar: 'bg-indigo-500/14 border-indigo-500/45 text-indigo-900 dark:text-indigo-100',
    activeFill: 'bg-indigo-500/65 dark:bg-indigo-400/65',
    barSelected: 'ring-2 ring-indigo-500 shadow-xs',
    chip: 'bg-indigo-500/10 text-indigo-700 border-indigo-500/35 dark:text-indigo-300',
    dot: 'bg-indigo-500',
    badge: 'bg-indigo-500 text-white',
    isBlocked: false,
  },
  {
    bar: 'bg-sky-500/14 border-sky-500/45 text-sky-900 dark:text-sky-100',
    activeFill: 'bg-sky-500/65 dark:bg-sky-400/65',
    barSelected: 'ring-2 ring-sky-500 shadow-xs',
    chip: 'bg-sky-500/10 text-sky-700 border-sky-500/35 dark:text-sky-300',
    dot: 'bg-sky-500',
    badge: 'bg-sky-500 text-white',
    isBlocked: false,
  },
  {
    bar: 'bg-violet-500/14 border-violet-500/45 text-violet-900 dark:text-violet-100',
    activeFill: 'bg-violet-500/65 dark:bg-violet-400/65',
    barSelected: 'ring-2 ring-violet-500 shadow-xs',
    chip: 'bg-violet-500/10 text-violet-700 border-violet-500/35 dark:text-violet-300',
    dot: 'bg-violet-500',
    badge: 'bg-violet-500 text-white',
    isBlocked: false,
  },
  {
    bar: 'bg-teal-500/14 border-teal-500/45 text-teal-900 dark:text-teal-100',
    activeFill: 'bg-teal-500/65 dark:bg-teal-400/65',
    barSelected: 'ring-2 ring-teal-500 shadow-xs',
    chip: 'bg-teal-500/10 text-teal-700 border-teal-500/35 dark:text-teal-300',
    dot: 'bg-teal-500',
    badge: 'bg-teal-500 text-white',
    isBlocked: false,
  },
  {
    bar: 'bg-amber-500/14 border-amber-500/45 text-amber-900 dark:text-amber-100',
    activeFill: 'bg-amber-500/65 dark:bg-amber-400/65',
    barSelected: 'ring-2 ring-amber-500 shadow-xs',
    chip: 'bg-amber-500/10 text-amber-800 border-amber-500/35 dark:text-amber-300',
    dot: 'bg-amber-500',
    badge: 'bg-amber-500 text-white',
    isBlocked: false,
  },
  {
    bar: 'bg-fuchsia-500/14 border-fuchsia-500/45 text-fuchsia-900 dark:text-fuchsia-100',
    activeFill: 'bg-fuchsia-500/65 dark:bg-fuchsia-400/65',
    barSelected: 'ring-2 ring-fuchsia-500 shadow-xs',
    chip: 'bg-fuchsia-500/10 text-fuchsia-700 border-fuchsia-500/35 dark:text-fuchsia-300',
    dot: 'bg-fuchsia-500',
    badge: 'bg-fuchsia-500 text-white',
    isBlocked: false,
  },
];

export function statusToneClasses(status: string, stageIndex = 0): StatusTone {
  switch (status) {
    case 'blocked':
      return {
        bar: 'bg-rose-500/20 border-rose-500/60 text-rose-900 dark:text-rose-100',
        activeFill: 'bg-rose-500/60 dark:bg-rose-400/60',
        barSelected: 'ring-2 ring-rose-500 shadow-xs',
        chip: 'bg-rose-500/12 text-rose-700 border-rose-500/40 dark:text-rose-300',
        dot: 'bg-rose-500',
        badge: 'bg-rose-500 text-white',
        isBlocked: true,
      };
    case 'done':
    case 'completed':
      return {
        bar: 'bg-emerald-500/15 border-emerald-500/50 text-emerald-900 dark:text-emerald-100',
        activeFill: 'bg-emerald-500/65 dark:bg-emerald-400/65',
        barSelected: 'ring-2 ring-emerald-500 shadow-xs',
        chip: 'bg-emerald-500/12 text-emerald-700 border-emerald-500/35 dark:text-emerald-300',
        dot: 'bg-emerald-500',
        badge: 'bg-emerald-500 text-white',
        isBlocked: false,
      };
    case 'planned':
    case 'inbox':
    case 'next':
      return {
        bar: 'bg-slate-400/16 border-slate-400/45 text-slate-800 dark:text-slate-200',
        activeFill: 'bg-slate-500/50 dark:bg-slate-400/50',
        barSelected: 'ring-2 ring-slate-400 shadow-xs',
        chip: 'bg-slate-400/12 text-slate-700 border-slate-400/35 dark:text-slate-300',
        dot: 'bg-slate-400',
        badge: 'bg-slate-500 text-white',
        isBlocked: false,
      };
    case 'cancelled':
    case 'archived':
      return {
        bar: 'bg-zinc-400/14 border-zinc-400/40 text-zinc-700 dark:text-zinc-300',
        activeFill: 'bg-zinc-500/45',
        barSelected: 'ring-2 ring-zinc-400 shadow-xs',
        chip: 'bg-zinc-400/12 text-zinc-600 border-zinc-400/30 dark:text-zinc-400',
        dot: 'bg-zinc-400',
        badge: 'bg-zinc-500 text-white',
        isBlocked: false,
      };
    default: {
      const idx = ((stageIndex % STAGE_HUES.length) + STAGE_HUES.length) % STAGE_HUES.length;
      return STAGE_HUES[idx];
    }
  }
}
