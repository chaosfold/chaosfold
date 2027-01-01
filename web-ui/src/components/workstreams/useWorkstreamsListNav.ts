import { useEffect, useRef, useState } from 'react';
import { api, formatApiError, getActiveSpace } from '../../lib/api';
import { useScopeSync } from '../../lib/useScopeSync';
import type { GraphOverviewNode, WorkstreamSummary } from '../../types';
import { useWorkstreamGuards } from './useWorkstreamData';
import type { WorkstreamStatusFilter, WorkstreamTabMode } from './workstreamModel';

export interface WorkstreamsNavOptions {
  initialSlug?: string | null;
  initialMode: WorkstreamTabMode;
  initialStatusFilter: WorkstreamStatusFilter;
  refreshTick: number;
  scopeGen?: number;
  onSelectWorkstream?: (slug: string | null, mode: WorkstreamTabMode) => void;
}

function reconcileWorkstreamFeedSelection(
  workstreams: WorkstreamSummary[],
  initialSlug: string | null | undefined,
  guards: ReturnType<typeof useWorkstreamGuards>,
  pendingScopeReconcileRef: React.MutableRefObject<boolean>,
  setScopeReconciling: (v: boolean) => void,
  bumpScopeSettled: () => void
) {
  const currentSlug = guards.selectedSlugRef.current;
  if (pendingScopeReconcileRef.current) {
    pendingScopeReconcileRef.current = false;
    setScopeReconciling(false);
    const candidate = currentSlug || initialSlug || null;
    if (!candidate || !workstreams.some((w) => w.slug === candidate)) {
      guards.selectWorkstream(workstreams[0]?.slug ?? null);
    } else if (candidate !== currentSlug) {
      guards.selectWorkstream(candidate);
    }
    bumpScopeSettled();
  } else if (!currentSlug && workstreams.length > 0) {
    const validInitial =
      initialSlug && workstreams.some((w) => w.slug === initialSlug) ? initialSlug : null;
    guards.selectWorkstream(validInitial || workstreams[0].slug);
  }
}

interface RetryTokenEntry {
  gen: number;
  token: object;
}

async function executeLoadWorkstreamsList(args: {
  initialSlug: string | null | undefined;
  guards: ReturnType<typeof useWorkstreamGuards>;
  listReqSeqRef: React.MutableRefObject<number>;
  retryTokenRef: React.MutableRefObject<RetryTokenEntry | null>;
  scopeGenRef: React.MutableRefObject<number>;
  pendingScopeReconcileRef: React.MutableRefObject<boolean>;
  setScopeReconciling: (v: boolean) => void;
  setList: (v: WorkstreamSummary[]) => void;
  setListLoaded: (v: boolean) => void;
  setListError: (v: string | null) => void;
  setListRetryingGen: (v: number | null) => void;
  setGraphNodes: (v: GraphOverviewNode[]) => void;
  bumpScopeSettled: () => void;
  fromRetry?: boolean;
}) {
  const reqSeq = ++args.listReqSeqRef.current;
  if (!args.fromRetry) {
    args.retryTokenRef.current = null;
    args.setListRetryingGen(null);
  }
  const originSpace = getActiveSpace();
  const originScopeGen = args.scopeGenRef.current;
  const isAlive = () =>
    reqSeq === args.listReqSeqRef.current &&
    getActiveSpace() === originSpace &&
    args.scopeGenRef.current === originScopeGen;
  if (args.pendingScopeReconcileRef.current) {
    args.setScopeReconciling(true);
    args.setList([]);
    args.setListLoaded(false);
    if (!args.fromRetry) args.setListError(null);
  }
  try {
    const res = await api.listWorkstreams();
    if (!isAlive()) return;
    args.setList(res.workstreams);
    args.setListLoaded(true);
    args.setListError(null);
    reconcileWorkstreamFeedSelection(
      res.workstreams, args.initialSlug, args.guards, args.pendingScopeReconcileRef,
      args.setScopeReconciling, args.bumpScopeSettled
    );
  } catch (err) {
    if (!isAlive()) return;
    if (args.pendingScopeReconcileRef.current) {
      // Keep scopeReconciling=true so failed reconciliation hides stale detail without wiping URL deep-link intent before Retry
      args.guards.selectWorkstream(null);
    }
    args.setListError(formatApiError(err, 'Failed to load workstreams'));
  }
}

