import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { api, formatApiError, getActiveSpace } from '../../lib/api';
import { useScopeSync } from '../../lib/useScopeSync';
import type { DailyDaySummary, DailyDetailResponse } from '../../types';
import { localIsoDate } from './dailyActivity';

interface UseDailyDataArgs {
  initialDate?: string | null;
  refreshTick: number;
  scopeGen?: number;
  onDateChange?: (date: string) => void;
  editingRef: React.MutableRefObject<boolean>;
  syncDraftsFromNote: (note: DailyDetailResponse['note']) => void;
  resetOnDateChangeRef: React.MutableRefObject<() => void>;
}

function useDailyRollupFetcher(rangeDays: number, scopeGen: number) {
  const [days, setDays] = useState<DailyDaySummary[]>([]);
  const [rollupError, setRollupError] = useState<string | null>(null);
  const rollupReqSeqRef = useRef(0);
  const rangeDaysRef = useRef(rangeDays);
  rangeDaysRef.current = rangeDays;
  const scopeGenRef = useRef(scopeGen);
  scopeGenRef.current = scopeGen;

  const scopeStale = useScopeSync(scopeGen, () => {
    rollupReqSeqRef.current += 1;
    setDays([]);
    setRollupError(null);
  });

  const loadRollup = useCallback(async () => {
    const targetRange = rangeDaysRef.current;
    const originSpace = getActiveSpace();
    const originScopeGen = scopeGenRef.current;
    const reqSeq = ++rollupReqSeqRef.current;
    setRollupError(null);
    try {
      const res = await api.listDaily({ days: targetRange });
      if (
        reqSeq !== rollupReqSeqRef.current ||
        rangeDaysRef.current !== targetRange ||
        scopeGenRef.current !== originScopeGen ||
        getActiveSpace() !== originSpace
      ) {
        return;
      }
      setDays(res.days);
      setRollupError(null);
    } catch (err) {
      if (
        reqSeq !== rollupReqSeqRef.current ||
        rangeDaysRef.current !== targetRange ||
        scopeGenRef.current !== originScopeGen ||
        getActiveSpace() !== originSpace
      ) {
        return;
      }
      setRollupError(formatApiError(err, 'Failed to load daily activity rollup'));
    }
  }, []);

  return {
    days: scopeStale ? [] : days,
    rollupError: scopeStale ? null : rollupError,
    loadRollup,
  };
}

function useScopedDailyDetailError(
  currentKey: string,
  scopeGenRef: React.MutableRefObject<number>,
  selectedDateRef: React.MutableRefObject<string>
) {
  const [errorState, setErrorState] = useState<{ key: string; msg: string } | null>(null);
  const setDetailError = useCallback(
    (msg: string | null) =>
      setErrorState(msg ? { key: `${scopeGenRef.current}:${selectedDateRef.current}`, msg } : null),
    [scopeGenRef, selectedDateRef]
  );
  return {
    detailError: errorState?.key === currentKey ? errorState.msg : null,
    setDetailError,
  };
}

function useDailyDetailFetcher(
  selectedDate: string,
  scopeGen: number,
  editingRef: React.MutableRefObject<boolean>,
  syncDraftsFromNote: (note: DailyDetailResponse['note']) => void
) {
  const [detail, setDetail] = useState<DailyDetailResponse | null>(null);
  const [loadedKey, setLoadedKey] = useState<string | null>(null);
  const [detailLoading, setDetailLoading] = useState<boolean>(true);
  const detailReqSeqRef = useRef(0);
  const selectedDateRef = useRef(selectedDate);
  selectedDateRef.current = selectedDate;
  const scopeGenRef = useRef(scopeGen);
  scopeGenRef.current = scopeGen;
  const loadedKeyRef = useRef(loadedKey);
  loadedKeyRef.current = loadedKey;
  const currentKey = `${scopeGen}:${selectedDate}`;
  const { detailError, setDetailError } = useScopedDailyDetailError(currentKey, scopeGenRef, selectedDateRef);

  const clearDetail = useCallback(() => {
    detailReqSeqRef.current += 1; loadedKeyRef.current = null;
    setDetail(null); setLoadedKey(null); setDetailError(null); setDetailLoading(true);
  }, [setDetailError]);

  const loadDetail = useCallback(
    async (opts?: { throwOnError?: boolean }): Promise<DailyDetailResponse | null> => {
      const targetKey = `${scopeGen}:${selectedDate}`;
      if (selectedDateRef.current !== selectedDate || scopeGenRef.current !== scopeGen) return null;
      const originSpace = getActiveSpace();
      const reqSeq = ++detailReqSeqRef.current;
      const isCurrent = () =>
        reqSeq === detailReqSeqRef.current &&
        selectedDateRef.current === selectedDate &&
        scopeGenRef.current === scopeGen &&
        getActiveSpace() === originSpace;
      if (loadedKeyRef.current !== targetKey) setDetailLoading(true);
      setDetailError(null);
      try {
        const res = await api.getDaily(selectedDate);
        if (!isCurrent()) return null;
        setDetail(res);
        setLoadedKey(targetKey);
        loadedKeyRef.current = targetKey;
        setDetailError(null);
        if (!editingRef.current) syncDraftsFromNote(res.note);
        return res;
      } catch (err) {
        if (!isCurrent()) return null;
        setDetailError(formatApiError(err, `Failed to load daily dossier for ${selectedDate}`));
        if (opts?.throwOnError) throw err;
        return null;
      } finally {
        if (isCurrent()) setDetailLoading(false);
      }
    },
    [selectedDate, scopeGen, editingRef, syncDraftsFromNote]
  );

  return {
    detail, loadedKey, detailLoading, detailError, setDetailError,
    detailReqSeqRef, clearDetail, loadDetail,
  };
}

