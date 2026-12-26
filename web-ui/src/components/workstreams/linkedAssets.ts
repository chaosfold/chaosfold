import type {
  AssetRecord,
  WorkstreamAssetRelation,
  WorkstreamLinkedAsset,
} from '../../types';

export const RELATION_META: Record<WorkstreamAssetRelation, { label: string; cls: string }> = {
  linked: {
    label: 'Linked',
    cls: 'border-indigo-500/30 bg-indigo-500/10 text-indigo-700 dark:text-indigo-300',
  },
  workstream_data: {
    label: 'WS Data',
    cls: 'border-teal-500/30 bg-teal-500/10 text-teal-700 dark:text-teal-300',
  },
  view_input: {
    label: 'View Input',
    cls: 'border-violet-500/30 bg-violet-500/10 text-violet-700 dark:text-violet-300',
  },
  upstream: {
    label: 'Upstream',
    cls: 'border-amber-500/30 bg-amber-500/10 text-amber-800 dark:text-amber-300',
  },
};

export const RELATION_FILTERS: { id: 'all' | WorkstreamAssetRelation; label: string }[] = [
  { id: 'all', label: 'All' },
  { id: 'linked', label: 'Linked' },
  { id: 'workstream_data', label: 'WS Data' },
  { id: 'view_input', label: 'View Input' },
  { id: 'upstream', label: 'Upstream' },
];

export interface TablePreviewPayload {
  format: string;
  total_rows: number;
  columns: string[];
  rows: Record<string, unknown>[];
  truncated: boolean;
}

export interface BinaryPreviewPayload {
  mime_type: string;
  byte_size: number;
}

export function isCollectionAsset(asset: AssetRecord): boolean {
  return (
    asset.kind === 'external_prefix' ||
    asset.source_url.endsWith('/') ||
    asset.remote_prefix.endsWith('/')
  );
}

export function parseAssetTablePreview(text: string): TablePreviewPayload | null {
  try {
    const p = JSON.parse(text) as Record<string, unknown>;
    if (p && p.preview_kind === 'table' && Array.isArray(p.columns) && Array.isArray(p.rows)) {
      return {
        format: typeof p.format === 'string' ? p.format : 'table',
        total_rows: typeof p.total_rows === 'number' ? p.total_rows : p.rows.length,
        columns: p.columns as string[],
        rows: p.rows as Record<string, unknown>[],
        truncated: Boolean(p.truncated),
      };
    }
    return null;
  } catch {
    return null;
  }
}

export function parseAssetBinaryPreview(text: string): BinaryPreviewPayload | null {
  try {
    const p = JSON.parse(text) as Record<string, unknown>;
    if (p && p.preview_kind === 'binary') {
      return {
        mime_type: typeof p.mime_type === 'string' ? p.mime_type : 'application/octet-stream',
        byte_size: typeof p.byte_size === 'number' ? p.byte_size : 0,
      };
    }
    return null;
  } catch {
    return null;
  }
}

export function healthDotClass(status: string): string {
  if (status === 'ready') return 'bg-emerald-500';
  if (status === 'cloud_ready') return 'bg-sky-500';
  return 'bg-amber-500';
}

export function filterLinkedAssets(
  linkedAssets: WorkstreamLinkedAsset[],
  search: string,
  relationFilter: 'all' | WorkstreamAssetRelation
): WorkstreamLinkedAsset[] {
  const needle = search.trim().toLowerCase();
  return linkedAssets.filter((item) => {
    if (relationFilter !== 'all' && !item.relations.includes(relationFilter)) {
      return false;
    }
    if (!needle) return true;
    const hay = `${item.asset.title} ${item.asset.uri} ${item.asset.description} ${item.asset.descriptor.virtual_path ?? ''}`.toLowerCase();
    return hay.includes(needle);
  });
}

export function filterPickerCandidates(
  catalogAssets: AssetRecord[],
  explicitUris: Set<string>,
  pickerQuery: string
): AssetRecord[] {
  const needle = pickerQuery.trim().toLowerCase();
  return catalogAssets.filter((a) => {
    if (explicitUris.has(a.uri)) return false;
    if (!needle) return true;
    return `${a.title} ${a.uri} ${a.descriptor.virtual_path ?? ''}`.toLowerCase().includes(needle);
  });
}
