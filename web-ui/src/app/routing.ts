import { STORAGE_KEYS } from '../branding';
import { readStorageItem } from '../lib/safeStorage';
import { normalizeHighlightQuery } from '../lib/textHighlight';
import type { MemoryStudioMode } from '../components/MemoryStudioView';
import type { LocateScope } from '../components/memory/useMemoryStudio';

export type TabId =
  | 'now'
  | 'daily'
  | 'workstreams'
  | 'views'
  | 'memory'
  | 'skills'
  | 'inbox'
  | 'assets';

export type WorkstreamMode = 'overview' | 'dag' | 'canvas' | 'refs' | 'assets' | 'views';
export type WorkstreamStatusFilter = 'active' | 'done' | 'all';
export type InboxSubTab = 'learnings' | 'evals' | 'reflections' | 'conversations' | 'traces';

export interface NavEntry {
  tab: TabId;
  wsSlug: string | null;
  wsMode: WorkstreamMode;
  wsStatus: WorkstreamStatusFilter;
  wsRefId: string | null;
  wsTodoId: string | null;
  nowTodoId: string | null;
  viewUri: string | null;
  memoryMode: MemoryStudioMode;
  memoryQuery: string;
  memoryScope: LocateScope;
  skillSlug: string | null;
  skillFile: string | null;
  assetId: string | null;
  inboxTab: InboxSubTab;
  inboxFilter: string;
  inboxTargetId: string | null;
  transcriptRef: string | null;
  inspectorKey: string | null;
  dailyDate: string | null;
  highlight: string;
}

export const INITIAL_NAV: NavEntry = {
  tab: 'now',
  wsSlug: null,
  wsMode: 'overview',
  wsStatus: 'active',
  wsRefId: null,
  wsTodoId: null,
  nowTodoId: null,
  viewUri: null,
  memoryMode: 'map',
  memoryQuery: '',
  memoryScope: 'all',
  skillSlug: null,
  skillFile: null,
  assetId: null,
  inboxTab: 'learnings',
  inboxFilter: '',
  inboxTargetId: null,
  transcriptRef: null,
  inspectorKey: null,
  dailyDate: null,
  highlight: '',
};

export const CLEARED_TRANSIENT_NAV: Partial<NavEntry> = {
  wsRefId: null,
  wsTodoId: null,
  nowTodoId: null,
  inboxFilter: '',
  inboxTargetId: null,
  transcriptRef: null,
  highlight: '',
};

const VALID_TABS = new Set<TabId>([
  'now',
  'daily',
  'workstreams',
  'views',
  'memory',
  'skills',
  'inbox',
  'assets',
]);
const VALID_WS_MODES = new Set<WorkstreamMode>([
  'overview',
  'dag',
  'canvas',
  'refs',
  'assets',
  'views',
]);
const VALID_WS_STATUSES = new Set<WorkstreamStatusFilter>(['active', 'done', 'all']);
const VALID_MEM_MODES = new Set<MemoryStudioMode>(['navigate', 'map', 'recent', 'locate']);
const VALID_LOCATE_SCOPES = new Set<LocateScope>([
  'all',
  'memories',
  'todos',
  'workstreams',
  'refs',
  'learnings',
  'transcripts',
]);
const VALID_INBOX_TABS = new Set<InboxSubTab>([
  'learnings',
  'evals',
  'reflections',
  'conversations',
  'traces',
]);

export function parseRouteFromSearch(search: string): NavEntry {
  const params = new URLSearchParams(search);
  const rawTab = params.get('tab') as TabId | null;
  const rawWsMode = params.get('wsMode') as WorkstreamMode | null;
  const rawWsStatus = params.get('wsStatus') as WorkstreamStatusFilter | null;
  const rawMemMode = params.get('memMode') as MemoryStudioMode | null;
  const rawMemScope = params.get('memScope') as LocateScope | null;
  const rawInboxTab = params.get('inboxTab') as InboxSubTab | null;
  return {
    tab: rawTab && VALID_TABS.has(rawTab) ? rawTab : 'now',
    wsSlug: params.get('ws')?.trim() || null,
    wsMode: rawWsMode && VALID_WS_MODES.has(rawWsMode) ? rawWsMode : 'overview',
    wsStatus: rawWsStatus && VALID_WS_STATUSES.has(rawWsStatus) ? rawWsStatus : 'active',
    wsRefId: params.get('ref')?.trim() || null,
    wsTodoId: params.get('todo')?.trim() || null,
    nowTodoId: params.get('nowTodo')?.trim() || null,
    viewUri: params.get('view')?.trim() || null,
    memoryMode: rawMemMode && VALID_MEM_MODES.has(rawMemMode) ? rawMemMode : 'map',
    memoryQuery: params.get('q')?.trim() || '',
    memoryScope: rawMemScope && VALID_LOCATE_SCOPES.has(rawMemScope) ? rawMemScope : 'all',
    skillSlug: params.get('skill')?.trim() || null,
    skillFile: params.get('file')?.trim() || null,
    assetId: params.get('asset')?.trim() || null,
    inboxTab: rawInboxTab && VALID_INBOX_TABS.has(rawInboxTab) ? rawInboxTab : 'learnings',
    inboxFilter: params.get('inboxQ')?.trim() || '',
    inboxTargetId: params.get('inboxId')?.trim() || null,
    transcriptRef: params.get('turn')?.trim() || null,
    inspectorKey: params.get('inspect')?.trim() || null,
    dailyDate: params.get('date')?.trim() || null,
    highlight: normalizeHighlightQuery(params.get('hl')),
  };
}

