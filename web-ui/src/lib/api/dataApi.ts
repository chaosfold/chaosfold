import type {
  AssetCandidateRecord,
  AssetHealth,
  AssetObjectEntry,
  AssetRecord,
  AssertionSuiteResult,
  CatalogTableInfo,
  MaterializeReport,
  RecipeRecord,
  SqlQueryResult,
  ViewSnapshot,
  ViewSummary,
  VirtualTreeNode,
} from '../../types';
import {
  ApiError,
  getActiveScopeFilter,
  req,
  resolveReadScopeParam,
  scopedFetch,
} from './client';

export const dataApi = {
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
    uri?: string;
    virtual_path?: string;
    scope_id?: string;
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
    req<{
      status: string;
      asset?: AssetRecord;
      refreshed?: boolean;
      health?: AssetHealth;
      hint?: string;
      error?: string;
    }>('/api/v1/assets/manage', {
      method: 'POST',
      body: JSON.stringify({ action: 'refresh', asset_id: idOrUri }),
    }),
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
    expected_revision?: string;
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
    const res = await scopedFetch(
      `/api/v1/assets/${encodeURIComponent(id)}/content?${params.toString()}`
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
  queryCatalog: () => req<{ catalog: CatalogTableInfo[] }>('/api/v1/query/catalog'),
  queryOrRecipe: <T = unknown>(body: Record<string, unknown>) =>
    req<T>('/api/v1/query', { method: 'POST', body: JSON.stringify(body) }),
  runSql: (sql: string, limit = 200) => {
    const scope = getActiveScopeFilter();
    return req<SqlQueryResult>('/api/v1/query', {
      method: 'POST',
      body: JSON.stringify({ action: 'query_sql', sql, limit, ...(scope ? { scope } : {}) }),
    });
  },
  materializeQuery: (body: {
    sql: string;
    slug?: string;
    title?: string;
    virtual_path?: string;
    assertions?: unknown[];
    derived_from?: string[];
  }) => {
    const scope = getActiveScopeFilter();
    return req<MaterializeReport>('/api/v1/query', {
      method: 'POST',
      body: JSON.stringify({ action: 'materialize', ...body, ...(scope ? { scope } : {}) }),
    });
  },
  runAssertions: (body: {
    target_table?: string;
    sql?: string;
    asset_id?: string;
    assertions: unknown[];
  }) => {
    const scope = getActiveScopeFilter();
    return req<{
      ok: boolean;
      target_table: string;
      verification_status: string;
      assertions: AssertionSuiteResult;
    }>('/api/v1/query', {
      method: 'POST',
      body: JSON.stringify({ action: 'run_assertions', ...body, ...(scope ? { scope } : {}) }),
    });
  },
  listRecipes: () => {
    const scope = resolveReadScopeParam();
    return req<{ recipes: RecipeRecord[] }>('/api/v1/query', {
      method: 'POST',
      body: JSON.stringify({
        action: 'list_recipes',
        scope,
      }),
    });
  },
  listViews: (
    params: {
      mount?: 'nav' | 'ws';
      target?: string;
      workstream?: string;
      scope?: string;
      include_inactive?: boolean;
    } = {}
  ) => {
    const scope = resolveReadScopeParam(params.scope);
    return req<{
      status: string;
      total: number;
      categories?: { path: string; count: number }[];
      items: ViewSummary[];
    }>('/api/v1/views/manage', {
      method: 'POST',
      body: JSON.stringify({
        action: 'ls',
        ...params,
        scope,
      }),
    });
  },
  runView: (target: string, workstream?: string, init?: RequestInit) => {
    const qs = new URLSearchParams({ target });
    if (workstream) qs.set('workstream', workstream);
    return req<ViewSnapshot>(`/api/v1/views/run?${qs.toString()}`, init);
  },
  archiveBrokenView: (
    target: string,
    reason = 'Archived broken view from Workbench UI',
    expectedRevision?: string
  ) =>
    req<{
      status: string;
      id: string;
      uri: string;
      verification_status: string;
      archived_snapshot_uri?: string | null;
    }>('/api/v1/views/manage', {
      method: 'POST',
      body: JSON.stringify({
        action: 'archive_broken',
        target,
        reason,
        ...(expectedRevision !== undefined ? { expected_revision: expectedRevision } : {}),
      }),
    }),
};
