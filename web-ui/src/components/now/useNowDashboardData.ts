import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { api, formatApiError, getActiveSpace } from '../../lib/api';
import { useLatestRequest } from '../../lib/useLatestRequest';
import type {
  ActivityItem,
  AssetRecord,
  DailyDaySummary,
  GraphOverviewResponse,
  Todo,
  WorkstreamSummary,
} from '../../types';
import { TODO_NEXT_STATUS } from './nowSelectors';

type NowFeedKey = 'workstreams' | 'todos' | 'activity' | 'graph' | 'assets';
type NowFeedErrors = Partial<Record<NowFeedKey, string>>;

interface NowFeedSetters {
  setWorkstreams: (v: WorkstreamSummary[]) => void;
  setWorkstreamsLoadedGen: (v: number | null) => void;
  setTodos: (v: Todo[]) => void;
  setTodosLoadedGen: (v: number | null) => void;
  setActivity: (v: ActivityItem[], gen: number) => void;
  setDailyDays: (v: DailyDaySummary[] | null, gen: number) => void;
  setGraph: (v: GraphOverviewResponse | null) => void;
  setGraphLoadedGen: (v: number | null) => void;
  setAssets: (v: AssetRecord[]) => void;
  setAssetsLoadedGen: (v: number | null) => void;
  setFeedError: (
    feed: NowFeedKey,
    err: string | null,
    originScopeGen: number,
    opts?: { showBanner?: boolean }
  ) => void;
  clearAllFeedErrors: () => void;
}

function clearNowFeedsForScope(s: NowFeedSetters) {
  s.setWorkstreams([]);
  s.setWorkstreamsLoadedGen(null);
  s.setTodos([]);
  s.setTodosLoadedGen(null);
  s.setActivity([], -1);
  s.setDailyDays(null, -1);
  s.setGraph(null);
  s.setGraphLoadedGen(null);
  s.setAssets([]);
  s.setAssetsLoadedGen(null);
  s.clearAllFeedErrors();
}

function dispatchNowFeedBatch(args: {
  controller: AbortController;
  originSpace: string;
  originScopeGen: number;
  scopeGenRef: React.MutableRefObject<number>;
  isExecCurrent: () => boolean;
  isActCurrent: () => boolean;
  isAutopilotCurrent: () => boolean;
  setters: NowFeedSetters;
}) {
  const init = { signal: args.controller.signal };
  const s = args.setters;
  const alive = () =>
    !args.controller.signal.aborted &&
    getActiveSpace() === args.originSpace &&
    args.scopeGenRef.current === args.originScopeGen;
  const settle = <T,>(
    promise: Promise<T>,
    apply: (val: T) => void,
    opts?: { guard?: () => boolean; feed?: NowFeedKey; errorLabel?: string; showBanner?: boolean }
  ) => {
    promise.then(
      (val) => {
        if (!alive() || (opts?.guard && !opts.guard())) return;
        apply(val);
        if (opts?.feed) s.setFeedError(opts.feed, null, args.originScopeGen);
      },
      (err) => {
        if (!alive() || (opts?.guard && !opts.guard())) return;
        if (opts?.feed && opts.errorLabel) {
          s.setFeedError(opts.feed, formatApiError(err, opts.errorLabel), args.originScopeGen, {
            showBanner: opts.showBanner,
          });
        }
      }
    );
  };
  settle(
    api.listWorkstreams(undefined, init),
    (r) => { s.setWorkstreams(r.workstreams); s.setWorkstreamsLoadedGen(args.originScopeGen); },
    { guard: args.isExecCurrent, feed: 'workstreams', errorLabel: 'Failed to load workstreams' }
  );
  settle(
    api.listTodos({ limit: 200 }, init),
    (r) => { s.setTodos(r.todos); s.setTodosLoadedGen(args.originScopeGen); },
    { guard: args.isExecCurrent, feed: 'todos', errorLabel: 'Failed to load todos' }
  );
  settle(
    api.activity(80, init).then((r) => {
      if (!Array.isArray(r?.items)) throw new Error('Malformed activity response');
      return r;
    }),
    (r) => s.setActivity(r.items, args.originScopeGen),
    { guard: args.isActCurrent, feed: 'activity', errorLabel: 'Failed to load activity', showBanner: false }
  );
  settle(api.listDaily({ days: 14 }, init), (r) => s.setDailyDays(r.days, args.originScopeGen));
  settle(
    api.graphOverview(init),
    (r) => { s.setGraph(r); s.setGraphLoadedGen(args.originScopeGen); },
    { guard: args.isAutopilotCurrent, feed: 'graph', errorLabel: 'Failed to load memory graph', showBanner: false }
  );
  settle(
    api.listAssets({ limit: 100, exclude_skills: true }, init),
    (r) => { s.setAssets(r.assets); s.setAssetsLoadedGen(args.originScopeGen); },
    { guard: args.isAutopilotCurrent, feed: 'assets', errorLabel: 'Failed to load data cards', showBanner: false }
  );
}

