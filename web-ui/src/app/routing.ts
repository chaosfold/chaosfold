import { STORAGE_KEYS } from '../branding';
import type { MemoryStudioMode } from '../components/MemoryStudioView';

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

export interface NavEntry {
  tab: TabId;
  wsSlug: string | null;
  wsMode: WorkstreamMode;
  wsStatus: WorkstreamStatusFilter;
  viewUri: string | null;
  memoryMode: MemoryStudioMode;
  memoryQuery: string;
  skillSlug: string | null;
  skillFile: string | null;
  assetId: string | null;
  inspectorKey: string | null;
  dailyDate: string | null;
}

export const INITIAL_NAV: NavEntry = {
  tab: 'now',
  wsSlug: null,
  wsMode: 'overview',
  wsStatus: 'active',
  viewUri: null,
  memoryMode: 'map',
  memoryQuery: '',
  skillSlug: null,
  skillFile: null,
  assetId: null,
  inspectorKey: null,
  dailyDate: null,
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

export function parseRouteFromSearch(search: string): NavEntry {
  const params = new URLSearchParams(search);
  const rawTab = params.get('tab') as TabId | null;
  const rawWsMode = params.get('wsMode') as WorkstreamMode | null;
  const rawWsStatus = params.get('wsStatus') as WorkstreamStatusFilter | null;
  const rawMemMode = params.get('memMode') as MemoryStudioMode | null;
  return {
    tab: rawTab && VALID_TABS.has(rawTab) ? rawTab : 'now',
    wsSlug: params.get('ws')?.trim() || null,
    wsMode: rawWsMode && VALID_WS_MODES.has(rawWsMode) ? rawWsMode : 'overview',
    wsStatus: rawWsStatus && VALID_WS_STATUSES.has(rawWsStatus) ? rawWsStatus : 'active',
    viewUri: params.get('view')?.trim() || null,
    memoryMode: rawMemMode && VALID_MEM_MODES.has(rawMemMode) ? rawMemMode : 'map',
    memoryQuery: params.get('q')?.trim() || '',
    skillSlug: params.get('skill')?.trim() || null,
    skillFile: params.get('file')?.trim() || null,
    assetId: params.get('asset')?.trim() || null,
    inspectorKey: params.get('inspect')?.trim() || null,
    dailyDate: params.get('date')?.trim() || null,
  };
}

export interface HistoryNavState {
  navDepth?: number;
  space?: string;
}

export function readInitialSpace(search: string): string {
  const fromUrl = new URLSearchParams(search).get('space')?.trim();
  if (fromUrl) return fromUrl;
  return localStorage.getItem(STORAGE_KEYS.space)?.trim() || 'default';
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
  if (entry.tab === 'workstreams') {
    if (entry.wsSlug) params.set('ws', entry.wsSlug);
    if (entry.wsMode !== 'overview') params.set('wsMode', entry.wsMode);
    if (entry.wsStatus !== 'active') params.set('wsStatus', entry.wsStatus);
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
  }
  if (entry.tab === 'skills' && entry.skillSlug) {
    params.set('skill', entry.skillSlug);
    if (entry.skillFile && entry.skillFile !== 'SKILL.md') {
      params.set('file', entry.skillFile);
    }
  }
  if (entry.tab === 'assets' && entry.assetId) {
    params.set('asset', entry.assetId);
  }
  if (entry.inspectorKey) {
    params.set('inspect', entry.inspectorKey);
  }
  const qs = params.toString();
  return window.location.pathname + (qs ? `?${qs}` : '') + window.location.hash;
}
