import { useEffect, useRef, useState } from 'react';
import { api, formatApiError, formatBytes } from '../../lib/api';
import type {
  CacheStatusReport,
  DataPlaneStatusReport,
  DoctorReport,
  SyncStatus,
} from '../../types';

interface SpaceActionGuard {
  activeSpace: string;
  captureGen: () => number;
  isAlive: (gen: number) => boolean;
}

function formatControlPlaneSyncNotice(report: {
  pushed_segments: number;
  pulled_segments: number;
  ops_applied: number;
}): string {
  const { pushed_segments, pulled_segments, ops_applied } = report;
  return pushed_segments > 0 || pulled_segments > 0
    ? `Synced: +${pushed_segments} pushed · +${pulled_segments} pulled (${ops_applied} ops)`
    : 'Up to date with remote';
}

function formatDataPlaneOutcome(
  report: {
    transcripts_pushed: number;
    transcripts_hydrated: number;
    turns_hydrated: number;
    tables_pushed: number;
    tables_pulled: number;
    todo_images_pushed?: number;
    todo_images_hydrated?: number;
    skipped_missing_blobs?: number;
    incomplete?: boolean;
  },
  ok = true
): { notice: string | null; err: string | null } {
  const missing = report.skipped_missing_blobs ?? 0;
  const changed =
    report.transcripts_pushed +
    report.transcripts_hydrated +
    report.tables_pushed +
    report.tables_pulled +
    (report.todo_images_pushed ?? 0) +
    (report.todo_images_hydrated ?? 0);
  if (missing > 0) {
    return {
      notice: null,
      err: `Data Plane sync incomplete: ${missing} missing blob(s) skipped (transcripts +${report.transcripts_pushed}/↓${report.transcripts_hydrated} · tables +${report.tables_pushed}/↓${report.tables_pulled})`,
    };
  }
  if (!ok || report.incomplete) {
    return {
      notice: null,
      err: `Data Plane sync incomplete (transcripts +${report.transcripts_pushed}/↓${report.transcripts_hydrated} · tables +${report.tables_pushed}/↓${report.tables_pulled})`,
    };
  }
  return {
    notice:
      changed > 0
        ? `Data Plane synced: transcripts +${report.transcripts_pushed}/↓${report.transcripts_hydrated} (${report.turns_hydrated} turns) · tables +${report.tables_pushed}/↓${report.tables_pulled}`
        : 'Personal Data Plane up to date',
    err: null,
  };
}

function useControlPlaneSync(
  setSync: (next: SyncStatus | null) => void,
  guard: SpaceActionGuard
) {
  const [syncing, setSyncing] = useState(false);
  const [syncNotice, setSyncNotice] = useState<string | null>(null);
  const [syncErr, setSyncErr] = useState<string | null>(null);

  const syncingRef = useRef(false);
  const resetSync = () => {
    syncingRef.current = false;
    setSyncing(false);
    setSyncNotice(null);
    setSyncErr(null);
  };

  const handleSyncNow = async () => {
    if (syncingRef.current) return;
    const gen = guard.captureGen();
    const targetSpace = guard.activeSpace;
    syncingRef.current = true;
    setSyncing(true);
    setSyncErr(null);
    setSyncNotice(null);
    try {
      const res = await api.syncNow(true, targetSpace);
      if (!guard.isAlive(gen)) return;
      setSync(res.status);
      setSyncNotice(formatControlPlaneSyncNotice(res.report));
      if (res.data_plane_error) {
        setSyncErr(`Data Plane sync failed: ${res.data_plane_error}`);
      } else if (
        res.partial_success ||
        res.ok === false ||
        res.data_plane?.incomplete ||
        (res.data_plane?.skipped_missing_blobs ?? 0) > 0
      ) {
        const missing = res.data_plane?.skipped_missing_blobs ?? 0;
        setSyncErr(
          missing > 0
            ? `Data Plane sync incomplete: ${missing} missing blob(s) skipped`
            : 'Sync completed partially — Data Plane sync incomplete'
        );
      }
    } catch (e) {
      if (!guard.isAlive(gen)) return;
      setSyncErr(formatApiError(e, 'Sync failed'));
    } finally {
      if (guard.isAlive(gen)) {
        syncingRef.current = false;
        setSyncing(false);
      }
    }
  };

  return { syncing, syncNotice, syncErr, handleSyncNow, resetSync };
}

