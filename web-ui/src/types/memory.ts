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
  pending_remote_rechecks?: number;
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
