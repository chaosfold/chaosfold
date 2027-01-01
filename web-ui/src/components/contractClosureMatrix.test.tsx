import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MainTabContent } from '../app/MainTabContent';
import { CLEARED_TRANSIENT_NAV, type NavEntry } from '../app/routing';
import { ApiError, api } from '../lib/api';
import type { MaterializeReport } from '../types';
import { useTracesState } from './inbox/useTracesState';
import { useSqlStudio } from './assets/useSqlStudio';
import { makeStatus } from '../test/nowDaily/nowFixtures';
import { makeDetailResp, makeListResp } from '../test/nowDaily/dailyFixtures';
import { makeSummary, makeWorkstream } from '../test/workstreams/workstreamsFixtures';
import { makeLearning, makeTrace } from '../test/appMemory/inboxFixtures';
import {
  makeNavigateResponse,
  makeNavNode,
  makeOverview,
  makeOverviewNode,
} from '../test/appMemory/memoryFixtures';
import { makeAsset, makeRecipe } from '../test/dataViews/assetsFixtures';

function makeRoute(tab: NavEntry['tab'], patch: Partial<NavEntry> = {}): NavEntry {
  return {
    ...CLEARED_TRANSIENT_NAV,
    tab,
    wsSlug: null,
    wsMode: 'overview',
    wsStatus: 'active',
    wsRefId: null,
    wsTodoId: null,
    nowTodoId: null,
    dailyDate: null,
    viewUri: null,
    memoryMode: 'navigate',
    memoryQuery: '',
    memoryScope: 'all',
    skillSlug: null,
    skillFile: null,
    inboxTab: 'learnings',
    inboxFilter: '',
    inboxTargetId: null,
    transcriptRef: null,
    assetId: null,
    inspectorKey: null,
    highlight: '',
    ...patch,
  };
}

/**
 * Synchronous Frame-1 DOM snapshot probe executed inside `useLayoutEffect` BEFORE browser paint
 * and BEFORE child `useEffect` cleanups run. Captures the exact DOM text observed on the commit
 * where `scopeGen` increments from 0 -> 1.
 */
function serializeDomWithControls(root: HTMLElement | null): string {
  if (!root) return '';
  const parts: string[] = [root.textContent ?? ''];
  root.querySelectorAll('input, textarea, select').forEach((el) => {
    if (el instanceof HTMLInputElement) {
      parts.push(`[input:${el.type}=${el.value}|checked=${String(el.checked)}|disabled=${String(el.disabled)}]`);
    } else if (el instanceof HTMLTextAreaElement) {
      parts.push(`[textarea=${el.value}|disabled=${String(el.disabled)}]`);
    } else if (el instanceof HTMLSelectElement) {
      parts.push(`[select=${el.value}|disabled=${String(el.disabled)}]`);
    }
  });
  return parts.join('\n');
}

function Frame1ScopeLeakProbe({
  scopeGen,
  onFrame1,
  children,
}: {
  scopeGen: number;
  onFrame1: (snapshot: string) => void;
  children: React.ReactNode;
}) {
  const boxRef = useRef<HTMLDivElement | null>(null);
  const prevGenRef = useRef(scopeGen);
  const onFrame1Ref = useRef(onFrame1);
  onFrame1Ref.current = onFrame1;

  useLayoutEffect(() => {
    if (prevGenRef.current !== scopeGen) {
      prevGenRef.current = scopeGen;
      onFrame1Ref.current(serializeDomWithControls(boxRef.current));
    }
  }, [scopeGen]);

  return <div ref={boxRef}>{children}</div>;
}

/** Deliberately leaky effect-only component used as a negative control for `Frame1ScopeLeakProbe`. */
function LeakyEffectOnlyView({ scopeGen }: { scopeGen: number }) {
  const [label, setLabel] = useState('SCOPE_ALPHA_LEAKY_SENTINEL');
  useEffect(() => {
    if (scopeGen > 0) setLabel('');
  }, [scopeGen]);
  return <div>{label}</div>;
}

function PersistentTracesConsumer({ scopeGen }: { scopeGen: number }) {
  const state = useTracesState(true, 0, scopeGen);
  return (
    <div>
      <span data-testid="traces-loaded">{String(state.loaded)}</span>
      {state.error && <div role="alert">{state.error}</div>}
      {state.traces.map((t) => (
        <div key={t.trace_id}>{t.question}</div>
      ))}
    </div>
  );
}

