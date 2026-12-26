import type { api } from '../../lib/api';
import type {
  CrossEntityHit,
  FreshnessAssessment,
  GraphOverviewEdge,
  GraphOverviewNode,
  GraphOverviewResponse,
  LocateHit,
  LocateResponse,
  MemoryRecord,
  NavigateNodeView,
  NavigateResponse,
} from '../../types';

export function makeMemory(overrides: Partial<MemoryRecord> = {}): MemoryRecord {
  return {
    id: 'mem_1',
    scope_id: 'default',
    key: 'telemetry.series.norm',
    name: 'norm',
    title: 'Normalized Telemetry Window Rule',
    layer: 'detailed',
    status: 'active',
    is_init: true,
    freshness_profile: 'workflow',
    description: 'Always normalize rolling windows for latency telemetry series.',
    body: '# Telemetry Rule\n\nUse `window="norm"` for rolling latency metrics.',
    pattern_key: 'analytics.demo.norm',
    component: 'telemetry',
    kind: 'rule',
    stage: 'verified',
    actionability: 'high',
    recurrence_count: 2,
    last_updated_at: '2026-01-16T10:00:00Z',
    last_confirmed_at: '2026-01-16T10:00:00Z',
    verification_status: 'verified',
    provenance: {},
    revision: 'rev1234567890abcdef',
    aliases: ['cache-rule', 'norm-rule'],
    tags: ['telemetry'],
    related_files: ['src/telemetry/loader.py'],
    related_symbols: ['fetch_spans'],
    source_learning_ids: ['DL-1'],
    edges: [
      { src_id: 'telemetry.series.norm', kind: 'load_next', dst_id: 'telemetry.collector.index' },
      { src_id: 'telemetry.series.norm', kind: 'related', dst_id: 'telemetry.archive.eu' },
      { src_id: 'telemetry.series.norm', kind: 'supersedes', dst_id: 'telemetry.series.legacy' },
      { src_id: 'telemetry.series.norm', kind: 'governs_asset', dst_id: 'asset://eu-1min' },
    ],
    ...overrides,
  };
}

export function makeGetResponse(
  memory: MemoryRecord,
  extra: Partial<Awaited<ReturnType<typeof api.getMemory>>> = {}
): Awaited<ReturnType<typeof api.getMemory>> {
  return {
    memory,
    revision: memory.revision,
    linked_assets: ['asset://eu-1min'],
    linked_skills: ['alpha-service'],
    ...extra,
  };
}

export function makeUpsertResponse(memory: MemoryRecord) {
  return {
    id: memory.id,
    key: memory.key,
    revision: memory.revision,
    memory,
  };
}

export function makeFreshness(overrides: Partial<FreshnessAssessment> = {}): FreshnessAssessment {
  return {
    profile: 'workflow',
    window: '7d',
    age_hours: 2,
    freshness: 'fresh',
    use_posture: 'normal',
    guidance: '',
    ...overrides,
  };
}

export function makeNavNode(overrides: Partial<NavigateNodeView> = {}): NavigateNodeView {
  return {
    id: 'n_1',
    key: 'alpha-service.root',
    title: 'Alpha Service Root',
    layer: 'abstract',
    status: 'active',
    is_init: true,
    depth: 0,
    freshness: makeFreshness(),
    description: 'Entry root for ops workflows.',
    pattern_key: 'ops.root',
    load_next: ['alpha-service.child1'],
    reverse_load_next: [],
    related: ['workspace.guide'],
    linked_assets: ['asset://metrics-series'],
    linked_skills: ['alpha-service'],
    aliases: ['metrics-entry'],
    ...overrides,
  };
}

export function makeNavigateResponse(overrides: Partial<NavigateResponse> = {}): NavigateResponse {
  return {
    trace_id: 'tr_001',
    mode: 'init',
    depth: 0,
    missing_start_ids: [],
    nodes: [makeNavNode()],
    next_hint: 'Choose a memory card to expand.',
    ...overrides,
  };
}

export function makeOverviewNode(overrides: Partial<GraphOverviewNode> = {}): GraphOverviewNode {
  return {
    id: 'ov_1',
    key: 'alpha-service.root',
    title: 'Alpha Service Root',
    domain: 'alpha-service',
    layer: 'abstract',
    status: 'active',
    is_init: true,
    freshness_profile: 'conceptual',
    description: 'Overview description',
    pattern_key: '',
    last_updated_at: '2026-01-16T00:00:00Z',
    load_next_count: 2,
    related_count: 1,
    degree: 3,
    linked_assets_count: 1,
    linked_skills_count: 0,
    aliases: [],
    ...overrides,
  };
}

export function makeOverview(
  nodes: GraphOverviewNode[],
  edges: GraphOverviewEdge[] = []
): GraphOverviewResponse {
  const domain_counts: Record<string, number> = {};
  const init_keys: string[] = [];
  for (const n of nodes) {
    domain_counts[n.domain] = (domain_counts[n.domain] ?? 0) + 1;
    if (n.is_init) init_keys.push(n.key);
  }
  return { init_keys, domain_counts, nodes, edges };
}

export function makeLocateHit(overrides: Partial<LocateHit> = {}): LocateHit {
  return {
    id: 'hit_1',
    key: 'ops.svc1001.rollup',
    title: 'Service Rollup Rule',
    layer: 'detailed',
    status: 'active',
    score: 12.5,
    match_reasons: ['alias_exact', 'fts_title'],
    freshness: makeFreshness(),
    description: 'Use mode="rollup" for SVC.1001 latency telemetry.',
    pattern_key: 'ops.rollup.svc1001',
    parents: ['alpha-service.root'],
    load_next: ['ops.metricsapi.auth', 'ops.parquet.cache'],
    linked_assets: [],
    linked_skills: [],
    ...overrides,
  };
}

export function makeCrossEntity(overrides: Partial<CrossEntityHit> = {}): CrossEntityHit {
  return {
    entity_type: 'workstream',
    id: 'ws_1',
    title: 'Simulation Migration',
    subtitle: 'active workstream',
    workstream_slug: 'simulation-migration',
    workstream_id: 'ws_1',
    snippet: 'Migrated SVC.1001 loader to MetricsApi.',
    score: 8.2,
    timestamp: '2026-01-16T00:00:00Z',
    ...overrides,
  };
}

export function makeLocateResponse(overrides: Partial<LocateResponse> = {}): LocateResponse {
  return {
    trace_id: 'tr_loc_1',
    hits: [makeLocateHit()],
    related_evidence: [],
    diagnostics: {
      parsed_terms: ['cache', 'SVC.1001'],
      term_doc_freq: { cache: 4, 'SVC.1001': 2 },
      fallback_used: false,
      hint: '',
    },
    ...overrides,
  };
}
