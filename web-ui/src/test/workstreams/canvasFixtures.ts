import { fireEvent } from '@testing-library/react';
import type {
  AssetRecord,
  GraphOverviewNode,
  Todo,
  Workstream,
  WorkstreamRefMeta,
} from '../../types';

export function makeWorkstream(overrides: Partial<Workstream> = {}): Workstream {
  return {
    id: 'ws-1',
    scope_id: 'scope-1',
    slug: 'ai-model-feature',
    title: 'Service Reliability Research',
    status: 'active',
    goal: 'Build robust telemetry pipeline',
    current_state: 'Current state fallback text for seeding when goal is blank.',
    repo_refs: [],
    canvas_layout: {},
    revision: 'rev-1',
    created_at: '2026-01-14T00:00:00Z',
    updated_at: '2026-01-16T00:00:00Z',
    ...overrides,
  };
}

export function makeRefMeta(overrides: Partial<WorkstreamRefMeta> = {}): WorkstreamRefMeta {
  return {
    id: 'ref-1',
    workstream_id: 'ws-1',
    name: 'architecture.md',
    description: 'Core architecture notes',
    kind: 'markdown',
    content_bytes: 2048,
    created_at: '2026-01-14T00:00:00Z',
    updated_at: '2026-01-15T00:00:00Z',
    ...overrides,
  };
}

export function makeTodo(overrides: Partial<Todo> = {}): Todo {
  return {
    id: 'todo-1',
    scope_id: 'scope-1',
    workstream_id: 'ws-1',
    title: 'Run simulation',
    description: '',
    status: 'next',
    priority: 1,
    due_at: null,
    source: 'user',
    blocker_reason: '',
    tags: [],
    revision: 't-rev-1',
    created_at: '2026-01-15T00:00:00Z',
    updated_at: '2026-01-15T00:00:00Z',
    ...overrides,
  };
}

export function makeGraphNode(overrides: Partial<GraphOverviewNode> = {}): GraphOverviewNode {
  return {
    id: 'm-1',
    key: 'ops.service.pipeline',
    title: 'Ops Service Pipeline',
    domain: 'ops',
    layer: 'domain',
    status: 'active',
    is_init: false,
    freshness_profile: 'stable',
    description: 'Notes about service reliability research',
    pattern_key: 'model-feature',
    last_updated_at: '2026-01-15T00:00:00Z',
    load_next_count: 1,
    related_count: 1,
    degree: 2,
    linked_assets_count: 0,
    linked_skills_count: 0,
    aliases: [],
    ...overrides,
  };
}

export function makeAsset(overrides: Partial<AssetRecord> = {}): AssetRecord {
  return {
    id: 'asset-1',
    scope_id: 'scope-1',
    uri: 's3://bucket/metrics.parquet',
    title: 'Service Metrics Parquet',
    description: 'Daily cross-service latency values',
    kind: 'parquet',
    storage_mode: 'remote',
    source_url: 'https://example.com/metrics.parquet',
    mount_name: 'default',
    remote_prefix: 'metrics/',
    local_blob_sha256: 'abc123',
    mime_type: 'application/octet-stream',
    byte_size: 4096,
    object_count: 1,
    etag: 'etag-1',
    schema: null,
    descriptor: {
      granularity: 'artifact',
      catalog_status: 'described',
      when_to_use: 'Use for latency analysis',
      not_for: '',
      aliases: [],
      entities: [],
      access_recipe: '',
      coverage: '',
    },
    current_version: 'v1',
    tags: [],
    derived_from: [],
    provenance: {},
    verification_status: 'verified',
    revision: 'a-rev-1',
    created_at: '2026-01-14T00:00:00Z',
    updated_at: '2026-01-15T00:00:00Z',
    ...overrides,
  };
}

export function firePointer(
  el: Element,
  type: 'pointerdown' | 'pointermove',
  clientX: number,
  clientY: number
) {
  fireEvent(
    el,
    new MouseEvent(type, {
      bubbles: true,
      cancelable: true,
      clientX,
      clientY,
    })
  );
}
