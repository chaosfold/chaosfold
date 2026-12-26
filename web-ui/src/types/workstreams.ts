import type { AssetHealth, AssetRecord } from './assets';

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

export interface SwimlaneSpan {
  id: string;
  stage: string;
  status: string;
  started_at: string;
  ended_at: string;
  started_ms: number;
  ended_ms: number;
  wall_ms: number;
  active_ms: number;
  blocked_ms: number;
  ongoing: boolean;
  event_count: number;
}

export interface SwimlaneActivitySegment {
  started_at: string;
  ended_at: string;
  started_ms: number;
  ended_ms: number;
  duration_ms: number;
  source: string;
}

export interface SwimlaneLane {
  id: string;
  lane_kind: 'workstream' | 'child_workstream' | 'todo' | string;
  label: string;
  slug?: string | null;
  status: string;
  wall_ms: number;
  active_ms: number;
  blocked_ms: number;
  spans: SwimlaneSpan[];
  activity_segments: SwimlaneActivitySegment[];
}

export interface SwimlaneStageTotal {
  stage: string;
  status: string;
  wall_ms: number;
  active_ms: number;
  blocked_ms: number;
  span_count: number;
  share_of_wall: number;
}

export interface SwimlaneMarker {
  id: string;
  timestamp: string;
  timestamp_ms: number;
  kind: string;
  stage?: string | null;
  summary: string;
  lane_id: string;
}

export interface SwimlaneSummary {
  total_wall_ms: number;
  total_active_ms: number;
  total_blocked_ms: number;
  efficiency_ratio: number;
  stage_count: number;
  session_count: number;
  transition_count: number;
  active_source: string;
  has_explicit_transitions: boolean;
  truncated_todo_count: number;
}

export interface WorkstreamSwimlane {
  workstream_id: string;
  workstream_slug: string;
  window_start: string;
  window_end: string;
  window_start_ms: number;
  window_end_ms: number;
  summary: SwimlaneSummary;
  stage_totals: SwimlaneStageTotal[];
  lanes: SwimlaneLane[];
  markers: SwimlaneMarker[];
}
