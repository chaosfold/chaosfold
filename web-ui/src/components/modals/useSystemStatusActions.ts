import { useEffect, useRef, useState } from 'react';
import { api, formatBytes } from '../../lib/api';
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

  const resetSync = () => {
    setSyncing(false);
    setSyncNotice(null);
    setSyncErr(null);
  };

  const handleSyncNow = async () => {
    const gen = guard.captureGen();
    const targetSpace = guard.activeSpace;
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
      setSyncErr(e instanceof Error ? e.message : 'Sync failed');
    } finally {
      if (guard.isAlive(gen)) setSyncing(false);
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

  const resetDataPlane = () => {
    setDpSyncing(false);
    setDpNotice(null);
    setDpErr(null);
  };

  const handleDataPlaneSync = async () => {
    const gen = guard.captureGen();
    const targetSpace = guard.activeSpace;
    setDpSyncing(true);
    setDpErr(null);
    setDpNotice(null);
    try {
      const res = await api.dataPlaneSync({}, targetSpace);
      if (!guard.isAlive(gen)) return;
      setDataPlane(res.status);
      const outcome = formatDataPlaneOutcome(res.report, res.ok);
      setDpNotice(outcome.notice);
      setDpErr(outcome.err);
    } catch (e) {
      if (!guard.isAlive(gen)) return;
      setDpErr(e instanceof Error ? e.message : 'Data Plane sync failed');
    } finally {
      if (guard.isAlive(gen)) setDpSyncing(false);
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

  const resetCache = () => {
    setPruning(false);
    setCacheNotice(null);
  };

  const handlePruneCache = async () => {
    const gen = guard.captureGen();
    const targetSpace = guard.activeSpace;
    setPruning(true);
    setCacheNotice(null);
    try {
      const rep = await api.cachePrune(true, targetSpace);
      if (!guard.isAlive(gen)) return;
      const next = await api.cacheStatus(targetSpace);
      if (!guard.isAlive(gen)) return;
      setCache(next);
      setCacheNotice(
        `Pruned ${rep.evicted_entries} unpinned item(s), freed ${formatBytes(rep.freed_bytes)}`
      );
    } finally {
      if (guard.isAlive(gen)) setPruning(false);
    }
  };

  return { pruning, cacheNotice, handlePruneCache, resetCache };
}

function useDoctorRunner(guard: SpaceActionGuard) {
  const [doctor, setDoctor] = useState<DoctorReport | null>(null);
  const [running, setRunning] = useState(false);

  const resetDoctor = () => {
    setDoctor(null);
    setRunning(false);
  };

  const runDoctor = async () => {
    const gen = guard.captureGen();
    const targetSpace = guard.activeSpace;
    setRunning(true);
    try {
      const rep = await api.doctor(targetSpace);
      if (!guard.isAlive(gen)) return;
      setDoctor(rep);
    } finally {
      if (guard.isAlive(gen)) setRunning(false);
    }
  };

  return { doctor, running, runDoctor, resetDoctor };
}

export function useSystemStatusActions(open: boolean, activeSpace: string) {
  const [sync, setSync] = useState<SyncStatus | null>(null);
  const [dataPlane, setDataPlane] = useState<DataPlaneStatusReport | null>(null);
  const [cache, setCache] = useState<CacheStatusReport | null>(null);
  const spaceGenRef = useRef(0);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      spaceGenRef.current += 1;
    };
  }, []);

  const guard: SpaceActionGuard = {
    activeSpace,
    captureGen: () => spaceGenRef.current,
    isAlive: (gen: number) => mountedRef.current && spaceGenRef.current === gen,
  };

  const { resetDoctor, ...doctorState } = useDoctorRunner(guard);
  const { resetSync, ...controlPlane } = useControlPlaneSync(setSync, guard);
  const { resetDataPlane, ...dataPlaneSync } = useDataPlaneSync(setDataPlane, guard);
  const { resetCache, ...cachePrune } = useCachePrune(setCache, guard);

  useEffect(() => {
    const gen = ++spaceGenRef.current;
    setSync(null);
    setDataPlane(null);
    setCache(null);
    resetDoctor();
    resetSync();
    resetDataPlane();
    resetCache();
    if (!open) return;
    const targetSpace = activeSpace;
    Promise.allSettled([
      api.syncStatus(targetSpace),
      api.dataPlaneStatus(targetSpace),
      api.cacheStatus(targetSpace),
    ]).then(([syncRes, dpRes, cacheRes]) => {
      if (!mountedRef.current || spaceGenRef.current !== gen) return;
      setSync(syncRes.status === 'fulfilled' ? syncRes.value : null);
      setDataPlane(dpRes.status === 'fulfilled' ? dpRes.value : null);
      setCache(cacheRes.status === 'fulfilled' ? cacheRes.value : null);
    });
  }, [open, activeSpace]);

  return {
    ...doctorState,
    sync,
    ...controlPlane,
    dataPlane,
    ...dataPlaneSync,
    cache,
    ...cachePrune,
  };
}
