import { useEffect, useRef, useState } from 'react';
import { api, formatApiError, getActiveSpace } from '../../lib/api';
import { useLatestRequest } from '../../lib/useLatestRequest';
import type { LearningRecord } from '../../types';

async function executeBatchArchiveLearnings(args: {
  activeSelectedIds: string[];
  batchTokenRef: React.MutableRefObject<object | null>;
  scopeGenRef: React.MutableRefObject<number>;
  listGenRef: React.MutableRefObject<number>;
  setArchivingBatch: (v: boolean) => void;
  setError: (err: string | null) => void;
  setSelectedLearningIds: React.Dispatch<React.SetStateAction<string[]>>;
  reloadLearnings: () => Promise<void>;
}) {
  if (args.batchTokenRef.current !== null || args.activeSelectedIds.length === 0) return;
  const token = {};
  const originSpace = getActiveSpace();
  const originScopeGen = args.scopeGenRef.current;
  const originListGen = args.listGenRef.current;
  const requestedIds = [...args.activeSelectedIds];
  args.batchTokenRef.current = token;
  args.setArchivingBatch(true);
  args.setError(null);
  try {
    const res = await api.archiveLearningsBatch({ ids: requestedIds });
    if (getActiveSpace() !== originSpace || args.scopeGenRef.current !== originScopeGen) return;
    if (args.listGenRef.current === originListGen) {
      const archivedSet = new Set(res.archived_ids ?? requestedIds);
      args.setSelectedLearningIds((prev) => prev.filter((id) => !archivedSet.has(id)));
    }
    await args.reloadLearnings();
  } catch (err) {
    if (getActiveSpace() === originSpace && args.scopeGenRef.current === originScopeGen) {
      args.setError(formatApiError(err, 'Failed to archive learnings'));
    }
  } finally {
    if (args.batchTokenRef.current === token) {
      args.batchTokenRef.current = null;
      args.setArchivingBatch(false);
    }
  }
}

function useLearningSelection(
  learnings: LearningRecord[],
  scopeGenRef: React.MutableRefObject<number>,
  listGenRef: React.MutableRefObject<number>,
  reloadLearnings: () => Promise<void>,
  setError: (err: string | null) => void
) {
  const [selectedLearningIds, setSelectedLearningIds] = useState<string[]>([]);
  const [archivingBatch, setArchivingBatch] = useState(false);
  const batchTokenRef = useRef<object | null>(null);

  const archivableOnPage = learnings.filter((l) => l.status !== 'archived');
  const validIdSet = new Set(archivableOnPage.map((l) => l.id));
  const activeSelectedIds = selectedLearningIds.filter((id) => validIdSet.has(id));
  const allPageSelected =
    archivableOnPage.length > 0 &&
    archivableOnPage.every((l) => activeSelectedIds.includes(l.id));

  const toggleLearningSelection = (id: string) => {
    if (!validIdSet.has(id)) return;
    setSelectedLearningIds((prev) =>
      prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]
    );
  };
  const toggleSelectPageLearnings = () => {
    setSelectedLearningIds(allPageSelected ? [] : archivableOnPage.map((l) => l.id));
  };
  const removeSelectedId = (id: string) => {
    setSelectedLearningIds((prev) => prev.filter((x) => x !== id));
  };
  const clearSelection = () => {
    setSelectedLearningIds([]);
  };
  const resetSelectionForScope = () => {
    batchTokenRef.current = null;
    setArchivingBatch(false);
    setSelectedLearningIds([]);
  };

  const handleBatchArchiveSelected = () =>
    executeBatchArchiveLearnings({
      activeSelectedIds, batchTokenRef, scopeGenRef, listGenRef,
      setArchivingBatch, setError, setSelectedLearningIds, reloadLearnings,
    });

  return {
    selectedLearningIds: activeSelectedIds, archivingBatch, archivableOnPage, allPageSelected,
    toggleLearningSelection, toggleSelectPageLearnings, removeSelectedId,
    clearSelection, resetSelectionForScope, handleBatchArchiveSelected,
  };
}

