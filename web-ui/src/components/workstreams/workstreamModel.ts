import { matchesTodoSearch } from '../../lib/searchSuggestions';
import type {
  GraphOverviewNode,
  LearningRecord,
  PendingCorrectionBrief,
  TimelineEvent,
  Todo,
  ViewSummary,
  Workstream,
  WorkstreamActivitySummary,
  WorkstreamDownstreamDep,
  WorkstreamLinkedAsset,
  WorkstreamParentRef,
  WorkstreamRefMeta,
  WorkstreamStructuredArtifact,
  WorkstreamSubDag,
  WorkstreamUpstreamDep,
} from '../../types';

export type WorkstreamTabMode = 'overview' | 'dag' | 'canvas' | 'refs' | 'assets' | 'views';
export type WorkstreamStatusFilter = 'active' | 'done' | 'all';
export type TimelineFilter = 'all' | 'milestone' | 'doc' | 'learning';

export interface UnifiedTimelineEntry {
  id: string;
  category: 'milestone' | 'doc' | 'learning';
  badge: string;
  timestamp: string;
  title: string | null;
  subtitle: string;
  details: string;
  commitSha: string;
  files: string[];
  refId: string | null;
  targets: string[];
  whyReusable: string;
}

export interface WorkstreamDraftFields {
  goal: string;
  currentState: string;
  decisions: string;
  blockers: string;
  nextSteps: string;
  openQuestions: string;
  baseRevision: string;
}

export const EMPTY_DRAFT_FIELDS: WorkstreamDraftFields = {
  goal: '',
  currentState: '',
  decisions: '',
  blockers: '',
  nextSteps: '',
  openQuestions: '',
  baseRevision: '',
};

export interface WorkstreamDetailBundle {
  detail: Workstream | null;
  parentWorkstream: WorkstreamParentRef | null;
  inheritedCautions: string[];
  upstreamDeps: WorkstreamUpstreamDep[];
  downstreamDeps: WorkstreamDownstreamDep[];
  subDag: WorkstreamSubDag | null;
  refsTotal: number;
  refsPreview: WorkstreamRefMeta[];
  todos: Todo[];
  learnings: LearningRecord[];
  pendingCorrections: PendingCorrectionBrief[];
  structuredArtifacts: WorkstreamStructuredArtifact[];
  linkedAssets: WorkstreamLinkedAsset[];
  activeViews: ViewSummary[];
  timeline: TimelineEvent[];
  activitySummary: WorkstreamActivitySummary | null;
}

export const EMPTY_DETAIL_BUNDLE: WorkstreamDetailBundle = {
  detail: null,
  parentWorkstream: null,
  inheritedCautions: [],
  upstreamDeps: [],
  downstreamDeps: [],
  subDag: null,
  refsTotal: 0,
  refsPreview: [],
  todos: [],
  learnings: [],
  pendingCorrections: [],
  structuredArtifacts: [],
  linkedAssets: [],
  activeViews: [],
  timeline: [],
  activitySummary: null,
};

const GENERIC_TOKENS = new Set([
  'core',
  'main',
  'service',
  'workspace',
  'project',
  'local',
  'data',
  'workstream',
  'stage',
  'design',
  'system',
  'agent',
]);

export function draftsFromWorkstream(ws: Workstream): WorkstreamDraftFields {
  return {
    goal: ws.goal,
    currentState: ws.current_state,
    decisions: (ws.decisions ?? []).join('\n'),
    blockers: (ws.blockers ?? []).join('\n'),
    nextSteps: (ws.next_steps ?? []).join('\n'),
    openQuestions: (ws.open_questions ?? []).join('\n'),
    baseRevision: ws.revision,
  };
}

export function splitDraftLines(s: string): string[] {
  return s
    .split('\n')
    .map((x) => x.trim())
    .filter(Boolean);
}

export function matchRelatedMemories(
  ws: Workstream,
  nodes: GraphOverviewNode[]
): GraphOverviewNode[] {
  const rawTokens = `${ws.slug} ${ws.title} ${ws.goal}`
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter((t) => t.length >= 3);
  const specificTokens = new Set(rawTokens.filter((t) => !GENERIC_TOKENS.has(t)));
  const slugLower = ws.slug.toLowerCase();
  const titleLower = ws.title.toLowerCase();

  const scored: { node: GraphOverviewNode; score: number }[] = [];
  for (const n of nodes) {
    const hay = `${n.key} ${n.title} ${n.description}`.toLowerCase();
    let score = 0;
    if (hay.includes(slugLower) || hay.includes(titleLower)) score += 10;
    for (const tok of specificTokens) {
      if (hay.includes(tok)) score += 3;
    }
    if (score >= 3) scored.push({ node: n, score });
  }
  return scored
    .sort((a, b) => b.score - a.score)
    .slice(0, 12)
    .map((x) => x.node);
}

