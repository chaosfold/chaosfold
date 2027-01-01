import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { SystemStatusModal } from './SystemStatusModal';
import { api } from '../lib/api';
import type {
  CacheStatusReport,
  DataPlaneStatusReport,
  DoctorReport,
  StatusResponse,
  SyncStatus,
} from '../types';

const localDataPlane: DataPlaneStatusReport = {
  mode: 'local',
  configured: false,
  ready: false,
  provider: 'local',
  mount_name: '',
  bucket: '',
  root: '',
  sync_transcripts: false,
  sync_tables: true,
  encrypt_tables: false,
  encryption_key_ready: false,
  max_cache_bytes: 2147483648,
  local_transcript_chunks: 1,
  remote_unhydrated_chunks: 0,
  uploaded_objects: 0,
  uploaded_bytes: 0,
  detail: 'Local-only data plane',
};

const readyDataPlane: DataPlaneStatusReport = {
  ...localDataPlane,
  mode: 'opendal',
  configured: true,
  ready: true,
  provider: 's3',
  mount_name: 'personal_storage',
  bucket: 'demo-sync-bucket',
  sync_transcripts: true,
  encryption_key_ready: true,
  local_transcript_chunks: 3,
  remote_unhydrated_chunks: 1,
  detail: 'Personal Data Plane ready',
};

const sampleCache: CacheStatusReport = {
  cache_dir: '/Users/test/.chaosfold/cache/hydrated',
  max_cache_bytes: 2147483648,
  used_bytes: 4096,
  pinned_bytes: 1024,
  entry_count: 2,
  pinned_count: 1,
  entries: [],
};

const disabledSync: SyncStatus = {
  enabled: false,
  backend: 'none',
  remote_url: '',
  branch: 'main',
  interval_secs: 60,
  encryption: 'none',
  in_progress: false,
  last_sync_at: null,
  last_remote_head: null,
  last_pushed_segments: 0,
  last_pulled_segments: 0,
  last_ops_applied: 0,
  last_noop: false,
  last_error: null,
  total_pushes: 0,
  total_pulls: 0,
};

const enabledSync: SyncStatus = {
  ...disabledSync,
  enabled: true,
  backend: 'git',
  remote_url: 'https://github.com/example/memory-sync.git',
  last_sync_at: '2026-01-17T10:00:00Z',
  last_remote_head: 'abcdef1234567890',
  total_pushes: 2,
  total_pulls: 1,
};

const sampleStatus: StatusResponse = {
  app: 'Chaosfold',
  home: '/Users/test/.chaosfold',
  http_port: 23653,
  replica: {
    replica_id: 'rep_123456',
    device_label: 'workstation-1',
    hw_fingerprint_sha256: 'abc123',
    created_at: '2026-01-16T00:00:00Z',
    schema_v: 1,
  },
  counts: {
    workstreams: 1,
    workstream_refs: 2,
    todos: 3,
    memories: 4,
    memory_edges: 5,
    learnings: 6,
    timeline_events: 7,
    assets: 8,
    recipes: 9,
    eval_cases: 10,
    recall_traces: 11,
  },
  init_memory_count: 1,
  active_sessions: [],
};

