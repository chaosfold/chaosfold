import type {
  ArtifactHeadPreview,
  EvalCaseRecord,
  EvalLatestRun,
  LearningRecord,
  SkillInspectResponse,
  SkillMaterializeResponse,
  SkillSummary,
  TimelineEvent,
  Todo,
  TodoAttachment,
  ViewSummary,
  Workstream,
  WorkstreamDownstreamDep,
  WorkstreamLinkedAsset,
  WorkstreamParentRef,
  WorkstreamRef,
  WorkstreamRefMeta,
  WorkstreamStructuredArtifact,
  WorkstreamSubDag,
  WorkstreamSummary,
  WorkstreamSwimlane,
  WorkstreamUpstreamDep,
} from '../../types';
import { getActiveScopeFilter, getActiveSpace, req } from './client';

export const workApi = {
  // Workstreams
  listWorkstreams: (status?: string, init?: RequestInit) =>
    req<{ workstreams: WorkstreamSummary[] }>(
      `/api/v1/workstreams${status ? `?status=${encodeURIComponent(status)}` : ''}`,
      init
    ),
  getWorkstreamDetail: (idOrSlug: string) =>
    req<{
      workstream: Workstream;
      parent_workstream?: WorkstreamParentRef | null;
      inherited_cautions?: string[];
      upstream_dependencies?: WorkstreamUpstreamDep[];
      downstream_dependents?: WorkstreamDownstreamDep[];
      sub_workstreams_dag?: WorkstreamSubDag | null;
      structured_artifacts?: WorkstreamStructuredArtifact[];
      linked_assets?: WorkstreamLinkedAsset[];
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
      swimlane?: WorkstreamSwimlane | null;
    }>(`/api/v1/workstreams/${encodeURIComponent(idOrSlug)}`),
  getWorkstreamSwimlane: (idOrSlug: string) =>
    req<{ workstream: Workstream; swimlane: WorkstreamSwimlane }>(
      `/api/v1/workstreams/${encodeURIComponent(idOrSlug)}/swimlane`
    ),
  previewDataArtifact: (target: string, version?: string, limit = 10) =>
    req<ArtifactHeadPreview>('/api/v1/data/manage', {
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
  uploadTodoImage: (
    filename: string,
    dataBase64: string,
    opts?: { space?: string; signal?: AbortSignal }
  ) =>
    req<{ attachment: TodoAttachment }>('/api/v1/todos/images', {
      method: 'POST',
      body: JSON.stringify({ filename, data_base64: dataBase64 }),
      ...(opts?.space !== undefined ? { spaceOverride: opts.space } : {}),
      ...(opts?.signal ? { signal: opts.signal } : {}),
    }),
  todoImageUrl: (blobFile: string): string => {
    const encoded = encodeURIComponent(blobFile);
    const space = getActiveSpace();
    return space === 'default'
      ? `/api/v1/todos/images/${encoded}`
      : `/api/v1/todos/images/${encoded}?space=${encodeURIComponent(space)}`;
  },
  createTimeline: (body: {
    kind?: string;
    summary: string;
    details?: string;
    workstream_id?: string;
    commit_sha?: string;
    stage?: string;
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
          scope: getActiveScopeFilter() ?? 'all',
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
        scope: getActiveScopeFilter() ?? 'all',
      }),
    }),
  useSkill: (target: string) =>
    req<SkillMaterializeResponse>('/api/v1/skills/manage', {
      method: 'POST',
      body: JSON.stringify({
        action: 'use',
        target,
        scope: getActiveScopeFilter() ?? 'all',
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
        scope: getActiveScopeFilter() ?? 'all',
      }),
    }),
};
