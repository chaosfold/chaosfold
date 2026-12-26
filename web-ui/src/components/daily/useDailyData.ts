import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { api, getActiveSpace } from '../../lib/api';
import type { DailyDaySummary, DailyDetailResponse } from '../../types';
import { localIsoDate } from './dailyActivity';

interface UseDailyDataArgs {
  initialDate?: string | null;
  refreshTick: number;
  onDateChange?: (date: string) => void;
  editingRef: React.MutableRefObject<boolean>;
  syncDraftsFromNote: (note: DailyDetailResponse['note']) => void;
  resetOnDateChangeRef: React.MutableRefObject<() => void>;
}

function useDailyFetchers({
  rangeDays,
  selectedDate,
  editingRef,
  syncDraftsFromNote,
}: {
  rangeDays: number;
  selectedDate: string;
  editingRef: React.MutableRefObject<boolean>;
  syncDraftsFromNote: (note: DailyDetailResponse['note']) => void;
}) {
  const [days, setDays] = useState<DailyDaySummary[]>([]);
  const [detail, setDetail] = useState<DailyDetailResponse | null>(null);
  const [loadedDate, setLoadedDate] = useState<string | null>(null);
  const rollupReqSeqRef = useRef(0);
  const detailReqSeqRef = useRef(0);
  const rangeDaysRef = useRef(rangeDays);
  rangeDaysRef.current = rangeDays;
  const selectedDateRef = useRef(selectedDate);
  selectedDateRef.current = selectedDate;

  const loadRollup = useCallback(async () => {
    const targetRange = rangeDaysRef.current;
    const originSpace = getActiveSpace();
    const reqSeq = ++rollupReqSeqRef.current;
    try {
      const res = await api.listDaily({ days: targetRange });
      if (
        reqSeq !== rollupReqSeqRef.current ||
        rangeDaysRef.current !== targetRange ||
        getActiveSpace() !== originSpace
      ) {
        return;
      }
      setDays(res.days);
    } catch {
      // Keep previous rollup on transient errors
    }
  }, []);

  const loadDetail = useCallback(async () => {
    const targetDate = selectedDate;
    if (selectedDateRef.current !== targetDate) return;
    const originSpace = getActiveSpace();
    const reqSeq = ++detailReqSeqRef.current;
    try {
      const res = await api.getDaily(targetDate);
      if (
        reqSeq !== detailReqSeqRef.current ||
        selectedDateRef.current !== targetDate ||
        getActiveSpace() !== originSpace
      ) {
        return;
      }
      setDetail(res);
      setLoadedDate(targetDate);
      if (!editingRef.current) {
        syncDraftsFromNote(res.note);
      }
    } catch {
      // Keep previous detail on transient errors
    }
  }, [selectedDate, editingRef, syncDraftsFromNote]);

  const reloadAll = useCallback(async () => {
    await Promise.all([loadRollup(), loadDetail()]);
  }, [loadRollup, loadDetail]);

  return { days, detail, loadedDate, detailReqSeqRef, loadRollup, loadDetail, reloadAll };
}

export function useDailyData({
  initialDate,
  refreshTick,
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

  const onDateChangeRef = useRef(onDateChange);
  onDateChangeRef.current = onDateChange;

  const { days, detail, loadedDate, detailReqSeqRef, loadRollup, loadDetail, reloadAll } =
    useDailyFetchers({ rangeDays, selectedDate, editingRef, syncDraftsFromNote });

  // Entity-selection reset: ONLY runs when user explicitly switches selectedDate!
  useEffect(() => {
    detailReqSeqRef.current += 1;
    resetOnDateChangeRef.current();
    setSourceFilter('all');
    onDateChangeRef.current?.(selectedDate);
  }, [selectedDate, detailReqSeqRef, resetOnDateChangeRef]);

  // Background SSE / filter revalidation: reads live rangeDaysRef & selectedDateRef (`P2-05`).
  useEffect(() => {
    void loadRollup();
  }, [loadRollup, rangeDays, refreshTick]);

  useEffect(() => {
    void loadDetail();
  }, [loadDetail, selectedDate, refreshTick]);

  const activeDetail = detail && loadedDate === selectedDate ? detail : null;
  const filteredItems = useMemo(() => {
    const items = activeDetail?.items ?? [];
    return sourceFilter === 'all' ? items : items.filter((i) => i.source_type === sourceFilter);
  }, [activeDetail, sourceFilter]);
  const maxDayEvents = useMemo(() => Math.max(1, ...days.map((d) => d.total_events)), [days]);

  return {
    todayStr,
    yesterdayStr,
    rangeDays,
    setRangeDays,
    days,
    selectedDate,
    setSelectedDate,
    sourceFilter,
    setSourceFilter,
    activeDetail,
    filteredItems,
    maxDayEvents,
    loadDetail,
    reloadAll,
  };
}