async function executeLoadGraphOverview(args: {
  graphReqSeqRef: React.MutableRefObject<number>;
  scopeGenRef: React.MutableRefObject<number>;
  setGraphNodes: (v: GraphOverviewNode[]) => void;
  setGraphError: (v: string | null) => void;
}) {
  const graphSeq = ++args.graphReqSeqRef.current;
  const originSpace = getActiveSpace();
  const originScopeGen = args.scopeGenRef.current;
  const alive = () =>
    graphSeq === args.graphReqSeqRef.current &&
    getActiveSpace() === originSpace &&
    args.scopeGenRef.current === originScopeGen;
  args.setGraphError(null);
  try {
    const res = await api.graphOverview();
    if (!alive()) return;
    args.setGraphNodes(res.nodes);
    args.setGraphError(null);
  } catch (err) {
    if (!alive()) return;
    args.setGraphNodes([]);
    args.setGraphError(formatApiError(err, 'Failed to load memory graph overview'));
  }
}

async function executeRetryWorkstreamsList(args: {
  retryTokenRef: React.MutableRefObject<RetryTokenEntry | null>;
  mountedRef: React.MutableRefObject<boolean>;
  scopeGenRef: React.MutableRefObject<number>;
  setListRetryingGen: React.Dispatch<React.SetStateAction<number | null>>;
  loadList: (fromRetry?: boolean) => Promise<void>;
}) {
  const originScopeGen = args.scopeGenRef.current;
  if (args.retryTokenRef.current && args.retryTokenRef.current.gen === originScopeGen) return;
  const entry: RetryTokenEntry = { gen: originScopeGen, token: {} };
  args.retryTokenRef.current = entry;
  args.setListRetryingGen(originScopeGen);
  try {
    await args.loadList(true);
  } finally {
    if (args.retryTokenRef.current === entry) {
      args.retryTokenRef.current = null;
      if (args.mountedRef.current && args.scopeGenRef.current === originScopeGen) {
        args.setListRetryingGen((prev) => (prev === originScopeGen ? null : prev));
      }
    }
  }
}

function useWorkstreamsFeed(
  refreshTick: number,
  scopeGen: number,
  initialSlug: string | null | undefined,
  guards: ReturnType<typeof useWorkstreamGuards>
) {
  const [list, setList] = useState<WorkstreamSummary[]>([]);
  const [listLoaded, setListLoaded] = useState(false);
  const [listError, setListError] = useState<string | null>(null);
  const [listRetryingGen, setListRetryingGen] = useState<number | null>(null);
  const [graphNodes, setGraphNodes] = useState<GraphOverviewNode[]>([]);
  const [graphError, setGraphError] = useState<string | null>(null);
  const [scopeReconciling, setScopeReconciling] = useState(false);
  const [scopeSettledNonce, setScopeSettledNonce] = useState(0);
  const listReqSeqRef = useRef(0);
  const graphReqSeqRef = useRef(0);
  const retryTokenRef = useRef<RetryTokenEntry | null>(null);
  const mountedRef = useRef(true);
  const prevScopeGenRef = useRef(scopeGen);
  const scopeGenRef = useRef(scopeGen);
  scopeGenRef.current = scopeGen;
  const pendingScopeReconcileRef = useRef(false);

  if (prevScopeGenRef.current !== scopeGen) {
    prevScopeGenRef.current = scopeGen;
    pendingScopeReconcileRef.current = true;
  }
  const scopeStale = useScopeSync(scopeGen, () => {
    listReqSeqRef.current += 1;
    graphReqSeqRef.current += 1;
    if (retryTokenRef.current && retryTokenRef.current.gen !== scopeGen) retryTokenRef.current = null;
    setList([]); setListLoaded(false); setListError(null);
    setListRetryingGen((prev) => (prev === scopeGen ? prev : null));
    setGraphNodes([]); setGraphError(null); setScopeReconciling(true);
  });
  const effectiveScopeReconciling = scopeStale || scopeReconciling || pendingScopeReconcileRef.current;
  guards.scopeReconcilingRef.current = effectiveScopeReconciling;

  const loadGraph = () => executeLoadGraphOverview({ graphReqSeqRef, scopeGenRef, setGraphNodes, setGraphError });
  const loadList = (fromRetry = false) => executeLoadWorkstreamsList({
    initialSlug, guards, listReqSeqRef, retryTokenRef, scopeGenRef, pendingScopeReconcileRef,
    setScopeReconciling, setList, setListLoaded, setListError, setListRetryingGen, setGraphNodes,
    bumpScopeSettled: () => setScopeSettledNonce((n) => n + 1), fromRetry,
  });
  const retryList = () => executeRetryWorkstreamsList({
    retryTokenRef, mountedRef, scopeGenRef, setListRetryingGen, loadList,
  });

  useEffect(() => {
    mountedRef.current = true;
    return () => { mountedRef.current = false; retryTokenRef.current = null; };
  }, []);
  useEffect(() => { void loadList(); void loadGraph(); }, [refreshTick, scopeGen]);

  return {
    list: scopeStale ? [] : list,
    listLoaded: scopeStale ? false : listLoaded,
    listError: scopeStale ? null : listError,
    listRetrying: !scopeStale && listRetryingGen === scopeGen,
    graphNodes: scopeStale ? [] : graphNodes,
    graphError: scopeStale ? null : graphError,
    scopeReconciling: effectiveScopeReconciling,
    scopeSettledNonce, loadList, retryList, loadGraph,
  };
}

