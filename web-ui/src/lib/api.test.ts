import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { HEADERS } from '../branding';
import {
  ApiError,
  api,
  bootstrapAuthFromUrl,
  exchangePairCode,
  exchangeToken,
  formatBytes,
  formatDateTime,
  formatShortDate,
  formatUpdatedMeta,
  getActiveSpace,
  setActiveScopeFilter,
  setActiveSpace,
  subscribeEvents,
} from './api';

describe('api.ts', () => {
  const fetchMock = vi.fn();

  beforeEach(() => {
    vi.stubGlobal('fetch', fetchMock);
    fetchMock.mockReset();
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it('constructs ApiError and handles JSON & non-JSON error responses', async () => {
    const err = new ApiError(409, 'conflict', { rev: 'abc' });
    expect(err.status).toBe(409);
    expect(err.message).toBe('conflict');
    expect(err.body).toEqual({ rev: 'abc' });

    fetchMock.mockResolvedValueOnce({
      ok: false,
      status: 400,
      text: async () => JSON.stringify({ error: 'bad input' }),
    });
    await expect(api.status()).rejects.toThrow('bad input');

    fetchMock.mockResolvedValueOnce({
      ok: false,
      status: 502,
      text: async () => 'upstream error',
    });
    await expect(api.status()).rejects.toMatchObject({
      status: 502,
      message: 'HTTP 502',
      body: 'upstream error',
    });

    fetchMock.mockResolvedValueOnce({
      ok: false,
      status: 500,
      text: async () => JSON.stringify({ detail: 'no error key' }),
    });
    await expect(api.status()).rejects.toThrow('HTTP 500');
  });

  it('handles exchangeToken and bootstrapAuthFromUrl across all URL shapes', async () => {
    fetchMock.mockResolvedValueOnce({ ok: true });
    expect(await exchangeToken('  tok123  ')).toBe(true);
    expect(fetchMock).toHaveBeenCalledWith('/auth/exchange', {
      method: 'POST',
      credentials: 'include',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ token: 'tok123' }),
    });

    // No token in URL
    window.history.replaceState({}, '', '/dashboard');
    expect(await bootstrapAuthFromUrl()).toBe(false);

    // Token present, exchange rejected (401) -> strips ?token= immediately (security fix)
    window.history.replaceState({}, '', '/dashboard?token=bad&tab=workstreams');
    fetchMock.mockResolvedValueOnce({ ok: false, status: 401 });
    expect(await bootstrapAuthFromUrl()).toBe(false);
    expect(window.location.search).toBe('?tab=workstreams');

    // Token present, transient offline (503) -> preserves ?token= for retry
    window.history.replaceState({}, '', '/dashboard?token=retryme&tab=workstreams');
    fetchMock.mockResolvedValueOnce({ ok: false, status: 503 });
    expect(await bootstrapAuthFromUrl()).toBe(false);
    expect(window.location.search).toBe('?token=retryme&tab=workstreams');

    // Token present with extra query param + hash, exchange succeeds
    window.history.replaceState({}, '', '/dashboard?token=good&tab=workstreams#sec1');
    fetchMock.mockResolvedValueOnce({ ok: true });
    expect(await bootstrapAuthFromUrl()).toBe(true);
    expect(window.location.search).toBe('?tab=workstreams');
    expect(window.location.hash).toBe('#sec1');

    // Token present as sole query param, exchange succeeds
    window.history.replaceState({}, '', '/dashboard?token=solo');
    fetchMock.mockResolvedValueOnce({ ok: true });
    expect(await bootstrapAuthFromUrl()).toBe(true);
    expect(window.location.search).toBe('');

    // Single-use QR pairing code (?pair=...) uses POST /auth/exchange and strips ?pair= on both success & failure
    fetchMock.mockResolvedValueOnce({ ok: true });
    expect(await exchangePairCode('  pair_abc123  ')).toBe(true);
    expect(fetchMock).toHaveBeenCalledWith('/auth/exchange', {
      method: 'POST',
      credentials: 'include',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ code: 'pair_abc123' }),
    });

    window.history.replaceState({}, '', '/dashboard?pair=pair_ok&tab=views#sec2');
    fetchMock.mockResolvedValueOnce({ ok: true });
    expect(await bootstrapAuthFromUrl()).toBe(true);
    expect(window.location.search).toBe('?tab=views');
    expect(window.location.hash).toBe('#sec2');

    window.history.replaceState({}, '', '/dashboard?pair=pair_expired');
    fetchMock.mockResolvedValueOnce({ ok: false });
    expect(await bootstrapAuthFromUrl()).toBe(false);
    expect(window.location.search).toBe('');

    // S7_07: network throw or 5xx preserves ?pair= / ?token= so retry after daemon boot succeeds
    window.history.replaceState({}, '', '/dashboard?pair=pair_offline&tab=now');
    fetchMock.mockRejectedValueOnce(new TypeError('Failed to fetch'));
    expect(await bootstrapAuthFromUrl()).toBe(false);
    expect(window.location.search).toBe('?pair=pair_offline&tab=now');

    fetchMock.mockResolvedValueOnce({ ok: false, status: 503 });
    expect(await bootstrapAuthFromUrl()).toBe(false);
    expect(window.location.search).toBe('?pair=pair_offline&tab=now');

    fetchMock.mockResolvedValueOnce({ ok: true });
    expect(await bootstrapAuthFromUrl()).toBe(true);
    expect(window.location.search).toBe('?tab=now');
  });

  it('subscribes to SSE events, handles open/error/valid/invalid messages and cleanup', () => {
    const listeners: Record<string, ((e: MessageEvent) => void)[]> = {};
    const closeSpy = vi.fn();
    let createdInstance: {
      onopen: (() => void) | null;
      onerror: (() => void) | null;
      addEventListener: (name: string, fn: (e: MessageEvent) => void) => void;
      close: () => void;
    } | null = null;

    class MockEventSource {
      onopen: (() => void) | null = null;
      onerror: (() => void) | null = null;
      constructor(public url: string, public init?: { withCredentials?: boolean }) {
        createdInstance = this;
      }
      addEventListener(name: string, fn: (e: MessageEvent) => void) {
        listeners[name] = listeners[name] || [];
        listeners[name].push(fn);
      }
      close() {
        closeSpy();
      }
    }

    vi.stubGlobal('EventSource', MockEventSource);
    const onEvent = vi.fn();
    const onStatus = vi.fn();
    const unsub = subscribeEvents(onEvent, onStatus);

    expect(createdInstance).not.toBeNull();
    createdInstance!.onopen?.();
    expect(onStatus).toHaveBeenCalledWith(true);
    createdInstance!.onerror?.();
    expect(onStatus).toHaveBeenCalledWith(false);

    // Valid event
    listeners['memory_upserted'][0](
      new MessageEvent('memory_upserted', {
        data: JSON.stringify({
          event_type: 'memory_upserted',
          entity_id: 'm1',
          workstream_id: null,
          revision: 'r1',
          timestamp: '2026-01-16T00:00:00Z',
        }),
      })
    );
    expect(onEvent).toHaveBeenCalledWith(
      expect.objectContaining({ event_type: 'memory_upserted', entity_id: 'm1' })
    );

    // Newly subscribed backend SSE events (todo_deleted, asset_materialized, etc.) must all be wired!
    for (const evName of [
      'todo_deleted',
      'assertion_failed',
      'asset_materialized',
      'data_plane_synced',
      'memory_rebalanced',
      'sync_compacted',
      'vault_imported',
    ]) {
      expect(listeners[evName]?.length).toBe(1);
    }
    listeners['todo_deleted'][0](
      new MessageEvent('todo_deleted', {
        data: JSON.stringify({
          event_type: 'todo_deleted',
          entity_id: 'tod_1',
          workstream_id: null,
          revision: null,
          timestamp: '2026-02-05T00:00:00Z',
        }),
      })
    );
    expect(onEvent).toHaveBeenCalledWith(
      expect.objectContaining({ event_type: 'todo_deleted', entity_id: 'tod_1' })
    );

    // Malformed JSON ignored safely
    listeners['workstream_updated'][0](
      new MessageEvent('workstream_updated', { data: 'not-json' })
    );
    expect(onEvent).toHaveBeenCalledTimes(2);

    // Full-page navigation / unload / bfcache immediately closes EventSource so HTTP/1.1 slots never leak
    window.dispatchEvent(new Event('pagehide'));
    window.dispatchEvent(new Event('beforeunload'));
    expect(closeSpy).toHaveBeenCalledTimes(1);

    // Non-persisted pageshow does nothing; BFCache pageshow (`persisted: true`) reopens EventSource and triggers resync
    const nonPersisted = new Event('pageshow') as PageTransitionEvent;
    Object.defineProperty(nonPersisted, 'persisted', { value: false });
    window.dispatchEvent(nonPersisted);
    expect(onEvent).toHaveBeenCalledTimes(2);

    const persistedShow = new Event('pageshow') as PageTransitionEvent;
    Object.defineProperty(persistedShow, 'persisted', { value: true });
    window.dispatchEvent(persistedShow);
    expect(onEvent).toHaveBeenCalledWith(expect.objectContaining({ event_type: 'resync' }));

    unsub();
    expect(closeSpy).toHaveBeenCalledTimes(2);
    window.dispatchEvent(new Event('pagehide'));
    expect(closeSpy).toHaveBeenCalledTimes(2);

    // Also test subscribeEvents without optional onStatus
    const unsub2 = subscribeEvents(onEvent);
    createdInstance!.onopen?.();
    createdInstance!.onerror?.();
    unsub2();
  });

  it('calls every api client method with expected paths and methods', async () => {
    const okJson = (data: unknown = {}) => ({ ok: true, status: 200, json: async () => data });
    fetchMock.mockImplementation(async () => okJson({ ok: true }));

    await api.status();
    await api.listScopes();
    await api.doctor();
    await api.syncStatus();
    await api.syncNow();
    await api.syncNow(false);
    await api.activity();
    await api.activity(20);
    await api.listDaily();
    await api.listDaily({ days: 14, from: '2026-01-06', to: '2026-01-18', tz_offset: 120 });
    await api.getDaily('2026-01-14');
    await api.getDaily('2026-01-14', { to: '2026-01-16', tz_offset: -300 });
    await api.upsertDailyNote('2026-01-14', { headline: 'Wed', user_notes: 'Notes' });
    await api.syncLocalTranscripts();
    await api.syncLocalTranscripts('/tmp/brain');

    // Active scope filter propagates via ?scope= / &scope= on GET and X-Kernel-Scope header on all requests
    setActiveScopeFilter('project:alpha/repo');
    await api.status();
    expect(fetchMock).toHaveBeenLastCalledWith(
      '/api/v1/status?scope=project%3Aalpha%2Frepo',
      expect.objectContaining({
        headers: expect.objectContaining({ 'X-Kernel-Scope': 'project:alpha/repo' }),
      })
    );
    await api.activity(15);
    expect(fetchMock).toHaveBeenLastCalledWith(
      '/api/v1/activity?limit=15&scope=project%3Aalpha%2Frepo',
      expect.objectContaining({
        headers: expect.objectContaining({ 'X-Kernel-Scope': 'project:alpha/repo' }),
      })
    );
    await api.doctor();
    expect(fetchMock).toHaveBeenLastCalledWith(
      '/api/v1/doctor',
      expect.objectContaining({
        method: 'POST',
        headers: expect.objectContaining({ 'X-Kernel-Scope': 'project:alpha/repo' }),
      })
    );
    await api.navigate({ depth: 1 });
    expect(fetchMock).toHaveBeenLastCalledWith(
      '/api/v1/memories/navigate',
      expect.objectContaining({
        method: 'POST',
        body: JSON.stringify({ depth: 1, scope: 'project:alpha/repo' }),
        headers: expect.objectContaining({ 'X-Kernel-Scope': 'project:alpha/repo' }),
      })
    );
    await api.locate({ query: 'LATENCY_V2' });
    expect(fetchMock).toHaveBeenLastCalledWith(
      '/api/v1/memories/locate',
      expect.objectContaining({
        method: 'POST',
        body: JSON.stringify({ query: 'LATENCY_V2', scope: 'project:alpha/repo' }),
        headers: expect.objectContaining({ 'X-Kernel-Scope': 'project:alpha/repo' }),
      })
    );
    setActiveScopeFilter('all');
    setActiveScopeFilter('   ');
    await api.graphOverview();
    await api.navigate({ depth: 1 });
    expect(fetchMock).toHaveBeenLastCalledWith(
      '/api/v1/memories/navigate',
      expect.objectContaining({
        method: 'POST',
        body: JSON.stringify({ depth: 1, scope: 'all' }),
      })
    );
    await api.locate({ query: 'LATENCY_V2' });
    expect(fetchMock).toHaveBeenLastCalledWith(
      '/api/v1/memories/locate',
      expect.objectContaining({
        method: 'POST',
        body: JSON.stringify({ query: 'LATENCY_V2', scope: 'all' }),
      })
    );
    await api.getMemory('a/b');
    await api.upsertMemory('k1', { title: 'T' });
    await api.memoryFeedback({ trace_id: 't1', outcome: 'helpful' });
    await api.traces();
    await api.traces(10);
    await api.listReflections();
    await api.listReflections('pending', 25);
    await api.scanReflections();
    await api.applyReflection('prp_1');
    await api.rejectReflection('prp_1');
    await api.rejectReflection('prp_1', true);
    await api.listTranscripts();
    await api.listTranscripts({ host: 'all', undreamed_only: false });
    await api.listTranscripts({ host: 'codex', undreamed_only: true, limit: 10, offset: 5 });
    await api.getTranscriptSession('ses_1');
    await api.getTranscriptSession('ses_1', 3, 20);
    await api.searchTranscripts('hello');
    await api.searchTranscripts('hello', 'ses_1', 5);
    await api.purgeTranscript('ses_1');
    await api.dreamStatus();
    await api.abortDream('drm_1');
    await api.listWorkstreams();
    await api.listWorkstreams('active');
    await api.getWorkstreamDetail('ws 1');
    await api.listWorkstreamRefs('ws1');
    await api.listWorkstreamRefs('ws1', 'foo', 10, 5);
    await api.getWorkstreamRef('ws1', 'ref1');
    await api.manageWorkstream({ action: 'create' });
    await api.listTodos();
    await api.listTodos({ workstream_id: 'w1', status: 'open', limit: 5 });
    await api.manageTodo({ action: 'create' });
    await api.uploadTodoImage('shot.png', 'iVBORw0KGgo=');
    expect(api.todoImageUrl('abc.png')).toBe('/api/v1/todos/images/abc.png');
    setActiveSpace('corp');
    expect(api.todoImageUrl('abc.png')).toBe('/api/v1/todos/images/abc.png?space=corp');
    setActiveSpace('default');
    await api.createTimeline({ summary: 'done' });
    await api.listLearnings({});
    await api.listLearnings({
      q: 'q',
      status: 'inbox',
      type: 'correction',
      source_slug: 's1',
      limit: 10,
      offset: 2,
    });
    await api.updateLearningStatus('l1', 'curated');
    await api.updateLearningStatus('l1', 'promoted', ['m1']);
    await api.archiveLearningsBatch({ ids: ['l1'], dry_run: true });
    await api.listEvals({});
    await api.listEvals({ q: 'q', status: 'active', limit: 15, offset: 3 });
    await api.recordEval({
      case_id: 'CASE-2',
      question: 'Which API?',
      answer: 'Use v2',
      required_facts: ['v2'],
      forbidden_facts: ['v1'],
      source_memory_ids: ['api.rule'],
      tags: ['ui'],
    });
    await api.listSkills();
    await api.listSkills('ops', 25);
    await api.listSkills('ops', 25, true);
    await api.inspectSkill('quality-audit');
    await api.inspectSkill('quality-audit', 'scripts/audit.sh');
    await api.useSkill('quality-audit');
    await api.setSkillLifecycle('disable', 'quality-audit', { reason: 'pause' });
    await api.setSkillLifecycle('deprecate', 'quality-audit', {
      reason: 'superseded',
      replaced_by: 'skill://workspace/v2',
    });
    await api.setSkillLifecycle('enable', 'quality-audit');
    setActiveScopeFilter('personal');
    await api.listSkills();
    await api.inspectSkill('quality-audit');
    await api.useSkill('quality-audit');
    await api.setSkillLifecycle('enable', 'quality-audit');
    setActiveScopeFilter('all');
    await api.listAssets();
    await api.listAssets({
      q: 'timeseries',
      kind: 'dataset',
      exclude_skills: true,
      include_inactive: true,
      limit: 50,
    });
    await api.assetTree();
    await api.assetTree({ q: 'api', kind: 'raw_blob', exclude_skills: true });
    await api.classifyAssets({ asset_id: 'asset_1', virtual_path: 'Analytics/Series' });
    await api.listAssetCandidates();
    await api.listAssetCandidates('all', 20);
    await api.dismissAssetCandidate('/data/a.csv');
    await api.listAssetObjects('asset_1');
    await api.listAssetObjects('asset_1', 'sub/', 25);
    await api.cacheStatus();
    await api.cachePin('ast_1');
    await api.cachePin('ast_1', false);
    await api.cachePrune();
    await api.cachePrune(true);
    await api.dataPlaneStatus();
    await api.dataPlaneSync();
    await api.dataPlaneSync({ sync_transcripts: true, sync_tables: false });
    await api.queryCatalog();
    await api.materializeQuery({ sql: 'SELECT 1 AS a', title: 'Demo' });
    await api.runAssertions({ target_table: 'service_metrics', assertions: [{ type: 'min_rows', value: 1 }] });
    await api.refreshAsset('asset_1');
    await api.setAssetLifecycle('disable', 'asset_1', { reason: 'paused' });
    await api.setAssetLifecycle('deprecate', 'asset_1', {
      reason: 'old',
      replaced_by: 'dataset://v2',
    });
    await api.setAssetLifecycle('enable', 'asset_1');
    await api.registerAsset({ source_url: 'file:///tmp/a', virtual_path: 'Analytics/Raw' });
    await api.describeAsset({ asset_id: 'asset_1', when_to_use: 'Use for tests', virtual_path: 'Analytics/Raw' });
    await api.accessAsset('asset_1');
    await api.queryOrRecipe({ action: 'list_recipes' });
    await api.runSql('SELECT 1');
    await api.runSql('SELECT 1', 10);
    await api.listRecipes();

    // Scoped POST reads (listRecipes & searchTranscripts) forward active scope in JSON body
    setActiveScopeFilter('project:beta/repo');
    await api.listRecipes();
    expect(JSON.parse(String(fetchMock.mock.calls.at(-1)?.[1]?.body))).toEqual({
      action: 'list_recipes',
      scope: 'project:beta/repo',
    });
    await api.searchTranscripts('needle', undefined, 15);
    expect(JSON.parse(String(fetchMock.mock.calls.at(-1)?.[1]?.body))).toEqual({
      query: 'needle',
      limit: 15,
      scope: 'project:beta/repo',
    });
    setActiveScopeFilter('all');

    // fetchAssetText success (with & without subpath / content-type) and failure
    fetchMock.mockResolvedValueOnce({
      ok: true,
      headers: new Headers({ 'content-type': 'text/markdown' }),
      text: async () => '# Hi',
    });
    expect(await api.fetchAssetText('a1', 'sub/doc.md')).toEqual({
      text: '# Hi',
      contentType: 'text/markdown',
    });
    expect(fetchMock).toHaveBeenLastCalledWith(
      '/api/v1/assets/a1/content?preview=1&subpath=sub%2Fdoc.md',
      {
        credentials: 'include',
      }
    );

    fetchMock.mockResolvedValueOnce({
      ok: true,
      headers: new Headers(),
      text: async () => 'plain',
    });
    expect(await api.fetchAssetText('a2')).toEqual({
      text: 'plain',
      contentType: 'text/plain',
    });

    fetchMock.mockResolvedValueOnce({ ok: false, status: 404 });
    await expect(api.fetchAssetText('missing')).rejects.toThrow('Failed to load asset content (404)');

    fetchMock.mockResolvedValueOnce({
      ok: false,
      status: 400,
      json: async () => ({ error: 'cloud prefix asset requires ?subpath=<relative_key>' }),
    });
    await expect(api.fetchAssetText('prefix-col')).rejects.toThrow(
      'cloud prefix asset requires ?subpath=<relative_key> (400)'
    );

    fetchMock.mockResolvedValueOnce({
      ok: false,
      status: 500,
      json: async () => ({ code: 'internal' }),
    });
    await expect(api.fetchAssetText('no-err-field')).rejects.toThrow(
      'Failed to load asset content (500)'
    );

    fetchMock.mockResolvedValueOnce({
      ok: false,
      status: 422,
      json: async () => ({ error: '   ' }),
    });
    await expect(api.fetchAssetText('blank-err')).rejects.toThrow(
      'Failed to load asset content (422)'
    );

    // Space header + query routing for req(), fetchAssetText(), subscribeEvents(), and listSpaces()
    expect(getActiveSpace()).toBe('default');
    setActiveSpace('  ');
    expect(getActiveSpace()).toBe('default');
    setActiveSpace('corp');
    expect(getActiveSpace()).toBe('corp');

    await api.listSpaces();
    const spCall = fetchMock.mock.calls.at(-1);
    expect(spCall?.[0]).toBe('/api/v1/spaces');
    expect((spCall?.[1] as RequestInit).headers).toMatchObject({ 'X-Kernel-Space': 'corp' });

    fetchMock.mockResolvedValueOnce({
      ok: true,
      headers: new Headers({ 'content-type': 'text/plain' }),
      text: async () => 'corp-doc',
    });
    await api.fetchAssetText('a3');
    expect(fetchMock).toHaveBeenLastCalledWith('/api/v1/assets/a3/content?preview=1', {
      credentials: 'include',
      headers: { 'X-Kernel-Space': 'corp' },
    });

    const prevES = globalThis.EventSource;
    const seenUrls: string[] = [];
    class MockES {
      onopen: (() => void) | null = null;
      onerror: (() => void) | null = null;
      constructor(url: string) {
        seenUrls.push(url);
      }
      addEventListener() {}
      close() {}
    }
    vi.stubGlobal('EventSource', MockES);
    const unsubCorp = subscribeEvents(() => {});
    unsubCorp();
    expect(seenUrls).toEqual(['/api/v1/events?space=corp']);
    vi.stubGlobal('EventSource', prevES);
    setActiveSpace('default');
  });

  it('formats dates and byte sizes across all ranges', () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date('2026-01-17T12:00:00Z'));

    expect(formatShortDate(null)).toBe('—');
    expect(formatShortDate(undefined)).toBe('—');
    expect(formatShortDate('')).toBe('—');
    expect(formatShortDate('not-a-date-string')).toBe('not-a-date');
    expect(formatShortDate('2026-01-17T11:59:50Z')).toBe('1m ago');
    expect(formatShortDate('2026-01-17T11:30:00Z')).toBe('30m ago');
    expect(formatShortDate('2026-01-17T09:00:00Z')).toBe('3h ago');
    expect(formatShortDate('2026-01-14T12:00:00Z')).toBe('3d ago');
    expect(formatShortDate('2025-11-27T12:00:00Z')).toBe('2025-11-27');
    expect(formatShortDate('2026-01-18T12:00:00Z')).toBe('2026-01-18');

    expect(formatDateTime(null)).toBe('—');
    expect(formatDateTime(undefined)).toBe('—');
    expect(formatDateTime('')).toBe('—');
    expect(formatDateTime('not-a-date-string')).toBe('not-a-date-string');
    const recentExact = formatDateTime('2026-01-17T11:30:00Z');
    expect(recentExact).toMatch(/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}$/);

    expect(formatUpdatedMeta(null)).toEqual({
      short: '—',
      exact: '—',
      full: 'Updated —',
    });
    expect(formatUpdatedMeta('2026-01-17T11:30:00Z')).toEqual({
      short: '30m ago',
      exact: recentExact,
      full: `Updated ${recentExact} (30m ago)`,
    });
    const oldExact = formatDateTime('2025-11-27T12:00:00Z');
    expect(formatUpdatedMeta('2025-11-27T12:00:00Z')).toEqual({
      short: '2025-11-27',
      exact: oldExact,
      full: `Updated ${oldExact}`,
    });

    expect(formatBytes(512)).toBe('512 B');
    expect(formatBytes(2048)).toBe('2.0 KB');
    expect(formatBytes(3 * 1024 * 1024)).toBe('3.00 MB');
  });

  it('previews structured workstream data artifacts with default and explicit version/limit', async () => {
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      status: 200,
      json: async () => ({ status: 'ok', uri: 'data://ws/alpha/sweep', version: 'v2', rows: [] }),
    });
    vi.stubGlobal('fetch', fetchMock);

    await api.previewDataArtifact('@ws/sweep');
    expect(JSON.parse(fetchMock.mock.calls[0][1].body as string)).toEqual({
      action: 'head',
      target: '@ws/sweep',
      version: undefined,
      limit: 10,
    });

    await api.previewDataArtifact('@ws/sweep', 'v1', 5);
    expect(JSON.parse(fetchMock.mock.calls[1][1].body as string)).toEqual({
      action: 'head',
      target: '@ws/sweep',
      version: 'v1',
      limit: 5,
    });
  });

  it('lists, runs, and archives dynamic views cleanly', async () => {
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      status: 200,
      json: async () => ({ status: 'ok', total: 0, items: [] }),
    });
    vi.stubGlobal('fetch', fetchMock);

    await api.listViews();
    expect(JSON.parse(fetchMock.mock.calls[0][1].body as string)).toEqual({
      action: 'ls',
      scope: 'all',
    });

    await api.listViews({ mount: 'nav', include_inactive: true });
    expect(JSON.parse(fetchMock.mock.calls[1][1].body as string)).toEqual({
      action: 'ls',
      mount: 'nav',
      include_inactive: true,
      scope: 'all',
    });

    await api.runView('view://shared/ops/slo_monitor');
    expect(fetchMock.mock.calls[2][0]).toBe(
      '/api/v1/views/run?target=view%3A%2F%2Fshared%2Fops%2Fslo_monitor'
    );

    await api.runView('@ws/board', 'alpha-ws');
    expect(fetchMock.mock.calls[3][0]).toBe('/api/v1/views/run?target=%40ws%2Fboard&workstream=alpha-ws');

    await api.archiveBrokenView('view://shared/ops/slo_monitor');
    expect(JSON.parse(fetchMock.mock.calls[4][1].body as string)).toEqual({
      action: 'archive_broken',
      target: 'view://shared/ops/slo_monitor',
      reason: 'Archived broken view from Workbench UI',
    });

    await api.archiveBrokenView('view://shared/ops/slo_monitor', 'Manual retire');
    expect(JSON.parse(fetchMock.mock.calls[5][1].body as string)).toEqual({
      action: 'archive_broken',
      target: 'view://shared/ops/slo_monitor',
      reason: 'Manual retire',
    });
  });

  it('honors explicit space override on uploadTodoImage regardless of global activeSpace (P1-09)', async () => {
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      status: 200,
      json: async () => ({
        attachment: { blob_file: 'a'.repeat(64) + '.png', filename: 'x.png', mime_type: 'image/png', byte_size: 4 },
      }),
    });
    vi.stubGlobal('fetch', fetchMock);

    setActiveSpace('team-alpha');
    await api.uploadTodoImage('default-shot.png', 'iVBORw0KGgo=', { space: 'default' });
    const headersDefault = fetchMock.mock.calls[0][1].headers as Record<string, string>;
    expect(headersDefault[HEADERS.space]).toBeUndefined();

    setActiveSpace('default');
    await api.uploadTodoImage('alpha-shot.png', 'iVBORw0KGgo=', { space: 'team-alpha' });
    const headersAlpha = fetchMock.mock.calls[1][1].headers as Record<string, string>;
    expect(headersAlpha[HEADERS.space]).toBe('team-alpha');
  });

  it('merges custom HeadersInit without clobbering space, scope, or Content-Type headers', async () => {
    const { req } = await import('./api/client');
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      status: 200,
      json: async () => ({ status: 'ok' }),
    });
    vi.stubGlobal('fetch', fetchMock);

    setActiveSpace('team-alpha');
    setActiveScopeFilter('project:demo-lab/app');

    // Plain Record headers must not clobber X-Kernel-Space / X-Kernel-Scope / Content-Type
    await req('/api/v1/status', {
      method: 'GET',
      headers: { 'If-Match': '"rev_123"' },
    });
    expect(fetchMock).toHaveBeenLastCalledWith(
      '/api/v1/status?scope=project%3Ademo-lab%2Fapp',
      expect.objectContaining({
        method: 'GET',
        credentials: 'include',
        headers: {
          'Content-Type': 'application/json',
          [HEADERS.space]: 'team-alpha',
          [HEADERS.scope]: 'project:demo-lab/app',
          'If-Match': '"rev_123"',
        },
      })
    );

    // Headers instance + case-insensitive Content-Type override must deduplicate cleanly
    const hdrObj = new Headers();
    hdrObj.set('Content-Type', 'text/plain');
    hdrObj.set('X-Custom-Header', 'abc');
    await req('/api/v1/assets/manage', {
      method: 'POST',
      headers: hdrObj,
      body: 'raw',
    });
    const call2Headers = fetchMock.mock.calls[1][1].headers as Record<string, string>;
    expect(call2Headers['Content-Type']).toBeUndefined();
    expect(call2Headers['content-type']).toBe('text/plain');
    expect(call2Headers['x-custom-header']).toBe('abc');
    expect(call2Headers[HEADERS.space]).toBe('team-alpha');
    expect(call2Headers[HEADERS.scope]).toBe('project:demo-lab/app');

    // Tuple-array HeadersInit merges cleanly alongside spaceOverride
    await req('/api/v1/status', {
      spaceOverride: 'default',
      headers: [['X-Tuple-Key', 'v1']],
    });
    const call3Headers = fetchMock.mock.calls[2][1].headers as Record<string, string>;
    expect(call3Headers[HEADERS.space]).toBeUndefined();
    expect(call3Headers['Content-Type']).toBe('application/json');
    expect(call3Headers['X-Tuple-Key']).toBe('v1');
    expect(call3Headers[HEADERS.scope]).toBe('project:demo-lab/app');

    // Explicit caller X-Kernel-Scope header overrides appended ?scope= and never duplicates existing ?scope=
    await req('/api/v1/status', {
      method: 'GET',
      headers: { [HEADERS.scope]: 'personal' },
    });
    expect(fetchMock).toHaveBeenLastCalledWith(
      '/api/v1/status?scope=personal',
      expect.objectContaining({
        headers: expect.objectContaining({ [HEADERS.scope]: 'personal' }),
      })
    );
    await req('/api/v1/status?scope=explicit', { method: 'GET' });
    expect(fetchMock).toHaveBeenLastCalledWith(
      '/api/v1/status?scope=explicit',
      expect.anything()
    );

    // FormData body omits default JSON Content-Type so browser sets multipart boundary
    const form = new FormData();
    form.append('k', 'v');
    await req('/api/v1/upload', {
      method: 'POST',
      headers: { 'If-Match': '"rev_1"' },
      body: form,
    });
    const callFormHeaders = fetchMock.mock.calls[fetchMock.mock.calls.length - 1][1]
      .headers as Record<string, string>;
    expect(callFormHeaders['Content-Type']).toBeUndefined();
    expect(callFormHeaders['If-Match']).toBe('"rev_1"');
    expect(callFormHeaders[HEADERS.space]).toBe('team-alpha');

    // S6_02: non-ASCII project scope encodes to X-Kernel-Scope-B64 (strictly ASCII) without raw duplicate,
    // and caller-supplied fetchInit headers merge cleanly without overwriting companion context headers.
    setActiveScopeFilter('project:local/中文项目-12345678');
    await req('/api/v1/status', {
      method: 'GET',
      headers: { 'X-Custom-Trace': 'trace-w3' },
    });
    const cjkCallHeaders = fetchMock.mock.calls[fetchMock.mock.calls.length - 1][1]
      .headers as Record<string, string>;
    expect(cjkCallHeaders[HEADERS.scope]).toBeUndefined();
    expect(cjkCallHeaders[HEADERS.scopeB64]).toBe(
      'cHJvamVjdDpsb2NhbC_kuK3mlofpobnnm64tMTIzNDU2Nzg'
    );
    expect(cjkCallHeaders[HEADERS.space]).toBe('team-alpha');
    expect(cjkCallHeaders['X-Custom-Trace']).toBe('trace-w3');
    // Explicit non-ASCII caller X-Kernel-Scope header also upgrades safely to X-Kernel-Scope-B64
    await req('/api/v1/status', {
      method: 'GET',
      headers: { [HEADERS.scope]: 'project:local/测试-🚀' },
    });
    const callerCjkHeaders = fetchMock.mock.calls[fetchMock.mock.calls.length - 1][1]
      .headers as Record<string, string>;
    expect(callerCjkHeaders[HEADERS.scope]).toBeUndefined();
    expect(callerCjkHeaders[HEADERS.scopeB64]).toBe('cHJvamVjdDpsb2NhbC_mtYvor5Ut8J-agA');

    // Explicit caller lowercase x-kernel-scope-b64 overrides activeScopeFilter cleanly
    // without emitting conflicting raw/b64 duplicates, and derives ?scope= from the decoded value
    setActiveScopeFilter('project:demo-lab/ascii');
    await req('/api/v1/status', {
      method: 'GET',
      headers: { 'x-kernel-scope-b64': 'cHJvamVjdDpsb2NhbC_mtYvor5Ut8J-agA' },
    });
    const b64OverrideCall = fetchMock.mock.calls[fetchMock.mock.calls.length - 1];
    const b64OverrideHeaders = b64OverrideCall[1].headers as Record<string, string>;
    expect(b64OverrideHeaders[HEADERS.scope]).toBeUndefined();
    expect(b64OverrideHeaders['x-kernel-scope-b64']).toBeUndefined();
    expect(b64OverrideHeaders[HEADERS.scopeB64]).toBe('cHJvamVjdDpsb2NhbC_mtYvor5Ut8J-agA');
    expect(b64OverrideCall[0]).toBe(
      `/api/v1/status?scope=${encodeURIComponent('project:local/测试-🚀')}`
    );

    // Non-ASCII whitespace-only header omits both raw and *-B64 instead of emitting an empty B64 header
    await req('/api/v1/status', {
      method: 'GET',
      headers: { [HEADERS.scope]: '\u00a0' },
    });
    const wsOnlyHeaders = fetchMock.mock.calls[fetchMock.mock.calls.length - 1][1]
      .headers as Record<string, string>;
    expect(wsOnlyHeaders[HEADERS.scope]).toBeUndefined();
    expect(wsOnlyHeaders[HEADERS.scopeB64]).toBeUndefined();

    // ASCII scope wrapped in Unicode whitespace trims in-place before fetch()
    await req('/api/v1/status', {
      method: 'GET',
      headers: { [HEADERS.scope]: '\u3000project:demo-lab/ascii\u3000' },
    });
    const trimmedAsciiHeaders = fetchMock.mock.calls[fetchMock.mock.calls.length - 1][1]
      .headers as Record<string, string>;
    expect(trimmedAsciiHeaders[HEADERS.scope]).toBe('project:demo-lab/ascii');
    expect(trimmedAsciiHeaders[HEADERS.scopeB64]).toBeUndefined();

    setActiveScopeFilter('all');
    setActiveSpace('default');
  });

  it('SEAM_02: dataApi.listViews and listRecipes send explicit scope=all under default All Scopes', async () => {
    setActiveSpace('default');
    setActiveScopeFilter('all');
    fetchMock.mockResolvedValue({
      ok: true,
      status: 200,
      json: async () => ({ status: 'ok', total: 0, items: [], recipes: [] }),
    });

    await api.listViews();
    const viewsCall = fetchMock.mock.calls[fetchMock.mock.calls.length - 1];
    expect(viewsCall[0]).toBe('/api/v1/views/manage');
    expect(JSON.parse(viewsCall[1].body as string)).toEqual({
      action: 'ls',
      scope: 'all',
    });

    await api.listRecipes();
    const recipesCall = fetchMock.mock.calls[fetchMock.mock.calls.length - 1];
    expect(recipesCall[0]).toBe('/api/v1/query');
    expect(JSON.parse(recipesCall[1].body as string)).toEqual({
      action: 'list_recipes',
      scope: 'all',
    });

    // When a specific scope filter is active, listViews forwards it; explicit param overrides it.
    setActiveScopeFilter('project:demo-lab');
    await api.listViews();
    expect(
      JSON.parse(fetchMock.mock.calls[fetchMock.mock.calls.length - 1][1].body as string)
    ).toEqual({
      action: 'ls',
      scope: 'project:demo-lab',
    });

    await api.listViews({ scope: 'personal' });
    expect(
      JSON.parse(fetchMock.mock.calls[fetchMock.mock.calls.length - 1][1].body as string)
    ).toEqual({
      action: 'ls',
      scope: 'personal',
    });

    // Blank explicitScope falls back cleanly to active scope filter (or 'all') rather than sending "".
    await api.listViews({ scope: '   ' });
    expect(
      JSON.parse(fetchMock.mock.calls[fetchMock.mock.calls.length - 1][1].body as string)
    ).toEqual({
      action: 'ls',
      scope: 'project:demo-lab',
    });
    setActiveScopeFilter('all');
    await api.listViews({ scope: '' });
    expect(
      JSON.parse(fetchMock.mock.calls[fetchMock.mock.calls.length - 1][1].body as string)
    ).toEqual({
      action: 'ls',
      scope: 'all',
    });
  });

  it('runSql, materializeQuery, and runAssertions propagate active scope and omit under all', async () => {
    setActiveSpace('default');
    fetchMock.mockResolvedValue({
      ok: true,
      status: 200,
      json: async () => ({ ok: true }),
    });

    setActiveScopeFilter('project:demo-lab');
    await api.runSql('SELECT 1', 50);
    expect(
      JSON.parse(fetchMock.mock.calls[fetchMock.mock.calls.length - 1][1].body as string)
    ).toEqual({
      action: 'query_sql',
      sql: 'SELECT 1',
      limit: 50,
      scope: 'project:demo-lab',
    });

    await api.materializeQuery({ sql: 'SELECT 1', slug: 'metrics' });
    expect(
      JSON.parse(fetchMock.mock.calls[fetchMock.mock.calls.length - 1][1].body as string)
    ).toEqual({
      action: 'materialize',
      sql: 'SELECT 1',
      slug: 'metrics',
      scope: 'project:demo-lab',
    });

    await api.runAssertions({ target_table: 'metrics', assertions: [] });
    expect(
      JSON.parse(fetchMock.mock.calls[fetchMock.mock.calls.length - 1][1].body as string)
    ).toEqual({
      action: 'run_assertions',
      target_table: 'metrics',
      assertions: [],
      scope: 'project:demo-lab',
    });

    // Under default All Scopes, omit `scope` in POST body so daemon falls back to default read scope.
    setActiveScopeFilter('all');
    await api.runSql('SELECT 1', 25);
    expect(
      JSON.parse(fetchMock.mock.calls[fetchMock.mock.calls.length - 1][1].body as string)
    ).toEqual({
      action: 'query_sql',
      sql: 'SELECT 1',
      limit: 25,
    });

    await api.materializeQuery({ sql: 'SELECT 1', slug: 'metrics' });
    expect(
      JSON.parse(fetchMock.mock.calls[fetchMock.mock.calls.length - 1][1].body as string)
    ).toEqual({
      action: 'materialize',
      sql: 'SELECT 1',
      slug: 'metrics',
    });

    await api.runAssertions({ target_table: 'metrics', assertions: [] });
    expect(
      JSON.parse(fetchMock.mock.calls[fetchMock.mock.calls.length - 1][1].body as string)
    ).toEqual({
      action: 'run_assertions',
      target_table: 'metrics',
      assertions: [],
    });
  });
});
