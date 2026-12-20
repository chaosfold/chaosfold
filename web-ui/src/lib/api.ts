import { HEADERS } from '../branding';
import type {
  ActivityItem,
  AssetCandidateRecord,
  AssetHealth,
  AssetObjectEntry,
  AssetRecord,
  AssertionSuiteResult,
  CachePruneReport,
  CacheStatusReport,
  CatalogTableInfo,
  CrossEntityHit,
  DailyDetailResponse,
  DailyListResponse,
  DailyNote,
  DataPlaneStatusReport,
  DataPlaneSyncReport,
  DoctorReport,
  DreamStatusResponse,
  EvalCaseRecord,
  EvalLatestRun,
  EvalSuiteRunReport,
  GoverningRouterBrief,
  GraphOverviewResponse,
  LearningRecord,
  LocateResponse,
  MaterializeReport,
  MemoryRecord,
  NavigateResponse,
  RecallTraceRecord,
  RecipeRecord,
  ReflectionProposal,
  ScopeSummary,
  SkillInspectResponse,
  SkillMaterializeResponse,
  SkillSummary,
  SpaceSummary,
  ServerEvent,
  SqlQueryResult,
  StatusResponse,
  SyncLocalTranscriptsReport,
  SyncReport,
  SyncStatus,
  TableInfo,
  TimelineEvent,
  Todo,
  TodoAttachment,
  TranscriptPurgeResult,
  TranscriptSessionSummary,
  TranscriptTurn,
  ViewSnapshot,
  ViewSummary,
  VirtualTreeNode,
  Workstream,
  WorkstreamRef,
  WorkstreamRefMeta,
  WorkstreamSummary,
} from '../types';

export class ApiError extends Error {
  status: number;
  body: unknown;
  constructor(status: number, message: string, body?: unknown) {
    super(message);
    this.status = status;
    this.body = body;
  }
}

let activeScopeFilter: string | null = null;
let activeSpace = 'default';

export function setActiveScopeFilter(scope: string): void {
  const clean = scope.trim();
  activeScopeFilter = !clean || clean === 'all' ? null : clean;
}

export function getActiveSpace(): string {
  return activeSpace;
}

export function setActiveSpace(space: string): void {
  const clean = space.trim();
  activeSpace = clean || 'default';
}

async function req<T>(path: string, init?: RequestInit): Promise<T> {
  const isGet = !init?.method;
  let finalPath = path;
  const extraHeaders: Record<string, string> = {};
  if (activeSpace !== 'default') {
    extraHeaders[HEADERS.space] = activeSpace;
  }
  if (activeScopeFilter) {
    extraHeaders[HEADERS.scope] = activeScopeFilter;
    if (isGet) {
      const sep = path.includes('?') ? '&' : '?';
      finalPath = `${path}${sep}scope=${encodeURIComponent(activeScopeFilter)}`;
    }
  }
  const res = await fetch(finalPath, {
    credentials: 'include',
    headers: {
      'Content-Type': 'application/json',
      ...extraHeaders,
      ...(init?.headers ?? {}),
    },
    ...init,
  });
  if (!res.ok) {
    let body: unknown = null;
    try {
      body = await res.json();
    } catch {
      body = await res.text();
    }
    const msg =
      typeof body === 'object' && body && 'error' in body
        ? String((body as { error: unknown }).error)
        : `HTTP ${res.status}`;
    throw new ApiError(res.status, msg, body);
  }
  return (await res.json()) as T;
}

export async function exchangeToken(token: string): Promise<boolean> {
  const res = await fetch(`/auth/exchange?token=${encodeURIComponent(token.trim())}`, {
    credentials: 'include',
  });
  return res.ok;
}

export async function exchangePairCode(code: string): Promise<boolean> {
  const res = await fetch('/auth/exchange', {
    method: 'POST',
    credentials: 'include',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ code: code.trim() }),
  });
  return res.ok;
}

