import type { AssetRecord, RecipeRecord } from '../../types';

export function makeAsset(overrides: Partial<AssetRecord> = {}): AssetRecord {
  return {
    id: 'asset_1',
    scope_id: 'scope_default',
    uri: 'asset://local/demo',
    title: 'Demo Asset',
    description: 'Asset description',
    kind: 'raw_blob',
    storage_mode: 'external_ref',
    source_url: 's3://bucket/demo.txt',
    mount_name: 's3-main',
    remote_prefix: 'bucket/demo.txt',
    local_blob_sha256: '',
    mime_type: 'text/plain',
    byte_size: 2048,
    object_count: 1,
    etag: 'etag-1',
    schema: null,
    descriptor: {
      granularity: 'artifact',
      catalog_status: 'auto_indexed',
      when_to_use: '',
      not_for: '',
      aliases: [],
      entities: [],
      access_recipe: '',
      coverage: '',
    },
    current_version: 'v1',
    tags: [],
    derived_from: [],
    provenance: {},
    verification_status: 'verified',
    revision: 'rev-1',
    created_at: '2026-01-16T00:00:00Z',
    updated_at: '2026-01-16T12:00:00Z',
    ...overrides,
  };
}

export function makeRecipe(overrides: Partial<RecipeRecord> = {}): RecipeRecord {
  return {
    id: 'rec_1',
    uri: 'recipe://local/top-services',
    title: 'Top Services',
    description: 'Highest latency services',
    tier: 'sql_view',
    version: 1,
    body: 'SELECT service, p99_ms FROM latency_daily ORDER BY p99_ms DESC LIMIT 10',
    input_assets: [],
    output_asset: '',
    verification_status: 'verified',
    updated_at: '2026-01-16T12:00:00Z',
    ...overrides,
  };
}
