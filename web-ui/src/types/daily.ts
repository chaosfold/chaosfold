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
  demo_mode?: boolean;
  brain_dir?: string;
  codex_sessions_dir?: string;
  claude_projects_dir?: string;
  cursor_projects_dir?: string;
  scanned: number;
  ingested_sessions: number;
  new_turns: number;
  skipped: number;
  deferred_remote_sessions?: number;
  deferred_unattributed_sessions?: number;
  errors: string[];
}
