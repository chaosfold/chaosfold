import type {
  ActivityItem,
  CachePruneReport,
  CacheStatusReport,
  CrossEntityHit,
  DailyDetailResponse,
  DailyListResponse,
  DailyNote,
  DataPlaneStatusReport,
  DataPlaneSyncReport,
  DoctorReport,
  DreamStatusResponse,
  GoverningRouterBrief,
  GraphOverviewResponse,
  LocateResponse,
  MemoryRecord,
  NavigateResponse,
  RecallTraceRecord,
  ReflectionProposal,
  ScopeSummary,
  SpaceSummary,
  StatusResponse,
  SyncLocalTranscriptsReport,
  SyncReport,
  SyncStatus,
  TranscriptPurgeResult,
  TranscriptSessionSummary,
  TranscriptTurn,
} from '../../types';
import { getActiveScopeFilter, req, type ReqInit } from './client';

export const coreApi = {
  status: () => req<StatusResponse>('/api/v1/status'),
  listSpaces: () =>
    req<{ active_space: string; spaces: SpaceSummary[] }>('/api/v1/spaces'),
  listScopes: () => req<{ scopes: ScopeSummary[]; scope_mode: string }>('/api/v1/scopes'),
  doctor: (spaceOverride?: string) =>
    req<DoctorReport>('/api/v1/doctor', { method: 'POST', spaceOverride }),
  syncStatus: (spaceOverride?: string) =>
    req<SyncStatus>('/api/v1/sync/status', spaceOverride ? { spaceOverride } : undefined),
  syncNow: (force = true, spaceOverride?: string) =>
    req<{
      ok: boolean;
      partial_success?: boolean;
      report: SyncReport;
      data_plane?: {
        incomplete?: boolean;
        skipped_missing_blobs?: number;
      } | null;
      data_plane_error?: string | null;
      status: SyncStatus;
    }>('/api/v1/sync/now', {
      method: 'POST',
      body: JSON.stringify({ force }),
      spaceOverride,
    }),
  cacheStatus: (spaceOverride?: string) =>
    req<CacheStatusReport>('/api/v1/cache/status', spaceOverride ? { spaceOverride } : undefined),
  cachePin: (target: string, pinned = true) =>
    req<{ ok: boolean; target: string; pinned: boolean; updated: number }>('/api/v1/cache/pin', {
      method: 'POST',
      body: JSON.stringify({ target, pinned }),
    }),
  cachePrune: (force_unpinned = false, spaceOverride?: string) =>
    req<CachePruneReport>('/api/v1/cache/prune', {
      method: 'POST',
      body: JSON.stringify({ force_unpinned }),
      spaceOverride,
    }),
  dataPlaneStatus: (spaceOverride?: string) =>
    req<DataPlaneStatusReport>(
      '/api/v1/data-plane/status',
      spaceOverride ? { spaceOverride } : undefined
    ),
  dataPlaneSync: (
    body: {
      sync_transcripts?: boolean;
      sync_tables?: boolean;
      sync_todo_images?: boolean;
      rekey?: boolean;
    } = {},
    spaceOverride?: string
  ) =>
    req<{ ok: boolean; report: DataPlaneSyncReport; status: DataPlaneStatusReport | null }>(
      '/api/v1/data-plane/sync',
      {
        method: 'POST',
        body: JSON.stringify(body),
        spaceOverride,
      }
    ),
  activity: (limit = 80, init?: RequestInit) =>
    req<{ items: ActivityItem[] }>(`/api/v1/activity?limit=${limit}`, init),

  // Daily Episodic Log
  listDaily: (
    params: {
      days?: number;
      from?: string;
      to?: string;
      tz_offset?: number;
    } = {},
    init?: RequestInit
  ) => {
    const qs = new URLSearchParams();
    if (params.days !== undefined) qs.set('days', String(params.days));
    if (params.from) qs.set('from', params.from);
    if (params.to) qs.set('to', params.to);
    const tz = params.tz_offset ?? -new Date().getTimezoneOffset();
    qs.set('tz_offset', String(tz));
    return req<DailyListResponse>(`/api/v1/daily?${qs.toString()}`, init);
  },
  getDaily: (
    dateSpec: string,
    params: { to?: string; tz_offset?: number } = {}
  ) => {
    const qs = new URLSearchParams();
    if (params.to) qs.set('to', params.to);
    const tz = params.tz_offset ?? -new Date().getTimezoneOffset();
    qs.set('tz_offset', String(tz));
    return req<DailyDetailResponse>(
      `/api/v1/daily/${encodeURIComponent(dateSpec)}?${qs.toString()}`
    );
  },
  upsertDailyNote: (
    dateSpec: string,
    body: {
      headline?: string;
      summary?: string;
      user_notes?: string;
      highlights?: string[];
      tags?: string[];
      expected_revision?: string;
    }
  ) =>
    req<{ ok: boolean; note: DailyNote }>(`/api/v1/daily/${encodeURIComponent(dateSpec)}`, {
      method: 'PUT',
      body: JSON.stringify({ ...body, tz_offset: -new Date().getTimezoneOffset() }),
    }),
  syncLocalTranscripts: (brain_dir?: string) =>
    req<SyncLocalTranscriptsReport>('/api/v1/transcripts/sync-local', {
      method: 'POST',
      body: JSON.stringify(brain_dir ? { brain_dir } : {}),
    }),

  // Graph & Memories
  graphOverview: (init?: RequestInit) => req<GraphOverviewResponse>('/api/v1/graph/overview', init),
  navigate: (body: {
    start_ids?: string[];
    depth?: number;
    include_inactive?: boolean;
    trace_id?: string;
    question?: string;
  }) =>
    req<NavigateResponse>('/api/v1/memories/navigate', {
      method: 'POST',
      body: JSON.stringify({ ...body, scope: getActiveScopeFilter() ?? 'all' }),
    }),
  locate: (body: {
    query?: string;
    file?: string;
    symbol?: string;
    pattern_key?: string;
    scopes?: string[];
    limit?: number;
    include_inactive?: boolean;
  }) =>
    req<LocateResponse>('/api/v1/memories/locate', {
      method: 'POST',
      body: JSON.stringify({ ...body, scope: getActiveScopeFilter() ?? 'all' }),
    }),
  getMemory: (idOrKey: string, init?: ReqInit) =>
    req<{
      entity_type?: string;
      memory: MemoryRecord;
      revision: string;
      activation_score?: number;
      citation_days?: number;
      last_touched_at?: string;
      parents?: string[];
      governing_routers?: GoverningRouterBrief[];
      superseded_by?: string[];
      linked_assets: string[];
      linked_skills: string[];
      reachable_from_init?: boolean;
      suggested_init_roots?: string[];
    }>(`/api/v1/memories/${encodeURIComponent(idOrKey)}`, init),
  upsertMemory: (
    key: string,
    body: {
      title?: string;
      description?: string;
      body?: string;
      layer?: string;
      status?: string;
      is_init?: boolean;
      freshness_profile?: string;
      pattern_key?: string;
      add_aliases?: string[];
      remove_aliases?: string[];
      add_tags?: string[];
      remove_tags?: string[];
      add_edges?: { kind: string; dst: string }[];
      remove_edges?: { kind: string; dst: string }[];
      add_parents?: string[];
      add_load_next?: string[];
      add_related?: string[];
      source_learning_ids?: string[];
      promote_learning_ids?: string[];
      promote_append?: boolean;
      scope_id?: string;
      expected_revision?: string;
      resolve_conflicts?: boolean;
    },
    spaceOverride?: string
  ) =>
    req<{
      id: string;
      key: string;
      revision: string;
      memory: MemoryRecord;
      graph_connectivity?: {
        reachable_from_init: boolean;
        warning: string | null;
        suggested_init_roots: string[];
        parents?: string[];
      };
    }>(
      `/api/v1/memories/${encodeURIComponent(key)}`,
      { method: 'PUT', body: JSON.stringify(body), spaceOverride }
    ),
  memoryFeedback: (body: {
    trace_id: string;
    outcome: 'helpful' | 'missed' | 'stale';
    notes?: string;
    missing_target?: string;
  }) =>
    req<{ ok: boolean; trace_id: string; next_hint: string }>('/api/v1/memories/feedback', {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  traces: (limit = 50) =>
    req<{ traces: RecallTraceRecord[] }>(`/api/v1/traces?limit=${limit}`),

  // Structured Reflections
  listReflections: (status = 'all', limit = 100) =>
    req<{ proposals: ReflectionProposal[] }>(
      `/api/v1/reflections?status=${encodeURIComponent(status)}&limit=${limit}`
    ),
  scanReflections: () =>
    req<{ created_count: number; created: ReflectionProposal[] }>('/api/v1/reflections/scan', {
      method: 'POST',
    }),
  applyReflection: (id: string) =>
    req<{ ok: boolean; proposal: ReflectionProposal }>(
      `/api/v1/reflections/${encodeURIComponent(id)}/apply`,
      { method: 'POST' }
    ),
  rejectReflection: (id: string, archiveSources = false) =>
    req<{ ok: boolean; archived_learning_ids?: string[] }>(
      `/api/v1/reflections/${encodeURIComponent(id)}/reject${archiveSources ? '?archive_sources=true' : ''}`,
      { method: 'POST' }
    ),

  // Layer 0 Cold Transcripts & Dreaming
  listTranscripts: (params?: {
    host?: string;
    undreamed_only?: boolean;
    limit?: number;
    offset?: number;
  }) => {
    const qs = new URLSearchParams();
    if (params?.host && params.host !== 'all') qs.set('host', params.host);
    if (params?.undreamed_only) qs.set('undreamed_only', 'true');
    qs.set('limit', String(params?.limit ?? 50));
    qs.set('offset', String(params?.offset ?? 0));
    return req<{ sessions: TranscriptSessionSummary[]; total: number }>(
      `/api/v1/transcripts?${qs.toString()}`
    );
  },
  getTranscriptSession: (sessionId: string, fromTurn = 0, limit = 60) =>
    req<{ session: TranscriptSessionSummary; turns: TranscriptTurn[] }>(
      `/api/v1/transcripts/${encodeURIComponent(sessionId)}?from_turn=${fromTurn}&limit=${limit}`
    ),
  searchTranscripts: (query: string, sessionId?: string, limit = 20) => {
    const activeScope = getActiveScopeFilter();
    return req<{ hits: CrossEntityHit[] }>('/api/v1/transcripts/search', {
      method: 'POST',
      body: JSON.stringify({
        query,
        session_id: sessionId,
        limit,
        ...(activeScope ? { scope: activeScope } : {}),
      }),
    });
  },
  purgeTranscript: (sessionId: string) =>
    req<TranscriptPurgeResult>(
      `/api/v1/transcripts/${encodeURIComponent(sessionId)}`,
      { method: 'DELETE' }
    ),
  dreamStatus: () => req<DreamStatusResponse>('/api/v1/dream/status'),
  abortDream: (runId: string) =>
    req<{ ok: boolean; run_id: string; status: string }>('/api/v1/dream/manage', {
      method: 'POST',
      body: JSON.stringify({ action: 'abort', run_id: runId, notes: 'aborted from UI' }),
    }),
};