export async function bootstrapAuthFromUrl(): Promise<boolean> {
  const params = new URLSearchParams(window.location.search);
  const pairCode = params.get('pair');
  if (pairCode) {
    const ok = await exchangePairCode(pairCode);
    params.delete('pair');
    const next = params.toString();
    const cleanUrl = window.location.pathname + (next ? `?${next}` : '') + window.location.hash;
    window.history.replaceState({}, '', cleanUrl);
    return ok;
  }
  const tok = params.get('token');
  if (tok) {
    const ok = await exchangeToken(tok);
    if (ok) {
      params.delete('token');
      const next = params.toString();
      const cleanUrl = window.location.pathname + (next ? `?${next}` : '') + window.location.hash;
      window.history.replaceState({}, '', cleanUrl);
      return true;
    }
  }
  return false;
}

export function subscribeEvents(
  onEvent: (ev: ServerEvent) => void,
  onStatus?: (connected: boolean) => void
): () => void {
  const url =
    activeSpace !== 'default'
      ? `/api/v1/events?space=${encodeURIComponent(activeSpace)}`
      : '/api/v1/events';
  const eventNames = [
    'workstream_updated',
    'resync',
    'todo_updated',
    'todo_deleted',
    'memory_upserted',
    'memory_rebalanced',
    'learning_captured',
    'learning_updated',
    'timeline_appended',
    'asset_registered',
    'asset_updated',
    'asset_materialized',
    'data_plane_synced',
    'session_started',
    'session_ended',
    'session_bound',
    'table_created',
    'recipe_saved',
    'assertion_failed',
    'view_updated',
    'view_checked',
    'reflection_scanned',
    'reflection_applied',
    'reflection_rejected',
    'reflection_created',
    'transcript_ingested',
    'transcript_purged',
    'dream_completed',
    'dream_aborted',
    'eval_updated',
    'eval_ran',
    'scope_merged',
    'sync_completed',
    'sync_compacted',
    'vault_imported',
    'daily_note_updated',
    'admin_ops_committed',
  ];

  let es: EventSource | null = null;
  const closeCurrent = () => {
    if (es) {
      es.close();
      es = null;
    }
  };
  const openSource = () => {
    closeCurrent();
    const next = new EventSource(url, { withCredentials: true });
    next.onopen = () => onStatus?.(true);
    next.onerror = () => onStatus?.(false);
    for (const name of eventNames) {
      next.addEventListener(name, (e) => {
        try {
          const parsed = JSON.parse((e as MessageEvent).data) as ServerEvent;
          onEvent(parsed);
        } catch {
          // ignore malformed keepalive
        }
      });
    }
    es = next;
  };
  openSource();

  const reopenOnPageShow = (e: PageTransitionEvent) => {
    if (e.persisted) {
      openSource();
      onEvent({
        event_type: 'resync',
        entity_id: '',
        timestamp: new Date().toISOString(),
      });
    }
  };
  window.addEventListener('pagehide', closeCurrent);
  window.addEventListener('beforeunload', closeCurrent);
  window.addEventListener('pageshow', reopenOnPageShow);

  return () => {
    window.removeEventListener('pagehide', closeCurrent);
    window.removeEventListener('beforeunload', closeCurrent);
    window.removeEventListener('pageshow', reopenOnPageShow);
    closeCurrent();
  };
}

