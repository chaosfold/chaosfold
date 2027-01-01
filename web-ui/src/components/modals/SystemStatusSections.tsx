import { CLI_BIN } from '../../branding';
import {
  AlertTriangle,
  CheckCircle2,
  Cloud,
  CloudOff,
  Database,
  HardDrive,
  RefreshCw,
  ShieldCheck,
  Trash2,
} from 'lucide-react';
import { formatBytes, formatShortDate } from '../../lib/api';
import type {
  CacheStatusReport,
  DataPlaneStatusReport,
  DoctorReport,
  SpaceSummary,
  StatusResponse,
  SyncStatus,
} from '../../types';

export function ReplicaIdentitySection({
  activeSpace,
  status,
  sseConnected,
}: {
  activeSpace: string;
  status: StatusResponse | null;
  sseConnected: boolean;
}) {
  return (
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
  );
}

export function IsolatedSpacesSection({
  spaces,
  activeSpace,
  onSelectSpace,
}: {
  spaces: SpaceSummary[];
  activeSpace: string;
  onSelectSpace?: (space: string) => void;
}) {
  return (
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
  );
}

export function ControlPlaneSyncSection({
  sync,
  syncLoadState = 'loaded',
  syncLoadErr = null,
  syncing,
  disabled = false,
  syncNotice,
  syncErr,
  onSyncNow,
}: {
  sync: SyncStatus | null;
  syncLoadState?: 'loading' | 'loaded' | 'error';
  syncLoadErr?: string | null;
  syncing: boolean;
  disabled?: boolean;
  syncNotice: string | null;
  syncErr: string | null;
  onSyncNow: () => void;
}) {
  const statusSubtitle =
    syncLoadState === 'loading'
      ? 'Checking Control Plane sync status…'
      : syncLoadState === 'error'
        ? 'Unable to query Control Plane sync status.'
        : sync?.enabled
          ? `${sync.backend} (${sync.branch}) · ${sync.interval_secs}s poll · encryption: ${sync.encryption}`
          : `Local-Only Mode — run \`${CLI_BIN} sync keygen\` then \`${CLI_BIN} sync init --git <private-repo-url>\``;

  return (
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
          <div className="text-[11px] text-[var(--ink-muted)]">{statusSubtitle}</div>
        </div>
        {sync?.enabled && (
          <button
            disabled={syncing || disabled}
            onClick={onSyncNow}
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

      {(syncErr || syncLoadErr || sync?.last_error) && (
        <div
          role="alert"
          className="rounded-lg border border-rose-500/35 bg-rose-500/10 px-2.5 py-1.5 text-[11px] text-rose-700 dark:text-rose-300"
        >
          {syncErr || syncLoadErr || sync?.last_error}
        </div>
      )}
    </div>
  );
}

export function DataPlaneSection({
  dataPlane,
  dpSyncing,
  disabled = false,
  dpNotice,
  dpErr,
  onSyncDataPlane,
  onRetryLoad,
}: {
  dataPlane: DataPlaneStatusReport | null;
  dpSyncing: boolean;
  disabled?: boolean;
  dpNotice: string | null;
  dpErr: string | null;
  onSyncDataPlane: () => void;
  onRetryLoad?: () => void;
}) {
  return (
    <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3.5 space-y-2.5 text-xs">
      <div className="flex items-center justify-between gap-2">
        <div>
          <div className="flex items-center gap-1.5 font-semibold">
            <Database
              className={`h-3.5 w-3.5 ${
                dataPlane?.ready ? 'text-emerald-500' : 'text-[var(--ink-muted)]'
              }`}
            />
            {dataPlane ? `Personal Data Plane (${dataPlane.provider})` : 'Personal Data Plane'}
          </div>
          <div className="text-[11px] text-[var(--ink-muted)]">
            {dataPlane
              ? dataPlane.ready
                ? `${dataPlane.bucket || dataPlane.root || dataPlane.mount_name} · E2E key: ${dataPlane.encryption_key_ready ? 'ready' : 'missing'} · chunks local=${dataPlane.local_transcript_chunks} unhydrated=${dataPlane.remote_unhydrated_chunks}`
                : dataPlane.detail
              : 'Status unavailable'}
          </div>
        </div>
        {dataPlane?.ready ? (
          <button
            disabled={dpSyncing || disabled}
            onClick={onSyncDataPlane}
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1.5 font-medium hover:bg-[var(--bg-subtle)] disabled:opacity-50"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${dpSyncing ? 'animate-spin' : ''}`} />
            {dpSyncing ? 'Syncing…' : 'Sync Data Plane'}
          </button>
        ) : (
          onRetryLoad && (
            <button
              type="button"
              onClick={onRetryLoad}
              className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1.5 font-medium hover:bg-[var(--bg-subtle)]"
            >
              Retry
            </button>
          )
        )}
      </div>

      {dataPlane?.transcript_decision_required && (
        <div className="rounded-lg border border-amber-500/35 bg-amber-500/10 px-2.5 py-1.5 text-[11px] text-amber-800 dark:text-amber-200">
          Layer 0 transcript upload is paused (`transcript_encryption = &quot;unset&quot;`). Create a
          random sync key (`{CLI_BIN} sync keygen`) + `xchacha20poly1305`, or
          explicitly choose `none` for plaintext private-bucket storage.
        </div>
      )}

      {dpNotice && (
        <div className="rounded-lg border border-emerald-500/35 bg-emerald-500/10 px-2.5 py-1.5 text-[11px] text-emerald-800 dark:text-emerald-200">
          {dpNotice}
        </div>
      )}
      {dpErr && (
        <div
          role="alert"
          className="rounded-lg border border-rose-500/35 bg-rose-500/10 px-2.5 py-1.5 text-[11px] text-rose-700 dark:text-rose-300"
        >
          {dpErr}
        </div>
      )}
    </div>
  );
}

export function HydrationCacheSection({
  cache,
  pruning,
  disabled = false,
  cacheNotice,
  cacheErr = null,
  onPruneCache,
  onRetryLoad,
}: {
  cache: CacheStatusReport | null;
  pruning: boolean;
  disabled?: boolean;
  cacheNotice: string | null;
  cacheErr?: string | null;
  onPruneCache: () => void;
  onRetryLoad?: () => void;
}) {
  return (
    <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3.5 space-y-2 text-xs">
      <div className="flex items-center justify-between gap-2">
        <div>
          <div className="flex items-center gap-1.5 font-semibold">
            <HardDrive className="h-3.5 w-3.5 text-indigo-500" />
            L3 Bounded Hydration Cache
          </div>
          <div className="font-mono-code text-[11px] text-[var(--ink-muted)]">
            {cache
              ? `${formatBytes(cache.used_bytes)} / ${formatBytes(cache.max_cache_bytes)} · ${cache.entry_count} cached (${cache.pinned_count} pinned)`
              : 'Status unavailable'}
          </div>
        </div>
        {cache ? (
          <button
            disabled={pruning || disabled}
            onClick={onPruneCache}
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1.5 font-medium hover:bg-[var(--bg-subtle)] disabled:opacity-50"
          >
            <Trash2 className="h-3.5 w-3.5" />
            {pruning ? 'Pruning…' : 'Prune Cache'}
          </button>
        ) : (
          onRetryLoad && (
            <button
              type="button"
              onClick={onRetryLoad}
              className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1.5 font-medium hover:bg-[var(--bg-subtle)]"
            >
              Retry
            </button>
          )
        )}
      </div>
      {cacheNotice && (
        <div className="rounded-lg border border-emerald-500/35 bg-emerald-500/10 px-2.5 py-1.5 text-[11px] text-emerald-800 dark:text-emerald-200">
          {cacheNotice}
        </div>
      )}
      {cacheErr && (
        <div
          role="alert"
          className="rounded-lg border border-rose-500/35 bg-rose-500/10 px-2.5 py-1.5 text-[11px] text-rose-700 dark:text-rose-300"
        >
          {cacheErr}
        </div>
      )}
    </div>
  );
}

export function DoctorVerifierSection({
  doctor,
  doctorErr = null,
  running,
  disabled = false,
  onRunDoctor,
}: {
  doctor: DoctorReport | null;
  doctorErr?: string | null;
  running: boolean;
  disabled?: boolean;
  onRunDoctor: () => void;
}) {
  return (
    <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3.5 space-y-2.5 text-xs">
      <div className="flex items-center justify-between">
        <div>
          <div className="font-semibold">Golden Invariant Verifier ({CLI_BIN} doctor)</div>
          <div className="text-[11px] text-[var(--ink-muted)]">
            Verifies BLAKE3 segment hashes &amp; full OpLog rebuild parity into fresh SQLite
          </div>
        </div>
        <button
          disabled={running || disabled}
          onClick={onRunDoctor}
          className="inline-flex items-center gap-1 rounded-lg bg-indigo-600 px-3 py-1.5 font-medium text-white hover:bg-indigo-500 disabled:opacity-50"
        >
          <ShieldCheck className="h-3.5 w-3.5" /> {running ? 'Verifying…' : 'Run Doctor'}
        </button>
      </div>

      {doctorErr && (
        <div
          role="alert"
          className="rounded-lg border border-rose-500/35 bg-rose-500/10 px-2.5 py-1.5 text-[11px] text-rose-700 dark:text-rose-300"
        >
          {doctorErr}
        </div>
      )}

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
  );
}