function useNowDashboardSyncEffect(
  refreshTick: number,
  scopeGen: number,
  scopeGenRef: React.MutableRefObject<number>,
  executionReq: ReturnType<typeof useLatestRequest>,
  activityReq: ReturnType<typeof useLatestRequest>,
  autopilotReq: ReturnType<typeof useLatestRequest>,
  setters: NowFeedSetters
) {
  const prevScopeGenRef = useRef(scopeGen);
  const settersRef = useRef(setters);
  settersRef.current = setters;

  useEffect(() => {
    const s = settersRef.current;
    if (prevScopeGenRef.current !== scopeGen) {
      prevScopeGenRef.current = scopeGen;
      clearNowFeedsForScope(s);
    }
    const controller = new AbortController();
    const execTicket = executionReq.begin();
    const actTicket = activityReq.begin();
    const autopilotTicket = autopilotReq.begin();
    dispatchNowFeedBatch({
      controller, originSpace: getActiveSpace(), originScopeGen: scopeGen, scopeGenRef,
      isExecCurrent: () => executionReq.isCurrent(execTicket),
      isActCurrent: () => activityReq.isCurrent(actTicket),
      isAutopilotCurrent: () => autopilotReq.isCurrent(autopilotTicket),
      setters: s,
    });
    return () => {
      controller.abort();
      executionReq.invalidate();
      activityReq.invalidate();
      autopilotReq.invalidate();
    };
  }, [refreshTick, scopeGen, scopeGenRef, executionReq, activityReq, autopilotReq]);
}

async function executeLoadNowExecution(args: {
  surfaceError: boolean;
  executionReq: ReturnType<typeof useLatestRequest>;
  scopeGenRef: React.MutableRefObject<number>;
  setWorkstreams: (v: WorkstreamSummary[]) => void;
  setWorkstreamsLoadedGen: (v: number | null) => void;
  setTodos: (v: Todo[]) => void;
  setTodosLoadedGen: (v: number | null) => void;
  setFeedError: (
    feed: NowFeedKey,
    err: string | null,
    originScopeGen: number,
    opts?: { showBanner?: boolean }
  ) => void;
}): Promise<Todo[] | null> {
  const ticket = args.executionReq.begin();
  const originSpace = getActiveSpace();
  const originScopeGen = args.scopeGenRef.current;
  const isAlive = () =>
    args.executionReq.isCurrent(ticket) &&
    getActiveSpace() === originSpace &&
    args.scopeGenRef.current === originScopeGen;
  const [wsRes, todoRes] = await Promise.allSettled([
    api.listWorkstreams(),
    api.listTodos({ limit: 200 }),
  ]);
  if (!isAlive()) return null;
  if (wsRes.status === 'fulfilled') {
    args.setWorkstreams(wsRes.value.workstreams);
    args.setWorkstreamsLoadedGen(originScopeGen);
    args.setFeedError('workstreams', null, originScopeGen);
  } else {
    args.setFeedError('workstreams', formatApiError(wsRes.reason, 'Failed to load workstreams'), originScopeGen, {
      showBanner: args.surfaceError,
    });
  }
  if (todoRes.status === 'fulfilled') {
    args.setTodos(todoRes.value.todos);
    args.setTodosLoadedGen(originScopeGen);
    args.setFeedError('todos', null, originScopeGen);
  } else {
    args.setFeedError('todos', formatApiError(todoRes.reason, 'Failed to load todos'), originScopeGen, {
      showBanner: args.surfaceError,
    });
  }
  if (todoRes.status === 'rejected') throw todoRes.reason;
  if (wsRes.status === 'rejected') throw wsRes.reason;
  return todoRes.value.todos;
}

