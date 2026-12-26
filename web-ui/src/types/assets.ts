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
  revision?: string;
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
