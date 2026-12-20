import { CLI_BIN } from '../branding';
import { useEffect, useState } from 'react';
import {
  AlertTriangle,
  CheckCircle2,
  Cloud,
  CloudOff,
  Cpu,
  Database,
  HardDrive,
  RefreshCw,
  ShieldCheck,
  Trash2,
  X,
} from 'lucide-react';
import { api, formatBytes, formatShortDate } from '../lib/api';
import type {
  CacheStatusReport,
  DataPlaneStatusReport,
  DoctorReport,
  SpaceSummary,
  StatusResponse,
  SyncStatus,
} from '../types';

interface SystemStatusModalProps {
  open: boolean;
  status: StatusResponse | null;
  sseConnected: boolean;
  spaces?: SpaceSummary[];
  onSelectSpace?: (space: string) => void;
  onClose: () => void;
}

export function SystemStatusModal({
  open,
  status,
  sseConnected,
  spaces,
  onSelectSpace,
  onClose,
}: SystemStatusModalProps) {
  const [doctor, setDoctor] = useState<DoctorReport | null>(null);
  const [running, setRunning] = useState(false);
  const [sync, setSync] = useState<SyncStatus | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [syncNotice, setSyncNotice] = useState<string | null>(null);
  const [syncErr, setSyncErr] = useState<string | null>(null);

  const [dataPlane, setDataPlane] = useState<DataPlaneStatusReport | null>(null);
  const [dpSyncing, setDpSyncing] = useState(false);
  const [dpNotice, setDpNotice] = useState<string | null>(null);
  const [dpErr, setDpErr] = useState<string | null>(null);

  const [cache, setCache] = useState<CacheStatusReport | null>(null);
  const [pruning, setPruning] = useState(false);
  const [cacheNotice, setCacheNotice] = useState<string | null>(null);

  const activeSpace = status?.space ?? 'default';

  useEffect(() => {
    if (!open) return;
    let active = true;
    setDoctor(null);
    Promise.allSettled([api.syncStatus(), api.dataPlaneStatus(), api.cacheStatus()]).then(
      ([syncRes, dpRes, cacheRes]) => {
        if (!active) return;
        setSync(syncRes.status === 'fulfilled' ? syncRes.value : null);
        setDataPlane(dpRes.status === 'fulfilled' ? dpRes.value : null);
        setCache(cacheRes.status === 'fulfilled' ? cacheRes.value : null);
      }
    );
    return () => {
      active = false;
    };
  }, [open, activeSpace]);

  if (!open) return null;

  const runDoctor = async () => {
    setRunning(true);
    try {
      const rep = await api.doctor();
      setDoctor(rep);
    } finally {
      setRunning(false);
    }
  };

  const handleSyncNow = async () => {
    setSyncing(true);
    setSyncErr(null);
    setSyncNotice(null);
    try {
      const res = await api.syncNow(true);
      setSync(res.status);
      const { pushed_segments, pulled_segments, ops_applied } = res.report;
      setSyncNotice(
        pushed_segments > 0 || pulled_segments > 0
          ? `Synced: +${pushed_segments} pushed · +${pulled_segments} pulled (${ops_applied} ops)`
          : 'Up to date with remote'
      );
    } catch (e) {
      setSyncErr(e instanceof Error ? e.message : 'Sync failed');
    } finally {
      setSyncing(false);
    }
  };

  const handleDataPlaneSync = async () => {
    setDpSyncing(true);
    setDpErr(null);
    setDpNotice(null);
    try {
      const res = await api.dataPlaneSync();
      setDataPlane(res.status);
      const r = res.report;
      const missing = r.skipped_missing_blobs ?? 0;
      const changed =
        r.transcripts_pushed +
        r.transcripts_hydrated +
        r.tables_pushed +
        r.tables_pulled +
        (r.todo_images_pushed ?? 0) +
        (r.todo_images_hydrated ?? 0);
      if (missing > 0) {
        setDpErr(
          `Data Plane sync incomplete: ${missing} missing blob(s) skipped (transcripts +${r.transcripts_pushed}/↓${r.transcripts_hydrated} · tables +${r.tables_pushed}/↓${r.tables_pulled})`
        );
      } else {
        setDpNotice(
          changed > 0
            ? `Data Plane synced: transcripts +${r.transcripts_pushed}/↓${r.transcripts_hydrated} (${r.turns_hydrated} turns) · tables +${r.tables_pushed}/↓${r.tables_pulled}`
            : 'Personal Data Plane up to date'
        );
      }
    } catch (e) {
      setDpErr(e instanceof Error ? e.message : 'Data Plane sync failed');
    } finally {
      setDpSyncing(false);
    }
  };

  const handlePruneCache = async () => {
    setPruning(true);
    setCacheNotice(null);
    try {
      const rep = await api.cachePrune(true);
      const next = await api.cacheStatus();
      setCache(next);
      setCacheNotice(
        `Pruned ${rep.evicted_entries} unpinned item(s), freed ${formatBytes(rep.freed_bytes)}`
      );
    } finally {
      setPruning(false);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/35 p-4"
      onClick={onClose}
    >
      <div
        className="w-full max-w-lg max-h-[90vh] overflow-y-auto space-y-4 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5 shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between">
          <div className="flex items-center gap-2">
            <Cpu className="h-4 w-4 text-indigo-500" />
            <h3 className="text-sm font-semibold">Replica Identity & System Health</h3>
          </div>
          <button onClick={onClose} className="rounded p-1 hover:bg-[var(--bg-subtle)]">
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="space-y-2 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3.5 text-xs">
          <div className="flex justify-between">
            <span className="text-[var(--ink-muted)]">Space</span>
            <span className="font-mono-code font-semibold text-indigo-600 dark:text-indigo-400">
              {activeSpace}
            </span>
          </div>
          <div className="flex justify-between">
            <span className="text-[var(--ink-muted)]">Device Label</span>
            <span className="font-semibold">{status?.replica.device_label}</span>
          </div>
          <div className="flex justify-between">
            <span className="text-[var(--ink-muted)]">128-bit Replica ID</span>
            <span className="font-mono-code">{status?.replica.replica_id}</span>
          </div>
          {status?.data_dir && status.data_dir !== status.home ? (
            <>
              <div className="flex justify-between">
                <span className="text-[var(--ink-muted)]">Memory Directory</span>
                <span className="font-mono-code truncate max-w-[270px]">{status.home}</span>
              </div>
              <div className="flex justify-between">
                <span className="text-[var(--ink-muted)]">Data Directory</span>
                <span className="font-mono-code truncate max-w-[270px]">{status.data_dir}</span>
              </div>
            </>
          ) : (
            <div className="flex justify-between">
              <span className="text-[var(--ink-muted)]">Home Directory</span>
              <span className="font-mono-code truncate max-w-[270px]">{status?.home}</span>
            </div>
          )}
          <div className="flex justify-between">
            <span className="text-[var(--ink-muted)]">Live SSE Stream</span>
            <span
              className={
                sseConnected ? 'text-emerald-600 dark:text-emerald-400 font-medium' : 'text-amber-600'
              }
            >
              {sseConnected ? 'Connected (/api/v1/events)' : 'Reconnecting…'}
            </span>
          </div>
        </div>

        {/* Strictly Isolated Spaces Overview */}
        {spaces && spaces.length > 1 && (
          <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3.5 space-y-2 text-xs">
            <div className="font-semibold">Isolated Storage Spaces ({spaces.length})</div>
            <div className="space-y-1.5">
              {spaces.map((sp) => {
                const isCurrent = sp.id === activeSpace;
                const isSplit = sp.memory_dir !== sp.data_dir;
                return (
                  <div
                    key={sp.id}
                    className="flex items-center justify-between gap-2 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1.5"
                  >
                    <div className="min-w-0">
                      <div className="flex items-center gap-1.5 font-medium">
                        <span>{sp.label}</span>
                        <span className="font-mono-code text-[10px] text-[var(--ink-muted)]">
                          {sp.id}
                        </span>
                        {isSplit && (
                          <span className="rounded bg-indigo-500/10 px-1 text-[10px] text-indigo-700 dark:text-indigo-300">
                            split dirs
                          </span>
                        )}
                      </div>
                      <div className="font-mono-code truncate text-[10px] text-[var(--ink-muted)]">
                        {sp.memory_dir}
                      </div>
                    </div>
                    {isCurrent ? (
                      <span className="shrink-0 rounded-full bg-emerald-500/15 px-2 py-0.5 text-[10px] font-medium text-emerald-700 dark:text-emerald-300">
                        Active
                      </span>
                    ) : (
                      <button
                        onClick={() => onSelectSpace?.(sp.id)}
                        className="shrink-0 rounded-lg border border-[var(--border-hairline)] px-2 py-0.5 text-[11px] hover:border-indigo-400"
                      >
                        Switch
                      </button>
                    )}
                  </div>
                );
              })}
            </div>
          </div>
        )}

        {/* Multi-Machine Control Plane Sync */}
        <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3.5 space-y-2.5 text-xs">
          <div className="flex items-center justify-between gap-2">
            <div>
              <div className="flex items-center gap-1.5 font-semibold">
                {sync?.enabled ? (
                  <Cloud className="h-3.5 w-3.5 text-emerald-500" />
                ) : (
                  <CloudOff className="h-3.5 w-3.5 text-[var(--ink-muted)]" />
                )}
                Multi-Machine Control Plane Sync
              </div>
              <div className="text-[11px] text-[var(--ink-muted)]">
                {sync?.enabled
                  ? `${sync.backend} (${sync.branch}) · ${sync.interval_secs}s poll · encryption: ${sync.encryption}`
                  : `Local-Only Mode — configure with \`${CLI_BIN} sync init --git <private-repo-url>\``}
              </div>
            </div>
            {sync?.enabled && (
              <button
                disabled={syncing}
                onClick={() => void handleSyncNow()}
                className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1.5 font-medium hover:bg-[var(--bg-subtle)] disabled:opacity-50"
              >
                <RefreshCw className={`h-3.5 w-3.5 ${syncing ? 'animate-spin' : ''}`} />
                {syncing ? 'Syncing…' : 'Sync Now'}
              </button>
            )}
          </div>

          {sync?.enabled && (
            <div className="space-y-1 text-[11px]">
              <div className="flex justify-between gap-2">
                <span className="text-[var(--ink-muted)]">Remote Mirror</span>
                <span className="font-mono-code truncate max-w-[300px]">{sync.remote_url}</span>
              </div>
              <div className="flex justify-between gap-2">
                <span className="text-[var(--ink-muted)]">Last Sync</span>
                <span className="font-mono-code">
                  {formatShortDate(sync.last_sync_at)}
                  {sync.last_remote_head ? ` · ${sync.last_remote_head.slice(0, 8)}` : ''}
                </span>
              </div>
              <div className="flex justify-between gap-2">
                <span className="text-[var(--ink-muted)]">Session Counters</span>
                <span className="font-mono-code">
                  pushed={sync.total_pushes} · pulled={sync.total_pulls}
                </span>
              </div>
            </div>
          )}

          {syncNotice && (
            <div className="rounded-lg border border-emerald-500/35 bg-emerald-500/10 px-2.5 py-1.5 text-[11px] text-emerald-800 dark:text-emerald-200">
              {syncNotice}
            </div>
          )}

          {(syncErr || sync?.last_error) && (
            <div className="rounded-lg border border-rose-500/35 bg-rose-500/10 px-2.5 py-1.5 text-[11px] text-rose-700 dark:text-rose-300">
              {syncErr || sync?.last_error}
            </div>
          )}
        </div>

        {/* Personal Data Plane & L3 Hydrated Disk Cache */}
        {dataPlane && (
          <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3.5 space-y-2.5 text-xs">
            <div className="flex items-center justify-between gap-2">
              <div>
                <div className="flex items-center gap-1.5 font-semibold">
                  <Database
                    className={`h-3.5 w-3.5 ${
                      dataPlane.ready ? 'text-emerald-500' : 'text-[var(--ink-muted)]'
                    }`}
                  />
                  Personal Data Plane ({dataPlane.provider})
                </div>
                <div className="text-[11px] text-[var(--ink-muted)]">
                  {dataPlane.ready
                    ? `${dataPlane.bucket} · E2E key: ${dataPlane.encryption_key_ready ? 'ready' : 'missing'} · chunks local=${dataPlane.local_transcript_chunks} unhydrated=${dataPlane.remote_unhydrated_chunks}`
                    : dataPlane.detail}
                </div>
              </div>
              {dataPlane.ready && (
                <button
                  disabled={dpSyncing}
                  onClick={() => void handleDataPlaneSync()}
                  className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1.5 font-medium hover:bg-[var(--bg-subtle)] disabled:opacity-50"
                >
                  <RefreshCw className={`h-3.5 w-3.5 ${dpSyncing ? 'animate-spin' : ''}`} />
                  {dpSyncing ? 'Syncing…' : 'Sync Data Plane'}
                </button>
              )}
            </div>

            {dataPlane.transcript_decision_required && (
              <div className="rounded-lg border border-amber-500/35 bg-amber-500/10 px-2.5 py-1.5 text-[11px] text-amber-800 dark:text-amber-200">
                Layer 0 transcript upload is paused (`transcript_encryption = &quot;unset&quot;`). Set a passphrase key (`{CLI_BIN} sync keygen --passphrase ...`) + `xchacha20poly1305`, or explicitly choose `none` for plaintext private-bucket storage.
              </div>
            )}

            {dpNotice && (
              <div className="rounded-lg border border-emerald-500/35 bg-emerald-500/10 px-2.5 py-1.5 text-[11px] text-emerald-800 dark:text-emerald-200">
                {dpNotice}
              </div>
            )}
            {dpErr && (
              <div className="rounded-lg border border-rose-500/35 bg-rose-500/10 px-2.5 py-1.5 text-[11px] text-rose-700 dark:text-rose-300">
                {dpErr}
              </div>
            )}
          </div>
        )}

        {cache && (
          <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3.5 space-y-2 text-xs">
            <div className="flex items-center justify-between gap-2">
              <div>
                <div className="flex items-center gap-1.5 font-semibold">
                  <HardDrive className="h-3.5 w-3.5 text-indigo-500" />
                  L3 Bounded Hydration Cache
                </div>
                <div className="font-mono-code text-[11px] text-[var(--ink-muted)]">
                  {formatBytes(cache.used_bytes)} / {formatBytes(cache.max_cache_bytes)} ·{' '}
                  {cache.entry_count} cached ({cache.pinned_count} pinned)
                </div>
              </div>
              <button
                disabled={pruning}
                onClick={() => void handlePruneCache()}
                className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1.5 font-medium hover:bg-[var(--bg-subtle)] disabled:opacity-50"
              >
                <Trash2 className="h-3.5 w-3.5" />
                {pruning ? 'Pruning…' : 'Prune Cache'}
              </button>
            </div>
            {cacheNotice && (
              <div className="rounded-lg border border-emerald-500/35 bg-emerald-500/10 px-2.5 py-1.5 text-[11px] text-emerald-800 dark:text-emerald-200">
                {cacheNotice}
              </div>
            )}
          </div>
        )}

        <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3.5 space-y-2.5 text-xs">
          <div className="flex items-center justify-between">
            <div>
              <div className="font-semibold">Golden Invariant Verifier ({CLI_BIN} doctor)</div>
              <div className="text-[11px] text-[var(--ink-muted)]">
                Verifies BLAKE3 segment hashes & full OpLog rebuild parity into fresh SQLite
              </div>
            </div>
            <button
              disabled={running}
              onClick={() => void runDoctor()}
              className="inline-flex items-center gap-1 rounded-lg bg-indigo-600 px-3 py-1.5 font-medium text-white hover:bg-indigo-500 disabled:opacity-50"
            >
              <ShieldCheck className="h-3.5 w-3.5" /> {running ? 'Verifying…' : 'Run Doctor'}
            </button>
          </div>

          {doctor && (
            <div
              className={`rounded-lg border p-2.5 ${
                doctor.ok
                  ? 'border-emerald-500/35 bg-emerald-500/10 text-emerald-800 dark:text-emerald-200'
                  : 'border-rose-500/35 bg-rose-500/10 text-rose-700 dark:text-rose-300'
              }`}
            >
              <div className="flex items-center gap-1.5 font-semibold">
                {doctor.ok ? (
                  <CheckCircle2 className="h-4 w-4" />
                ) : (
                  <AlertTriangle className="h-4 w-4" />
                )}
                {doctor.ok ? 'Golden Invariant Verified (0 mismatches)' : 'Integrity Mismatch Detected'}
              </div>
              <div className="mt-1 font-mono-code text-[11px]">
                segments={doctor.sealed_segments} · ops_replayed=
                {doctor.total_ops_replayed.toLocaleString()} · dangling_load_next=
                {doctor.dangling_active_load_next.length}
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