export const api = {
  status: () => req<StatusResponse>('/api/v1/status'),
  listSpaces: () =>
    req<{ active_space: string; spaces: SpaceSummary[] }>('/api/v1/spaces'),
  listScopes: () => req<{ scopes: ScopeSummary[]; scope_mode: string }>('/api/v1/scopes'),
  doctor: () => req<DoctorReport>('/api/v1/doctor', { method: 'POST' }),
  syncStatus: () => req<SyncStatus>('/api/v1/sync/status'),
  syncNow: (force = true) =>
    req<{ ok: boolean; report: SyncReport; status: SyncStatus }>('/api/v1/sync/now', {
      method: 'POST',
      body: JSON.stringify({ force }),
    }),
  cacheStatus: () => req<CacheStatusReport>('/api/v1/cache/status'),
  cachePin: (target: string, pinned = true) =>
    req<{ ok: boolean; target: string; pinned: boolean; updated: number }>('/api/v1/cache/pin', {
      method: 'POST',
      body: JSON.stringify({ target, pinned }),
    }),
  cachePrune: (force_unpinned = false) =>
    req<CachePruneReport>('/api/v1/cache/prune', {
      method: 'POST',
      body: JSON.stringify({ force_unpinned }),
    }),
  dataPlaneStatus: () => req<DataPlaneStatusReport>('/api/v1/data-plane/status'),
  dataPlaneSync: (
    body: {
      sync_transcripts?: boolean;
      sync_tables?: boolean;
      sync_todo_images?: boolean;
      rekey?: boolean;
    } = {}
  ) =>
    req<{ ok: boolean; report: DataPlaneSyncReport; status: DataPlaneStatusReport | null }>(
      '/api/v1/data-plane/sync',
      {
        method: 'POST',
        body: JSON.stringify(body),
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
      body: JSON.stringify({ ...body, scope: activeScopeFilter ?? 'all' }),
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
      body: JSON.stringify({ ...body, scope: activeScopeFilter ?? 'all' }),
    }),
  getMemory: (idOrKey: string) =>
    req<{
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
    }>(`/api/v1/memories/${encodeURIComponent(idOrKey)}`),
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
      scope_id?: string;
      expected_revision?: string;
    }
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
      { method: 'PUT', body: JSON.stringify(body) }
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
      {
        method: 'POST',
      }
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
  searchTranscripts: (query: string, sessionId?: string, limit = 20) =>
    req<{ hits: CrossEntityHit[] }>('/api/v1/transcripts/search', {
      method: 'POST',
      body: JSON.stringify({ query, session_id: sessionId, limit }),
    }),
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

  // Workstreams
  listWorkstreams: (status?: string, init?: RequestInit) =>
    req<{ workstreams: WorkstreamSummary[] }>(
      `/api/v1/workstreams${status ? `?status=${encodeURIComponent(status)}` : ''}`,
      init
    ),
  getWorkstreamDetail: (idOrSlug: string) =>
    req<{
      workstream: Workstream;
      parent_workstream?: import('../types').WorkstreamParentRef | null;
      inherited_cautions?: string[];
      upstream_dependencies?: import('../types').WorkstreamUpstreamDep[];
      downstream_dependents?: import('../types').WorkstreamDownstreamDep[];
      sub_workstreams_dag?: import('../types').WorkstreamSubDag | null;
      structured_artifacts?: import('../types').WorkstreamStructuredArtifact[];
      linked_assets?: import('../types').WorkstreamLinkedAsset[];
      active_views?: ViewSummary[];
      refs_total: number;
      refs_preview: WorkstreamRefMeta[];
      todos: Todo[];
      learnings: LearningRecord[];
      learnings_total: number;
      pending_corrections?: {
        id: string;
        learning_type: string;
        summary: string;
        timestamp: string;
      }[];
      timeline?: TimelineEvent[];
    }>(`/api/v1/workstreams/${encodeURIComponent(idOrSlug)}`),
  previewDataArtifact: (target: string, version?: string, limit = 10) =>
    req<import('../types').ArtifactHeadPreview>('/api/v1/data/manage', {
      method: 'POST',
      body: JSON.stringify({ action: 'head', target, version, limit }),
    }),
  listWorkstreamRefs: (idOrSlug: string, q = '', limit = 50, offset = 0) =>
    req<{ refs: WorkstreamRefMeta[]; total: number }>(
      `/api/v1/workstreams/${encodeURIComponent(idOrSlug)}/refs?q=${encodeURIComponent(q)}&limit=${limit}&offset=${offset}`
    ),
  getWorkstreamRef: (idOrSlug: string, refId: string) =>
    req<{ ref: WorkstreamRef }>(
      `/api/v1/workstreams/${encodeURIComponent(idOrSlug)}/refs/${encodeURIComponent(refId)}`
    ),
  manageWorkstream: (body: Record<string, unknown>) =>
    req<{
      workstream: Workstream;
      completed_todos_count?: number;
      cancelled_todos_count?: number;
      migrated_todos_count?: number;
    }>('/api/v1/workstreams/manage', {
      method: 'POST',
      body: JSON.stringify(body),
    }),

  // Todos & Timeline
  listTodos: (
    params?: { workstream_id?: string; status?: string; limit?: number },
    init?: RequestInit
  ) => {
    const qs = new URLSearchParams();
    if (params?.workstream_id) qs.set('workstream_id', params.workstream_id);
    if (params?.status) qs.set('status', params.status);
    if (params?.limit) qs.set('limit', String(params.limit));
    return req<{ todos: Todo[] }>(`/api/v1/todos?${qs.toString()}`, init);
  },
  manageTodo: (body: Record<string, unknown>) =>
    req<{ todo: Todo; reopened_workstream?: boolean }>('/api/v1/todos/manage', {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  uploadTodoImage: (filename: string, dataBase64: string) =>
    req<{ attachment: TodoAttachment }>('/api/v1/todos/images', {
      method: 'POST',
      body: JSON.stringify({ filename, data_base64: dataBase64 }),
    }),
  todoImageUrl: (blobFile: string): string => {
    const encoded = encodeURIComponent(blobFile);
    return activeSpace === 'default'
      ? `/api/v1/todos/images/${encoded}`
      : `/api/v1/todos/images/${encoded}?space=${encodeURIComponent(activeSpace)}`;
  },
  createTimeline: (body: {
    kind?: string;
    summary: string;
    details?: string;
    workstream_id?: string;
    commit_sha?: string;
  }) =>
    req<{ id: string; ok: boolean }>('/api/v1/timeline', {
      method: 'POST',
      body: JSON.stringify(body),
    }),

  // Learnings & Evals
  listLearnings: (params: {
    q?: string;
    status?: string;
    type?: string;
    source_slug?: string;
    limit?: number;
    offset?: number;
  }) => {
    const qs = new URLSearchParams();
    if (params.q) qs.set('q', params.q);
    if (params.status) qs.set('status', params.status);
    if (params.type) qs.set('type', params.type);
    if (params.source_slug) qs.set('source_slug', params.source_slug);
    qs.set('limit', String(params.limit ?? 40));
    qs.set('offset', String(params.offset ?? 0));
    return req<{
      learnings: LearningRecord[];
      total: number;
      status_counts: Record<string, number>;
    }>(`/api/v1/learnings?${qs.toString()}`);
  },
  updateLearningStatus: (id: string, status: string, promoted_memory_ids: string[] = []) =>
    req<{ ok: boolean }>(`/api/v1/learnings/${encodeURIComponent(id)}/status`, {
      method: 'POST',
      body: JSON.stringify({ status, promoted_memory_ids }),
    }),
  archiveLearningsBatch: (body: {
    ids?: string[];
    learning_type?: string;
    before?: string;
    dl_prefix?: string;
    status?: string;
    dry_run?: boolean;
  }) =>
    req<{
      ok: boolean;
      dry_run: boolean;
      matched_count: number;
      archived_count: number;
      archived_ids?: string[];
    }>('/api/v1/learnings/archive-batch', {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  listEvals: (params: { q?: string; status?: string; limit?: number; offset?: number }) => {
    const qs = new URLSearchParams();
    if (params.q) qs.set('q', params.q);
    if (params.status) qs.set('status', params.status);
    qs.set('limit', String(params.limit ?? 40));
    qs.set('offset', String(params.offset ?? 0));
    return req<{
      eval_cases: EvalCaseRecord[];
      total: number;
      latest_runs?: EvalLatestRun[];
    }>(`/api/v1/evals?${qs.toString()}`);
  },
  runEvals: (body: { case_ids?: string[]; full_suite?: boolean }) =>
    req<EvalSuiteRunReport>('/api/v1/evals/manage', {
      method: 'POST',
      body: JSON.stringify({ action: 'run', ...body, scope: activeScopeFilter ?? 'all' }),
    }),
  recordEval: (body: {
    case_id: string;
    question: string;
    answer: string;
    required_facts: string[];
    forbidden_facts: string[];
    source_memory_ids: string[];
    tags: string[];
  }) =>
    req<{ ok: boolean; eval_case: EvalCaseRecord }>('/api/v1/evals/manage', {
      method: 'POST',
      body: JSON.stringify({ action: 'record', ...body }),
    }),

  // Portable Control Plane Skills
  listSkills: (query?: string, limit = 100, includeInactive?: boolean) =>
    req<{ skills: SkillSummary[]; total: number; active_scope: string }>(
      '/api/v1/skills/manage',
      {
        method: 'POST',
        body: JSON.stringify({
          action: 'list',
          query: query || undefined,
          limit,
          ...(includeInactive ? { include_inactive: true } : {}),
          scope: activeScopeFilter ?? 'all',
        }),
      }
    ),
  inspectSkill: (target: string, file?: string) =>
    req<SkillInspectResponse>('/api/v1/skills/manage', {
      method: 'POST',
      body: JSON.stringify({
        action: 'inspect',
        target,
        file: file || undefined,
        scope: activeScopeFilter ?? 'all',
      }),
    }),
  useSkill: (target: string) =>
    req<SkillMaterializeResponse>('/api/v1/skills/manage', {
      method: 'POST',
      body: JSON.stringify({
        action: 'use',
        target,
        scope: activeScopeFilter ?? 'all',
      }),
    }),
  setSkillLifecycle: (
    action: 'disable' | 'enable' | 'deprecate',
    target: string,
    opts?: { reason?: string; replaced_by?: string }
  ) =>
    req<{
      status: string;
      skill_id: string;
      slug: string;
      uri: string;
      lifecycle_status: string;
      cache_purged: boolean;
    }>('/api/v1/skills/manage', {
      method: 'POST',
      body: JSON.stringify({
        action,
        target,
        ...opts,
        scope: activeScopeFilter ?? 'all',
      }),
    }),

  // Assets, Smart Virtual Tree, Candidates, Tables & SQL
  listAssets: (
    params?: {
      q?: string;
      kind?: string;
      exclude_skills?: boolean;
      include_inactive?: boolean;
      limit?: number;
    },
    init?: RequestInit
  ) => {
    const qs = new URLSearchParams();
    if (params?.q) qs.set('q', params.q);
    if (params?.kind) qs.set('kind', params.kind);
    if (params?.exclude_skills) qs.set('exclude_skills', 'true');
    if (params?.include_inactive) qs.set('include_inactive', 'true');
    qs.set('limit', String(params?.limit ?? 100));
    return req<{
      assets: AssetRecord[];
      linked_memories_by_uri?: Record<string, string[]>;
      health_by_id?: Record<string, AssetHealth>;
      pending_candidates_count?: number;
    }>(`/api/v1/assets?${qs.toString()}`, init);
  },
  assetTree: (params?: { q?: string; kind?: string; exclude_skills?: boolean }) => {
    const qs = new URLSearchParams();
    if (params?.q) qs.set('q', params.q);
    if (params?.kind) qs.set('kind', params.kind);
    if (params?.exclude_skills) qs.set('exclude_skills', 'true');
    const suffix = qs.toString() ? `?${qs.toString()}` : '';
    return req<{
      root: VirtualTreeNode;
      folders: string[];
      total_assets: number;
      unclassified_count: number;
      pending_candidates_count: number;
      linked_memories_by_uri: Record<string, string[]>;
      health_by_id: Record<string, AssetHealth>;
    }>(`/api/v1/assets/tree${suffix}`);
  },
  classifyAssets: (body: {
    asset_id?: string;
    virtual_path?: string;
    items?: { asset_id: string; virtual_path: string }[];
    rename_folder?: { from: string; to: string };
  }) =>
    req<{ status: string; updated_count: number; updated_ids: string[] }>('/api/v1/assets/classify', {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  listAssetCandidates: (status = 'pending', limit = 50) =>
    req<{ candidates: AssetCandidateRecord[]; total: number; existing_folders: string[] }>(
      `/api/v1/assets/candidates?status=${encodeURIComponent(status)}&limit=${limit}`
    ),
  dismissAssetCandidate: (path: string) =>
    req<{ status: string; dismissed: boolean }>('/api/v1/assets/candidates/dismiss', {
      method: 'POST',
      body: JSON.stringify({ path }),
    }),
  listAssetObjects: (id: string, prefix?: string, limit = 100) => {
    const qs = new URLSearchParams();
    if (prefix) qs.set('prefix', prefix);
    qs.set('limit', String(limit));
    return req<{ asset_id: string; uri: string; count: number; objects: AssetObjectEntry[] }>(
      `/api/v1/assets/${encodeURIComponent(id)}/objects?${qs.toString()}`
    );
  },
  refreshAsset: (idOrUri: string) =>
    req<{ status: string; asset: AssetRecord; refreshed: boolean; health?: AssetHealth }>(
      '/api/v1/assets/manage',
      {
        method: 'POST',
        body: JSON.stringify({ action: 'refresh', asset_id: idOrUri }),
      }
    ),
  setAssetLifecycle: (
    action: 'disable' | 'enable' | 'deprecate',
    assetId: string,
    opts?: { reason?: string; replaced_by?: string }
  ) =>
    req<{
      status: string;
      asset: AssetRecord;
      lifecycle_status: string;
      cache_purged: boolean;
    }>('/api/v1/assets/manage', {
      method: 'POST',
      body: JSON.stringify({ action, asset_id: assetId, ...opts }),
    }),
  registerAsset: (body: {
    source_url: string;
    uri?: string;
    title?: string;
    description?: string;
    virtual_path?: string;
    tags?: string[];
    link_memory_ids?: string[];
    granularity?: string;
    when_to_use?: string;
    not_for?: string;
    aliases?: string[];
    entities?: string[];
    access_recipe?: string;
    coverage?: string;
    derived_from?: string[];
  }) =>
    req<Record<string, unknown>>('/api/v1/assets/register', {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  describeAsset: (body: {
    asset_id?: string;
    uri?: string;
    title?: string;
    description?: string;
    granularity?: string;
    virtual_path?: string;
    when_to_use?: string;
    not_for?: string;
    aliases?: string[];
    entities?: string[];
    access_recipe?: string;
    coverage?: string;
    tags?: string[];
    derived_from?: string[];
    link_memory_ids?: string[];
  }) =>
    req<{
      status: string;
      asset: AssetRecord;
      linked_memories: { key: string; title: string; description: string }[];
    }>('/api/v1/assets/manage', {
      method: 'POST',
      body: JSON.stringify({ action: 'describe', ...body }),
    }),
  accessAsset: (idOrUri: string) =>
    req<{
      asset: AssetRecord;
      local_path: string | null;
      health?: AssetHealth;
      linked_memories: { key: string; title: string; description: string }[];
    }>('/api/v1/assets/manage', {
      method: 'POST',
      body: JSON.stringify({ action: 'access', asset_id: idOrUri }),
    }),
  fetchAssetText: async (
    id: string,
    subpath?: string
  ): Promise<{ text: string; contentType: string }> => {
    const params = new URLSearchParams({ preview: '1' });
    if (subpath) params.set('subpath', subpath);
    const init: RequestInit =
      activeSpace !== 'default'
        ? { credentials: 'include', headers: { [HEADERS.space]: activeSpace } }
        : { credentials: 'include' };
    const res = await fetch(
      `/api/v1/assets/${encodeURIComponent(id)}/content?${params.toString()}`,
      init
    );
    if (!res.ok) {
      let detail = '';
      try {
        const parsed: unknown = await res.json();
        if (typeof parsed === 'object' && parsed && 'error' in parsed) {
          detail = String((parsed as { error: unknown }).error).trim();
        }
      } catch {
        // Fallback when error body is not JSON
      }
      throw new ApiError(
        res.status,
        detail ? `${detail} (${res.status})` : `Failed to load asset content (${res.status})`
      );
    }
    const contentType = res.headers.get('content-type') || 'text/plain';
    const text = await res.text();
    return { text, contentType };
  },
  listTables: () => req<{ tables: TableInfo[] }>('/api/v1/tables'),
  queryCatalog: () => req<{ catalog: CatalogTableInfo[] }>('/api/v1/query/catalog'),
  queryOrRecipe: <T = unknown>(body: Record<string, unknown>) =>
    req<T>('/api/v1/query', { method: 'POST', body: JSON.stringify(body) }),
  runSql: (sql: string, limit = 200) =>
    req<SqlQueryResult>('/api/v1/query', {
      method: 'POST',
      body: JSON.stringify({ action: 'query_sql', sql, limit }),
    }),
  materializeQuery: (body: {
    sql: string;
    slug?: string;
    title?: string;
    virtual_path?: string;
    assertions?: unknown[];
    derived_from?: string[];
  }) =>
    req<MaterializeReport>('/api/v1/query', {
      method: 'POST',
      body: JSON.stringify({ action: 'materialize', ...body }),
    }),
  runAssertions: (body: {
    target_table?: string;
    sql?: string;
    asset_id?: string;
    assertions: unknown[];
  }) =>
    req<{
      ok: boolean;
      target_table: string;
      verification_status: string;
      assertions: AssertionSuiteResult;
    }>('/api/v1/query', {
      method: 'POST',
      body: JSON.stringify({ action: 'run_assertions', ...body }),
    }),
  listRecipes: () =>
    req<{ recipes: RecipeRecord[] }>('/api/v1/query', {
      method: 'POST',
      body: JSON.stringify({ action: 'list_recipes' }),
    }),
  listViews: (
    params: {
      mount?: 'nav' | 'ws';
      target?: string;
      workstream?: string;
      scope?: string;
      include_inactive?: boolean;
    } = {}
  ) =>
    req<{
      status: string;
      total: number;
      categories?: { path: string; count: number }[];
      items: ViewSummary[];
    }>('/api/v1/views/manage', {
      method: 'POST',
      body: JSON.stringify({ action: 'ls', ...params }),
    }),
  runView: (target: string, workstream?: string) => {
    const qs = new URLSearchParams({ target });
    if (workstream) qs.set('workstream', workstream);
    return req<ViewSnapshot>(`/api/v1/views/run?${qs.toString()}`);
  },
  archiveBrokenView: (target: string, reason = 'Archived broken view from Workbench UI') =>
    req<{
      status: string;
      id: string;
      uri: string;
      verification_status: string;
      archived_snapshot_uri?: string | null;
    }>('/api/v1/views/manage', {
      method: 'POST',
      body: JSON.stringify({ action: 'archive_broken', target, reason }),
    }),
};

export function formatShortDate(iso?: string | null): string {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso.slice(0, 10);
  const now = new Date();
  const diffMs = now.getTime() - d.getTime();
  const diffMin = Math.floor(diffMs / 60000);
  if (diffMin >= 0 && diffMin < 60) return `${Math.max(1, diffMin)}m ago`;
  const diffHr = Math.floor(diffMin / 60);
  if (diffHr >= 0 && diffHr < 24) return `${diffHr}h ago`;
  const diffDay = Math.floor(diffHr / 24);
  if (diffDay >= 0 && diffDay < 14) return `${diffDay}d ago`;
  return iso.slice(0, 10);
}

export function formatDateTime(iso?: string | null): string {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function formatUpdatedMeta(iso?: string | null): {
  short: string;
  exact: string;
  full: string;
} {
  const exact = formatDateTime(iso);
  if (exact === '—') {
    return { short: '—', exact: '—', full: 'Updated —' };
  }
  const short = formatShortDate(iso);
  const full = short.endsWith('ago') ? `Updated ${exact} (${short})` : `Updated ${exact}`;
  return { short, exact, full };
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}