export interface HistoryNavState {
  navDepth?: number;
  space?: string;
}

export function readInitialSpace(search: string): string {
  const fromUrl = new URLSearchParams(search).get('space')?.trim();
  if (fromUrl) return fromUrl;
  return readStorageItem(STORAGE_KEYS.space)?.trim() || 'default';
}

export function readSpaceFromPopState(search: string, state: unknown): string {
  const fromUrl = new URLSearchParams(search).get('space')?.trim();
  if (fromUrl) return fromUrl;
  const st = state as HistoryNavState | null | undefined;
  if (typeof st?.space === 'string' && st.space.trim()) {
    return st.space.trim();
  }
  return 'default';
}

export function readInitialScope(search: string): string {
  return new URLSearchParams(search).get('scope')?.trim() || 'all';
}

export function buildRouteUrl(entry: NavEntry, space: string, scope: string): string {
  const params = new URLSearchParams();
  if (space !== 'default') {
    params.set('space', space);
  }
  if (scope !== 'all') {
    params.set('scope', scope);
  }
  if (entry.tab !== 'now') {
    params.set('tab', entry.tab);
  }
  if (entry.tab === 'now' && entry.nowTodoId) {
    params.set('nowTodo', entry.nowTodoId);
  }
  if (entry.tab === 'workstreams') {
    if (entry.wsSlug) params.set('ws', entry.wsSlug);
    if (entry.wsMode !== 'overview') params.set('wsMode', entry.wsMode);
    if (entry.wsStatus !== 'active') params.set('wsStatus', entry.wsStatus);
    if (entry.wsMode === 'refs' && entry.wsRefId) params.set('ref', entry.wsRefId);
    if (entry.wsTodoId) params.set('todo', entry.wsTodoId);
  }
  if (entry.tab === 'views' && entry.viewUri) {
    params.set('view', entry.viewUri);
  }
  if (entry.tab === 'daily' && entry.dailyDate) {
    params.set('date', entry.dailyDate);
  }
  if (entry.tab === 'memory') {
    if (entry.memoryMode !== 'map') params.set('memMode', entry.memoryMode);
    if (entry.memoryQuery) params.set('q', entry.memoryQuery);
    if (entry.memoryMode === 'locate' && entry.memoryScope !== 'all') {
      params.set('memScope', entry.memoryScope);
    }
  }
  if (entry.tab === 'skills' && entry.skillSlug) {
    params.set('skill', entry.skillSlug);
    if (entry.skillFile && entry.skillFile !== 'SKILL.md') {
      params.set('file', entry.skillFile);
    }
  }
  if (entry.tab === 'inbox') {
    if (entry.inboxTab !== 'learnings') params.set('inboxTab', entry.inboxTab);
    if (entry.inboxFilter) params.set('inboxQ', entry.inboxFilter);
    if (entry.inboxTargetId) params.set('inboxId', entry.inboxTargetId);
    if (entry.inboxTab === 'conversations' && entry.transcriptRef) {
      params.set('turn', entry.transcriptRef);
    }
  }
  if (entry.tab === 'assets' && entry.assetId) {
    params.set('asset', entry.assetId);
  }
  if (entry.inspectorKey) {
    params.set('inspect', entry.inspectorKey);
  }
  const normalizedHighlight = normalizeHighlightQuery(entry.highlight);
  if (normalizedHighlight) {
    params.set('hl', normalizedHighlight);
  }
  const qs = params.toString();
  return window.location.pathname + (qs ? `?${qs}` : '') + window.location.hash;
}
