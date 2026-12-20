import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  buildSearchSuggestions,
  copyTextToClipboard,
  DEFAULT_SEARCH_SUGGESTIONS,
  domainColor,
  matchesTodoSearch,
} from './searchSuggestions';
import type { GraphOverviewNode, Todo } from '../types';

function makeNode(overrides: Partial<GraphOverviewNode> = {}): GraphOverviewNode {
  return {
    id: 'n1',
    key: 'engineering.api-latency',
    title: 'API Latency Guide',
    domain: 'engineering',
    layer: 'detailed',
    status: 'active',
    is_init: false,
    freshness_profile: 'conceptual',
    description: 'Latency guide',
    pattern_key: '',
    load_next_count: 0,
    related_count: 0,
    degree: 2,
    linked_assets_count: 0,
    linked_skills_count: 0,
    aliases: [],
    activation_score: 0.5,
    citation_days: 1,
    last_updated_at: '2026-01-27T00:00:00Z',
    ...overrides,
  };
}

function makeTodo(overrides: Partial<Todo> = {}): Todo {
  return {
    id: 'tod_01DEMO00000000000000000001',
    scope_id: 'personal',
    workstream_id: 'ws_1',
    title: 'Optimize BatchFetch parallel read',
    description: 'Eliminate serial FetchProfile RPC in checkout_api',
    status: 'open',
    priority: 1,
    due_at: null,
    source: 'agent',
    blocker_reason: '',
    tags: ['perf', 'api'],
    attachments: [],
    revision: 'r1',
    created_at: '2026-01-27T00:00:00Z',
    updated_at: '2026-01-28T00:00:00Z',
    ...overrides,
  };
}

describe('searchSuggestions helpers', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('produces deterministic palette colors for any domain', () => {
    const c1 = domainColor('engineering');
    const c2 = domainColor('engineering');
    expect(c1).toBe(c2);
    expect(c1).toMatch(/^#[0-9a-f]{6}$/);
    expect(domainColor('')).toMatch(/^#[0-9a-f]{6}$/);
  });

  it('falls back to generic engineering suggestions when graph is empty', () => {
    expect(buildSearchSuggestions(undefined)).toEqual([...DEFAULT_SEARCH_SUGGESTIONS]);
    expect(buildSearchSuggestions([])).toEqual([...DEFAULT_SEARCH_SUGGESTIONS]);
  });

  it('derives dynamic suggestions from ranked workspace nodes, skipping generic domains and duplicates', () => {
    const nodes = [
      makeNode({
        key: 'personal.root',
        domain: 'personal',
        is_init: true,
        activation_score: undefined,
        degree: 10,
      }),
      makeNode({
        key: 'infra.x',
        domain: 'infra',
        is_init: true,
        activation_score: 1.5,
        degree: 5,
      }),
      makeNode({
        key: 'checkout.batch-write-pipeline',
        domain: 'checkout',
        is_init: false,
        activation_score: 0.9,
        degree: 3,
      }),
      makeNode({
        key: 'checkout.batch_write_pipeline',
        domain: 'checkout',
        is_init: false,
        activation_score: 0.1,
        degree: 1,
      }),
      makeNode({
        key: 'networking.grpc-retry-budget-and-circuit-breaker-policy',
        domain: 'networking',
        is_init: false,
        activation_score: 0.2,
        degree: 1,
      }),
      makeNode({
        key: 'compiler.llvm-coverage',
        domain: 'compiler',
        is_init: false,
        activation_score: 0.2,
        degree: 1,
      }),
    ];

    const suggestions = buildSearchSuggestions(nodes, 5);
    expect(suggestions).toEqual([
      'infra',
      'checkout',
      'batch write pipeline',
      'networking',
      'compiler',
    ]);

    // Tops up with defaults when fewer than 4 dynamic terms exist
    const sparse = buildSearchSuggestions([
      makeNode({ key: 'personal.only-note', domain: 'personal', is_init: true }),
    ]);
    expect(sparse).toEqual(['only note', 'architecture', 'deployment', 'parquet']);

    // Respects maxCount smaller than default cap
    expect(buildSearchSuggestions([], 2)).toEqual(['architecture', 'deployment']);
  });

  it('matches todos by exact tod_* ID, title, description, blocker, tags, and workstream slug', () => {
    const todo = makeTodo({ blocker_reason: 'Waiting on benchmark cluster' });
    expect(matchesTodoSearch(todo, '')).toBe(true);
    expect(matchesTodoSearch(todo, '   ')).toBe(true);
    expect(matchesTodoSearch(todo, 'tod_01DEMO00000000000000000001')).toBe(true);
    expect(matchesTodoSearch(todo, 'TOD_01DEMO00000000000000000001')).toBe(true);
    expect(matchesTodoSearch(todo, 'checkout_api')).toBe(true);
    expect(matchesTodoSearch(todo, 'benchmark cluster')).toBe(true);
    expect(matchesTodoSearch(todo, 'perf')).toBe(true);
    expect(matchesTodoSearch(todo, 'checkout-service', 'checkout-service')).toBe(true);
    expect(matchesTodoSearch(makeTodo({ tags: undefined as unknown as string[] }), 'BatchFetch')).toBe(true);
    expect(matchesTodoSearch(todo, 'nonexistent-needle')).toBe(false);
  });

  it('copies text to clipboard when available and returns false when unavailable', () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    expect(copyTextToClipboard('tod_123')).toBe(true);
    expect(writeText).toHaveBeenCalledWith('tod_123');

    vi.stubGlobal('navigator', {});
    expect(copyTextToClipboard('tod_123')).toBe(false);
    vi.unstubAllGlobals();
  });
});
