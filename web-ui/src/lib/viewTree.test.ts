import { describe, expect, it } from 'vitest';
import type { ViewSummary } from '../types';
import {
  buildViewCategoryTree,
  effectiveViewCategory,
  sortViewsRecent,
} from './viewTree';

function mkView(overrides: Partial<ViewSummary> = {}): ViewSummary {
  return {
    id: 'rcp_1',
    uri: 'view://shared/ops/latency',
    shorthand: '@shared/ops/latency',
    name: 'latency',
    title: 'Latency Monitor',
    description: '',
    category: null,
    effective_category: 'Ops',
    mount: 'nav',
    version: 1,
    verification_status: 'verified',
    health_status: 'passed',
    fingerprint: 'fp',
    last_run_at: '2026-01-29T06:00:00Z',
    last_run_status: 'passed#fp',
    input_assets: ['data://shared/ops/latency'],
    workstream_id: null,
    workstream_slug: null,
    scope_id: 'personal',
    revision: 'rev',
    updated_at: '2026-01-29T06:00:00Z',
    ...overrides,
  };
}

describe('viewTree helpers', () => {
  it('sorts views newest-first stably with invalid date fallback', () => {
    const older = mkView({ id: '1', title: 'Alpha', updated_at: '2026-01-27T00:00:00Z' });
    const newerB = mkView({ id: '2', title: 'Beta', updated_at: '2026-01-29T10:00:00Z' });
    const newerA = mkView({ id: '3', title: 'Alpha New', updated_at: '2026-01-29T10:00:00Z' });
    const badTs = mkView({ id: '4', title: 'Zeta', updated_at: 'not-a-date' });
    const badTs2 = mkView({ id: '5', title: 'Omega', updated_at: '' });

    const sorted = sortViewsRecent([badTs, older, newerB, newerA, badTs2]);
    expect(sorted.map((v) => v.id)).toEqual(['2', '3', '1', '4', '5']);
  });

  it('derives effective category from effective_category, explicit category, ws URI, or Uncategorized', () => {
    expect(effectiveViewCategory(mkView({ effective_category: 'Engineering/Perf' }))).toBe(
      'Engineering/Perf'
    );
    expect(
      effectiveViewCategory(mkView({ effective_category: '', category: 'Product/Growth' }))
    ).toBe('Product/Growth');
    expect(
      effectiveViewCategory(
        mkView({
          uri: 'view://ws/alpha-ws/summary',
          effective_category: '',
          category: null,
          workstream_slug: 'alpha-ws',
        })
      )
    ).toBe('Workstreams/alpha-ws');
    expect(
      effectiveViewCategory(
        mkView({
          uri: 'view://ws/derived-ws/summary',
          effective_category: '',
          category: null,
          workstream_slug: null,
        })
      )
    ).toBe('Workstreams/derived-ws');
    expect(
      effectiveViewCategory(
        mkView({
          uri: 'view://ws/',
          effective_category: '',
          category: null,
          workstream_slug: null,
        })
      )
    ).toBe('Workstreams');
    expect(
      effectiveViewCategory(
        mkView({
          uri: 'view://shared/misc/v',
          effective_category: '',
          category: null,
        })
      )
    ).toBe('Uncategorized');
  });

  it('builds a nested sorted category tree preserving newest-first views within each folder', () => {
    const vEngOld = mkView({
      id: 'e1',
      title: 'Old Bench',
      effective_category: 'Engineering/Benchmarks',
      updated_at: '2026-01-27T00:00:00Z',
    });
    const vEngNew = mkView({
      id: 'e2',
      title: 'New Bench',
      effective_category: 'Engineering/Benchmarks',
      updated_at: '2026-01-29T12:00:00Z',
    });
    const vEngRoot = mkView({
      id: 'e3',
      title: 'Overview',
      effective_category: 'Engineering',
      updated_at: '2026-01-28T00:00:00Z',
    });
    const vOps = mkView({
      id: 'o1',
      title: 'Ops SLA',
      effective_category: 'Analytics/SLA',
      updated_at: '2026-01-29T01:00:00Z',
    });

    const tree = buildViewCategoryTree([vEngOld, vEngNew, vEngRoot, vOps]);
    expect(tree.map((n) => n.name)).toEqual(['Analytics', 'Engineering']);
    expect(tree[0].totalCount).toBe(1);
    expect(tree[0].children[0].path).toBe('Analytics/SLA');
    expect(tree[1].totalCount).toBe(3);
    expect(tree[1].views.map((v) => v.id)).toEqual(['e3']);
    expect(tree[1].children[0].path).toBe('Engineering/Benchmarks');
    expect(tree[1].children[0].views.map((v) => v.id)).toEqual(['e2', 'e1']);
  });
});
