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

    // Token present, exchange fails
    window.history.replaceState({}, '', '/dashboard?token=bad&tab=workstreams');
    fetchMock.mockResolvedValueOnce({ ok: false });
    expect(await bootstrapAuthFromUrl()).toBe(false);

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
    expect(JSON.parse(fetchMock.mock.calls[0][1].body as string)).toEqual({ action: 'ls' });

    await api.listViews({ mount: 'nav', include_inactive: true });
    expect(JSON.parse(fetchMock.mock.calls[1][1].body as string)).toEqual({
      action: 'ls',
      mount: 'nav',
      include_inactive: true,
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
});