export function pickGoalRefs(refs: WorkstreamRefMeta[]): WorkstreamRefMeta[] {
  const topLevel = refs.filter(
    (r) =>
      /(arch|architecture|overview|roadmap|master|vision|design|spec)/i.test(r.name) &&
      !/stage\d/i.test(r.name)
  );
  return topLevel.length > 0 ? topLevel.slice(0, 3) : refs.slice(0, 2);
}

export function extractDoingSummary(markdown: string): string {
  const lines = markdown
    .split('\n')
    .map((l) => l.trim())
    .filter(Boolean);
  const statusIdx = lines.findIndex((l) =>
    /^#{1,3}\s*(status|current|progress|roadmap|doing)/i.test(l)
  );
  const slice = statusIdx >= 0 ? lines.slice(statusIdx + 1) : lines;
  return slice
    .filter((l) => !l.startsWith('#'))
    .map((l) => l.replace(/^[-*]\s*/, '').replace(/\*\*/g, ''))
    .slice(0, 3)
    .join(' · ');
}

export function buildUnifiedTimeline(
  events: TimelineEvent[],
  refs: WorkstreamRefMeta[],
  learnings: LearningRecord[]
): UnifiedTimelineEntry[] {
  const items: UnifiedTimelineEntry[] = [];
  for (const ev of events) {
    if (ev.kind === 'stage_transition') continue;
    items.push({
      id: `tl:${ev.id}`,
      category: 'milestone',
      badge: ev.kind || 'milestone',
      timestamp: ev.timestamp,
      title: ev.summary,
      subtitle: '',
      details: ev.details,
      commitSha: ev.commit_sha,
      files: ev.files,
      refId: null,
      targets: [],
      whyReusable: '',
    });
  }
  for (const r of refs) {
    items.push({
      id: `ref:${r.id}`, category: 'doc', badge: 'doc',
      timestamp: r.updated_at || r.created_at, title: r.name, subtitle: r.description, details: '',
      commitSha: '', files: [], refId: r.id, targets: [], whyReusable: '',
    });
  }
  for (const l of learnings) {
    items.push({
      id: `lrn:${l.id}`, category: 'learning', badge: l.learning_type,
      timestamp: l.timestamp, title: l.summary || l.external_dl_id, subtitle: '', details: l.details,
      commitSha: '', files: l.related_files, refId: null,
      targets: l.suggested_targets, whyReusable: l.why_reusable,
    });
  }
  return items;
}

export const DATE_ONLY_PATTERN = /^(\d{4})-(\d{2})-(\d{2})$/;

export function parseValidDateOnly(raw: string): { year: number; month: number; day: number; key: string } | null {
  const m = DATE_ONLY_PATTERN.exec(raw.trim());
  if (!m) return null;
  const year = Number(m[1]);
  const month = Number(m[2]);
  const day = Number(m[3]);
  const d = new Date(year, month - 1, day);
  if (d.getFullYear() !== year || d.getMonth() !== month - 1 || d.getDate() !== day) {
    return null;
  }
  return { year, month, day, key: `${m[1]}-${m[2]}-${m[3]}` };
}

export function parseTimelineTimestampMs(raw: string): number | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (DATE_ONLY_PATTERN.test(trimmed)) {
    const dateOnly = parseValidDateOnly(trimmed);
    return dateOnly ? new Date(dateOnly.year, dateOnly.month - 1, dateOnly.day).getTime() : null;
  }
  const ms = Date.parse(trimmed);
  return Number.isFinite(ms) ? ms : null;
}

export function filterAndSortTimeline(
  entries: UnifiedTimelineEntry[],
  tlFilter: TimelineFilter,
  tlSort: 'desc' | 'asc'
): UnifiedTimelineEntry[] {
  const items = tlFilter === 'all' ? entries : entries.filter((x) => x.category === tlFilter);
  return [...items].sort((a, b) => {
    const aMs = parseTimelineTimestampMs(a.timestamp);
    const bMs = parseTimelineTimestampMs(b.timestamp);
    if (aMs !== null && bMs !== null) {
      if (aMs !== bMs) return tlSort === 'desc' ? bMs - aMs : aMs - bMs;
      return a.id.localeCompare(b.id);
    }
    if (aMs !== null) return -1;
    if (bMs !== null) return 1;
    return a.id.localeCompare(b.id);
  });
}

export function filterWorkstreamTodos(
  sortedTodos: Todo[],
  wsTodoFilter: 'open' | 'blocked' | 'done' | 'all',
  wsTodoSearch: string,
  slug: string | undefined
): Todo[] {
  return sortedTodos.filter((t) => {
    if (wsTodoFilter === 'open' && (t.status === 'done' || t.status === 'cancelled')) return false;
    if (wsTodoFilter === 'blocked' && t.status !== 'blocked') return false;
    if (wsTodoFilter === 'done' && t.status !== 'done') return false;
    return matchesTodoSearch(t, wsTodoSearch, slug);
  });
}