function useDataPlaneSync(
  setDataPlane: (next: DataPlaneStatusReport | null) => void,
  guard: SpaceActionGuard
) {
  const [dpSyncing, setDpSyncing] = useState(false);
  const [dpNotice, setDpNotice] = useState<string | null>(null);
  const [dpErr, setDpErr] = useState<string | null>(null);

  const dpSyncingRef = useRef(false);
  const resetDataPlane = () => {
    dpSyncingRef.current = false;
    setDpSyncing(false);
    setDpNotice(null);
    setDpErr(null);
  };

  const handleDataPlaneSync = async () => {
    if (dpSyncingRef.current) return;
    const gen = guard.captureGen();
    const targetSpace = guard.activeSpace;
    dpSyncingRef.current = true;
    setDpSyncing(true);
    setDpErr(null);
    setDpNotice(null);
    try {
      const res = await api.dataPlaneSync({}, targetSpace);
      if (!guard.isAlive(gen)) return;
      if (res.status) {
        setDataPlane(res.status);
      }
      const outcome = formatDataPlaneOutcome(res.report, res.ok);
      setDpNotice(outcome.notice);
      setDpErr(outcome.err);
    } catch (e) {
      if (!guard.isAlive(gen)) return;
      setDpErr(formatApiError(e, 'Data Plane sync failed'));
    } finally {
      if (guard.isAlive(gen)) {
        dpSyncingRef.current = false;
        setDpSyncing(false);
      }
    }
  };

  return { dpSyncing, dpNotice, dpErr, handleDataPlaneSync, resetDataPlane };
}

function useCachePrune(
  setCache: (next: CacheStatusReport | null) => void,
  guard: SpaceActionGuard
) {
  const [pruning, setPruning] = useState(false);
  const [cacheNotice, setCacheNotice] = useState<string | null>(null);
  const [cacheErr, setCacheErr] = useState<string | null>(null);
  const pruningRef = useRef(false);

  const resetCache = () => {
    pruningRef.current = false;
    setPruning(false);
    setCacheNotice(null);
    setCacheErr(null);
  };

  const handlePruneCache = async () => {
    if (pruningRef.current) return;
    const gen = guard.captureGen();
    const targetSpace = guard.activeSpace;
    pruningRef.current = true;
    setPruning(true);
    setCacheNotice(null);
    setCacheErr(null);
    try {
      const rep = await api.cachePrune(true, targetSpace);
      if (!guard.isAlive(gen)) return;
      setCacheNotice(
        `Pruned ${rep.evicted_entries} unpinned item(s), freed ${formatBytes(rep.freed_bytes)}`
      );
      try {
        const next = await api.cacheStatus(targetSpace);
        if (!guard.isAlive(gen)) return;
        setCache(next);
      } catch (refreshErr) {
        if (!guard.isAlive(gen)) return;
        setCacheErr(
          `Cache pruned, but refreshing status failed: ${formatApiError(refreshErr, 'Unknown error')}`
        );
      }
    } catch (e) {
      if (!guard.isAlive(gen)) return;
      setCacheErr(formatApiError(e, 'Failed to prune hydration cache'));
    } finally {
      if (guard.isAlive(gen)) {
        pruningRef.current = false;
        setPruning(false);
      }
    }
  };

  return { pruning, cacheNotice, cacheErr, handlePruneCache, resetCache };
}

function useDoctorRunner(guard: SpaceActionGuard) {
  const [doctor, setDoctor] = useState<DoctorReport | null>(null);
  const [doctorErr, setDoctorErr] = useState<string | null>(null);
  const [running, setRunning] = useState(false);
  const runningRef = useRef(false);

  const resetDoctor = () => {
    runningRef.current = false;
    setDoctor(null);
    setDoctorErr(null);
    setRunning(false);
  };

  const runDoctor = async () => {
    if (runningRef.current) return;
    const gen = guard.captureGen();
    const targetSpace = guard.activeSpace;
    runningRef.current = true;
    setRunning(true);
    setDoctor(null);
    setDoctorErr(null);
    try {
      const rep = await api.doctor(targetSpace);
      if (!guard.isAlive(gen)) return;
      setDoctor(rep);
    } catch (e) {
      if (!guard.isAlive(gen)) return;
      setDoctorErr(formatApiError(e, 'Doctor verification failed'));
    } finally {
      if (guard.isAlive(gen)) {
        runningRef.current = false;
        setRunning(false);
      }
    }
  };

  return { doctor, doctorErr, running, runDoctor, resetDoctor };
}