function useWorkstreamRouteSync(args: {
  initialSlug: string | null | undefined;
  initialMode: WorkstreamTabMode;
  initialStatusFilter: WorkstreamStatusFilter;
  selectedSlug: string | null;
  tab: WorkstreamTabMode;
  scopeReconciling: boolean;
  scopeSettledNonce: number;
  guards: ReturnType<typeof useWorkstreamGuards>;
  onSelectWsRef: React.MutableRefObject<WorkstreamsNavOptions['onSelectWorkstream']>;
  setTab: (tab: WorkstreamTabMode) => void;
  setMobileShowDetail: (show: boolean) => void;
  setWsStatusFilter: (status: WorkstreamStatusFilter) => void;
}) {
  const {
    initialSlug,
    initialMode,
    initialStatusFilter,
    selectedSlug,
    tab,
    scopeReconciling,
    scopeSettledNonce,
    guards,
    onSelectWsRef,
    setTab,
    setMobileShowDetail,
    setWsStatusFilter,
  } = args;

  useEffect(() => {
    if (initialSlug) {
      if (initialSlug !== guards.selectedSlugRef.current) {
        guards.selectWorkstream(initialSlug);
        setMobileShowDetail(true);
      }
      setTab(initialMode);
    }
  }, [initialSlug, initialMode]);

  useEffect(() => {
    setWsStatusFilter(initialStatusFilter);
  }, [initialStatusFilter]);

  useEffect(() => {
    if (!scopeReconciling) {
      onSelectWsRef.current?.(selectedSlug, tab);
    }
  }, [selectedSlug, tab, scopeReconciling, scopeSettledNonce]);
}

export function useWorkstreamsListNav({
  initialSlug,
  initialMode,
  initialStatusFilter,
  refreshTick,
  scopeGen = 0,
  onSelectWorkstream,
}: WorkstreamsNavOptions) {
  const onSelectWsRef = useRef(onSelectWorkstream);
  onSelectWsRef.current = onSelectWorkstream;
  const [search, setSearch] = useState('');
  const [wsStatusFilter, setWsStatusFilter] = useState<WorkstreamStatusFilter>(initialStatusFilter);
  const [sortBy, setSortBy] = useState<'recent' | 'refs'>('recent');
  const [selectedSlug, setSelectedSlug] = useState<string | null>(initialSlug ?? null);
  const [tab, setTab] = useState<WorkstreamTabMode>(initialMode);
  const [expandedParents, setExpandedParents] = useState<Record<string, boolean>>({});
  const [mobileShowDetail, setMobileShowDetail] = useState<boolean>(() => Boolean(initialSlug));

  const guards = useWorkstreamGuards(selectedSlug, setSelectedSlug, scopeGen);
  const feed = useWorkstreamsFeed(refreshTick, scopeGen, initialSlug, guards);
  const navScopeStale = useScopeSync(scopeGen, () => {
    setSearch('');
    setWsStatusFilter(initialStatusFilter);
    setExpandedParents({});
    setMobileShowDetail(Boolean(initialSlug));
  });

  useWorkstreamRouteSync({
    initialSlug,
    initialMode,
    initialStatusFilter,
    selectedSlug,
    tab,
    scopeReconciling: feed.scopeReconciling,
    scopeSettledNonce: feed.scopeSettledNonce,
    guards,
    onSelectWsRef,
    setTab,
    setMobileShowDetail,
    setWsStatusFilter,
  });

  const openSubWorkstream = (slug: string) => {
    guards.selectWorkstream(slug);
    setTab('overview');
    setMobileShowDetail(true);
  };

  return {
    ...feed,
    search: navScopeStale ? '' : search,
    setSearch,
    wsStatusFilter: navScopeStale ? initialStatusFilter : wsStatusFilter,
    setWsStatusFilter,
    sortBy, setSortBy, selectedSlug, tab, setTab,
    expandedParents: navScopeStale ? {} : expandedParents, setExpandedParents,
    mobileShowDetail: navScopeStale ? Boolean(initialSlug) : mobileShowDetail, setMobileShowDetail,
    guards, openSubWorkstream,
  };
}