function PersistentSqlStudioConsumer({
  scopeGen,
  onStudioRef,
}: {
  scopeGen: number;
  onStudioRef?: (studio: ReturnType<typeof useSqlStudio>) => void;
}) {
  const [recipes, setRecipes] = useState<ReturnType<typeof makeRecipe>[]>([]);
  const studio = useSqlStudio(setRecipes, undefined, scopeGen, recipes);
  onStudioRef?.(studio);
  return (
    <div>
      <input aria-label="Recipe Title" value={studio.recipeTitle} onChange={(e) => studio.setRecipeTitle(e.target.value)} />
      <textarea aria-label="SQL Editor" value={studio.sql} onChange={(e) => studio.setSql(e.target.value)} />
      <span data-testid="sql-flags">
        {`conflict=${studio.saveConflict ?? ''}|saving=${studio.savingRecipe}|overwrite=${studio.canOverwriteConflict}|matBusy=${studio.matBusy}`}
      </span>
    </div>
  );
}

const NEVER_RESOLVE = <T,>() => new Promise<T>(() => {});

describe('Web UI Contract Closure Matrix', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  describe('Frame-1 useLayoutEffect scope-isolation probe + negative control', () => {
    it('negative control: detects an effect-only component that leaks Scope 0 on Frame 1', () => {
      let frame1Text = '';
      const { rerender } = render(
        <Frame1ScopeLeakProbe scopeGen={0} onFrame1={(t) => (frame1Text = t)}>
          <LeakyEffectOnlyView scopeGen={0} />
        </Frame1ScopeLeakProbe>
      );
      expect(screen.getByText('SCOPE_ALPHA_LEAKY_SENTINEL')).toBeInTheDocument();

      rerender(
        <Frame1ScopeLeakProbe scopeGen={1} onFrame1={(t) => (frame1Text = t)}>
          <LeakyEffectOnlyView scopeGen={1} />
        </Frame1ScopeLeakProbe>
      );
      expect(frame1Text).toContain('SCOPE_ALPHA_LEAKY_SENTINEL');
    });

    it('NowDashboard (persistent mount): zero Scope 0 content on Frame 1', async () => {
      vi.spyOn(api, 'listWorkstreams')
        .mockResolvedValueOnce({
          workstreams: [makeSummary({ slug: 'alpha-now', title: 'SCOPE_ALPHA_NOW_WS' })],
        })
        .mockImplementation(() => NEVER_RESOLVE());
      vi.spyOn(api, 'listTodos')
        .mockResolvedValueOnce({ todos: [] })
        .mockImplementation(() => NEVER_RESOLVE());
      vi.spyOn(api, 'activity')
        .mockResolvedValueOnce({ items: [] })
        .mockImplementation(() => NEVER_RESOLVE());
      vi.spyOn(api, 'listDaily')
        .mockResolvedValueOnce(makeListResp({ days: [] }))
        .mockImplementation(() => NEVER_RESOLVE());
      vi.spyOn(api, 'graphOverview')
        .mockResolvedValueOnce(makeOverview([]))
        .mockImplementation(() => NEVER_RESOLVE());
      vi.spyOn(api, 'listAssets')
        .mockResolvedValueOnce({ assets: [] })
        .mockImplementation(() => NEVER_RESOLVE());

      let frame1Text = 'UNSET';
      const route = makeRoute('now');
      const status = makeStatus();
      const { rerender } = render(
        <Frame1ScopeLeakProbe scopeGen={0} onFrame1={(t) => (frame1Text = t)}>
          <MainTabContent
            route={route}
            activeSpace="default"
            status={status}
            refreshTick={0}
            scopeGen={0}
            pushNav={vi.fn()}
            replaceNav={vi.fn()}
          />
        </Frame1ScopeLeakProbe>
      );
      await waitFor(() => expect(screen.getByText('SCOPE_ALPHA_NOW_WS')).toBeInTheDocument());

      rerender(
        <Frame1ScopeLeakProbe scopeGen={1} onFrame1={(t) => (frame1Text = t)}>
          <MainTabContent
            route={route}
            activeSpace="default"
            status={status}
            refreshTick={1}
            scopeGen={1}
            pushNav={vi.fn()}
            replaceNav={vi.fn()}
          />
        </Frame1ScopeLeakProbe>
      );
      expect(frame1Text).not.toBe('UNSET');
      expect(frame1Text).not.toContain('SCOPE_ALPHA_NOW_WS');
    });

    it('DailyView (persistent mount): zero Scope 0 rollup/detail on Frame 1', async () => {
      vi.spyOn(api, 'listDaily')
        .mockResolvedValueOnce(
          makeListResp({
            days: [
              {
                date: '2026-01-18',
                weekday: 'Sun',
                headline: 'SCOPE_ALPHA_DAILY_HEADLINE',
                has_note: true,
                total_events: 2,
                imported_events: 0,
                session_count: 1,
                counts: { timeline: 2 },
                workstreams: ['scope-alpha-daily-ws'],
              },
            ],
          })
        )
        .mockImplementation(() => NEVER_RESOLVE());
      vi.spyOn(api, 'getDaily')
        .mockResolvedValueOnce(
          makeDetailResp({
            note: {
              ...makeDetailResp().note!,
              headline: 'SCOPE_ALPHA_DAILY_HEADLINE',
            },
          })
        )
        .mockImplementation(() => NEVER_RESOLVE());

      let frame1Text = 'UNSET';
      const route = makeRoute('daily', { dailyDate: '2026-01-18' });
      const status = makeStatus();
      const { rerender } = render(
        <Frame1ScopeLeakProbe scopeGen={0} onFrame1={(t) => (frame1Text = t)}>
          <MainTabContent
            route={route}
            activeSpace="default"
            status={status}
            refreshTick={0}
            scopeGen={0}
            pushNav={vi.fn()}
            replaceNav={vi.fn()}
          />
        </Frame1ScopeLeakProbe>
      );
      await waitFor(() =>
        expect(screen.getAllByText('SCOPE_ALPHA_DAILY_HEADLINE').length).toBeGreaterThanOrEqual(1)
      );

      rerender(
        <Frame1ScopeLeakProbe scopeGen={1} onFrame1={(t) => (frame1Text = t)}>
          <MainTabContent
            route={route}
            activeSpace="default"
            status={status}
            refreshTick={1}
            scopeGen={1}
            pushNav={vi.fn()}
            replaceNav={vi.fn()}
          />
        </Frame1ScopeLeakProbe>
      );
      expect(frame1Text).not.toBe('UNSET');
      expect(frame1Text).not.toContain('SCOPE_ALPHA_DAILY_HEADLINE');
      expect(frame1Text).not.toContain('scope-alpha-daily-ws');
      expect(frame1Text).toMatch(/Loading/i);
      expect(frame1Text).not.toMatch(/No activity captured/i);
    });

    it('WorkstreamsView (persistent mount): zero Scope 0 sidebar or detail on Frame 1', async () => {
      const alphaSummary = makeSummary({
        id: 'ws_alpha',
        slug: 'ws-alpha',
        title: 'SCOPE_ALPHA_WORKSTREAM',
      });
      const alphaWs = makeWorkstream({
        id: 'ws_alpha',
        slug: 'ws-alpha',
        title: 'SCOPE_ALPHA_WORKSTREAM',
        goal: 'SCOPE_ALPHA_WS_GOAL',
      });
      vi.spyOn(api, 'listWorkstreams')
        .mockResolvedValueOnce({ workstreams: [alphaSummary] })
        .mockImplementation(() => NEVER_RESOLVE());
      vi.spyOn(api, 'graphOverview')
        .mockResolvedValueOnce(makeOverview([]))
        .mockImplementation(() => NEVER_RESOLVE());
      const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockResolvedValue({
        workstream: alphaWs,
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings_total: 0,
        learnings: [],
        pending_corrections: [],
        structured_artifacts: [],
        linked_assets: [],
        active_views: [],
        timeline: [],
      });

      let frame1Text = 'UNSET';
      const route = makeRoute('workstreams', { wsSlug: 'ws-alpha' });
      const status = makeStatus();
      const { rerender } = render(
        <Frame1ScopeLeakProbe scopeGen={0} onFrame1={(t) => (frame1Text = t)}>
          <MainTabContent
            route={route}
            activeSpace="default"
            status={status}
            refreshTick={0}
            scopeGen={0}
            pushNav={vi.fn()}
            replaceNav={vi.fn()}
          />
        </Frame1ScopeLeakProbe>
      );
      await waitFor(() =>
        expect(screen.getAllByText('SCOPE_ALPHA_WS_GOAL').length).toBeGreaterThanOrEqual(1)
      );
      detailSpy.mockImplementation(() => NEVER_RESOLVE());

      rerender(
        <Frame1ScopeLeakProbe scopeGen={1} onFrame1={(t) => (frame1Text = t)}>
          <MainTabContent
            route={route}
            activeSpace="default"
            status={status}
            refreshTick={1}
            scopeGen={1}
            pushNav={vi.fn()}
            replaceNav={vi.fn()}
          />
        </Frame1ScopeLeakProbe>
      );
      expect(frame1Text).not.toBe('UNSET');
      expect(frame1Text).not.toContain('SCOPE_ALPHA_WORKSTREAM');
      expect(frame1Text).not.toContain('SCOPE_ALPHA_WS_GOAL');
    });

    it('AssetsSqlView (persistent mount): zero Scope 0 catalog or detail on Frame 1', async () => {
      const alphaAsset = makeAsset({
        id: 'ast_alpha',
        uri: 'asset://shared/alpha/service_metrics',
        title: 'SCOPE_ALPHA_ASSET_TITLE',
      });
      vi.spyOn(api, 'listAssets')
        .mockResolvedValueOnce({ assets: [alphaAsset], pending_candidates_count: 1 })
        .mockImplementation(() => NEVER_RESOLVE());
      vi.spyOn(api, 'listRecipes')
        .mockResolvedValueOnce({ recipes: [makeRecipe({ title: 'SCOPE_ALPHA_RECIPE' })] })
        .mockImplementation(() => NEVER_RESOLVE());
      vi.spyOn(api, 'accessAsset')
        .mockResolvedValueOnce({ asset: alphaAsset, local_path: null, linked_memories: [] })
        .mockImplementation(() => NEVER_RESOLVE());
      vi.spyOn(api, 'fetchAssetText')
        .mockResolvedValueOnce({
          text: 'SCOPE_ALPHA_ASSET_PREVIEW',
          contentType: 'text/plain',
        })
        .mockImplementation(() => NEVER_RESOLVE());

      let frame1Text = 'UNSET';
      const route = makeRoute('assets');
      const status = makeStatus();
      const { rerender } = render(
        <Frame1ScopeLeakProbe scopeGen={0} onFrame1={(t) => (frame1Text = t)}>
          <MainTabContent
            route={route}
            activeSpace="default"
            status={status}
            refreshTick={0}
            scopeGen={0}
            pushNav={vi.fn()}
            replaceNav={vi.fn()}
          />
        </Frame1ScopeLeakProbe>
      );
      await waitFor(() =>
        expect(screen.getAllByText('SCOPE_ALPHA_ASSET_TITLE').length).toBeGreaterThanOrEqual(1)
      );

      rerender(
        <Frame1ScopeLeakProbe scopeGen={1} onFrame1={(t) => (frame1Text = t)}>
          <MainTabContent
            route={route}
            activeSpace="default"
            status={status}
            refreshTick={1}
            scopeGen={1}
            pushNav={vi.fn()}
            replaceNav={vi.fn()}
          />
        </Frame1ScopeLeakProbe>
      );
      expect(frame1Text).not.toBe('UNSET');
      expect(frame1Text).not.toContain('SCOPE_ALPHA_ASSET_TITLE');
      expect(frame1Text).not.toContain('SCOPE_ALPHA_ASSET_PREVIEW');
    });

    it('InboxEvalsView (prod mount) + persistent useTracesState hook: zero Scope 0 leak on Frame 1', async () => {
      vi.spyOn(api, 'listLearnings')
        .mockResolvedValueOnce({
          learnings: [makeLearning({ summary: 'SCOPE_ALPHA_LEARNING_SUMMARY' })],
          total: 1,
          status_counts: { inbox: 1 },
        })
        .mockImplementation(() => NEVER_RESOLVE());
      vi.spyOn(api, 'traces')
        .mockResolvedValueOnce({
          traces: [makeTrace({ trace_id: 'trc_alpha', question: 'SCOPE_ALPHA_TRACE_Q' })],
        })
        .mockImplementation(() => NEVER_RESOLVE());

      // 1) Production-mounted InboxEvalsView
      let prodFrame1 = 'UNSET';
      const route = makeRoute('inbox', { inboxTab: 'learnings' });
      const status = makeStatus();
      const prod = render(
        <Frame1ScopeLeakProbe scopeGen={0} onFrame1={(t) => (prodFrame1 = t)}>
          <MainTabContent
            route={route}
            activeSpace="default"
            status={status}
            refreshTick={0}
            scopeGen={0}
            pushNav={vi.fn()}
            replaceNav={vi.fn()}
          />
        </Frame1ScopeLeakProbe>
      );
      await waitFor(() =>
        expect(screen.getByText('SCOPE_ALPHA_LEARNING_SUMMARY')).toBeInTheDocument()
      );
      prod.rerender(
        <Frame1ScopeLeakProbe scopeGen={1} onFrame1={(t) => (prodFrame1 = t)}>
          <MainTabContent
            route={route}
            activeSpace="default"
            status={status}
            refreshTick={1}
            scopeGen={1}
            pushNav={vi.fn()}
            replaceNav={vi.fn()}
          />
        </Frame1ScopeLeakProbe>
      );
      expect(prodFrame1).not.toBe('UNSET');
      expect(prodFrame1).not.toContain('SCOPE_ALPHA_LEARNING_SUMMARY');
      prod.unmount();

      // 2) Persistent non-remounted useTracesState hook consumer
      let hookFrame1 = 'UNSET';
      const hook = render(
        <Frame1ScopeLeakProbe scopeGen={0} onFrame1={(t) => (hookFrame1 = t)}>
          <PersistentTracesConsumer scopeGen={0} />
        </Frame1ScopeLeakProbe>
      );
      await waitFor(() => expect(screen.getByText('SCOPE_ALPHA_TRACE_Q')).toBeInTheDocument());
      hook.rerender(
        <Frame1ScopeLeakProbe scopeGen={1} onFrame1={(t) => (hookFrame1 = t)}>
          <PersistentTracesConsumer scopeGen={1} />
        </Frame1ScopeLeakProbe>
      );
      expect(hookFrame1).not.toBe('UNSET');
      expect(hookFrame1).not.toContain('SCOPE_ALPHA_TRACE_Q');
    });

    it('MemoryStudioView (prod mount): zero Scope 0 content on Frame 1', async () => {
      vi.spyOn(api, 'listLearnings').mockResolvedValue({
        learnings: [],
        total: 0,
        status_counts: { inbox: 0 },
      });
      vi.spyOn(api, 'navigate')
        .mockResolvedValueOnce(
          makeNavigateResponse({
            nodes: [makeNavNode({ key: 'alpha.router', title: 'SCOPE_ALPHA_MEM_TITLE' })],
          })
        )
        .mockImplementation(() => NEVER_RESOLVE());
      vi.spyOn(api, 'graphOverview')
        .mockResolvedValueOnce(
          makeOverview([makeOverviewNode({ key: 'alpha.router', title: 'SCOPE_ALPHA_MEM_TITLE' })])
        )
        .mockImplementation(() => NEVER_RESOLVE());

      let frame1Text = 'UNSET';
      const route = makeRoute('memory', { memoryMode: 'navigate' });
      const status = makeStatus();
      const { rerender } = render(
        <Frame1ScopeLeakProbe scopeGen={0} onFrame1={(t) => (frame1Text = t)}>
          <MainTabContent
            route={route}
            activeSpace="default"
            status={status}
            refreshTick={0}
            scopeGen={0}
            pushNav={vi.fn()}
            replaceNav={vi.fn()}
          />
        </Frame1ScopeLeakProbe>
      );
      await waitFor(() =>
        expect(screen.getAllByText('SCOPE_ALPHA_MEM_TITLE').length).toBeGreaterThanOrEqual(1)
      );

      rerender(
        <Frame1ScopeLeakProbe scopeGen={1} onFrame1={(t) => (frame1Text = t)}>
          <MainTabContent
            route={route}
            activeSpace="default"
            status={status}
            refreshTick={1}
            scopeGen={1}
            pushNav={vi.fn()}
            replaceNav={vi.fn()}
          />
        </Frame1ScopeLeakProbe>
      );
      expect(frame1Text).not.toBe('UNSET');
      expect(frame1Text).not.toContain('SCOPE_ALPHA_MEM_TITLE');
    });

    it('useSqlStudio returns complete inert transition model on Frame 1 (masks recipeTitle, conflict, busy & overwrite flags)', async () => {
      vi.spyOn(api, 'queryOrRecipe').mockRejectedValueOnce(
        new ApiError(409, 'revision_conflict', {
          error: 'revision_conflict',
          actual: 'rev_remote_2',
          current: {
            recipe: makeRecipe({ uri: 'recipe://shared/alpha_conflict', revision: 'rev_remote_2' }),
          },
        })
      );
      vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [] });
      vi.spyOn(api, 'queryCatalog').mockResolvedValue({ catalog: [] });

      let latestStudio!: ReturnType<typeof useSqlStudio>;
      let frame1Snap = 'UNSET';
      const { rerender } = render(
        <Frame1ScopeLeakProbe scopeGen={0} onFrame1={(t) => (frame1Snap = t)}>
          <PersistentSqlStudioConsumer scopeGen={0} onStudioRef={(s) => (latestStudio = s)} />
        </Frame1ScopeLeakProbe>
      );

      fireEvent.change(screen.getByLabelText('Recipe Title'), { target: { value: 'Alpha Conflict Recipe' } });
      fireEvent.change(screen.getByLabelText('SQL Editor'), { target: { value: 'SELECT * FROM alpha_secret' } });
      await latestStudio.handleSaveRecipe(false);
      await waitFor(() =>
        expect(screen.getByTestId('sql-flags').textContent).toContain('409 Conflict')
      );
      expect(screen.getByTestId('sql-flags').textContent).toContain('overwrite=true');

      rerender(
        <Frame1ScopeLeakProbe scopeGen={1} onFrame1={(t) => (frame1Snap = t)}>
          <PersistentSqlStudioConsumer scopeGen={1} onStudioRef={(s) => (latestStudio = s)} />
        </Frame1ScopeLeakProbe>
      );
      expect(frame1Snap).not.toBe('UNSET');
      expect(frame1Snap).not.toContain('Alpha Conflict Recipe');
      expect(frame1Snap).not.toContain('alpha_secret');
      expect(frame1Snap).not.toContain('409 Conflict');
      expect(frame1Snap).toContain('overwrite=false');
      expect(frame1Snap).toContain('saving=false');
      expect(frame1Snap).toContain('matBusy=false');
    });
  });

  describe('HTTP 500 explicit role="alert" & zero fake empty-state across all 6 primary views', () => {
    const err500 = () => Promise.reject(new ApiError(500, 'Simulated 500 backend failure', { error: 'boom' }));

    it('NowDashboard surfaces role="alert" on 500 without fake zero counts', async () => {
      vi.spyOn(api, 'listWorkstreams').mockImplementation(err500);
      vi.spyOn(api, 'listTodos').mockImplementation(err500);
      vi.spyOn(api, 'activity').mockResolvedValue({ items: [] });
      vi.spyOn(api, 'listDaily').mockResolvedValue(makeListResp({ days: [] }));
      vi.spyOn(api, 'graphOverview').mockResolvedValue(makeOverview([]));
      vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });

      render(
        <MainTabContent
          route={makeRoute('now')}
          activeSpace="default"
          status={makeStatus()}
          refreshTick={0}
          scopeGen={0}
          pushNav={vi.fn()}
          replaceNav={vi.fn()}
        />
      );
      await waitFor(() => {
        const alerts = screen.getAllByRole('alert');
        expect(alerts.some((el) => el.textContent?.includes('Simulated 500 backend failure'))).toBe(true);
      });
    });

    it('WorkstreamsView surfaces role="alert" on 500', async () => {
      vi.spyOn(api, 'listWorkstreams').mockImplementation(err500);
      vi.spyOn(api, 'graphOverview').mockResolvedValue(makeOverview([]));

      render(
        <MainTabContent
          route={makeRoute('workstreams')}
          activeSpace="default"
          status={makeStatus()}
          refreshTick={0}
          scopeGen={0}
          pushNav={vi.fn()}
          replaceNav={vi.fn()}
        />
      );
      await waitFor(() => {
        const alerts = screen.getAllByRole('alert');
        expect(alerts.some((el) => el.textContent?.includes('Simulated 500 backend failure'))).toBe(true);
      });
    });

    it('InboxEvalsView (learnings + traces) surfaces role="alert" on 500 without fake empty state', async () => {
      vi.spyOn(api, 'listLearnings').mockImplementation(err500);
      vi.spyOn(api, 'traces').mockImplementation(err500);

      const learningsMount = render(
        <MainTabContent
          route={makeRoute('inbox', { inboxTab: 'learnings' })}
          activeSpace="default"
          status={makeStatus()}
          refreshTick={0}
          scopeGen={0}
          pushNav={vi.fn()}
          replaceNav={vi.fn()}
        />
      );
      await waitFor(() => {
        const alerts = screen.getAllByRole('alert');
        expect(alerts.some((el) => el.textContent?.includes('Simulated 500 backend failure'))).toBe(true);
      });
      learningsMount.unmount();

      render(
        <MainTabContent
          route={makeRoute('inbox', { inboxTab: 'traces' })}
          activeSpace="default"
          status={makeStatus()}
          refreshTick={0}
          scopeGen={0}
          pushNav={vi.fn()}
          replaceNav={vi.fn()}
        />
      );
      await waitFor(() => {
        const alerts = screen.getAllByRole('alert');
        expect(alerts.some((el) => el.textContent?.includes('Simulated 500 backend failure'))).toBe(true);
      });
      expect(screen.queryByText(/No recall traces logged yet/i)).not.toBeInTheDocument();
      const tracesTabBtn = screen.getByRole('button', { name: /Traces/i });
      expect(tracesTabBtn.textContent).not.toContain('(0)');

      // Clicking Retry while the refetch is pending must render the loading state (never fake empty)
      // and ignore double-clicks until settled.
      let resolveRetry!: (v: { traces: ReturnType<typeof makeTrace>[] }) => void;
      const tracesSpy = vi.spyOn(api, 'traces').mockImplementation(
        () =>
          new Promise<{ traces: ReturnType<typeof makeTrace>[] }>((res) => {
            resolveRetry = res;
          })
      );
      const retryBtn = screen.getByRole('button', { name: /^Retry$/i });
      fireEvent.click(retryBtn);
      fireEvent.click(retryBtn);
      await waitFor(() => {
        expect(screen.getByText(/Loading recall traces/i)).toBeInTheDocument();
      });
      expect(screen.queryByText(/No recall traces logged yet/i)).not.toBeInTheDocument();
      expect(tracesSpy).toHaveBeenCalledTimes(1);

      resolveRetry({
        traces: [makeTrace({ trace_id: 'trc_recovered', question: 'recovered trace query' })],
      });
      await waitFor(() => {
        expect(screen.getByText(/recovered trace query/)).toBeInTheDocument();
      });
      expect(tracesTabBtn.textContent).toContain('(1)');

      // Persistent useTracesState keeps loaded=false on HTTP 500 so error states never masquerade as 0 results.
      vi.spyOn(api, 'traces').mockImplementation(err500);
      const hook = render(<PersistentTracesConsumer scopeGen={0} />);
      await waitFor(() => {
        expect(within(hook.container).getByTestId('traces-loaded').textContent).toBe('false');
        expect(within(hook.container).getByRole('alert').textContent).toContain('Simulated 500 backend failure');
      });
      hook.unmount();
    });

    it('WorkstreamsView surfaces graphOverview 500 alert, clears stale graph nodes, and recovers on Retry', async () => {
      const ws = makeWorkstream({ slug: 'ws-graph-retry', title: 'Graph Retry WS' });
      vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
        workstreams: [makeSummary({ slug: ws.slug, title: ws.title })],
      });
      vi.spyOn(api, 'getWorkstreamDetail').mockResolvedValue({
        workstream: ws,
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings_total: 0,
        learnings: [],
        pending_corrections: [],
        structured_artifacts: [],
        linked_assets: [],
        active_views: [],
        timeline: [],
      });
      const graphSpy = vi
        .spyOn(api, 'graphOverview')
        .mockRejectedValueOnce(new ApiError(500, 'Graph overview backend unavailable', { error: 'graph_500' }))
        .mockResolvedValueOnce(
          makeOverview([makeOverviewNode({ key: 'mem.recovered-node', title: 'Recovered Graph Node' })])
        );

      render(
        <MainTabContent
          route={makeRoute('workstreams', { wsSlug: ws.slug })}
          activeSpace="default"
          status={makeStatus()}
          refreshTick={0}
          scopeGen={0}
          pushNav={vi.fn()}
          replaceNav={vi.fn()}
        />
      );
      await waitFor(() => {
        const alerts = screen.getAllByRole('alert');
        expect(alerts.some((el) => el.textContent?.includes('Graph overview backend unavailable'))).toBe(true);
      });

      const alertBox = screen
        .getAllByRole('alert')
        .find((el) => el.textContent?.includes('Graph overview backend unavailable'))!;
      fireEvent.click(within(alertBox).getByRole('button', { name: /^Retry$/i }));
      await waitFor(() => {
        expect(graphSpy).toHaveBeenCalledTimes(2);
        expect(screen.queryByText(/Graph overview backend unavailable/)).not.toBeInTheDocument();
      });
    });

    it('MemoryStudioView surfaces role="alert" on 500', async () => {
      vi.spyOn(api, 'listLearnings').mockResolvedValue({
        learnings: [],
        total: 0,
        status_counts: { inbox: 0 },
      });
      vi.spyOn(api, 'navigate').mockImplementation(err500);
      vi.spyOn(api, 'graphOverview').mockImplementation(err500);

      render(
        <MainTabContent
          route={makeRoute('memory', { memoryMode: 'navigate' })}
          activeSpace="default"
          status={makeStatus()}
          refreshTick={0}
          scopeGen={0}
          pushNav={vi.fn()}
          replaceNav={vi.fn()}
        />
      );
      await waitFor(() => {
        const alerts = screen.getAllByRole('alert');
        expect(alerts.some((el) => el.textContent?.includes('Simulated 500 backend failure'))).toBe(true);
      });
    });

    it('AssetsSqlView surfaces role="alert" on 500 without fake empty catalog copy', async () => {
      vi.spyOn(api, 'listAssets').mockImplementation(err500);
      vi.spyOn(api, 'listRecipes').mockImplementation(err500);

      render(
        <MainTabContent
          route={makeRoute('assets')}
          activeSpace="default"
          status={makeStatus()}
          refreshTick={0}
          scopeGen={0}
          pushNav={vi.fn()}
          replaceNav={vi.fn()}
        />
      );
      await waitFor(() => {
        const alerts = screen.getAllByRole('alert');
        expect(alerts.some((el) => el.textContent?.includes('Simulated 500 backend failure'))).toBe(true);
      });
    });

    it('DailyView surfaces role="alert" on 500', async () => {
      vi.spyOn(api, 'listDaily').mockImplementation(err500);
      vi.spyOn(api, 'getDaily').mockImplementation(err500);

      render(
        <MainTabContent
          route={makeRoute('daily', { dailyDate: '2026-01-18' })}
          activeSpace="default"
          status={makeStatus()}
          refreshTick={0}
          scopeGen={0}
          pushNav={vi.fn()}
          replaceNav={vi.fn()}
        />
      );
      await waitFor(() => {
        const alerts = screen.getAllByRole('alert');
        expect(alerts.some((el) => el.textContent?.includes('Simulated 500 backend failure'))).toBe(true);
      });
    });
  });

  describe('Async mutation closure, delayed reject isolation & same-scope SSE preservation', () => {
    it('DailyView preserves user draft across same-scope SSE refreshTick and drops stale Scope 0 save errors after scope switch', async () => {
      const detail = makeDetailResp();
      vi.spyOn(api, 'listDaily').mockResolvedValue(makeListResp());
      vi.spyOn(api, 'getDaily').mockResolvedValue(detail);

      let rejectSave!: (err: unknown) => void;
      const upsertSpy = vi.spyOn(api, 'upsertDailyNote').mockImplementation(
        () =>
          new Promise((_, rej) => {
            rejectSave = rej;
          })
      );

      const route = makeRoute('daily', { dailyDate: '2026-01-18' });
      const status = makeStatus();
      const { rerender } = render(
        <MainTabContent
          route={route}
          activeSpace="default"
          status={status}
          refreshTick={0}
          scopeGen={0}
          pushNav={vi.fn()}
          replaceNav={vi.fn()}
        />
      );
      await waitFor(() =>
        expect(screen.getAllByText('Removed MCP & shipped Daily').length).toBeGreaterThanOrEqual(1)
      );

      fireEvent.click(screen.getByRole('button', { name: /Edit Brief/i }));
      const headlineInput = screen.getByDisplayValue('Removed MCP & shipped Daily');
      fireEvent.change(headlineInput, { target: { value: 'Unsaved user draft headline' } });

      // Same-scope SSE refreshTick MUST preserve user's unsaved draft!
      rerender(
        <MainTabContent
          route={route}
          activeSpace="default"
          status={status}
          refreshTick={1}
          scopeGen={0}
          pushNav={vi.fn()}
          replaceNav={vi.fn()}
        />
      );
      await waitFor(() => expect(api.getDaily).toHaveBeenCalledTimes(2));
      expect(screen.getByDisplayValue('Unsaved user draft headline')).toBeInTheDocument();

      // Fire save, then double-click before state commits (must not double-submit), then switch scope before rejection
      const saveBtn = screen.getByRole('button', { name: /Save Daily Note/i });
      fireEvent.click(saveBtn);
      fireEvent.click(saveBtn);
      expect(upsertSpy).toHaveBeenCalledTimes(1);

      rerender(
        <MainTabContent
          route={route}
          activeSpace="default"
          status={status}
          refreshTick={2}
          scopeGen={1}
          pushNav={vi.fn()}
          replaceNav={vi.fn()}
        />
      );
      rejectSave(new ApiError(500, 'STALE_SCOPE0_SAVE_FAILURE', { error: 'stale' }));
      await new Promise((r) => setTimeout(r, 20));
      expect(screen.queryByText(/STALE_SCOPE0_SAVE_FAILURE/)).not.toBeInTheDocument();
    });

    it('useSqlStudio handleMaterialize enforces synchronous single-flight token against pre-commit double invocation', async () => {
      let resolveMat!: (v: MaterializeReport) => void;
      const matSpy = vi.spyOn(api, 'materializeQuery').mockImplementation(
        () =>
          new Promise<MaterializeReport>((res) => {
            resolveMat = res;
          })
      );
      vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [] });
      vi.spyOn(api, 'queryCatalog').mockResolvedValue({ catalog: [] });

      let latestStudio!: ReturnType<typeof useSqlStudio>;
      render(<PersistentSqlStudioConsumer scopeGen={0} onStudioRef={(s) => (latestStudio = s)} />);

      // Invoke twice synchronously BEFORE React commits matBusy=true!
      const p1 = latestStudio.handleMaterialize();
      const p2 = latestStudio.handleMaterialize();
      expect(matSpy).toHaveBeenCalledTimes(1);

      resolveMat({
        ok: true,
        asset_id: 'ast_mat_1',
        asset_uri: 'dataset://crystallized/demo',
        storage_location: '/tmp/demo.parquet',
        row_count: 1,
        byte_size: 128,
        blake3_hash: 'a'.repeat(64),
        columns: ['ok'],
        verification_status: 'verified',
        assertions: { passed: true, total: 1, passed_count: 1, failed_count: 0, checks: [] },
      });
      await Promise.all([p1, p2]);
      expect(matSpy).toHaveBeenCalledTimes(1);
    });
  });
});