async function loadInitialSystemReports(
  targetSpace: string,
  isAlive: () => boolean,
  apply: {
    setSync: (v: SyncStatus | null) => void;
    setSyncLoadState: (s: 'loading' | 'loaded' | 'error') => void;
    setSyncLoadErr: (e: string | null) => void;
    setDataPlane: (v: DataPlaneStatusReport | null) => void;
    setDpLoadErr: (e: string | null) => void;
    setCache: (v: CacheStatusReport | null) => void;
    setCacheLoadErr: (e: string | null) => void;
  }
) {
  const [syncRes, dpRes, cacheRes] = await Promise.allSettled([
    api.syncStatus(targetSpace),
    api.dataPlaneStatus(targetSpace),
    api.cacheStatus(targetSpace),
  ]);
  if (!isAlive()) return;
  if (syncRes.status === 'fulfilled') {
    apply.setSync(syncRes.value);
    apply.setSyncLoadState('loaded');
    apply.setSyncLoadErr(null);
  } else {
    apply.setSync(null);
    apply.setSyncLoadState('error');
    apply.setSyncLoadErr(formatApiError(syncRes.reason, 'Failed to load sync status'));
  }
  if (dpRes.status === 'fulfilled') {
    apply.setDataPlane(dpRes.value);
    apply.setDpLoadErr(null);
  } else {
    apply.setDataPlane(null);
    apply.setDpLoadErr(formatApiError(dpRes.reason, 'Failed to load Data Plane status'));
  }
  if (cacheRes.status === 'fulfilled') {
    apply.setCache(cacheRes.value);
    apply.setCacheLoadErr(null);
  } else {
    apply.setCache(null);
    apply.setCacheLoadErr(formatApiError(cacheRes.reason, 'Failed to load cache status'));
  }
}

function useSystemReportsState() {
  const [sync, setSync] = useState<SyncStatus | null>(null);
  const [syncLoadState, setSyncLoadState] = useState<'loading' | 'loaded' | 'error'>('loading');
  const [syncLoadErr, setSyncLoadErr] = useState<string | null>(null);
  const [dataPlane, setDataPlane] = useState<DataPlaneStatusReport | null>(null);
  const [dpLoadErr, setDpLoadErr] = useState<string | null>(null);
  const [cache, setCache] = useState<CacheStatusReport | null>(null);
  const [cacheLoadErr, setCacheLoadErr] = useState<string | null>(null);

  const resetReports = () => {
    setSync(null);
    setSyncLoadState('loading');
    setSyncLoadErr(null);
    setDataPlane(null);
    setDpLoadErr(null);
    setCache(null);
    setCacheLoadErr(null);
  };

  return {
    sync, setSync, syncLoadState, setSyncLoadState, syncLoadErr, setSyncLoadErr,
    dataPlane, setDataPlane, dpLoadErr, setDpLoadErr, cache, setCache, cacheLoadErr, setCacheLoadErr,
    resetReports,
  };
}

export function useSystemStatusActions(open: boolean, activeSpace: string) {
  const reports = useSystemReportsState();
  const [reloadNonce, setReloadNonce] = useState(0);
  const spaceGenRef = useRef(0);
  const reportReqGenRef = useRef(0);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      spaceGenRef.current += 1;
      reportReqGenRef.current += 1;
    };
  }, []);

  const guard: SpaceActionGuard = {
    activeSpace,
    captureGen: () => spaceGenRef.current,
    isAlive: (gen: number) => mountedRef.current && spaceGenRef.current === gen,
  };

  const { resetDoctor, ...doctorState } = useDoctorRunner(guard);
  const { resetSync, ...controlPlane } = useControlPlaneSync(reports.setSync, guard);
  const { resetDataPlane, ...dataPlaneSync } = useDataPlaneSync(reports.setDataPlane, guard);
  const { resetCache, ...cachePrune } = useCachePrune(reports.setCache, guard);

  useEffect(() => {
    spaceGenRef.current += 1;
    reports.resetReports();
    resetDoctor();
    resetSync();
    resetDataPlane();
    resetCache();
  }, [open, activeSpace]);

  useEffect(() => {
    const reqGen = ++reportReqGenRef.current;
    const opGen = spaceGenRef.current;
    if (!open) return;
    void loadInitialSystemReports(
      activeSpace,
      () => mountedRef.current && spaceGenRef.current === opGen && reportReqGenRef.current === reqGen,
      reports
    );
  }, [open, activeSpace, reloadNonce]);

  return {
    ...doctorState,
    sync: reports.sync, syncLoadState: reports.syncLoadState, syncLoadErr: reports.syncLoadErr,
    ...controlPlane,
    dataPlane: reports.dataPlane, dpLoadErr: reports.dpLoadErr,
    ...dataPlaneSync,
    cache: reports.cache, cacheLoadErr: reports.cacheLoadErr,
    ...cachePrune,
    retryLoadReports: () => setReloadNonce((n) => n + 1),
  };
}