function useNowFeedErrorState(scopeGen: number) {
  const [state, setState] = useState<{ scopeGen: number; errors: NowFeedErrors; bannerVisible: boolean }>({
    scopeGen,
    errors: {},
    bannerVisible: false,
  });

  const setFeedError = useCallback(
    (
      feed: NowFeedKey,
      err: string | null,
      originScopeGen: number,
      opts?: { showBanner?: boolean }
    ) => {
      setState((prev) => {
        const baseErrors = prev.scopeGen === originScopeGen ? prev.errors : {};
        const baseBanner = prev.scopeGen === originScopeGen ? prev.bannerVisible : false;
        if (err === null) {
          if (!(feed in baseErrors) && prev.scopeGen === originScopeGen) return prev;
          const next = { ...baseErrors };
          delete next[feed];
          const remainingBanner = Boolean(next.workstreams || next.todos);
          return { scopeGen: originScopeGen, errors: next, bannerVisible: remainingBanner ? baseBanner : false };
        }
        const nextBanner = opts?.showBanner === false ? baseBanner : true;
        if (prev.scopeGen === originScopeGen && baseErrors[feed] === err && baseBanner === nextBanner) {
          return prev;
        }
        return { scopeGen: originScopeGen, errors: { ...baseErrors, [feed]: err }, bannerVisible: nextBanner };
      });
    },
    []
  );

  const clearAllFeedErrors = useCallback(() => {
    setState((prev) => ({ scopeGen: prev.scopeGen, errors: {}, bannerVisible: false }));
  }, []);

  const dismissLoadError = useCallback(
    () => setState((prev) => (prev.bannerVisible ? { ...prev, bannerVisible: false } : prev)),
    []
  );
  const currentErrors = state.scopeGen === scopeGen ? state.errors : {};
  const joinedError = [currentErrors.workstreams, currentErrors.todos].filter(Boolean).join(' · ') || null;

  return {
    loadError: state.scopeGen === scopeGen && state.bannerVisible ? joinedError : null,
    workstreamsFailed: Boolean(currentErrors.workstreams),
    todosFailed: Boolean(currentErrors.todos),
    activityError: currentErrors.activity ?? null,
    graphError: currentErrors.graph ?? null,
    assetsError: currentErrors.assets ?? null,
    setFeedError,
    clearAllFeedErrors,
    dismissLoadError,
  };
}

async function executeReloadNowAutopilot(args: {
  autopilotReq: ReturnType<typeof useLatestRequest>;
  scopeGenRef: React.MutableRefObject<number>;
  setRetryingAutopilot: (v: boolean) => void;
  setGraph: (v: GraphOverviewResponse | null) => void;
  setGraphLoadedGen: (v: number | null) => void;
  setAssets: (v: AssetRecord[]) => void;
  setAssetsLoadedGen: (v: number | null) => void;
  setFeedError: NowFeedSetters['setFeedError'];
}) {
  const ticket = args.autopilotReq.begin();
  const originSpace = getActiveSpace();
  const originScopeGen = args.scopeGenRef.current;
  const alive = () =>
    args.autopilotReq.isCurrent(ticket) &&
    getActiveSpace() === originSpace &&
    args.scopeGenRef.current === originScopeGen;
  args.setRetryingAutopilot(true);
  const graphP = api.graphOverview().then(
    (val) => {
      if (!alive()) return;
      args.setGraph(val);
      args.setGraphLoadedGen(originScopeGen);
      args.setFeedError('graph', null, originScopeGen);
    },
    (err) => {
      if (!alive()) return;
      args.setFeedError('graph', formatApiError(err, 'Failed to load memory graph'), originScopeGen, {
        showBanner: false,
      });
    }
  );
  const assetsP = api.listAssets({ limit: 100, exclude_skills: true }).then(
    (val) => {
      if (!alive()) return;
      args.setAssets(val.assets);
      args.setAssetsLoadedGen(originScopeGen);
      args.setFeedError('assets', null, originScopeGen);
    },
    (err) => {
      if (!alive()) return;
      args.setFeedError('assets', formatApiError(err, 'Failed to load data cards'), originScopeGen, {
        showBanner: false,
      });
    }
  );
  await Promise.allSettled([graphP, assetsP]);
  if (args.autopilotReq.isCurrent(ticket) && args.scopeGenRef.current === originScopeGen) {
    args.setRetryingAutopilot(false);
  }
}

interface ActivityRetryToken {
  gen: number;
  token: object;
}