function useDailyDateSyncEffects(args: {
  initialDate?: string | null;
  todayStr: string;
  selectedDate: string;
  scopeGen: number;
  setSelectedDate: React.Dispatch<React.SetStateAction<string>>;
  setSourceFilter: (f: string) => void;
  setDetailError: (e: string | null) => void;
  clearDetail: () => void;
  detailReqSeqRef: React.MutableRefObject<number>;
  resetOnDateChangeRef: React.MutableRefObject<() => void>;
  onDateChange?: (date: string) => void;
}) {
  const prevInitialDateRef = useRef<string | null | undefined>(args.initialDate);
  const prevScopeGenRef = useRef<number>(args.scopeGen);
  const onDateChangeRef = useRef(args.onDateChange);
  onDateChangeRef.current = args.onDateChange;

  useEffect(() => {
    if (prevInitialDateRef.current === args.initialDate) return;
    prevInitialDateRef.current = args.initialDate;
    const nextDate = args.initialDate || args.todayStr;
    args.setSelectedDate((cur) => (cur === nextDate ? cur : nextDate));
  }, [args.initialDate, args.todayStr, args.setSelectedDate]);

  useEffect(() => {
    if (prevScopeGenRef.current === args.scopeGen) return;
    prevScopeGenRef.current = args.scopeGen;
    args.clearDetail();
    args.resetOnDateChangeRef.current();
    args.setSourceFilter('all');
  }, [args.scopeGen, args.clearDetail, args.resetOnDateChangeRef, args.setSourceFilter]);

  useEffect(() => {
    args.detailReqSeqRef.current += 1;
    args.resetOnDateChangeRef.current();
    args.setSourceFilter('all');
    args.setDetailError(null);
    onDateChangeRef.current?.(args.selectedDate);
  }, [
    args.selectedDate,
    args.detailReqSeqRef,
    args.resetOnDateChangeRef,
    args.setSourceFilter,
    args.setDetailError,
  ]);
}

export function useDailyData({
  initialDate,
  refreshTick,
  scopeGen = 0,
  onDateChange,
  editingRef,
  syncDraftsFromNote,
  resetOnDateChangeRef,
}: UseDailyDataArgs) {
  const todayStr = useMemo(() => localIsoDate(0), []);
  const yesterdayStr = useMemo(() => localIsoDate(-1), []);
  const [rangeDays, setRangeDays] = useState<number>(30);
  const [selectedDate, setSelectedDate] = useState<string>(initialDate || todayStr);
  const [sourceFilter, setSourceFilter] = useState<string>('all');

  const rollup = useDailyRollupFetcher(rangeDays, scopeGen);
  const detailState = useDailyDetailFetcher(selectedDate, scopeGen, editingRef, syncDraftsFromNote);
  const reloadAll = useCallback(async () => {
    await Promise.all([rollup.loadRollup(), detailState.loadDetail()]);
  }, [rollup.loadRollup, detailState.loadDetail]);

  useDailyDateSyncEffects({
    initialDate, todayStr, selectedDate, scopeGen, setSelectedDate, setSourceFilter,
    setDetailError: detailState.setDetailError,
    clearDetail: detailState.clearDetail,
    detailReqSeqRef: detailState.detailReqSeqRef,
    resetOnDateChangeRef,
    onDateChange,
  });

  useEffect(() => {
    void rollup.loadRollup();
  }, [rollup.loadRollup, rangeDays, refreshTick, scopeGen]);

  useEffect(() => {
    void detailState.loadDetail();
  }, [detailState.loadDetail, selectedDate, refreshTick, scopeGen]);

  const currentKey = `${scopeGen}:${selectedDate}`;
  const detailStale = detailState.loadedKey !== currentKey;
  const activeDetail =
    detailState.detail && !detailStale ? detailState.detail : null;
  const effectiveSourceFilter = detailStale ? 'all' : sourceFilter;
  const filteredItems = useMemo(() => {
    const items = activeDetail?.items ?? [];
    return effectiveSourceFilter === 'all'
      ? items
      : items.filter((i) => i.source_type === effectiveSourceFilter);
  }, [activeDetail, effectiveSourceFilter]);
  const maxDayEvents = useMemo(
    () => Math.max(1, ...rollup.days.map((d) => d.total_events)),
    [rollup.days]
  );

  return {
    todayStr, yesterdayStr, rangeDays, setRangeDays, days: rollup.days,
    rollupError: rollup.rollupError, retryRollup: rollup.loadRollup,
    selectedDate, setSelectedDate, sourceFilter: effectiveSourceFilter, setSourceFilter, activeDetail,
    detailLoading: !activeDetail && !detailState.detailError && (detailState.detailLoading || detailStale),
    detailError: detailState.detailError,
    filteredItems, maxDayEvents, loadDetail: detailState.loadDetail, reloadAll,
  };
}
