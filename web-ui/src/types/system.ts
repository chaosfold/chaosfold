export interface ReplicaIdentity {
  replica_id: string;
  device_label: string;
  hw_fingerprint_sha256: string;
  created_at: string;
  schema_v: number;
}

export interface SessionRecord {
  session_id: string;
  client_name: string;
  cwd: string;
  repo_root: string;
  bound_workstream_id: string | null;
  transcript_path?: string;
  touched_files: string[];
  last_persisted_at: string | null;
  started_at: string;
  last_seen_at: string;
  status: string;
}

export type UpgradeLayer =
  | 'sync_protocol'
  | 'snapshot'
  | 'oplog'
  | 'wal_batch'
  | 'sqlite_projection';

export type UpgradeSource = 'local' | 'remote';

export interface UpgradeRequiredInfo {
  layer: UpgradeLayer;
  source: UpgradeSource;
  observed_v: number;
  supported_versions: number[];
  min_cli_version?: string | null;
  space_id?: string | null;
  detected_at?: string | null;
}

export interface StorageCapabilitiesSnapshot {
  readable_snapshots: number[];
  writable_snapshots: number[];
  readable_oplogs: number[];
  writable_oplogs: number[];
  readable_wal_batches: number[];
  supported_sync_protocols: number[];
  sqlite_schema_version: number;
}

export interface SpaceSummary {
  id: string;
  label: string;
  memory_dir: string;
  data_dir: string;
  git_remotes: string[];
  paths: string[];
  sync_enabled: boolean;
  data_plane_mode: string;
  loaded: boolean;
  upgrade_required?: UpgradeRequiredInfo | null;
  sync_paused_for_upgrade?: boolean;
  reprobe_pending?: boolean;
}

export interface StatusResponse {
  app: string;
  space?: string;
  home: string;
  memory_dir?: string;
  data_dir?: string;
  http_port: number;
  demo_mode?: boolean;
  replica: ReplicaIdentity;
  counts: Record<string, number>;
  active_sessions: SessionRecord[];
  init_memory_count: number;
  status_revision?: number;
  storage_capabilities?: StorageCapabilitiesSnapshot;
  upgrade_required?: UpgradeRequiredInfo | null;
  upgrade_required_spaces?: UpgradeRequiredInfo[];
}

export interface DoctorReport {
  ok: boolean;
  sealed_segments: number;
  total_ops_replayed: number;
  live_counts: Record<string, number>;
  rebuilt_counts: Record<string, number>;
  count_mismatches: string[];
  dangling_active_load_next: string[];
}

export interface SyncStatus {
  enabled: boolean;
  backend: string;
  remote_url: string;
  branch: string;
  interval_secs: number;
  encryption: string;
  in_progress: boolean;
  last_sync_at: string | null;
  last_remote_head: string | null;
  last_pushed_segments: number;
  last_pulled_segments: number;
  last_ops_applied: number;
  last_noop: boolean;
  last_error: string | null;
  total_pushes: number;
  total_pulls: number;
  upgrade_required?: UpgradeRequiredInfo | null;
  sync_paused_for_upgrade?: boolean;
  reprobe_pending?: boolean;
}

export interface SyncReport {
  noop: boolean;
  pushed_segments: number;
  pulled_segments: number;
  ops_applied: number;
  graph_changed: boolean;
  replica_rotated: boolean;
  push_retries: number;
  remote_head: string | null;
  synced_at: string;
}

export interface ActivityItem {
  id: string;
  source_type: 'timeline' | 'learning' | 'memory';
  kind: string;
  timestamp: string;
  title: string;
  summary: string;
  entity_ref: string;
  workstream_slug: string;
  status: string;
}

export interface ServerEvent {
  event_type: string;
  entity_id: string;
  workstream_id?: string | null;
  revision?: string | null;
  timestamp: string;
}

export interface ScopeSummary {
  scope_id: string;
  memory_count: number;
  workstream_count: number;
  todo_count: number;
  learning_count: number;
  eval_count: number;
}

export interface HydratedCacheEntry {
  cache_key: string;
  asset_id: string;
  source_url: string;
  bucket: string;
  object_key: string;
  etag: string;
  rel_path: string;
  byte_size: number;
  pinned: boolean;
  created_at: string;
  last_accessed_at: string;
}

export interface CacheStatusReport {
  cache_dir: string;
  max_cache_bytes: number;
  used_bytes: number;
  pinned_bytes: number;
  entry_count: number;
  pinned_count: number;
  entries: HydratedCacheEntry[];
}

export interface CachePruneReport {
  evicted_entries: number;
  freed_bytes: number;
  logical_evicted_bytes?: number;
  unlink_failures?: number;
  remaining_bytes: number;
  remaining_entries: number;
}

export interface TimelineEvent {
  id: string;
  scope_id: string;
  timestamp: string;
  workstream_id: string | null;
  todo_id: string | null;
  kind: string;
  summary: string;
  details: string;
  files: string[];
  commit_sha: string;
  metadata?: Record<string, unknown>;
}

export interface DataPlaneStatusReport {
  mode: string;
  configured: boolean;
  ready: boolean;
  provider: string;
  mount_name: string;
  bucket: string;
  root: string;
  sync_transcripts: boolean;
  transcript_encryption?: string;
  transcript_decision_required?: boolean;
  sync_tables: boolean;
  encrypt_tables: boolean;
  sync_todo_images?: boolean;
  todo_image_encryption?: string;
  todo_image_decision_required?: boolean;
  encryption_key_ready: boolean;
  max_cache_bytes: number;
  local_transcript_chunks: number;
  remote_unhydrated_chunks: number;
  uploaded_objects: number;
  uploaded_bytes: number;
  detail: string;
}

export interface DataPlaneSyncReport {
  synced_at: string;
  transcripts_pushed: number;
  transcripts_hydrated: number;
  turns_hydrated: number;
  tables_pushed: number;
  tables_pulled: number;
  todo_images_pushed?: number;
  todo_images_hydrated?: number;
  skipped_missing_blobs?: number;
  incomplete?: boolean;
  bytes_uploaded: number;
  bytes_downloaded: number;
  skipped: boolean;
  notes: string[];
}