async function executeReloadNowActivity(args: {
  surfaceError: boolean;
  surfaceErrorIfEmpty?: boolean;
  isActivityLoaded: () => boolean;
  isActivityEmpty: () => boolean;
  activityReq: ReturnType<typeof useLatestRequest>;
  scopeGenRef: React.MutableRefObject<number>;
  setActivity: (items: ActivityItem[], gen: number) => void;
  setFeedError: NowFeedSetters['setFeedError'];
  retryTokenRef: React.MutableRefObject<ActivityRetryToken | null>;
  setRetryingActivityGen: React.Dispatch<React.SetStateAction<number | null>>;
  mountedRef: React.MutableRefObject<boolean>;
  isRetry: boolean;
}) {
  const originScopeGen = args.scopeGenRef.current;
  if (args.isRetry && args.retryTokenRef.current && args.retryTokenRef.current.gen === originScopeGen) {
    return;
  }
  let retryEntry: ActivityRetryToken | null = null;
  if (args.isRetry) {
    retryEntry = { gen: originScopeGen, token: {} };
    args.retryTokenRef.current = retryEntry;
    args.setRetryingActivityGen(originScopeGen);
  } else {
    args.retryTokenRef.current = null;
    args.setRetryingActivityGen(null);
  }
  const ticket = args.activityReq.begin();
  const originSpace = getActiveSpace();
  const alive = () =>
    args.activityReq.isCurrent(ticket) &&
    getActiveSpace() === originSpace &&
    args.scopeGenRef.current === originScopeGen;
  try {
    const actRes = await api.activity(80);
    if (!alive()) return;
    if (!Array.isArray(actRes?.items)) throw new Error('Invalid activity response');
    args.setActivity(actRes.items, originScopeGen);
    args.setFeedError('activity', null, originScopeGen);
  } catch (err) {
    if (!alive()) return;
    if (args.surfaceError || !args.isActivityLoaded() || (args.surfaceErrorIfEmpty && args.isActivityEmpty())) {
      args.setFeedError('activity', formatApiError(err, 'Failed to load activity'), originScopeGen, {
        showBanner: false,
      });
    } else {
      throw err;
    }
  } finally {
    if (retryEntry && args.retryTokenRef.current === retryEntry) {
      args.retryTokenRef.current = null;
      if (args.mountedRef.current && args.scopeGenRef.current === originScopeGen) {
        args.setRetryingActivityGen((prev) => (prev === originScopeGen ? null : prev));
      }
    }
  }
}

interface NowFeedReloadersArgs {
  refreshTick: number;
  scopeGen: number;
  scopeGenRef: React.MutableRefObject<number>;
  activityLoadedGenRef: React.MutableRefObject<number>;
  activityEmptyRef: React.MutableRefObject<boolean>;
  executionReq: ReturnType<typeof useLatestRequest>;
  activityReq: ReturnType<typeof useLatestRequest>;
  autopilotReq: ReturnType<typeof useLatestRequest>;
  setters: Omit<NowFeedSetters, 'setDailyDays' | 'clearAllFeedErrors'>;
}