describe('SystemStatusModal', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.spyOn(api, 'syncStatus').mockResolvedValue(disabledSync);
    vi.spyOn(api, 'dataPlaneStatus').mockResolvedValue(localDataPlane);
    vi.spyOn(api, 'cacheStatus').mockResolvedValue(sampleCache);
  });

  it('returns null when closed', () => {
    const { container } = render(
      <SystemStatusModal open={false} status={sampleStatus} sseConnected={true} onClose={vi.fn()} />
    );
    expect(container.firstChild).toBeNull();
  });

  it('renders status info for both SSE states, stops inner click propagation, and handles backdrop/close button', () => {
    const onClose = vi.fn();
    const { rerender } = render(
      <SystemStatusModal open={true} status={sampleStatus} sseConnected={true} onClose={onClose} />
    );

    expect(screen.getByText('workstation-1')).toBeInTheDocument();
    expect(screen.getByText('rep_123456')).toBeInTheDocument();
    expect(screen.getByText('/Users/test/.chaosfold')).toBeInTheDocument();
    expect(screen.getByText('Connected (/api/v1/events)')).toBeInTheDocument();

    // Inner modal click must not close
    fireEvent.click(screen.getByText('Replica Identity & System Health'));
    expect(onClose).not.toHaveBeenCalled();

    // Backdrop click closes
    const backdrop = screen.getByText('Replica Identity & System Health').closest('.fixed')!;
    fireEvent.click(backdrop);
    expect(onClose).toHaveBeenCalledTimes(1);

    // Reconnecting + null status branch
    rerender(<SystemStatusModal open={true} status={null} sseConnected={false} onClose={onClose} />);
    expect(screen.getByText('Reconnecting…')).toBeInTheDocument();
  });

  it('runs doctor and displays ok and mismatch reports', async () => {
    let resolveDoctor!: (val: DoctorReport) => void;
    const doctorSpy = vi.spyOn(api, 'doctor').mockImplementationOnce(
      () =>
        new Promise<DoctorReport>((res) => {
          resolveDoctor = res;
        })
    );

    render(
      <SystemStatusModal open={true} status={sampleStatus} sseConnected={true} onClose={vi.fn()} />
    );

    fireEvent.click(screen.getByRole('button', { name: /Run Doctor/i }));
    expect(screen.getByRole('button', { name: /Verifying/i })).toBeDisabled();

    resolveDoctor({
      ok: true,
      sealed_segments: 12,
      total_ops_replayed: 1234,
      live_counts: { memories: 4 },
      rebuilt_counts: { memories: 4 },
      count_mismatches: [],
      dangling_active_load_next: [],
    });

    await waitFor(() => {
      expect(screen.getByText(/Golden Invariant Verified/)).toBeInTheDocument();
    });
    expect(screen.getByText(/segments=12/)).toBeInTheDocument();

    // Second run returning mismatch
    doctorSpy.mockResolvedValueOnce({
      ok: false,
      sealed_segments: 12,
      total_ops_replayed: 1234,
      live_counts: { memories: 1 },
      rebuilt_counts: { memories: 2 },
      count_mismatches: ['memories: 1 != 2'],
      dangling_active_load_next: ['a -> b'],
    });
    fireEvent.click(screen.getByRole('button', { name: /Run Doctor/i }));
    await waitFor(() => {
      expect(screen.getByText('Integrity Mismatch Detected')).toBeInTheDocument();
    });
    expect(screen.getByText(/dangling_load_next=1/)).toBeInTheDocument();
  });

  it('renders enabled multi-machine sync panel, handles Sync Now outcomes, errors, and unmount cancellation', async () => {
    vi.spyOn(api, 'syncStatus').mockResolvedValueOnce(enabledSync);
    let resolveSync!: (val: {
      ok: boolean;
      report: {
        noop: boolean;
        pushed_segments: number;
        pulled_segments: number;
        ops_applied: number;
        graph_changed: boolean;
        replica_rotated: boolean;
        push_retries: number;
        remote_head: string | null;
        synced_at: string;
      };
      status: SyncStatus;
    }) => void;
    const syncNowSpy = vi.spyOn(api, 'syncNow').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveSync = res;
        })
    );

    render(
      <SystemStatusModal open={true} status={sampleStatus} sseConnected={true} onClose={vi.fn()} />
    );

    await waitFor(() => {
      expect(
        screen.getByText('https://github.com/example/memory-sync.git')
      ).toBeInTheDocument();
    });
    expect(screen.getByText(/abcdef12/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Sync Now/i }));
    expect(screen.getByRole('button', { name: /Syncing/i })).toBeDisabled();

    resolveSync({
      ok: true,
      report: {
        noop: false,
        pushed_segments: 1,
        pulled_segments: 2,
        ops_applied: 15,
        graph_changed: true,
        replica_rotated: false,
        push_retries: 0,
        remote_head: '112233445566',
        synced_at: '2026-01-17T10:05:00Z',
      },
      status: { ...enabledSync, last_remote_head: null, total_pushes: 3, total_pulls: 3 },
    });

    await waitFor(() => {
      expect(screen.getByText(/Synced: \+1 pushed · \+2 pulled \(15 ops\)/)).toBeInTheDocument();
    });

    // Up-to-date sync response (0 pushed, 0 pulled)
    syncNowSpy.mockResolvedValueOnce({
      ok: true,
      report: {
        noop: false,
        pushed_segments: 0,
        pulled_segments: 0,
        ops_applied: 0,
        graph_changed: false,
        replica_rotated: false,
        push_retries: 0,
        remote_head: null,
        synced_at: '2026-01-17T10:06:00Z',
      },
      status: { ...enabledSync, last_remote_head: null, last_error: 'Remote stale warning' },
    });
    fireEvent.click(screen.getByRole('button', { name: /Sync Now/i }));
    await waitFor(() => {
      expect(screen.getByText('Up to date with remote')).toBeInTheDocument();
      expect(screen.getByText('Remote stale warning')).toBeInTheDocument();
    });

    // Error & non-Error Sync Now failures
    syncNowSpy.mockRejectedValueOnce(new Error('Git auth rejected'));
    fireEvent.click(screen.getByRole('button', { name: /Sync Now/i }));
    await waitFor(() => {
      expect(screen.getByText('Git auth rejected')).toBeInTheDocument();
    });

    syncNowSpy.mockRejectedValueOnce('raw sync error');
    fireEvent.click(screen.getByRole('button', { name: /Sync Now/i }));
    await waitFor(() => {
      expect(screen.getByText('Sync failed')).toBeInTheDocument();
    });

    // Error banner when syncStatus rejects (must NOT conflate error with Local-Only Mode)
    vi.spyOn(api, 'syncStatus').mockRejectedValueOnce(new Error('offline'));
    const { unmount: unmountErr } = render(
      <SystemStatusModal open={true} status={sampleStatus} sseConnected={true} onClose={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByText('offline')).toBeInTheDocument();
      expect(screen.getByText(/Unable to query Control Plane sync status/)).toBeInTheDocument();
    });
    unmountErr();

    let resolveLate!: (v: SyncStatus) => void;
    vi.spyOn(api, 'syncStatus').mockImplementationOnce(
      () =>
        new Promise<SyncStatus>((res) => {
          resolveLate = res;
        })
    );
    const { unmount: unmountLateOk } = render(
      <SystemStatusModal open={true} status={sampleStatus} sseConnected={true} onClose={vi.fn()} />
    );
    unmountLateOk();
    resolveLate(enabledSync);

    let rejectLate!: (e: Error) => void;
    vi.spyOn(api, 'syncStatus').mockImplementationOnce(
      () =>
        new Promise<SyncStatus>((_res, rej) => {
          rejectLate = rej;
        })
    );
    const { unmount: unmountLateErr } = render(
      <SystemStatusModal open={true} status={sampleStatus} sseConnected={true} onClose={vi.fn()} />
    );
    unmountLateErr();
    rejectLate(new Error('ignored after unmount'));
  });

  it('renders Personal Data Plane sync, missing key indicator, errors, and L3 Cache prune controls', async () => {
    vi.spyOn(api, 'dataPlaneStatus').mockResolvedValueOnce(readyDataPlane);
    let resolveDp!: (val: {
      ok: boolean;
      report: {
        synced_at: string;
        transcripts_pushed: number;
        transcripts_hydrated: number;
        turns_hydrated: number;
        tables_pushed: number;
        tables_pulled: number;
        bytes_uploaded: number;
        bytes_downloaded: number;
        skipped: boolean;
        notes: string[];
      };
      status: DataPlaneStatusReport;
    }) => void;
    const dpSyncSpy = vi.spyOn(api, 'dataPlaneSync').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveDp = res;
        })
    );

    let resolvePrune!: (val: {
      evicted_entries: number;
      freed_bytes: number;
      remaining_bytes: number;
      remaining_entries: number;
    }) => void;
    vi.spyOn(api, 'cachePrune').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolvePrune = res;
        })
    );
    vi.spyOn(api, 'cacheStatus')
      .mockResolvedValueOnce(sampleCache)
      .mockResolvedValueOnce({ ...sampleCache, used_bytes: 1024, entry_count: 1 });

    render(
      <SystemStatusModal open={true} status={sampleStatus} sseConnected={true} onClose={vi.fn()} />
    );

    await waitFor(() => {
      expect(screen.getByText(/demo-sync-bucket/)).toBeInTheDocument();
      expect(screen.getByText(/E2E key: ready/)).toBeInTheDocument();
    });

    // Trigger Data Plane sync (changed > 0 branch)
    fireEvent.click(screen.getByRole('button', { name: /Sync Data Plane/i }));
    expect(screen.getByRole('button', { name: /Syncing/i })).toBeDisabled();
    resolveDp({
      ok: true,
      report: {
        synced_at: '2026-01-18T06:00:00Z',
        transcripts_pushed: 2,
        transcripts_hydrated: 1,
        turns_hydrated: 14,
        tables_pushed: 1,
        tables_pulled: 0,
        bytes_uploaded: 2048,
        bytes_downloaded: 512,
        skipped: false,
        notes: [],
      },
      status: {
        ...readyDataPlane,
        encryption_key_ready: false,
        transcript_encryption: 'unset',
        transcript_decision_required: true,
        remote_unhydrated_chunks: 0,
      },
    });
    await waitFor(() => {
      expect(
        screen.getByText(/Data Plane synced: transcripts \+2\/↓1 \(14 turns\) · tables \+1\/↓0/)
      ).toBeInTheDocument();
      expect(screen.getByText(/E2E key: missing/)).toBeInTheDocument();
      expect(screen.getByText(/Layer 0 transcript upload is paused/)).toBeInTheDocument();
    });

    // Up-to-date Data Plane sync (changed === 0 branch)
    dpSyncSpy.mockResolvedValueOnce({
      ok: true,
      report: {
        synced_at: '2026-01-18T06:01:00Z',
        transcripts_pushed: 0,
        transcripts_hydrated: 0,
        turns_hydrated: 0,
        tables_pushed: 0,
        tables_pulled: 0,
        bytes_uploaded: 0,
        bytes_downloaded: 0,
        skipped: false,
        notes: [],
      },
      status: readyDataPlane,
    });
    fireEvent.click(screen.getByRole('button', { name: /Sync Data Plane/i }));
    await waitFor(() => {
      expect(screen.getByText('Personal Data Plane up to date')).toBeInTheDocument();
    });

    // Incomplete Data Plane sync (skipped_missing_blobs > 0 surfaces visible warning)
    dpSyncSpy.mockResolvedValueOnce({
      ok: false,
      report: {
        synced_at: '2026-01-18T06:02:00Z',
        transcripts_pushed: 0,
        transcripts_hydrated: 0,
        turns_hydrated: 0,
        tables_pushed: 1,
        tables_pulled: 0,
        todo_images_pushed: 1,
        todo_images_hydrated: 0,
        skipped_missing_blobs: 2,
        incomplete: true,
        bytes_uploaded: 128,
        bytes_downloaded: 0,
        skipped: false,
        notes: ['local artifact blob missing'],
      },
      status: readyDataPlane,
    });
    fireEvent.click(screen.getByRole('button', { name: /Sync Data Plane/i }));
    await waitFor(() => {
      expect(
        screen.getByText(/Data Plane sync incomplete: 2 missing blob\(s\) skipped/)
      ).toBeInTheDocument();
    });

    // Error & non-Error Data Plane sync failures
    dpSyncSpy.mockRejectedValueOnce(new Error('S3 403 Forbidden'));
    fireEvent.click(screen.getByRole('button', { name: /Sync Data Plane/i }));
    await waitFor(() => {
      expect(screen.getByText('S3 403 Forbidden')).toBeInTheDocument();
    });

    dpSyncSpy.mockRejectedValueOnce('raw dp err');
    fireEvent.click(screen.getByRole('button', { name: /Sync Data Plane/i }));
    await waitFor(() => {
      expect(screen.getByText('Data Plane sync failed')).toBeInTheDocument();
    });

    // Prune Cache action
    fireEvent.click(screen.getByRole('button', { name: /Prune Cache/i }));
    expect(screen.getByRole('button', { name: /Pruning/i })).toBeDisabled();
    resolvePrune({
      evicted_entries: 1,
      freed_bytes: 3072,
      remaining_bytes: 1024,
      remaining_entries: 1,
    });
    await waitFor(() => {
      expect(screen.getByText(/Pruned 1 unpinned item\(s\), freed 3\.0 KB/)).toBeInTheDocument();
    });

    // Rejected dataPlaneStatus & cacheStatus hide optional panels cleanly
    vi.spyOn(api, 'dataPlaneStatus').mockRejectedValueOnce(new Error('offline'));
    vi.spyOn(api, 'cacheStatus').mockRejectedValueOnce(new Error('offline'));
    const { unmount } = render(
      <SystemStatusModal open={true} status={sampleStatus} sseConnected={true} onClose={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getAllByText('Replica Identity & System Health').length).toBeGreaterThan(1);
    });
    unmount();
  });

  it('renders split Memory/Data directories and multi-space overview with Switch action', async () => {
    const onSelectSpace = vi.fn();
    const splitStatus: StatusResponse = {
      ...sampleStatus,
      space: 'analytics',
      home: '/Users/test/analytics-mem',
      memory_dir: '/Users/test/analytics-mem',
      data_dir: '/Volumes/DemoDrive/analytics-data',
    };
    const spaces = [
      {
        id: 'default',
        label: 'Default',
        memory_dir: '/Users/test/.chaosfold',
        data_dir: '/Users/test/.chaosfold',
        git_remotes: [],
        paths: [],
        sync_enabled: true,
        data_plane_mode: 'opendal',
        loaded: true,
      },
      {
        id: 'analytics',
        label: 'Analytics Split',
        memory_dir: '/Users/test/analytics-mem',
        data_dir: '/Volumes/DemoDrive/analytics-data',
        git_remotes: ['github.com/example/analytics-app'],
        paths: ['/Users/test/workspace/analytics-app'],
        sync_enabled: false,
        data_plane_mode: 'local',
        loaded: true,
      },
    ];
    render(
      <SystemStatusModal
        open={true}
        status={splitStatus}
        sseConnected={true}
        spaces={spaces}
        onSelectSpace={onSelectSpace}
        onClose={vi.fn()}
      />
    );
    expect(screen.getByText('Memory Directory')).toBeInTheDocument();
    expect(screen.getByText('Data Directory')).toBeInTheDocument();
    expect(screen.getByText('/Volumes/DemoDrive/analytics-data')).toBeInTheDocument();
    expect(screen.getByText('Isolated Storage Spaces (2)')).toBeInTheDocument();
    expect(screen.getByText('split dirs')).toBeInTheDocument();
    expect(screen.getByText('Active')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Switch' }));
    expect(onSelectSpace).toHaveBeenCalledWith('default');
  });

  it('pins modal actions to activeSpace and discards stale in-flight results across space switches (P2-04)', async () => {
    vi.spyOn(api, 'syncStatus').mockResolvedValue(enabledSync);
    vi.spyOn(api, 'dataPlaneStatus').mockResolvedValue(readyDataPlane);
    vi.spyOn(api, 'cacheStatus').mockResolvedValue(sampleCache);

    let resolveSyncA!: (val: {
      ok: boolean;
      report: {
        noop: boolean;
        pushed_segments: number;
        pulled_segments: number;
        ops_applied: number;
        graph_changed: boolean;
        replica_rotated: boolean;
        push_retries: number;
        remote_head: string | null;
        synced_at: string;
      };
      status: SyncStatus;
    }) => void;
    const syncNowSpy = vi.spyOn(api, 'syncNow').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveSyncA = res;
        })
    );

    let resolveDoctorA!: (val: DoctorReport) => void;
    const doctorSpy = vi.spyOn(api, 'doctor').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveDoctorA = res;
        })
    );

    const statusA: StatusResponse = { ...sampleStatus, space: 'space-a' };
    const statusB: StatusResponse = { ...sampleStatus, space: 'space-b' };

    const { rerender } = render(
      <SystemStatusModal
        open={true}
        activeSpace="space-a"
        status={statusA}
        sseConnected={true}
        onClose={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Sync Now/i })).toBeEnabled();
    });

    fireEvent.click(screen.getByRole('button', { name: /Sync Now/i }));
    fireEvent.click(screen.getByRole('button', { name: /Run Doctor/i }));
    expect(syncNowSpy).toHaveBeenCalledWith(true, 'space-a');
    expect(doctorSpy).toHaveBeenCalledWith('space-a');

    // While status still lags on space-a after activeSpace switches to space-b, mutating actions stay disabled.
    rerender(
      <SystemStatusModal
        open={true}
        activeSpace="space-b"
        status={statusA}
        sseConnected={true}
        onClose={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Run Doctor/i })).toBeDisabled();
    });

    // Once space-b status arrives, resolving stale space-a promises must NOT populate space-b UI.
    rerender(
      <SystemStatusModal
        open={true}
        activeSpace="space-b"
        status={statusB}
        sseConnected={true}
        onClose={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Run Doctor/i })).toBeEnabled();
    });

    resolveSyncA({
      ok: true,
      report: {
        noop: false,
        pushed_segments: 9,
        pulled_segments: 0,
        ops_applied: 9,
        graph_changed: false,
        replica_rotated: false,
        push_retries: 0,
        remote_head: null,
        synced_at: '2026-02-12T10:00:00Z',
      },
      status: enabledSync,
    });
    resolveDoctorA({
      ok: true,
      sealed_segments: 77,
      total_ops_replayed: 777,
      live_counts: {},
      rebuilt_counts: {},
      count_mismatches: [],
      dangling_active_load_next: [],
    });

    await waitFor(() => {
      expect(screen.queryByText(/Synced: \+9 pushed/)).not.toBeInTheDocument();
      expect(screen.queryByText(/segments=77/)).not.toBeInTheDocument();
    });
  });

  it('surfaces partial_success data_plane_error when Control Plane sync succeeds but Data Plane fails (P2-02)', async () => {
    vi.spyOn(api, 'syncStatus').mockResolvedValue(enabledSync);
    vi.spyOn(api, 'dataPlaneStatus').mockResolvedValue(readyDataPlane);
    vi.spyOn(api, 'syncNow').mockResolvedValueOnce({
      ok: false,
      partial_success: true,
      data_plane_error: 'bucket credentials expired',
      report: {
        noop: false,
        pushed_segments: 1,
        pulled_segments: 0,
        ops_applied: 2,
        graph_changed: false,
        replica_rotated: false,
        push_retries: 0,
        remote_head: 'abc',
        synced_at: '2026-02-12T10:00:00Z',
      },
      status: enabledSync,
    });

    render(
      <SystemStatusModal
        open={true}
        activeSpace="personal"
        status={sampleStatus}
        sseConnected={true}
        onClose={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Sync Now/i })).toBeEnabled();
    });
    fireEvent.click(screen.getByRole('button', { name: /Sync Now/i }));
    await waitFor(() => {
      expect(screen.getByText(/Synced: \+1 pushed/)).toBeInTheDocument();
      expect(screen.getByText(/Data Plane sync failed: bucket credentials expired/)).toBeInTheDocument();
    });

    // Incomplete Data Plane sync (HTTP 200 ok=false, partial_success=true, NO data_plane_error string)
    vi.spyOn(api, 'syncNow').mockResolvedValueOnce({
      ok: false,
      partial_success: true,
      data_plane: { incomplete: true, skipped_missing_blobs: 2 },
      data_plane_error: null,
      report: {
        noop: false,
        pushed_segments: 0,
        pulled_segments: 0,
        ops_applied: 0,
        graph_changed: false,
        replica_rotated: false,
        push_retries: 0,
        remote_head: 'abc',
        synced_at: '2026-02-12T10:01:00Z',
      },
      status: enabledSync,
    });
    fireEvent.click(screen.getByRole('button', { name: /Sync Now/i }));
    await waitFor(() => {
      expect(
        screen.getByText(/Data Plane sync incomplete: 2 missing blob\(s\) skipped/)
      ).toBeInTheDocument();
    });

    // Incomplete Data Plane sync with 0 skipped_missing_blobs and no error string
    vi.spyOn(api, 'syncNow').mockResolvedValueOnce({
      ok: false,
      partial_success: true,
      data_plane: { incomplete: true, skipped_missing_blobs: 0 },
      data_plane_error: null,
      report: {
        noop: false,
        pushed_segments: 0,
        pulled_segments: 0,
        ops_applied: 0,
        graph_changed: false,
        replica_rotated: false,
        push_retries: 0,
        remote_head: 'abc',
        synced_at: '2026-02-12T10:02:00Z',
      },
      status: enabledSync,
    });
    fireEvent.click(screen.getByRole('button', { name: /Sync Now/i }));
    await waitFor(() => {
      expect(
        screen.getByText(/Sync completed partially — Data Plane sync incomplete/)
      ).toBeInTheDocument();
    });

    // Standalone skipped_missing_blobs > 0 with ok=true still warns on Sync Now
    vi.spyOn(api, 'syncNow').mockResolvedValueOnce({
      ok: true,
      data_plane: { skipped_missing_blobs: 3 },
      data_plane_error: null,
      report: {
        noop: false,
        pushed_segments: 0,
        pulled_segments: 0,
        ops_applied: 0,
        graph_changed: false,
        replica_rotated: false,
        push_retries: 0,
        remote_head: 'abc',
        synced_at: '2026-02-12T10:03:00Z',
      },
      status: enabledSync,
    });
    fireEvent.click(screen.getByRole('button', { name: /Sync Now/i }));
    await waitFor(() => {
      expect(
        screen.getByText(/Data Plane sync incomplete: 3 missing blob\(s\) skipped/)
      ).toBeInTheDocument();
    });
  });

  it('surfaces incomplete status on standalone Sync Data Plane button when ok=false or incomplete=true with 0 missing blobs', async () => {
    vi.spyOn(api, 'dataPlaneStatus').mockResolvedValue(readyDataPlane);
    vi.spyOn(api, 'cacheStatus').mockResolvedValueOnce(sampleCache);
    vi.spyOn(api, 'dataPlaneSync')
      .mockResolvedValueOnce({
        ok: false,
        report: {
          synced_at: '2026-02-12T10:04:00Z',
          transcripts_pushed: 0,
          transcripts_hydrated: 0,
          turns_hydrated: 0,
          tables_pushed: 1,
          tables_pulled: 0,
          skipped_missing_blobs: 0,
          incomplete: false,
          bytes_uploaded: 128,
          bytes_downloaded: 0,
          skipped: false,
          notes: [],
        },
        status: readyDataPlane,
      })
      .mockResolvedValueOnce({
        ok: true,
        report: {
          synced_at: '2026-02-12T10:05:00Z',
          transcripts_pushed: 0,
          transcripts_hydrated: 0,
          turns_hydrated: 0,
          tables_pushed: 0,
          tables_pulled: 0,
          skipped_missing_blobs: 0,
          incomplete: true,
          bytes_uploaded: 0,
          bytes_downloaded: 0,
          skipped: false,
          notes: [],
        },
        status: readyDataPlane,
      });

    render(
      <SystemStatusModal
        open={true}
        activeSpace="personal"
        status={sampleStatus}
        sseConnected={true}
        onClose={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Sync Data Plane/i })).toBeInTheDocument();
    });
    // 1. ok=false alone (incomplete=false, skipped_missing_blobs=0)
    fireEvent.click(screen.getByRole('button', { name: /Sync Data Plane/i }));
    await waitFor(() => {
      expect(
        screen.getByText(/Data Plane sync incomplete \(transcripts \+0\/↓0 · tables \+1\/↓0\)/)
      ).toBeInTheDocument();
    });
    expect(screen.queryByText(/Personal Data Plane up to date/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/Data Plane synced:/i)).not.toBeInTheDocument();

    // 2. report.incomplete=true alone (ok=true, skipped_missing_blobs=0)
    fireEvent.click(screen.getByRole('button', { name: /Sync Data Plane/i }));
    await waitFor(() => {
      expect(
        screen.getByText(/Data Plane sync incomplete \(transcripts \+0\/↓0 · tables \+0\/↓0\)/)
      ).toBeInTheDocument();
    });
    expect(screen.queryByText(/Personal Data Plane up to date/i)).not.toBeInTheDocument();
  });

  it('displays resolved root instead of empty bucket for ready fs Data Plane', async () => {
    vi.spyOn(api, 'dataPlaneStatus').mockResolvedValueOnce({
      ...readyDataPlane,
      provider: 'fs',
      mount_name: 'demo_fs',
      bucket: '',
      root: '/Volumes/DemoDrive/dp',
    });
    vi.spyOn(api, 'cacheStatus').mockResolvedValueOnce(sampleCache);

    render(
      <SystemStatusModal
        open={true}
        activeSpace="default"
        status={sampleStatus}
        sseConnected={true}
        onClose={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByText(/\/Volumes\/DemoDrive\/dp · E2E key: ready/)).toBeInTheDocument();
    });
  });
});
