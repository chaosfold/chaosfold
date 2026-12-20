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
}

export interface StatusResponse {
  app: string;
  space?: string;
  home: string;
  memory_dir?: string;
  data_dir?: string;
  http_port: number;
  replica: ReplicaIdentity;
  counts: Record<string, number>;
  active_sessions: SessionRecord[];
  init_memory_count: number;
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

export interface WorkstreamSummary {
  id: string;
  scope_id: string;
  slug: string;
  title: string;
  status: string;
  goal: string;
  repo_refs: string[];
  revision: string;
  created_at: string;
  updated_at: string;
  refs_count: number;
  open_todos_count: number;
  done_todos_count: number;
  blocked_todos_count: number;
  blockers_count: number;
  blocker_preview: string;
  cautions_count?: number;
  caution_preview?: string;
  next_step_preview: string;
  stage_preview: string;
  latest_milestone: string;
  latest_milestone_at: string | null;
  state_bytes: number;
  has_canvas: boolean;
  pinned?: boolean;
  parent_workstream_id?: string | null;
  parent_todo_id?: string | null;
  depends_on?: string[];
  child_workstreams_count?: number;
  active_children_count?: number;
  ready_children_count?: number;
  waiting_children_count?: number;
  done_children_count?: number;
}

export interface CanvasCard {
  id: string;
  kind: 'goal' | 'note' | 'memory' | 'ref' | 'todo' | 'asset';
  x: number;
  y: number;
  w: number;
  h: number;
  title: string;
  body?: string;
  entity_key?: string;
  color?: 'paper' | 'indigo' | 'amber' | 'emerald' | 'sky' | 'rose';
}

export interface CanvasEdge {
  id: string;
  from: string;
  to: string;
  label?: string;
}

export interface CanvasLayout {
  cards?: CanvasCard[];
  edges?: CanvasEdge[];
  viewport?: { x: number; y: number; zoom: number };
}

export interface Workstream {
  id: string;
  scope_id: string;
  slug: string;
  title: string;
  status: string;
  goal: string;
  current_state: string;
  cautions?: string[];
  decisions?: string[];
  blockers?: string[];
  open_questions?: string[];
  next_steps?: string[];
  touched_files?: string[];
  provenance?: Record<string, unknown>;
  parent_workstream_id?: string | null;
  parent_todo_id?: string | null;
  depends_on?: string[];
  linked_asset_uris?: string[];
  pinned?: boolean;
  repo_refs: string[];
  canvas_layout: CanvasLayout;
  revision: string;
  created_at: string;
  updated_at: string;
}

export type WorkstreamDagReadiness = 'done' | 'running' | 'ready' | 'waiting';

export interface WorkstreamParentRef {
  id: string;
  slug: string;
  title: string;
  status: string;
  goal: string;
  updated_at: string;
}

export interface WorkstreamUpstreamDep {
  id: string;
  slug: string;
  title: string;
  status: string;
  readiness: WorkstreamDagReadiness;
  decisions: string[];
  current_state_preview: string;
  updated_at: string;
}

export interface WorkstreamDownstreamDep {
  id: string;
  slug: string;
  title: string;
  status: string;
  readiness: WorkstreamDagReadiness;
  waiting_on_slugs: string[];
  updated_at: string;
}

export interface WorkstreamDagNode {
  id: string;
  slug: string;
  title: string;
  status: string;
  readiness: WorkstreamDagReadiness;
  wave: number;
  goal: string;
  parent_todo_id?: string | null;
  depends_on: string[];
  depends_on_slugs: string[];
  waiting_on: string[];
  waiting_on_slugs: string[];
  upstream_incomplete: boolean;
  blockers: string[];
  open_todos_count: number;
  done_todos_count: number;
  blocked_todos_count: number;
  latest_milestone: string;
  updated_at: string;
  revision: string;
}

export interface WorkstreamDagEdge {
  from_id: string;
  from_slug: string;
  to_id: string;
  to_slug: string;
  satisfied: boolean;
}

export interface WorkstreamSubDag {
  master_id: string;
  master_slug: string;
  master_title: string;
  waves: string[][];
  nodes: WorkstreamDagNode[];
  edges: WorkstreamDagEdge[];
  ready_to_launch: string[];
  counts: {
    total: number;
    done: number;
    running: number;
    ready: number;
    waiting: number;
  };
}

export interface PendingCorrectionBrief {
  id: string;
  learning_type: string;
  summary: string;
  timestamp: string;
}

export interface StructuredArtifactVersion {
  version: string;
  sql_table?: string;
  row_count?: number;
  byte_size?: number;
  note?: string;
  created_at?: string;
}

export interface WorkstreamStructuredArtifact {
  asset_id: string;
  uri: string;
  shorthand: string;
  name: string;
  title: string;
  description: string;
  kind: 'structured_dataset' | 'ledger_table' | 'structured_json' | string;
  version: string;
  sql_table: string;
  row_count: number;
  byte_size: number;
  columns: string[];
  pk_columns: string[];
  versions: StructuredArtifactVersion[];
  derived_from: string[];
  scope_id: string;
  updated_at: string;
}

export interface ArtifactHeadPreview {
  status: string;
  uri: string;
  version: string;
  kind?: string;
  sql_table?: string | null;
  columns?: string[];
  rows?: Record<string, unknown>[];
  row_count?: number;
  total_rows?: number;
  truncated?: boolean;
  value?: unknown;
}

export type WorkstreamAssetRelation = 'linked' | 'workstream_data' | 'view_input' | 'upstream';

export interface WorkstreamLinkedAsset {
  asset: AssetRecord;
  health: AssetHealth;
  relations: WorkstreamAssetRelation[];
  explicit: boolean;
  sql_table?: string | null;
}

export interface WorkstreamRefMeta {
  id: string;
  workstream_id: string;
  name: string;
  description: string;
  kind: string;
  content_bytes: number;
  created_at: string;
  updated_at: string;
}

export interface WorkstreamRef extends WorkstreamRefMeta {
  content_md: string;
  metadata?: Record<string, unknown>;
}

export interface TodoAttachment {
  blob_file: string;
  filename: string;
  mime_type: string;
  byte_size: number;
  local_path?: string;
}

export interface Todo {
  id: string;
  scope_id: string;
  workstream_id: string | null;
  title: string;
  description: string;
  status: 'inbox' | 'next' | 'in_progress' | 'blocked' | 'done' | 'cancelled' | string;
  priority: number;
  due_at: string | null;
  source: string;
  blocker_reason: string;
  tags: string[];
  attachments?: TodoAttachment[];
  revision: string;
  created_at: string;
  updated_at: string;
}

export interface MemoryEdge {
  src_id: string;
  kind: string;
  dst_id: string;
}

export interface MemoryConflictBranch {
  op_id: string;
  replica_id: string;
  hlc_sort: string;
  base_op_id: string;
  description: string;
  body: string;
  updated_at: string;
}

export interface GoverningRouterBrief {
  key: string;
  title: string;
  description: string;
}

export interface MemoryRecord {
  id: string;
  scope_id: string;
  key: string;
  name: string;
  title: string;
  layer: string;
  status: string;
  is_init: boolean;
  freshness_profile: string;
  description: string;
  body: string;
  pattern_key: string;
  component: string;
  kind: string;
  stage: string;
  actionability: string;
  recurrence_count: number;
  last_updated_at: string;
  last_confirmed_at: string | null;
  verification_status: string;
  provenance: Record<string, unknown>;
  revision: string;
  aliases: string[];
  tags: string[];
  related_files: string[];
  related_symbols: string[];
  source_learning_ids: string[];
  edges: MemoryEdge[];
  conflict_branches?: MemoryConflictBranch[];
}

export interface GraphOverviewNode {
  id: string;
  key: string;
  title: string;
  domain: string;
  layer: string;
  status: string;
  is_init: boolean;
  reachable_from_init?: boolean;
  freshness_profile: string;
  description: string;
  pattern_key: string;
  last_updated_at: string;
  load_next_count: number;
  related_count: number;
  degree: number;
  linked_assets_count: number;
  linked_skills_count: number;
  aliases: string[];
  superseded_by?: string[];
  folded_cold_count?: number;
  activation_score?: number;
  citation_days?: number;
  last_touched_at?: string;
}

export interface GraphOverviewEdge {
  src: string;
  dst: string;
  kind: 'load_next' | 'related' | 'supersedes';
}

export interface GraphOverviewResponse {
  init_keys: string[];
  domain_counts: Record<string, number>;
  unreachable_count?: number;
  unreachable_keys?: string[];
  nodes: GraphOverviewNode[];
  edges: GraphOverviewEdge[];
}

export interface FreshnessAssessment {
  profile: string;
  window: string;
  age_hours: number | null;
  freshness: 'fresh' | 'contextual' | 'stale' | string;
  use_posture: 'normal' | 'skeptical' | string;
  guidance: string;
}

export interface NavigateNodeView {
  id: string;
  key: string;
  title: string;
  layer: string;
  status: string;
  is_init: boolean;
  depth: number;
  freshness: FreshnessAssessment;
  description: string;
  pattern_key: string;
  governing_routers?: GoverningRouterBrief[];
  load_next: string[];
  reverse_load_next: string[];
  related: string[];
  linked_assets: string[];
  linked_skills: string[];
  aliases: string[];
  superseded_by?: string[];
  folded_cold_count?: number;
  activation_score?: number;
  citation_days?: number;
  last_touched_at?: string;
}

export interface NavigateResponse {
  trace_id: string;
  mode: string;
  depth: number;
  missing_start_ids: string[];
  nodes: NavigateNodeView[];
  folded_cold_count?: number;
  next_hint: string;
}

export interface LocateHit {
  id: string;
  key: string;
  title: string;
  layer: string;
  status: string;
  score: number;
  match_reasons: string[];
  freshness: FreshnessAssessment;
  description: string;
  pattern_key: string;
  governing_routers?: GoverningRouterBrief[];
  superseded_by?: string[];
  parents: string[];
  load_next: string[];
  linked_assets: string[];
  linked_skills: string[];
  activation_score?: number;
  citation_days?: number;
  last_touched_at?: string;
}

export interface LocateDiagnostics {
  parsed_terms: string[];
  term_doc_freq: Record<string, number>;
  fallback_used: boolean;
  hint: string;
}

export interface CrossEntityHit {
  entity_type: 'workstream' | 'workstream_ref' | 'learning' | string;
  id: string;
  title: string;
  subtitle: string;
  workstream_slug: string;
  workstream_id: string;
  snippet: string;
  score: number;
  timestamp: string;
}

export interface LocateResponse {
  trace_id: string;
  hits: LocateHit[];
  related_evidence?: CrossEntityHit[];
  diagnostics: LocateDiagnostics;
}

export interface ReflectionProposal {
  id: string;
  scope_id: string;
  kind: string;
  status: string;
  title: string;
  rationale: string;
  target_memory_key: string;
  payload: Record<string, unknown>;
  source_trace_ids: string[];
  source_learning_ids: string[];
  source_turn_refs?: string[];
  dream_run_id?: string | null;
  created_at: string;
  resolved_at: string | null;
}

export interface CompactToolCall {
  name: string;
  target: string;
}

export interface TranscriptSessionSummary {
  session_id: string;
  scope_id: string;
  host: string;
  cwd: string;
  repo_root: string;
  workstream_id: string | null;
  turn_count: number;
  user_turn_count: number;
  signal_count: number;
  dreamed_up_to_turn: number;
  first_ts: string;
  last_ts: string;
  purged: boolean;
}

export interface TranscriptPurgeResult {
  ok: boolean;
  session_id: string;
  removed_blobs: number;
  removed_remote_blobs: number;
  retained_other_destinations: number;
  unresolved_remote_blobs: number;
}

export interface TranscriptTurn {
  turn_id: string;
  session_id: string;
  workstream_id: string | null;
  host: string;
  turn_index: number;
  source_seq: number;
  role: string;
  phase: string;
  timestamp: string;
  content: string;
  tool_calls: CompactToolCall[];
  signal_tags: string[];
  redacted: boolean;
  char_len: number;
}

export interface DreamRun {
  run_id: string;
  scope_id: string;
  mode: string;
  status: string;
  executor: string;
  lease_expires_at: string;
  sessions_covered: string[];
  turns_scanned: number;
  proposals_created: number;
  notes: string;
  started_at: string;
  completed_at: string | null;
}

export interface DreamStatusResponse {
  undreamed_sessions: number;
  remote_unhydrated_sessions?: number;
  undreamed_turns: number;
  undreamed_signal_turns: number;
  recommended: boolean;
  recommendation_reason: string;
  active_lease: DreamRun | null;
  last_completed_run: DreamRun | null;
  recent_runs: DreamRun[];
}

export interface LearningRecord {
  id: string;
  scope_id: string;
  external_dl_id: string | null;
  timestamp: string;
  source_workstream_id: string | null;
  source_slug: string;
  source_sections: string;
  learning_type: string;
  pattern_key: string;
  summary: string;
  details: string;
  why_reusable: string;
  suggested_targets: string[];
  related_files: string[];
  see_also: string;
  status: string;
  promoted_memory_ids: string[];
}

export interface EvalCaseRecord {
  id: string;
  scope_id: string;
  case_id: string;
  suite: string;
  case_type: string;
  status: string;
  description: string;
  question: string;
  active_answer_id: string;
  current_answer: Record<string, unknown>;
  answer_history: unknown[];
  evidence: Record<string, unknown>;
  diagnostics: Record<string, unknown>;
  tags: string[];
  updated_at: string;
}

export interface RecallTraceRecord {
  trace_id: string;
  session_id: string | null;
  question: string;
  steps: Record<string, unknown>[];
  outcome: string;
  notes: string;
  missing_target: string;
  created_at: string;
  updated_at: string;
}

export interface AssetDescriptor {
  granularity: 'collection' | 'artifact' | string;
  catalog_status: 'auto_indexed' | 'described' | string;
  when_to_use: string;
  not_for: string;
  aliases: string[];
  entities: string[];
  access_recipe: string;
  coverage: string;
  virtual_path?: string;
}

export interface AssetHealth {
  status: 'ready' | 'modified' | 'missing' | 'other_device' | 'cloud_ready' | 'credentials_required' | string;
  detail: string;
  source_device: string;
}

export interface AssetCandidateRecord {
  path: string;
  kind_hint: string;
  ext: string;
  byte_size: number;
  first_seen_at: string;
  last_seen_at: string;
  seen_count: number;
  session_id: string;
  cwd: string;
  suggested_virtual_path: string;
  status: string;
}

export interface AssetObjectEntry {
  path: string;
  is_dir: boolean;
  byte_size: number;
  etag: string;
}

export interface VirtualTreeNode {
  name: string;
  path: string;
  asset_count: number;
  described_count: number;
  children: VirtualTreeNode[];
  assets: AssetRecord[];
}

export interface AssetRecord {
  id: string;
  scope_id: string;
  uri: string;
  title: string;
  description: string;
  kind: string;
  storage_mode: string;
  source_url: string;
  mount_name: string;
  remote_prefix: string;
  local_blob_sha256: string;
  mime_type: string;
  byte_size: number;
  object_count: number;
  etag: string;
  schema: unknown;
  descriptor: AssetDescriptor;
  current_version: string;
  tags: string[];
  derived_from: string[];
  provenance: Record<string, unknown>;
  verification_status: string;
  revision: string;
  created_at: string;
  updated_at: string;
}

export interface TableInfo {
  name: string;
  columns: { name: string; col_type: string }[];
  row_count: number;
}

export interface RecipeRecord {
  id: string;
  uri: string;
  title: string;
  description: string;
  tier: string;
  version: number;
  body: string;
  input_assets: string[];
  output_asset: string;
  verification_status: string;
  updated_at: string;
}

export interface SqlQueryResult {
  columns: string[];
  rows: Record<string, unknown>[];
  row_count: number;
  truncated: boolean;
  engine?: string;
  bound_tables?: string[];
}

export interface CatalogTableInfo {
  table_name: string;
  title: string;
  format: string;
  source_kind: string;
  asset_id: string | null;
  asset_uri: string | null;
  source_url: string;
  sample_sql: string;
}

export interface AssertionCheckResult {
  rule_type: string;
  passed: boolean;
  detail: string;
  observed: unknown;
}

export interface AssertionSuiteResult {
  passed: boolean;
  total: number;
  passed_count: number;
  failed_count: number;
  checks: AssertionCheckResult[];
}

export interface MaterializeReport {
  ok: boolean;
  asset_id: string;
  asset_uri: string;
  storage_location: string;
  row_count: number;
  byte_size: number;
  blake3_hash: string;
  columns: string[];
  verification_status: string;
  assertions: AssertionSuiteResult;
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

export interface EvalCaseRunResult {
  case_id: string;
  scope_id: string;
  verdict: 'pass' | 'warn' | 'fail' | string;
  trace_id: string;
  recalled_keys: string[];
  matched_source_memories: string[];
  missing_source_memories: string[];
  matched_required_facts: string[];
  missing_required_facts: string[];
  triggered_forbidden_facts: string[];
  duration_ms: number;
}

export interface EvalLatestRun {
  run_id: string;
  case_id: string;
  scope_id: string;
  verdict: 'pass' | 'warn' | 'fail' | string;
  trace_id: string;
  summary: Partial<EvalCaseRunResult>;
  ran_at: string;
}

export interface EvalSuiteRunReport {
  total: number;
  passed: number;
  warned: number;
  failed: number;
  skipped_reason?: string;
  results: EvalCaseRunResult[];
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

export interface DailyNote {
  date: string;
  scope_id: string;
  headline: string;
  summary: string;
  user_notes: string;
  highlights: string[];
  tags: string[];
  revision: string;
  updated_at: string;
}

export interface DailyEventItem {
  id: string;
  source_type:
    | 'timeline'
    | 'workstream'
    | 'workstream_ref'
    | 'todo'
    | 'learning'
    | 'memory'
    | 'asset'
    | 'session'
    | string;
  kind: string;
  timestamp: string;
  local_date: string;
  local_time: string;
  title: string;
  summary: string;
  entity_ref: string;
  workstream_id: string | null;
  workstream_slug: string;
  scope_id: string;
  status: string;
  is_imported: boolean;
  meta?: Record<string, unknown>;
}

export interface DailyWorkstreamGroup {
  workstream_id: string;
  workstream_slug: string;
  workstream_title: string;
  scope_id: string;
  item_count: number;
  items: DailyEventItem[];
}

export interface DailySessionSummary {
  session_id: string;
  host: string;
  scope_id: string;
  cwd: string;
  repo_root: string;
  workstream_id: string | null;
  workstream_slug: string;
  turn_count: number;
  session_turn_count?: number;
  user_turn_count: number;
  signal_count: number;
  total_chars?: number;
  deep_discussion?: boolean;
  first_turn_index?: number;
  last_turn_index?: number;
  first_ts: string;
  last_ts: string;
  local_time: string;
  preview: string;
  latest_preview?: string;
}

export interface DailyDaySummary {
  date: string;
  weekday: string;
  headline: string;
  has_note: boolean;
  total_events: number;
  imported_events: number;
  session_count: number;
  counts: Record<string, number>;
  workstreams: string[];
}

export interface DailyListResponse {
  from_date: string;
  to_date: string;
  tz_offset_minutes: number;
  days: DailyDaySummary[];
}

export interface DailyDetailResponse {
  from_date: string;
  to_date: string;
  weekday: string;
  tz_offset_minutes: number;
  note: DailyNote | null;
  total_events: number;
  imported_events_hidden: number;
  counts: Record<string, number>;
  workstream_groups: DailyWorkstreamGroup[];
  unassigned_items: DailyEventItem[];
  sessions: DailySessionSummary[];
  items: DailyEventItem[];
}

export interface SyncLocalTranscriptsReport {
  ok: boolean;
  brain_dir: string;
  scanned: number;
  ingested_sessions: number;
  new_turns: number;
  skipped: number;
  errors: string[];
}

export interface SkillLinkedMemory {
  key: string;
  title: string;
  description: string;
}

export interface SkillSummary {
  skill_id: string;
  uri: string;
  slug: string;
  title: string;
  description: string;
  status?: string;
  deprecation_reason?: string | null;
  disabled_reason?: string | null;
  replaced_by?: string | null;
  version: string;
  file_count: number;
  total_bytes: number;
  inline_portable: boolean;
  materialized: boolean;
  local_dir: string | null;
  when_to_use: string;
  access_recipe: string;
  scope_id: string;
  linked_memories: SkillLinkedMemory[];
  updated_at: string;
}

export interface SkillInspectResponse {
  status: string;
  skill_id: string;
  slug: string;
  uri: string;
  title: string;
  description: string;
  lifecycle_status?: string;
  deprecation_reason?: string | null;
  disabled_reason?: string | null;
  replaced_by?: string | null;
  version: string;
  inline_portable: boolean;
  materialized: boolean;
  local_dir: string | null;
  files: string[];
  file_sizes: Record<string, number>;
  selected_file: string;
  content: string;
  descriptor: AssetDescriptor;
  scope_id: string;
  updated_at: string;
  linked_memories: SkillLinkedMemory[];
}

export interface SkillMaterializeResponse {
  status: string;
  skill_id: string;
  slug: string;
  uri: string;
  version: string;
  local_dir: string;
  local_path: string;
  entry_path: string;
  cache_hit: boolean;
  bundle_blake3: string;
  files: string[];
  linked_memories: SkillLinkedMemory[];
  next_hint: string;
}

export type ViewTone = 'slate' | 'indigo' | 'emerald' | 'amber' | 'rose';

export interface ViewSummary {
  id: string;
  uri: string;
  shorthand: string;
  name: string;
  title: string;
  description: string;
  category?: string | null;
  effective_category?: string;
  mount: 'nav' | 'ws';
  version: number;
  verification_status: string;
  health_status: string;
  fingerprint: string;
  last_run_at: string | null;
  last_run_status: string;
  input_assets: string[];
  workstream_id?: string | null;
  workstream_slug?: string | null;
  scope_id: string;
  revision: string;
  updated_at: string;
}

export interface EvaluatedAssertion {
  id: string;
  label?: string;
  description?: string;
  severity: 'error' | 'warn';
  target: string;
  rule_type: string;
  passed: boolean;
  detail: string;
  observed: unknown;
}

export interface EvaluatedKpi {
  label: string;
  value: unknown;
  format?: string;
  tone?: ViewTone;
}

export interface QuerySnapshot {
  columns: string[];
  rows: Record<string, unknown>[];
  total_rows: number;
  row_count: number;
  truncated: boolean;
  assertions: EvaluatedAssertion[];
  passed: boolean;
  error_failures: number;
  warn_failures: number;
}

export interface TableFilterSpec {
  column: string;
  kind: 'pills' | 'select' | 'search';
  label?: string;
  also_columns?: string[];
}

export interface ToneRuleSpec {
  lt?: number;
  tone?: ViewTone;
  gt?: number;
  tone_hi?: ViewTone;
}

export interface BadgeEntrySpec {
  label: string;
  tone: ViewTone;
}

export interface TableColumnSpec {
  key: string;
  label: string;
  format?: string;
  align?: 'left' | 'right' | 'center';
  tone_rule?: ToneRuleSpec;
  badge_map?: Record<string, BadgeEntrySpec>;
}

export type ChartLineStyle = 'solid' | 'dashed' | 'dotted';
export type ChartKind = 'bar' | 'hbar' | 'line' | 'area' | 'kpi' | 'composed';
export type ChartLayerKind = 'bar' | 'line' | 'area' | 'ohlc';

export interface ChartLayerSpec {
  kind: ChartLayerKind;
  label?: string;
  y_field?: string;
  open_field?: string;
  high_field?: string;
  low_field?: string;
  close_field?: string;
  tone?: ViewTone;
  up_tone?: ViewTone;
  down_tone?: ViewTone;
  tone_column?: string;
  tone_rule?: ToneRuleSpec;
  color_by_sign?: boolean;
  style?: ChartLineStyle;
  callout_column?: string;
}

export interface ChartRefLineSpec {
  value: number;
  label?: string;
  tone?: ViewTone;
  style?: ChartLineStyle;
}

export interface ChartRefLinesQuerySpec {
  query: string;
  value_field: string;
  label_field?: string;
  tone_field?: string;
  style_field?: string;
}

export interface ChartRegionSpec {
  x_start?: string;
  x_end?: string;
  y_min: number;
  y_max: number;
  label?: string;
  tone?: ViewTone;
}

export interface ChartRegionsQuerySpec {
  query: string;
  x_start_field?: string;
  x_end_field?: string;
  y_min_field: string;
  y_max_field: string;
  label_field?: string;
  tone_field?: string;
}

export interface ChartSubPaneSpec {
  title?: string;
  layers: ChartLayerSpec[];
  ref_lines?: ChartRefLineSpec[];
}

export interface ChartMarginalYSpec {
  query: string;
  title?: string;
  y_low_field: string;
  y_high_field: string;
  value_field: string;
  tone_field?: string;
  caption_field?: string;
}

export type ViewBlockSpec =
  | {
      type: 'assertion_banner';
      id: string;
      query: string;
      title?: string;
      span?: 1 | 2;
    }
  | {
      type: 'kpi_strip';
      id: string;
      query: string;
      span?: 1 | 2;
      items: {
        label: string;
        agg: string;
        column?: string;
        eq?: unknown;
        format?: string;
        tone?: ViewTone;
      }[];
    }
  | {
      type: 'data_table';
      id: string;
      query: string;
      title?: string;
      span?: 1 | 2;
      row_key: string[];
      default_sort?: { column: string; dir: 'asc' | 'desc' };
      default_collapsed?: boolean;
      filters?: TableFilterSpec[];
      columns: TableColumnSpec[];
    }
  | {
      type: 'chart';
      id: string;
      query: string;
      title?: string;
      span?: 1 | 2;
      chart_type: ChartKind;
      x_field: string;
      y_field?: string;
      tone?: ViewTone;
      tone_column?: string;
      tone_rule?: ToneRuleSpec;
      color_by_sign?: boolean;
      group_by?: string;
      group_label_column?: string;
      subtitle_column?: string;
      layers?: ChartLayerSpec[];
      ref_lines?: ChartRefLineSpec[];
      ref_lines_query?: ChartRefLinesQuerySpec;
      regions?: ChartRegionSpec[];
      regions_query?: ChartRegionsQuerySpec;
      sub_pane?: ChartSubPaneSpec;
      marginal_y?: ChartMarginalYSpec;
    };

export interface DetailDrawerSpec {
  query: string;
  title_column: string;
  subtitle_column?: string;
  ref_link?: {
    workstream_column: string;
    ref_id_column: string;
  };
  memory_key_column?: string;
  actions?: {
    when?: { column: string; eq: unknown };
    kind: string;
    label: string;
    template: string;
  }[];
}

export interface ViewSpec {
  schema_v: number;
  title?: string;
  description?: string;
  category?: string;
  mount: 'nav' | 'ws';
  inputs: Record<string, string>;
  blocks: ViewBlockSpec[];
  detail_drawer?: DetailDrawerSpec;
}

export interface ViewSnapshot {
  uri: string;
  title: string;
  description: string;
  version: number;
  revision: string;
  fingerprint: string;
  passed: boolean;
  error_failures: number;
  warn_failures: number;
  input_versions: Record<string, string>;
  spec: ViewSpec;
  queries: Record<string, QuerySnapshot>;
  block_kpis: Record<string, EvaluatedKpi[]>;
  updated_at?: string;
  generated_at: string;
}