function useLearningStatusAction(
  scopeGenRef: React.MutableRefObject<number>,
  removeSelectedId: (id: string) => void,
  loadLearnings: () => Promise<void>,
  setError: (err: string | null) => void
) {
  const [busyLearningIds, setBusyLearningIds] = useState<Set<string>>(() => new Set());
  const busyMapRef = useRef<Map<string, symbol>>(new Map());

  const resetBusy = () => {
    busyMapRef.current.clear();
    setBusyLearningIds(new Set());
  };

  const handleSetLearningStatus = async (item: LearningRecord, status: string) => {
    if (busyMapRef.current.has(item.id)) return;
    const token = Symbol(item.id);
    const originSpace = getActiveSpace();
    const originScopeGen = scopeGenRef.current;
    busyMapRef.current.set(item.id, token);
    setBusyLearningIds(new Set(busyMapRef.current.keys()));
    setError(null);
    try {
      await api.updateLearningStatus(item.id, status, item.promoted_memory_ids);
      if (getActiveSpace() !== originSpace || scopeGenRef.current !== originScopeGen) return;
      removeSelectedId(item.id);
      await loadLearnings();
    } catch (err) {
      if (getActiveSpace() === originSpace && scopeGenRef.current === originScopeGen) {
        setError(formatApiError(err, 'Failed to update learning status'));
      }
    } finally {
      if (busyMapRef.current.get(item.id) === token) {
        busyMapRef.current.delete(item.id);
        setBusyLearningIds(new Set(busyMapRef.current.keys()));
      }
    }
  };

  return { busyLearningIds, resetBusy, handleSetLearningStatus };
}

async function executeLoadLearnings(args: {
  scopeGenRef: React.MutableRefObject<number>;
  listGenRef: React.MutableRefObject<number>;
  listGuard: ReturnType<typeof useLatestRequest>;
  queryRef: React.MutableRefObject<string>;
  statusRef: React.MutableRefObject<string>;
  pageRef: React.MutableRefObject<number>;
  setLPage: (next: number) => void;
  setLearnings: (items: LearningRecord[]) => void;
  setLearningsTotal: (n: number) => void;
  setStatusCounts: (counts: Record<string, number>) => void;
  setLoadedScopeGen: (gen: number | null) => void;
  setFailedScopeGen: (gen: number | null) => void;
  setLoadedCriteria: (c: { scopeGen: number; query: string; status: string; page: number } | null) => void;
  setError: (err: string | null) => void;
}) {
  const originSpace = getActiveSpace();
  const originScopeGen = args.scopeGenRef.current;
  const requestedQuery = args.queryRef.current;
  const requestedStatus = args.statusRef.current;
  const requestedPage = args.pageRef.current;
  const ticket = args.listGuard.begin();
  args.setError(null);
  args.setFailedScopeGen(null);
  try {
    const res = await api.listLearnings({
      q: requestedQuery,
      status: requestedStatus,
      limit: 30,
      offset: requestedPage * 30,
    });
    if (
      !args.listGuard.isCurrent(ticket) ||
      getActiveSpace() !== originSpace ||
      args.scopeGenRef.current !== originScopeGen
    ) {
      return;
    }
    if (requestedPage > 0 && requestedPage * 30 >= res.total) {
      args.setLPage(res.total > 0 ? Math.floor((res.total - 1) / 30) : 0);
      return;
    }
    args.listGenRef.current += 1;
    args.setLearnings(res.learnings);
    args.setLearningsTotal(res.total);
    args.setStatusCounts(res.status_counts);
    args.setLoadedScopeGen(originScopeGen);
    args.setFailedScopeGen(null);
    args.setLoadedCriteria({
      scopeGen: originScopeGen,
      query: requestedQuery,
      status: requestedStatus,
      page: requestedPage,
    });
  } catch (err) {
    if (
      args.listGuard.isCurrent(ticket) &&
      getActiveSpace() === originSpace &&
      args.scopeGenRef.current === originScopeGen
    ) {
      args.setFailedScopeGen(originScopeGen);
      args.setError(formatApiError(err, 'Failed to load learnings'));
    }
  }
}

const EMPTY_BUSY_LEARNING_IDS = new Set<string>();

function buildScopedLearningsView(args: {
  scopeChanging: boolean;
  loaded: boolean;
  failedScopeGen: number | null;
  scopeGen: number;
  learnings: LearningRecord[];
  learningsTotal: number;
  statusCounts: Record<string, number>;
  lQuery: string;
  lStatus: string;
  lPage: number;
  expandedLearning: string | null;
  errorState: { scopeGen: number; message: string } | null;
  busyLearningIds: Set<string>;
  rawSelection: ReturnType<typeof useLearningSelection>;
}) {
  const visibleStatusCounts = args.loaded ? args.statusCounts : {};
  const visibleLearnings = args.loaded ? args.learnings : [];
  const visibleLearningsTotal = args.loaded ? args.learningsTotal : 0;
  const statusCountsSum = Object.values(visibleStatusCounts).reduce(
    (sum, count) => sum + (typeof count === 'number' && Number.isFinite(count) && count > 0 ? count : 0),
    0
  );
  return {
    learnings: visibleLearnings,
    learningsTotal: visibleLearningsTotal,
    statusCounts: visibleStatusCounts,
    totalLearningsAll: Math.max(statusCountsSum, visibleLearningsTotal, visibleLearnings.length),
    loaded: args.loaded,
    loadFailed: !args.scopeChanging && args.failedScopeGen === args.scopeGen,
    lQuery: args.scopeChanging ? '' : args.lQuery,
    lStatus: args.scopeChanging ? 'all' : args.lStatus,
    lPage: args.scopeChanging ? 0 : args.lPage,
    expandedLearning: args.scopeChanging ? null : args.expandedLearning,
    error: !args.scopeChanging && args.errorState?.scopeGen === args.scopeGen ? args.errorState.message : null,
    busyLearningIds: args.scopeChanging ? EMPTY_BUSY_LEARNING_IDS : args.busyLearningIds,
    selection: args.scopeChanging
      ? { ...args.rawSelection, selectedLearningIds: [], archivingBatch: false, archivableOnPage: [], allPageSelected: false }
      : args.rawSelection,
  };
}