function useNowFeedReloaders(args: NowFeedReloadersArgs) {
  const {
    refreshTick, scopeGen, scopeGenRef, activityLoadedGenRef, activityEmptyRef,
    executionReq, activityReq, autopilotReq, setters,
  } = args;
  const [retryingAutopilotGen, setRetryingAutopilotGen] = useState<number | null>(null);
  const [retryingActivityGen, setRetryingActivityGen] = useState<number | null>(null);
  const retryActivityTokenRef = useRef<ActivityRetryToken | null>(null);
  const prevRefreshTickRef = useRef(refreshTick);
  const mountedRef = useRef(true);

  const loadExecution = useCallback(
    (opts?: { surfaceError?: boolean }) => executeLoadNowExecution({
      surfaceError: Boolean(opts?.surfaceError), executionReq, scopeGenRef,
      setWorkstreams: setters.setWorkstreams, setWorkstreamsLoadedGen: setters.setWorkstreamsLoadedGen,
      setTodos: setters.setTodos, setTodosLoadedGen: setters.setTodosLoadedGen, setFeedError: setters.setFeedError,
    }),
    [executionReq, scopeGenRef, setters.setWorkstreams, setters.setWorkstreamsLoadedGen, setters.setTodos, setters.setTodosLoadedGen, setters.setFeedError]
  );
  const reloadAutopilot = useCallback(
    () => executeReloadNowAutopilot({
      autopilotReq, scopeGenRef,
      setRetryingAutopilot: (v) => setRetryingAutopilotGen(v ? scopeGenRef.current : null),
      setGraph: setters.setGraph, setGraphLoadedGen: setters.setGraphLoadedGen,
      setAssets: setters.setAssets, setAssetsLoadedGen: setters.setAssetsLoadedGen, setFeedError: setters.setFeedError,
    }),
    [autopilotReq, scopeGenRef, setters.setGraph, setters.setGraphLoadedGen, setters.setAssets, setters.setAssetsLoadedGen, setters.setFeedError]
  );
  const runActivity = useCallback(
    (isRetry: boolean, opts?: { surfaceError?: boolean; surfaceErrorIfEmpty?: boolean }) =>
      executeReloadNowActivity({
        surfaceError: opts?.surfaceError ?? isRetry,
        surfaceErrorIfEmpty: opts?.surfaceErrorIfEmpty,
        isActivityLoaded: () => activityLoadedGenRef.current === scopeGenRef.current,
        isActivityEmpty: () => activityEmptyRef.current,
        activityReq, scopeGenRef, setActivity: setters.setActivity, setFeedError: setters.setFeedError,
        retryTokenRef: retryActivityTokenRef, setRetryingActivityGen, mountedRef, isRetry,
      }),
    [activityReq, activityLoadedGenRef, activityEmptyRef, scopeGenRef, setters.setActivity, setters.setFeedError]
  );
  const reloadActivity = useCallback(
    (opts?: { surfaceError?: boolean; surfaceErrorIfEmpty?: boolean }) => runActivity(false, opts),
    [runActivity]
  );
  const retryActivity = useCallback(() => runActivity(true, { surfaceError: true }), [runActivity]);

  useEffect(() => {
    mountedRef.current = true;
    return () => { mountedRef.current = false; retryActivityTokenRef.current = null; };
  }, []);
  useEffect(() => {
    const refreshChanged = prevRefreshTickRef.current !== refreshTick;
    prevRefreshTickRef.current = refreshTick;
    if (refreshChanged || (retryActivityTokenRef.current && retryActivityTokenRef.current.gen !== scopeGen)) {
      retryActivityTokenRef.current = null;
    }
    setRetryingAutopilotGen((prev) => (prev === scopeGen && !refreshChanged ? prev : null));
    setRetryingActivityGen((prev) => (prev === scopeGen && !refreshChanged ? prev : null));
  }, [refreshTick, scopeGen]);

  return {
    retryingAutopilot: retryingAutopilotGen === scopeGen,
    retryingActivity: retryingActivityGen === scopeGen,
    loadExecution, reloadAutopilot, reloadActivity, retryActivity,
  };
}

