import type { AssetRecord, RecipeRecord, VirtualTreeNode } from '../../types';

export type GroupByMode = 'tree' | 'kind' | 'tag' | 'status';
export type CatalogLens = 'inspector' | 'gallery' | 'lineage';

export function isSqlStudioRecipe(recipe: RecipeRecord): boolean {
  return recipe.tier !== 'view_v1' && !recipe.uri.startsWith('view://');
}

export interface LinkedMemorySummary {
  key: string;
  title: string;
  description: string;
}

export interface ContentPreviewState {
  text: string;
  contentType: string;
  subpath?: string;
}

export interface ParsedTablePreview {
  format: string;
  total_rows: number;
  columns: string[];
  rows: Record<string, unknown>[];
  truncated: boolean;
}

export interface ParsedBinaryPreview {
  mime_type: string;
  byte_size: number;
}

export function csvList(raw: string): string[] {
  return raw
    .split(',')
    .map((s) => s.trim())
    .filter(Boolean);
}

export function normalizeVirtualPath(raw?: string): string {
  if (!raw) return '';
  return raw
    .split(/[/\\]/)
    .map((s) => s.trim())
    .filter((s) => s.length > 0 && s !== '.' && s !== '..')
    .join('/');
}

export function parseTablePreview(text: string): ParsedTablePreview | null {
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

export function parseBinaryPreview(text: string): ParsedBinaryPreview | null {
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

function meaningfulLocalParent(rawPath: string): string {
  const parts = rawPath
    .trim()
    .replace(/\/+$/, '')
    .split(/[/\\]/)
    .filter(Boolean);
  if (parts.length >= 2 && (parts[0] === 'Users' || parts[0] === 'home')) {
    parts.splice(0, 2);
  }
  if (parts.length >= 2 && parts[parts.length - 1].includes('.')) {
    parts.pop();
  }
  return parts.slice(-2).join('/');
}

export function effectiveVirtualPath(asset: AssetRecord): string {
  const explicit = normalizeVirtualPath(asset.descriptor.virtual_path);
  if (explicit) return explicit;

  if (asset.kind === 'skill') {
    const ns = asset.uri.replace(/^skill:\/\//, '').split('/').filter(Boolean)[0];
    return ns ? `Skills/${ns}` : 'Skills';
  }
  if (asset.kind === 'sqlite_table') {
    return 'Crystallized Tables';
  }
  if (asset.tags[0]) {
    return normalizeVirtualPath(`Tagged/${asset.tags[0]}`);
  }
  if (asset.descriptor.entities[0]) {
    return normalizeVirtualPath(`Entities/${asset.descriptor.entities[0]}`);
  }
  const lowerSrc = asset.source_url.toLowerCase();
  if (lowerSrc.startsWith('s3://') || lowerSrc.includes('.s3.')) {
    const top = asset.remote_prefix.split('/').filter(Boolean)[0];
    return top ? `Cloud S3/${top}` : 'Cloud S3';
  }
  if (asset.mount_name === 'local_fs' || Boolean(asset.remote_prefix)) {
    const raw = asset.remote_prefix || asset.source_url.replace(/^file:\/\//, '');
    const parent = meaningfulLocalParent(raw);
    return parent ? `Uncategorized/Local/${parent}` : 'Uncategorized/Local';
  }
  return 'Uncategorized';
}

interface TreeBuilder {
  children: Map<string, TreeBuilder>;
  assets: AssetRecord[];
}

export function buildSmartVirtualTree(assets: AssetRecord[]): {
  root: VirtualTreeNode;
  folders: string[];
} {
  const rootBuilder: TreeBuilder = { children: new Map(), assets: [] };
  for (const asset of assets) {
    const segs = effectiveVirtualPath(asset).split('/').filter(Boolean);
    let cur = rootBuilder;
    for (const seg of segs) {
      let next = cur.children.get(seg);
      if (!next) {
        next = { children: new Map(), assets: [] };
        cur.children.set(seg, next);
      }
      cur = next;
    }
    cur.assets.push(asset);
  }

  const folders: string[] = [];
  const finish = (builder: TreeBuilder, name: string, path: string): VirtualTreeNode => {
    if (path) folders.push(path);
    const sortedEntries = Array.from(builder.children.entries()).sort((a, b) =>
      a[0].localeCompare(b[0])
    );
    const children = sortedEntries.map(([childName, childBuilder]) =>
      finish(childBuilder, childName, path ? `${path}/${childName}` : childName)
    );
    const sortedAssets = [...builder.assets].sort((a, b) => a.title.localeCompare(b.title));
    const asset_count =
      sortedAssets.length + children.reduce((acc, ch) => acc + ch.asset_count, 0);
    const described_count =
      sortedAssets.filter((a) => a.descriptor.catalog_status === 'described').length +
      children.reduce((acc, ch) => acc + ch.described_count, 0);
    return {
      name,
      path,
      asset_count,
      described_count,
      children,
      assets: sortedAssets,
    };
  };

  return { root: finish(rootBuilder, '/', ''), folders };
}

export function findTreeNode(node: VirtualTreeNode, targetPath: string): VirtualTreeNode | null {
  if (node.path === targetPath) return node;
  for (const child of node.children) {
    const found = findTreeNode(child, targetPath);
    if (found) return found;
  }
  return null;
}

export function collectSubtreeAssets(node: VirtualTreeNode): AssetRecord[] {
  const out = [...node.assets];
  for (const child of node.children) {
    out.push(...collectSubtreeAssets(child));
  }
  return out;
}

export interface FlatAssetGroup {
  key: string;
  label: string;
  items: AssetRecord[];
}

export function groupAssetsFlat(
  assets: AssetRecord[],
  mode: Exclude<GroupByMode, 'tree'>
): FlatAssetGroup[] {
  const map = new Map<string, AssetRecord[]>();
  const add = (k: string, asset: AssetRecord) => {
    const list = map.get(k);
    if (list) list.push(asset);
    else map.set(k, [asset]);
  };
  for (const a of assets) {
    if (mode === 'kind') {
      add(a.kind, a);
    } else if (mode === 'tag') {
      const key = a.tags[0] || a.descriptor.entities[0] || 'untagged';
      add(key, a);
    } else {
      const label =
        a.descriptor.catalog_status === 'described'
          ? 'Described (Data Card Ready)'
          : 'Auto-Indexed (Needs Data Card)';
      add(label, a);
    }
  }
  return Array.from(map.entries())
    .sort((a, b) => a[0].localeCompare(b[0]))
    .map(([key, items]) => ({ key, label: key, items }));
}

export function resolveVisibleAssets(
  assets: AssetRecord[],
  activeGroupFilter: string | null,
  groupBy: GroupByMode,
  smartTreeRoot: VirtualTreeNode,
  flatGroups: FlatAssetGroup[]
): AssetRecord[] {
  if (!activeGroupFilter) return assets;
  if (groupBy === 'tree') {
    const node = findTreeNode(smartTreeRoot, activeGroupFilter);
    return node ? collectSubtreeAssets(node) : assets;
  }
  return flatGroups.find((g) => g.key === activeGroupFilter)?.items ?? assets;
}

export function healthBadgeStyle(status: string): { label: string; cls: string } {
  if (status === 'ready') {
    return { label: 'Local Ready', cls: 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300' };
  }
  if (status === 'cloud_ready') {
    return { label: 'Cloud Ready', cls: 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300' };
  }
  if (status === 'modified') {
    return { label: 'Modified', cls: 'bg-amber-500/15 text-amber-800 dark:text-amber-300' };
  }
  if (status === 'other_device') {
    return { label: 'Other Device', cls: 'bg-sky-500/15 text-sky-700 dark:text-sky-300' };
  }
  if (status === 'credentials_required') {
    return { label: 'Creds Needed', cls: 'bg-amber-500/15 text-amber-800 dark:text-amber-300' };
  }
  return { label: 'Missing', cls: 'bg-rose-500/15 text-rose-700 dark:text-rose-300' };
}

export function isDirectoryOrPrefixCollection(asset: AssetRecord): boolean {
  return (
    asset.mime_type === 'inode/directory' ||
    asset.kind === 'external_prefix' ||
    asset.source_url.endsWith('/')
  );
}

export function isBrowsableCollection(asset: AssetRecord): boolean {
  return isDirectoryOrPrefixCollection(asset) || asset.kind === 'parquet_dataset';
}

export function deterministicRecipeSlug(title: string): string {
  return title
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-|-$/g, '');
}

export function buildRecipeSlug(title: string): string {
  return deterministicRecipeSlug(title) || String(Date.now());
}

export function resolveStaticRecipeUri(
  editing: { uri: string } | null,
  title: string
): string | null {
  if (editing) return editing.uri;
  const slug = deterministicRecipeSlug(title.trim());
  return slug ? `recipe://local/${slug}` : null;
}

export function conflictUriMatchesCurrent(
  editingRecipe: { uri: string } | null,
  recipeTitle: string,
  conflictTargetUri: string | null,
  conflictOriginTitle: string | null
): boolean {
  if (!conflictTargetUri) return false;
  const currentStaticUri = resolveStaticRecipeUri(editingRecipe, recipeTitle);
  return currentStaticUri
    ? currentStaticUri === conflictTargetUri
    : !editingRecipe && recipeTitle.trim() === conflictOriginTitle;
}

export function resolveRecipeSaveTarget(args: {
  sql: string;
  recipeTitle: string;
  editingRecipe: { uri: string; revision: string } | null;
  conflictTargetUri: string | null;
  conflictOriginTitle: string | null;
  forceOverwrite: boolean;
  busy: boolean;
  resolveOverwriteRevision: () => string | null;
}): { trimmedTitle: string; targetUri: string; expectedRevision: string } | null {
  const trimmedTitle = args.recipeTitle.trim();
  if (!trimmedTitle || !args.sql.trim() || args.busy) return null;
  const matchesConflict = conflictUriMatchesCurrent(
    args.editingRecipe, args.recipeTitle, args.conflictTargetUri, args.conflictOriginTitle
  );
  if (args.forceOverwrite) {
    if (!matchesConflict) return null;
    const overwriteRev = args.resolveOverwriteRevision();
    if (!overwriteRev || !args.conflictTargetUri) return null;
    return { trimmedTitle, targetUri: args.conflictTargetUri, expectedRevision: overwriteRev };
  }
  if (matchesConflict) return null;
  const targetUri = args.editingRecipe
    ? args.editingRecipe.uri
    : `recipe://local/${buildRecipeSlug(trimmedTitle)}`;
  return { trimmedTitle, targetUri, expectedRevision: args.editingRecipe?.revision ?? '' };
}

export function extractConflictRecipe(body: unknown): RecipeRecord | null {
  if (!body || typeof body !== 'object' || !('current' in body)) return null;
  const current = (body as { current?: unknown }).current;
  if (!current || typeof current !== 'object' || !('recipe' in current)) return null;
  const rec = (current as { recipe?: unknown }).recipe;
  if (!rec || typeof rec !== 'object') return null;
  const r = rec as Record<string, unknown>;
  if (
    typeof r.uri !== 'string' ||
    typeof r.title !== 'string' ||
    typeof r.body !== 'string' ||
    typeof r.revision !== 'string' ||
    r.revision.trim().length === 0
  ) {
    return null;
  }
  return rec as RecipeRecord;
}

export function shouldResetUnboundTitleChange(
  editingRecipe: { uri: string; revision: string } | null,
  prevTitle: string,
  nextTitle: string,
  conflictTargetUri: string | null,
  conflictOriginTitle: string | null
): boolean {
  if (editingRecipe) return false;
  const prevUri = resolveStaticRecipeUri(null, prevTitle);
  const nextUri = resolveStaticRecipeUri(null, nextTitle);
  const leftConflict =
    Boolean(conflictTargetUri) &&
    !conflictUriMatchesCurrent(null, nextTitle, conflictTargetUri, conflictOriginTitle);
  return leftConflict || prevUri !== nextUri || (!prevUri && !nextUri && prevTitle.trim() !== nextTitle.trim());
}