export function useLearningsState(active: boolean, refreshTick: number, scopeGen = 0) {
  const [learnings, setLearnings] = useState<LearningRecord[]>([]);
  const [learningsTotal, setLearningsTotal] = useState(0);
  const [statusCounts, setStatusCounts] = useState<Record<string, number>>({});
  const [loadedScopeGen, setLoadedScopeGen] = useState<number | null>(null);
  const [failedScopeGen, setFailedScopeGen] = useState<number | null>(null);
  const [syncedScopeGen, setSyncedScopeGen] = useState(scopeGen);
  const [loadedCriteria, setLoadedCriteria] = useState<{
    scopeGen: number; query: string; status: string; page: number;
  } | null>(null);
  const [lQuery, setLQueryState] = useState('');
  const [lStatus, setLStatusState] = useState('all');
  const [lPage, setLPageState] = useState(0);
  const [expandedLearning, setExpandedLearning] = useState<string | null>(null);
  const [errorState, setErrorState] = useState<{ scopeGen: number; message: string } | null>(null);
  const listGuard = useLatestRequest();
  const queryRef = useRef('');
  const statusRef = useRef('all');
  const pageRef = useRef(0);
  const scopeGenRef = useRef(scopeGen);
  scopeGenRef.current = scopeGen;
  const listGenRef = useRef(0);
  const prevScopeGenRef = useRef(scopeGen);

  const setError = (msg: string | null) =>
    setErrorState(msg === null ? null : { scopeGen: scopeGenRef.current, message: msg });
  const setLPage = (next: number) => { pageRef.current = next; setLPageState(next); };
  const loadLearnings = () =>
    executeLoadLearnings({
      scopeGenRef, listGenRef, listGuard, queryRef, statusRef, pageRef, setLPage,
      setLearnings, setLearningsTotal, setStatusCounts, setLoadedScopeGen, setFailedScopeGen,
      setLoadedCriteria, setError,
    });

  const scopeChanging = syncedScopeGen !== scopeGen;
  const loaded = !scopeChanging && loadedScopeGen === scopeGen;
  const rawSelection = useLearningSelection(loaded ? learnings : [], scopeGenRef, listGenRef, loadLearnings, setError);
  const { busyLearningIds, resetBusy, handleSetLearningStatus } = useLearningStatusAction(
    scopeGenRef, rawSelection.removeSelectedId, loadLearnings, setError
  );
  const setLQuery = (next: string) => { queryRef.current = next; setLQueryState(next); rawSelection.clearSelection(); };
  const setLStatus = (next: string) => { statusRef.current = next; setLStatusState(next); rawSelection.clearSelection(); };

  useEffect(() => {
    if (prevScopeGenRef.current === scopeGen) return;
    prevScopeGenRef.current = scopeGen;
    listGuard.invalidate(); listGenRef.current += 1;
    queryRef.current = ''; statusRef.current = 'all';
    setLQueryState(''); setLStatusState('all'); setLPage(0);
    setLearnings([]); setLearningsTotal(0); setStatusCounts({});
    setLoadedScopeGen(null); setFailedScopeGen(null); setSyncedScopeGen(scopeGen);
    setLoadedCriteria(null); setExpandedLearning(null);
    rawSelection.resetSelectionForScope(); resetBusy(); setErrorState(null);
  }, [scopeGen]);

  useEffect(() => { if (active) void loadLearnings(); }, [active, lQuery, lStatus, lPage, refreshTick, scopeGen]);

  const view = buildScopedLearningsView({
    scopeChanging, loaded, failedScopeGen, scopeGen, learnings, learningsTotal, statusCounts,
    lQuery, lStatus, lPage, expandedLearning, errorState, busyLearningIds, rawSelection,
  });
  return {
    ...view,
    loadedCriteria: !scopeChanging && loadedCriteria?.scopeGen === scopeGen ? loadedCriteria : null,
    setLQuery, setLStatus, setLPage, setExpandedLearning,
    dismissError: () => setErrorState(null), retry: () => void loadLearnings(), handleSetLearningStatus,
  };
}