export function useNowDashboardData(refreshTick: number, scopeGen = 0) {
  const [workstreams, setWorkstreams] = useState<WorkstreamSummary[]>([]);
  const [workstreamsLoadedGen, setWorkstreamsLoadedGen] = useState<number | null>(null);
  const [todos, setTodos] = useState<Todo[]>([]);
  const [todosLoadedGen, setTodosLoadedGen] = useState<number | null>(null);
  const [activityState, setActivityState] = useState<{ gen: number; items: ActivityItem[] }>({ gen: -1, items: [] });
  const [dailyState, setDailyState] = useState<{ gen: number; days: DailyDaySummary[] | null }>({ gen: -1, days: null });
  const [graph, setGraph] = useState<GraphOverviewResponse | null>(null);
  const [graphLoadedGen, setGraphLoadedGen] = useState<number | null>(null);
  const [assets, setAssets] = useState<AssetRecord[]>([]);
  const [assetsLoadedGen, setAssetsLoadedGen] = useState<number | null>(null);
  const errors = useNowFeedErrorState(scopeGen);
  const executionReq = useLatestRequest();
  const activityReq = useLatestRequest();
  const autopilotReq = useLatestRequest();
  const scopeGenRef = useRef(scopeGen);
  const activityLoadedGenRef = useRef(activityState.gen);
  const activityEmptyRef = useRef(activityState.items.length === 0);
  useLayoutEffect(() => {
    scopeGenRef.current = scopeGen;
    activityLoadedGenRef.current = activityState.gen;
    activityEmptyRef.current = activityState.items.length === 0;
  }, [scopeGen, activityState.gen, activityState.items.length]);

  const setActivity = useCallback((items: ActivityItem[], gen: number) => setActivityState({ gen, items }), []);
  const setDailyDays = useCallback((days: DailyDaySummary[] | null, gen: number) => setDailyState({ gen, days }), []);
  const reloaders = useNowFeedReloaders({
    refreshTick, scopeGen, scopeGenRef, activityLoadedGenRef, activityEmptyRef, executionReq, activityReq, autopilotReq,
    setters: {
      setWorkstreams, setWorkstreamsLoadedGen, setTodos, setTodosLoadedGen,
      setActivity, setGraph, setGraphLoadedGen, setAssets, setAssetsLoadedGen,
      setFeedError: errors.setFeedError,
    },
  });

  useNowDashboardSyncEffect(refreshTick, scopeGen, scopeGenRef, executionReq, activityReq, autopilotReq, {
    setWorkstreams, setWorkstreamsLoadedGen, setTodos, setTodosLoadedGen,
    setActivity, setDailyDays, setGraph, setGraphLoadedGen, setAssets, setAssetsLoadedGen,
    setFeedError: errors.setFeedError, clearAllFeedErrors: errors.clearAllFeedErrors,
  });

  const workstreamsLoaded = workstreamsLoadedGen === scopeGen;
  const todosLoaded = todosLoadedGen === scopeGen;
  const activityLoaded = activityState.gen === scopeGen;
  const graphLoaded = graphLoadedGen === scopeGen;
  const assetsLoaded = assetsLoadedGen === scopeGen;
  return {
    workstreams: workstreamsLoaded ? workstreams : [], workstreamsLoaded,
    todos: todosLoaded ? todos : [], todosLoaded,
    activity: activityLoaded ? activityState.items : [], activityLoaded,
    activityError: errors.activityError, retryingActivity: reloaders.retryingActivity,
    dailyDays: dailyState.gen === scopeGen ? dailyState.days : null,
    graph: graphLoaded ? graph : null, graphLoaded, graphError: errors.graphError,
    assets: assetsLoaded ? assets : [], assetsLoaded, assetsError: errors.assetsError,
    retryingAutopilot: reloaders.retryingAutopilot, loadError: errors.loadError,
    workstreamsFailed: errors.workstreamsFailed, todosFailed: errors.todosFailed,
    dismissLoadError: errors.dismissLoadError,
    loadExecution: reloaders.loadExecution, reloadActivity: reloaders.reloadActivity,
    retryActivity: reloaders.retryActivity, reloadAutopilot: reloaders.reloadAutopilot,
  };
}

export async function cycleNowTodo(t: Todo): Promise<void> {
  const next = TODO_NEXT_STATUS[t.status] || 'next';
  await api.manageTodo({
    action: 'update',
    id: t.id,
    status: next,
    ...(t.status === 'blocked' ? { blocker_reason: '' } : {}),
    expected_revision: t.revision,
  });
}

export async function updateNowTodoPriority(todo: Todo, priority: number): Promise<void> {
  await api.manageTodo({
    action: 'update',
    id: todo.id,
    priority,
    expected_revision: todo.revision,
  });
}

export async function updateNowWorkstreamStatus(
  slug: string,
  nextStatus: 'active' | 'done',
  todoCascade: 'none' | 'complete' | 'cancel' = 'none'
): Promise<void> {
  await api.manageWorkstream({
    action: 'update',
    slug,
    status: nextStatus,
    ...(todoCascade === 'complete'
      ? { complete_open_todos: true }
      : todoCascade === 'cancel'
        ? { cancel_open_todos: true }
        : {}),
  });
}

export async function toggleNowWorkstreamPin(ws: WorkstreamSummary): Promise<void> {
  await api.manageWorkstream({
    action: ws.pinned ? 'unpin' : 'pin',
    slug: ws.slug,
  });
}

export async function clearNowWorkstreamBlockers(ws: WorkstreamSummary): Promise<void> {
  await api.manageWorkstream({
    action: 'update',
    slug: ws.slug,
    blockers: [],
    ...(ws.status === 'blocked' ? { status: 'active' } : {}),
    expected_revision: ws.revision,
  });
}

export async function deleteNowTodo(todo: Todo): Promise<void> {
  await api.manageTodo({
    action: 'delete',
    id: todo.id,
    expected_revision: todo.revision,
  });
}

export async function createNowMilestone(summary: string, workstreamId?: string): Promise<void> {
  await api.createTimeline(
    workstreamId
      ? { kind: 'milestone', summary, workstream_id: workstreamId }
      : { kind: 'milestone', summary, no_workstream: true }
  );
}
