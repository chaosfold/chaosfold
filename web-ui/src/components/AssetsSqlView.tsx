import { APP_NAME, MIME_TYPES } from '../branding';
import { useEffect, useRef, useState } from 'react';
import {
  AlertTriangle,
  ArrowRight,
  ArrowUpRight,
  ChevronDown,
  ChevronRight,
  Clock,
  Cloud,
  Database,
  Edit3,
  FileCode,
  Folder,
  FolderOpen,
  GitBranch,
  Inbox,
  LayoutGrid,
  List,
  Play,
  Plus,
  RefreshCw,
  Save,
  Search,
  Sparkles,
  Table2,
  X,
} from 'lucide-react';
import { api, formatBytes, formatUpdatedMeta } from '../lib/api';
import type {
  AssetCandidateRecord,
  AssetHealth,
  AssetObjectEntry,
  AssetRecord,
  CatalogTableInfo,
  MaterializeReport,
  RecipeRecord,
  SqlQueryResult,
  TableInfo,
  VirtualTreeNode,
} from '../types';
import { DataTableExplorer } from './DataTableExplorer';
import { LiveChartView, parseUiSpec, type UiSpecChart } from './LiveChartView';
import { MarkdownView } from './MarkdownView';

interface AssetsSqlViewProps {
  initialAssetId?: string | null;
  refreshTick: number;
  onSelectAsset?: (assetId: string) => void;
  onOpenMemory: (key: string) => void;
}

type GroupByMode = 'tree' | 'kind' | 'tag' | 'status';
type CatalogLens = 'inspector' | 'gallery' | 'lineage';

function csvList(raw: string): string[] {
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

interface ParsedTablePreview {
  format: string;
  total_rows: number;
  columns: string[];
  rows: Record<string, unknown>[];
  truncated: boolean;
}

interface ParsedBinaryPreview {
  mime_type: string;
  byte_size: number;
}

function parseTablePreview(text: string): ParsedTablePreview | null {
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

function parseBinaryPreview(text: string): ParsedBinaryPreview | null {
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
  if (asset.mount_name === 'local_fs' || asset.source_url.startsWith('file://')) {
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

function buildSmartVirtualTree(assets: AssetRecord[]): {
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

function findTreeNode(node: VirtualTreeNode, targetPath: string): VirtualTreeNode | null {
  if (node.path === targetPath) return node;
  for (const child of node.children) {
    const found = findTreeNode(child, targetPath);
    if (found) return found;
  }
  return null;
}

function collectSubtreeAssets(node: VirtualTreeNode): AssetRecord[] {
  const out = [...node.assets];
  for (const child of node.children) {
    out.push(...collectSubtreeAssets(child));
  }
  return out;
}

function groupAssetsFlat(
  assets: AssetRecord[],
  mode: Exclude<GroupByMode, 'tree'>
): { key: string; label: string; items: AssetRecord[] }[] {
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

function healthBadgeStyle(status: string): { label: string; cls: string } {
  if (status === 'ready') {
    return {
      label: 'Local Ready',
      cls: 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300',
    };
  }
  if (status === 'cloud_ready') {
    return {
      label: 'Cloud Ready',
      cls: 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300',
    };
  }
  if (status === 'modified') {
    return {
      label: 'Modified',
      cls: 'bg-amber-500/15 text-amber-800 dark:text-amber-300',
    };
  }
  if (status === 'other_device') {
    return {
      label: 'Other Device',
      cls: 'bg-sky-500/15 text-sky-700 dark:text-sky-300',
    };
  }
  if (status === 'credentials_required') {
    return {
      label: 'Creds Needed',
      cls: 'bg-amber-500/15 text-amber-800 dark:text-amber-300',
    };
  }
  return {
    label: 'Missing',
    cls: 'bg-rose-500/15 text-rose-700 dark:text-rose-300',
  };
}

function isDirectoryOrPrefixCollection(asset: AssetRecord): boolean {
  return (
    asset.mime_type === 'inode/directory' ||
    asset.kind === 'external_prefix' ||
    asset.source_url.endsWith('/')
  );
}

function isBrowsableCollection(asset: AssetRecord): boolean {
  return isDirectoryOrPrefixCollection(asset) || asset.kind === 'parquet_dataset';
}

export function AssetsSqlView({
  initialAssetId = null,
  refreshTick,
  onSelectAsset,
  onOpenMemory,
}: AssetsSqlViewProps) {
  const appliedInitialAssetRef = useRef<string | null>(null);
  const [subTab, setSubTab] = useState<'assets' | 'sql'>('assets');

  // Assets & Multi-Lens state
  const [assets, setAssets] = useState<AssetRecord[]>([]);
  const [linkedMemoriesByUri, setLinkedMemoriesByUri] = useState<Record<string, string[]>>({});
  const [healthById, setHealthById] = useState<Record<string, AssetHealth>>({});
  const [pendingCandidatesCount, setPendingCandidatesCount] = useState(0);
  const [aQuery, setAQuery] = useState('');
  const [aKind, setAKind] = useState('');
  const [includeInactive, setIncludeInactive] = useState(false);
  const [groupBy, setGroupBy] = useState<GroupByMode>('tree');
  const [collapsedGroups, setCollapsedGroups] = useState<Record<string, boolean>>({});
  const [activeGroupFilter, setActiveGroupFilter] = useState<string | null>(null);
  const [lens, setLens] = useState<CatalogLens>('inspector');
  const [galleryFormat, setGalleryFormat] = useState<'cards' | 'table'>('cards');

  const [selectedAsset, setSelectedAsset] = useState<AssetRecord | null>(null);
  const [linkedMemories, setLinkedMemories] = useState<{ key: string; title: string; description: string }[]>([]);
  const [contentPreview, setContentPreview] = useState<{ text: string; contentType: string; subpath?: string } | null>(null);
  const [contentError, setContentError] = useState<string | null>(null);

  // Virtual folder reclassification & folder rename state
  const [movingFolder, setMovingFolder] = useState(false);
  const [moveTargetPath, setMoveTargetPath] = useState('');
  const [renameFrom, setRenameFrom] = useState<string | null>(null);
  const [renameTo, setRenameTo] = useState('');
  const [refreshingAsset, setRefreshingAsset] = useState(false);

  // Zero-copy folder / cloud prefix object browser state
  const [objectsOpen, setObjectsOpen] = useState(false);
  const [objectsBusy, setObjectsBusy] = useState(false);
  const [objectsList, setObjectsList] = useState<AssetObjectEntry[]>([]);
  const [objectsError, setObjectsError] = useState<string | null>(null);

  // Passive Hook Candidates drawer state
  const [candsOpen, setCandsOpen] = useState(false);
  const [candidates, setCandidates] = useState<AssetCandidateRecord[]>([]);
  const [candPaths, setCandPaths] = useState<Record<string, string>>({});
  const [candsBusy, setCandsBusy] = useState(false);

  // Inline Data Card Editor state
  const [editingCard, setEditingCard] = useState(false);
  const [cardTitle, setCardTitle] = useState('');
  const [cardDesc, setCardDesc] = useState('');
  const [cardGranularity, setCardGranularity] = useState('artifact');
  const [cardVirtualPath, setCardVirtualPath] = useState('');
  const [cardWhenToUse, setCardWhenToUse] = useState('');
  const [cardNotFor, setCardNotFor] = useState('');
  const [cardAliases, setCardAliases] = useState('');
  const [cardEntities, setCardEntities] = useState('');
  const [cardRecipe, setCardRecipe] = useState('');
  const [cardCoverage, setCardCoverage] = useState('');
  const [cardTags, setCardTags] = useState('');
  const [cardDerivedFrom, setCardDerivedFrom] = useState('');
  const [cardLinkMems, setCardLinkMems] = useState('');
  const [cardSaving, setCardSaving] = useState(false);
  const [cardError, setCardError] = useState<string | null>(null);

  // Register external URL modal
  const [regOpen, setRegOpen] = useState(false);
  const [regUrl, setRegUrl] = useState('');
  const [regTitle, setRegTitle] = useState('');
  const [regVirtualPath, setRegVirtualPath] = useState('');
  const [regDesc, setRegDesc] = useState('');
  const [regGranularity, setRegGranularity] = useState('');
  const [regWhenToUse, setRegWhenToUse] = useState('');
  const [regAliases, setRegAliases] = useState('');
  const [regEntities, setRegEntities] = useState('');
  const [regLinkMem, setRegLinkMem] = useState('');
  const [regResult, setRegResult] = useState<Record<string, unknown> | null>(null);
  const [regBusy, setRegBusy] = useState(false);

  // SQL & Recipes state
  const [tables, setTables] = useState<TableInfo[]>([]);
  const [catalog, setCatalog] = useState<CatalogTableInfo[]>([]);
  const [recipes, setRecipes] = useState<RecipeRecord[]>([]);
  const [sql, setSql] = useState("SELECT name, type FROM sqlite_master WHERE type = 'table'");
  const [sqlRes, setSqlRes] = useState<SqlQueryResult | null>(null);
  const [sqlErr, setSqlErr] = useState<string | null>(null);
  const [recipeTitle, setRecipeTitle] = useState('');
  const [matBusy, setMatBusy] = useState(false);
  const [matReport, setMatReport] = useState<MaterializeReport | null>(null);
  const [matErr, setMatErr] = useState<string | null>(null);
  const [activeChart, setActiveChart] = useState<UiSpecChart | null>(null);
  const selectedAssetRef = useRef<AssetRecord | null>(null);
  selectedAssetRef.current = selectedAsset;
  const loadAssetsReqSeqRef = useRef(0);
  const assetDetailReqSeqRef = useRef(0);

  const refreshAssetDetails = async (asset: AssetRecord) => {
    const reqSeq = ++assetDetailReqSeqRef.current;
    try {
      const acc = await api.accessAsset(asset.id);
      if (reqSeq !== assetDetailReqSeqRef.current) return;
      setLinkedMemories(acc.linked_memories);
      if (acc.health) {
        setHealthById((prev) => ({ ...prev, [asset.id]: acc.health! }));
      }
    } catch {
      if (reqSeq !== assetDetailReqSeqRef.current) return;
      setLinkedMemories([]);
    }
    if (!isDirectoryOrPrefixCollection(asset)) {
      try {
        const c = await api.fetchAssetText(asset.id);
        if (reqSeq !== assetDetailReqSeqRef.current) return;
        setContentPreview(c);
        setContentError(null);
      } catch (e) {
        if (reqSeq !== assetDetailReqSeqRef.current) return;
        setContentError(e instanceof Error ? e.message : 'Preview unavailable');
      }
    }
  };

  const loadAssets = async () => {
    const reqSeq = ++loadAssetsReqSeqRef.current;
    const [res, rRes] = await Promise.all([
      api.listAssets({
        q: aQuery || undefined,
        kind: aKind || undefined,
        exclude_skills: true,
        ...(includeInactive ? { include_inactive: true } : {}),
        limit: 100,
      }),
      api.listRecipes(),
    ]);
    if (reqSeq !== loadAssetsReqSeqRef.current) return;
    setAssets(res.assets);
    setLinkedMemoriesByUri(res.linked_memories_by_uri ?? {});
    setHealthById(res.health_by_id ?? {});
    setPendingCandidatesCount(res.pending_candidates_count ?? 0);
    setRecipes(rRes.recipes);
    if (initialAssetId && appliedInitialAssetRef.current !== initialAssetId) {
      let target = res.assets.find((a) => a.id === initialAssetId);
      if (!target) {
        try {
          const acc = await api.accessAsset(initialAssetId);
          if (reqSeq !== loadAssetsReqSeqRef.current) return;
          target = acc.asset;
          setAssets((prev) => [acc.asset, ...prev.filter((a) => a.id !== acc.asset.id)]);
        } catch {
          // Asset truly absent; fall through to default selection
        }
      }
      if (target) {
        appliedInitialAssetRef.current = initialAssetId;
        void selectAsset(target);
        return;
      }
    }
    const currentSelected = selectedAssetRef.current;
    if (!currentSelected && res.assets.length > 0) {
      void selectAsset(res.assets[0]);
    } else if (currentSelected) {
      const refreshed = res.assets.find((a) => a.id === currentSelected.id);
      if (refreshed) {
        setSelectedAsset(refreshed);
        if (
          refreshed.revision !== currentSelected.revision ||
          refreshed.updated_at !== currentSelected.updated_at
        ) {
          void refreshAssetDetails(refreshed);
        }
      }
    }
  };

  const selectAsset = async (asset: AssetRecord) => {
    setSelectedAsset(asset);
    onSelectAsset?.(asset.id);
    setEditingCard(false);
    setMovingFolder(false);
    setCardError(null);
    objectsSeqRef.current += 1;
    previewSeqRef.current += 1;
    setContentPreview(null);
    setContentError(null);
    setObjectsOpen(false);
    setObjectsBusy(false);
    setObjectsList([]);
    setObjectsError(null);
    await refreshAssetDetails(asset);
  };

  const openCardEditor = (asset: AssetRecord) => {
    setCardTitle(asset.title);
    setCardDesc(asset.description);
    setCardGranularity(asset.descriptor.granularity);
    setCardVirtualPath(asset.descriptor.virtual_path ?? '');
    setCardWhenToUse(asset.descriptor.when_to_use);
    setCardNotFor(asset.descriptor.not_for);
    setCardAliases(asset.descriptor.aliases.join(', '));
    setCardEntities(asset.descriptor.entities.join(', '));
    setCardRecipe(asset.descriptor.access_recipe);
    setCardCoverage(asset.descriptor.coverage);
    setCardTags(asset.tags.join(', '));
    setCardDerivedFrom(asset.derived_from.join(', '));
    setCardLinkMems('');
    setCardError(null);
    setEditingCard(true);
  };

  const handleSaveDataCard = async (asset: AssetRecord) => {
    setCardSaving(true);
    setCardError(null);
    try {
      const res = await api.describeAsset({
        asset_id: asset.id,
        title: cardTitle.trim() || asset.title,
        description: cardDesc.trim(),
        granularity: cardGranularity,
        virtual_path: cardVirtualPath.trim(),
        when_to_use: cardWhenToUse.trim(),
        not_for: cardNotFor.trim(),
        aliases: csvList(cardAliases),
        entities: csvList(cardEntities),
        access_recipe: cardRecipe.trim(),
        coverage: cardCoverage.trim(),
        tags: csvList(cardTags),
        derived_from: csvList(cardDerivedFrom),
        link_memory_ids: csvList(cardLinkMems),
      });
      setSelectedAsset(res.asset);
      setLinkedMemories(res.linked_memories);
      setEditingCard(false);
      await loadAssets();
    } catch (e) {
      setCardError(e instanceof Error ? e.message : 'Failed to save Data Card');
    } finally {
      setCardSaving(false);
    }
  };

  const handleMoveVirtualFolder = async (asset: AssetRecord) => {
    const nextPath = normalizeVirtualPath(moveTargetPath);
    await api.classifyAssets({ asset_id: asset.id, virtual_path: nextPath });
    setSelectedAsset({
      ...asset,
      descriptor: { ...asset.descriptor, virtual_path: nextPath },
    });
    setMovingFolder(false);
    await loadAssets();
  };

  const handleRenameFolder = async () => {
    if (!renameFrom || !renameTo.trim()) return;
    await api.classifyAssets({
      rename_folder: { from: renameFrom, to: normalizeVirtualPath(renameTo) },
    });
    setRenameFrom(null);
    setRenameTo('');
    setActiveGroupFilter(null);
    await loadAssets();
  };

  const handleRefreshAsset = async (asset: AssetRecord) => {
    setRefreshingAsset(true);
    try {
      const res = await api.refreshAsset(asset.id);
      if (res.asset) setSelectedAsset(res.asset);
      if (res.health) setHealthById((prev) => ({ ...prev, [asset.id]: res.health! }));
      await loadAssets();
    } finally {
      setRefreshingAsset(false);
    }
  };

  const handleAssetLifecycle = async (
    asset: AssetRecord,
    action: 'disable' | 'enable' | 'deprecate'
  ) => {
    const res = await api.setAssetLifecycle(action, asset.id);
    setSelectedAsset(res.asset);
    await loadAssets();
  };

  const objectsSeqRef = useRef(0);
  const previewSeqRef = useRef(0);
  const sqlStudioSeqRef = useRef(0);

  const handleBrowseObjects = async (asset: AssetRecord, prefix?: string) => {
    const seq = ++objectsSeqRef.current;
    setObjectsOpen(true);
    setObjectsBusy(true);
    setObjectsError(null);
    try {
      const res = await api.listAssetObjects(asset.id, prefix, 100);
      if (objectsSeqRef.current !== seq) return;
      setObjectsList(res.objects);
    } catch (e) {
      if (objectsSeqRef.current !== seq) return;
      setObjectsError(e instanceof Error ? e.message : 'Failed to list objects');
    } finally {
      if (objectsSeqRef.current === seq) setObjectsBusy(false);
    }
  };

  const handlePreviewSubpath = async (asset: AssetRecord, subpath: string) => {
    const seq = ++previewSeqRef.current;
    setContentPreview(null);
    setContentError(null);
    try {
      const c = await api.fetchAssetText(asset.id, subpath);
      if (previewSeqRef.current !== seq) return;
      setContentPreview({ ...c, subpath });
    } catch (e) {
      if (previewSeqRef.current !== seq) return;
      setContentError(e instanceof Error ? e.message : 'Preview unavailable');
    }
  };

  const openCandidatesDrawer = async () => {
    setCandsOpen(true);
    setCandsBusy(true);
    try {
      const res = await api.listAssetCandidates('pending', 50);
      setCandidates(res.candidates);
      const map: Record<string, string> = {};
      for (const c of res.candidates) {
        map[c.path] = c.suggested_virtual_path;
      }
      setCandPaths(map);
    } finally {
      setCandsBusy(false);
    }
  };

  const handleIndexCandidate = async (cand: AssetCandidateRecord) => {
    const vp = normalizeVirtualPath(candPaths[cand.path]);
    await api.registerAsset({
      source_url: cand.path,
      virtual_path: vp || undefined,
    });
    await openCandidatesDrawer();
    await loadAssets();
  };

  const handleDismissCandidate = async (path: string) => {
    await api.dismissAssetCandidate(path);
    await openCandidatesDrawer();
    await loadAssets();
  };

  const loadSqlStudio = async () => {
    const seq = ++sqlStudioSeqRef.current;
    const [tRes, rRes, cRes] = await Promise.all([
      api.listTables(),
      api.listRecipes(),
      api.queryCatalog(),
    ]);
    if (sqlStudioSeqRef.current !== seq) return;
    setTables(tRes.tables);
    setRecipes(rRes.recipes);
    setCatalog(cRes.catalog);
    if (tRes.tables.length > 0 && sql.includes('sqlite_master')) {
      setSql(`SELECT * FROM ${tRes.tables[0].name} LIMIT 50`);
    }
  };

  useEffect(() => {
    if (subTab === 'assets') void loadAssets();
    if (subTab === 'sql') void loadSqlStudio();
  }, [subTab, aQuery, aKind, includeInactive, refreshTick]);

  const handleRegisterUrl = async () => {
    if (!regUrl.trim()) return;
    setRegBusy(true);
    setRegResult(null);
    try {
      const res = await api.registerAsset({
        source_url: regUrl.trim(),
        title: regTitle.trim() || undefined,
        description: regDesc.trim() || undefined,
        virtual_path: normalizeVirtualPath(regVirtualPath) || undefined,
        granularity: regGranularity || undefined,
        when_to_use: regWhenToUse.trim() || undefined,
        aliases: csvList(regAliases),
        entities: csvList(regEntities),
        link_memory_ids: csvList(regLinkMem),
      });
      setRegResult(res);
      if (res.status === 'ok') {
        await loadAssets();
      }
    } catch (e) {
      setRegResult({ status: 'error', error: e instanceof Error ? e.message : String(e) });
    } finally {
      setRegBusy(false);
    }
  };

  const handleRunSql = async (overrideSql?: string) => {
    const queryText = overrideSql ?? sql;
    setSqlErr(null);
    try {
      const res = await api.runSql(queryText, 200);
      setSqlRes(res);
    } catch (e) {
      setSqlErr(e instanceof Error ? e.message : 'Query failed');
      setSqlRes(null);
    }
  };

  const handleMaterialize = async () => {
    if (!sql.trim()) return;
    setMatBusy(true);
    setMatErr(null);
    setMatReport(null);
    try {
      const rep = await api.materializeQuery({
        sql,
        title: recipeTitle.trim() || undefined,
        assertions: [{ type: 'min_rows', value: 1 }],
      });
      setMatReport(rep);
      await loadSqlStudio();
    } catch (e) {
      setMatErr(e instanceof Error ? e.message : 'Materialize failed');
    } finally {
      setMatBusy(false);
    }
  };

  const handleSelectRecipe = async (r: RecipeRecord) => {
    if (r.tier === 'ui_spec') {
      const spec = parseUiSpec(r.body);
      if (spec) {
        setSql(spec.sql);
        setActiveChart(spec);
        await handleRunSql(spec.sql);
        return;
      }
    }
    setActiveChart(null);
    setSql(r.body);
  };

  const handleSaveRecipe = async () => {
    if (!recipeTitle.trim() || !sql.trim()) return;
    const slug = recipeTitle
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, '-')
      .replace(/^-|-$/g, '');
    await api.queryOrRecipe({
      action: 'save_recipe',
      uri: `recipe://local/${slug || Date.now()}`,
      title: recipeTitle.trim(),
      tier: 'sql_view',
      body: sql,
    });
    setRecipeTitle('');
    await loadSqlStudio();
  };

  const { root: smartTreeRoot, folders: smartFolders } = buildSmartVirtualTree(assets);
  const flatGroups = groupBy === 'tree' ? [] : groupAssetsFlat(assets, groupBy);
  const describedCount = assets.filter((a) => a.descriptor.catalog_status === 'described').length;
  const visibleAssets = (() => {
    if (!activeGroupFilter) return assets;
    if (groupBy === 'tree') {
      const node = findTreeNode(smartTreeRoot, activeGroupFilter);
      return node ? collectSubtreeAssets(node) : assets;
    }
    return flatGroups.find((g) => g.key === activeGroupFilter)?.items ?? assets;
  })();
  const upstreamSources = Array.from(
    new Set(visibleAssets.flatMap((a) => a.derived_from).filter(Boolean))
  );

  const toggleGroup = (key: string) => {
    setCollapsedGroups((prev) => ({ ...prev, [key]: !prev[key] }));
  };

  const renderAssetRow = (a: AssetRecord) => {
    const described = a.descriptor.catalog_status === 'described';
    const govCount = (linkedMemoriesByUri[a.uri] ?? []).length;
    const health = healthById[a.id];
    const warnHealth =
      health && health.status !== 'ready' && health.status !== 'cloud_ready';
    return (
      <button
        key={a.id}
        onClick={() => {
          void selectAsset(a);
          setLens('inspector');
        }}
        className={`w-full rounded-xl p-2 text-left text-xs transition ${
          selectedAsset?.id === a.id
            ? 'border border-indigo-500/35 bg-indigo-500/12'
            : 'hover:bg-[var(--bg-canvas)]'
        }`}
      >
        <div className="flex items-center justify-between gap-1.5">
          <div className="flex min-w-0 items-center gap-1.5">
            <span
              title={described ? 'Data Card described' : 'Auto-indexed (needs Data Card)'}
              className={`h-2 w-2 shrink-0 rounded-full ${
                described ? 'bg-emerald-500' : 'bg-amber-500'
              }`}
            />
            <span className="truncate font-semibold">{a.title}</span>
          </div>
          <div className="flex shrink-0 items-center gap-1">
            {warnHealth && (
              <span
                title={health.detail}
                className="h-1.5 w-1.5 rounded-full bg-rose-500"
              />
            )}
            {(a.verification_status === 'disabled' || a.verification_status === 'deprecated') && (
              <span
                className={`rounded px-1.5 py-0.5 text-[9px] font-semibold uppercase ${
                  a.verification_status === 'deprecated'
                    ? 'bg-rose-500/15 text-rose-700 dark:text-rose-300'
                    : 'bg-amber-500/15 text-amber-800 dark:text-amber-300'
                }`}
              >
                {a.verification_status}
              </span>
            )}
            <span className="rounded bg-sky-500/15 px-1.5 py-0.5 text-[9px] font-semibold uppercase text-sky-700 dark:text-sky-300">
              {a.descriptor.granularity === 'collection' ? 'col' : 'art'}
            </span>
          </div>
        </div>
        <div className="mt-0.5 truncate font-mono-code text-[10px] text-[var(--ink-muted)]">
          {a.uri}
        </div>
        <div className="mt-1 flex items-center justify-between text-[10px] text-[var(--ink-muted)]">
          <span>
            {a.kind} · {formatBytes(a.byte_size)}
            {govCount > 0 ? ` · ${govCount} rule${govCount > 1 ? 's' : ''}` : ''}
          </span>
          <span title={formatUpdatedMeta(a.updated_at).full}>
            Updated {formatUpdatedMeta(a.updated_at).short}
          </span>
        </div>
      </button>
    );
  };

  const renderTreeNode = (node: VirtualTreeNode, depth: number) => {
    const collapsed = Boolean(collapsedGroups[node.path]);
    const isFiltered = activeGroupFilter === node.path;
    return (
      <div key={node.path} className="space-y-1">
        <div
          style={{ paddingLeft: depth * 12 }}
          className="group flex items-center justify-between gap-1 rounded-lg px-1.5 py-1 text-[11px] hover:bg-[var(--bg-canvas)]"
        >
          <button
            onClick={() => toggleGroup(node.path)}
            className="flex min-w-0 flex-1 items-center gap-1.5 text-left font-semibold text-[var(--ink-secondary)]"
          >
            {collapsed ? (
              <ChevronRight className="h-3.5 w-3.5 shrink-0" />
            ) : (
              <ChevronDown className="h-3.5 w-3.5 shrink-0" />
            )}
            {collapsed ? (
              <Folder className="h-3.5 w-3.5 shrink-0 text-indigo-500" />
            ) : (
              <FolderOpen className="h-3.5 w-3.5 shrink-0 text-indigo-500" />
            )}
            <span className="truncate">{node.name}</span>
          </button>
          <div className="flex shrink-0 items-center gap-1">
            <button
              onClick={() => {
                setRenameFrom(node.path);
                setRenameTo(node.path);
              }}
              title={`Rename virtual folder ${node.path}`}
              className="rounded p-0.5 text-[var(--ink-muted)] opacity-70 hover:bg-[var(--bg-subtle)] hover:text-indigo-600 hover:opacity-100"
            >
              <Edit3 className="h-3 w-3" />
            </button>
            <button
              onClick={() => setActiveGroupFilter(isFiltered ? null : node.path)}
              title={`Filter main view to ${node.path}`}
              className={`rounded-full px-1.5 py-0.5 text-[10px] tabular-nums transition ${
                isFiltered
                  ? 'bg-indigo-600 text-white'
                  : 'bg-[var(--bg-subtle)] text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
              }`}
            >
              {node.asset_count}
            </button>
          </div>
        </div>
        {!collapsed && (
          <div className="space-y-1">
            {node.children.map((ch) => renderTreeNode(ch, depth + 1))}
            {node.assets.length > 0 && (
              <div style={{ paddingLeft: (depth + 1) * 12 }} className="space-y-1">
                {node.assets.map((a) => renderAssetRow(a))}
              </div>
            )}
          </div>
        )}
      </div>
    );
  };

  const selectedHealth = selectedAsset ? healthById[selectedAsset.id] : undefined;

  return (
    <div className="flex h-full flex-col overflow-hidden">
      <datalist id="wb-virtual-folders">
        {smartFolders.map((f) => (
          <option key={f} value={f} />
        ))}
      </datalist>

      {/* Header */}
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] px-5 py-3">
        <div>
          <h1 className="text-base font-bold tracking-tight">Data Assets</h1>
          <p className="text-xs text-[var(--ink-secondary)]">
            Zero-copy indexing for scattered local folders & S3-compatible object storage with smart virtual directory trees (physical files never moved), Data Cards, lineage DAG, and sandboxed <code className="font-mono-code">tables.db</code>
          </p>
        </div>
        <div className="flex items-center gap-2">
          <button
            onClick={() => void openCandidatesDrawer()}
            className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs font-medium hover:border-indigo-400"
          >
            <Inbox className="h-3.5 w-3.5 text-amber-500" />
            Candidates
            {pendingCandidatesCount > 0 && (
              <span className="rounded-full bg-amber-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-amber-800 dark:text-amber-200">
                {pendingCandidatesCount}
              </span>
            )}
          </button>
          <button
            onClick={() => {
              setRegResult(null);
              setRegOpen(true);
            }}
            className="inline-flex items-center gap-1.5 rounded-xl bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-indigo-500"
          >
            <Cloud className="h-3.5 w-3.5" /> Register External URL (S3 / Cloud / File)
          </button>
          <div className="flex items-center gap-1 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-1 text-xs">
            <button
              onClick={() => setSubTab('assets')}
              className={`inline-flex items-center gap-1.5 rounded-lg px-3 py-1 font-medium ${
                subTab === 'assets' ? 'bg-[var(--bg-surface)] shadow-xs' : 'text-[var(--ink-secondary)]'
              }`}
            >
              <Database className="h-3.5 w-3.5" /> Catalog ({assets.length})
            </button>
            <button
              onClick={() => setSubTab('sql')}
              className={`inline-flex items-center gap-1.5 rounded-lg px-3 py-1 font-medium ${
                subTab === 'sql' ? 'bg-[var(--bg-surface)] shadow-xs' : 'text-[var(--ink-secondary)]'
              }`}
            >
              <Table2 className="h-3.5 w-3.5" /> SQL & Recipes ({tables.length})
            </button>
          </div>
        </div>
      </div>

      {/* CATALOG TAB — MULTI-LENS ZERO-COPY DATA PLANE */}
      {subTab === 'assets' && (
        <div className="flex flex-1 flex-col overflow-y-auto md:flex-row md:overflow-hidden">
          {/* Lens 1: Left Rail Multi-Level Smart Virtual Tree */}
          <aside className="flex max-h-64 w-full shrink-0 flex-col border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] md:max-h-none md:w-84 md:border-b-0 md:border-r">
            <div className="space-y-2 border-b border-[var(--border-hairline)] p-3">
              <div className="relative">
                <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
                <input
                  value={aQuery}
                  onChange={(e) => setAQuery(e.target.value)}
                  placeholder="Search assets, URIs, aliases…"
                  className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-2.5 text-xs"
                />
              </div>

              {/* Group-By Switcher for Smart Virtual Tree & Flat Dimensions */}
              <div className="flex items-center justify-between gap-1 text-[10px]">
                <span className="font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
                  Group
                </span>
                <div className="flex rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5">
                  {(['tree', 'kind', 'tag', 'status'] as const).map((m) => (
                    <button
                      key={m}
                      onClick={() => {
                        setGroupBy(m);
                        setActiveGroupFilter(null);
                      }}
                      className={`rounded-md px-2 py-0.5 capitalize transition ${
                        groupBy === m
                          ? 'bg-[var(--bg-surface)] font-semibold shadow-xs'
                          : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                      }`}
                    >
                      {m}
                    </button>
                  ))}
                </div>
              </div>

              <div className="flex flex-wrap gap-1 text-[10px]">
                {['', 'raw_blob', 'sqlite_table', 'parquet_dataset', 'external_prefix'].map((k) => (
                  <button
                    key={k || 'all'}
                    onClick={() => setAKind(k)}
                    className={`rounded-full px-2 py-0.5 ${
                      aKind === k ? 'bg-[var(--ink-primary)] text-[var(--bg-surface)]' : 'bg-[var(--bg-subtle)]'
                    }`}
                  >
                    {k || 'all'}
                  </button>
                ))}
              </div>

              <div className="flex items-center justify-between pt-0.5 text-[10px]">
                <span className="font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
                  Lifecycle
                </span>
                <button
                  type="button"
                  aria-pressed={includeInactive}
                  onClick={() => setIncludeInactive((v) => !v)}
                  className={`rounded-full px-2 py-0.5 font-medium transition ${
                    includeInactive
                      ? 'bg-indigo-600 text-white'
                      : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
                  }`}
                >
                  {includeInactive ? 'Showing inactive' : 'Show inactive'}
                </button>
              </div>
            </div>

            {/* Inline Virtual Folder Rename Bar (purely logical — physical files untouched) */}
            {renameFrom && (
              <div className="space-y-1.5 border-b border-indigo-500/25 bg-indigo-500/8 p-2.5 text-[11px]">
                <div className="flex items-center justify-between">
                  <span className="font-semibold text-indigo-700 dark:text-indigo-300">
                    Rename Virtual Folder (logical only)
                  </span>
                  <button onClick={() => setRenameFrom(null)} className="rounded p-0.5 hover:bg-[var(--bg-subtle)]">
                    <X className="h-3 w-3" />
                  </button>
                </div>
                <div className="truncate font-mono-code text-[10px] text-[var(--ink-muted)]">
                  From: {renameFrom}
                </div>
                <div className="flex gap-1.5">
                  <input
                    aria-label="New virtual folder path"
                    value={renameTo}
                    onChange={(e) => setRenameTo(e.target.value)}
                    placeholder="New folder path (e.g. Engineering/Benchmarks)"
                    className="min-w-0 flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-xs"
                  />
                  <button
                    onClick={() => void handleRenameFolder()}
                    className="rounded-lg bg-indigo-600 px-2.5 py-1 text-xs font-medium text-white hover:bg-indigo-500"
                  >
                    Rename
                  </button>
                </div>
              </div>
            )}

            {/* Multi-Level Smart Virtual Tree or Flat Group Rail */}
            <div className="flex-1 space-y-1.5 overflow-y-auto p-2">
              {groupBy === 'tree'
                ? smartTreeRoot.children.map((child) => renderTreeNode(child, 0))
                : flatGroups.map((group) => {
                    const collapsed = Boolean(collapsedGroups[group.key]);
                    const isFiltered = activeGroupFilter === group.key;
                    return (
                      <div key={group.key} className="space-y-1">
                        <div className="flex items-center justify-between gap-1 rounded-lg px-1.5 py-1 text-[11px] hover:bg-[var(--bg-canvas)]">
                          <button
                            onClick={() => toggleGroup(group.key)}
                            className="flex min-w-0 flex-1 items-center gap-1.5 text-left font-semibold text-[var(--ink-secondary)]"
                          >
                            {collapsed ? (
                              <ChevronRight className="h-3.5 w-3.5 shrink-0" />
                            ) : (
                              <ChevronDown className="h-3.5 w-3.5 shrink-0" />
                            )}
                            {collapsed ? (
                              <Folder className="h-3.5 w-3.5 shrink-0 text-indigo-500" />
                            ) : (
                              <FolderOpen className="h-3.5 w-3.5 shrink-0 text-indigo-500" />
                            )}
                            <span className="truncate">{group.label}</span>
                          </button>
                          <button
                            onClick={() => setActiveGroupFilter(isFiltered ? null : group.key)}
                            title={`Filter main view to ${group.label}`}
                            className={`shrink-0 rounded-full px-1.5 py-0.5 text-[10px] tabular-nums transition ${
                              isFiltered
                                ? 'bg-indigo-600 text-white'
                                : 'bg-[var(--bg-subtle)] text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                            }`}
                          >
                            {group.items.length}
                          </button>
                        </div>

                        {!collapsed && (
                          <div className="space-y-1 pl-3">
                            {group.items.map((a) => renderAssetRow(a))}
                          </div>
                        )}
                      </div>
                    );
                  })}
            </div>
          </aside>

          {/* Main Multi-Lens Pane */}
          <div className="flex flex-1 flex-col overflow-hidden">
            {/* Multi-Lens Toolbar */}
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-hairline)] bg-[var(--bg-surface)]/80 px-5 py-2 text-xs">
              <div className="flex items-center gap-1 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5">
                <button
                  onClick={() => setLens('inspector')}
                  className={`inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1 font-medium transition ${
                    lens === 'inspector' ? 'bg-[var(--bg-surface)] shadow-xs' : 'text-[var(--ink-secondary)]'
                  }`}
                >
                  <FileCode className="h-3.5 w-3.5" /> Inspector & Data Card
                </button>
                <button
                  onClick={() => setLens('gallery')}
                  className={`inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1 font-medium transition ${
                    lens === 'gallery' ? 'bg-[var(--bg-surface)] shadow-xs' : 'text-[var(--ink-secondary)]'
                  }`}
                >
                  <LayoutGrid className="h-3.5 w-3.5" /> Gallery / Table
                </button>
                <button
                  onClick={() => setLens('lineage')}
                  className={`inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1 font-medium transition ${
                    lens === 'lineage' ? 'bg-[var(--bg-surface)] shadow-xs' : 'text-[var(--ink-secondary)]'
                  }`}
                >
                  <GitBranch className="h-3.5 w-3.5" /> Lineage DAG
                </button>
              </div>

              <div className="flex items-center gap-2">
                {activeGroupFilter && (
                  <button
                    onClick={() => setActiveGroupFilter(null)}
                    className="inline-flex items-center gap-1 rounded-full bg-indigo-500/15 px-2.5 py-0.5 text-[11px] font-medium text-indigo-700 dark:text-indigo-300"
                  >
                    Folder: {activeGroupFilter} <X className="h-3 w-3" />
                  </button>
                )}
                <span className="rounded-full border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-0.5 text-[11px] text-[var(--ink-secondary)]">
                  {describedCount}/{assets.length} Data Cards ready
                </span>
              </div>
            </div>

            {/* LENS 2A: INSPECTOR + SEMANTIC DATA CARD EDITOR */}
            {lens === 'inspector' && (
              <div className="flex-1 overflow-y-auto p-6">
                {selectedAsset ? (
                  <div className="mx-auto max-w-4xl space-y-4">
                    {/* Asset Identity Header */}
                    <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5">
                      <div className="flex items-start justify-between gap-2">
                        <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2 text-xs">
                          <span className="rounded-full bg-sky-500/15 px-2.5 py-0.5 font-medium text-sky-700 dark:text-sky-300">
                            {selectedAsset.kind}
                          </span>
                          <span className="rounded-full bg-indigo-500/12 px-2.5 py-0.5 font-medium text-indigo-700 dark:text-indigo-300">
                            {selectedAsset.descriptor.granularity}
                          </span>
                          <span
                            className={`rounded-full px-2.5 py-0.5 font-medium ${
                              selectedAsset.descriptor.catalog_status === 'described'
                                ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                                : 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                            }`}
                          >
                            {selectedAsset.descriptor.catalog_status === 'described'
                              ? 'Data Card Ready'
                              : 'Auto-Indexed · Needs Data Card'}
                          </span>
                          {selectedHealth && (
                            <span
                              title={selectedHealth.detail}
                              className={`rounded-full px-2.5 py-0.5 font-medium ${
                                healthBadgeStyle(selectedHealth.status).cls
                              }`}
                            >
                              {healthBadgeStyle(selectedHealth.status).label}
                            </span>
                          )}
                          <span className="truncate font-mono-code text-[var(--ink-muted)]">{selectedAsset.uri}</span>
                          <span
                            title={formatUpdatedMeta(selectedAsset.updated_at).exact}
                            className="inline-flex shrink-0 items-center gap-1 rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[11px] font-medium text-[var(--ink-muted)]"
                          >
                            <Clock className="h-3 w-3 shrink-0" />
                            {formatUpdatedMeta(selectedAsset.updated_at).full}
                          </span>
                        </div>
                        <div className="flex shrink-0 items-center gap-1.5">
                          {selectedAsset.source_url && (
                            <button
                              disabled={refreshingAsset}
                              onClick={() => void handleRefreshAsset(selectedAsset)}
                              className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs font-medium hover:border-indigo-400"
                            >
                              <RefreshCw className="h-3.5 w-3.5" /> Refresh
                            </button>
                          )}
                          <button
                            onClick={() => openCardEditor(selectedAsset)}
                            className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs font-medium hover:border-indigo-400 hover:text-indigo-600"
                          >
                            <Edit3 className="h-3.5 w-3.5" /> Edit Data Card
                          </button>
                          {selectedAsset.verification_status === 'disabled' ||
                          selectedAsset.verification_status === 'deprecated' ? (
                            <button
                              onClick={() => void handleAssetLifecycle(selectedAsset, 'enable')}
                              className="rounded-lg bg-emerald-600 px-2.5 py-1 text-xs font-medium text-white hover:bg-emerald-500"
                            >
                              Enable
                            </button>
                          ) : (
                            <>
                              <button
                                onClick={() => void handleAssetLifecycle(selectedAsset, 'disable')}
                                className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs font-medium hover:border-amber-400"
                              >
                                Disable
                              </button>
                              <button
                                onClick={() => void handleAssetLifecycle(selectedAsset, 'deprecate')}
                                className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs font-medium text-rose-600 hover:border-rose-400 dark:text-rose-400"
                              >
                                Deprecate
                              </button>
                            </>
                          )}
                        </div>
                      </div>
                      <h2 className="mt-2 text-lg font-bold">{selectedAsset.title}</h2>
                      {selectedAsset.description && (
                        <p className="mt-1 text-xs text-[var(--ink-secondary)]">{selectedAsset.description}</p>
                      )}

                      {/* Logical Virtual Category Path (separate from physical location) */}
                      <div className="mt-3 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-indigo-500/20 bg-indigo-500/6 px-3 py-2 text-xs">
                        <div className="flex min-w-0 items-center gap-1.5">
                          <Folder className="h-3.5 w-3.5 shrink-0 text-indigo-500" />
                          <span className="text-[var(--ink-muted)]">Virtual Folder:</span>
                          <span className="truncate font-semibold text-indigo-700 dark:text-indigo-300">
                            {effectiveVirtualPath(selectedAsset)}
                          </span>
                          <span className="text-[10px] text-[var(--ink-muted)]">
                            (logical only · physical path unchanged)
                          </span>
                        </div>
                        {movingFolder ? (
                          <div className="flex items-center gap-1.5">
                            <input
                              list="wb-virtual-folders"
                              aria-label="Move virtual folder path"
                              value={moveTargetPath}
                              onChange={(e) => setMoveTargetPath(e.target.value)}
                              placeholder="e.g. Engineering/Benchmarks/Latency"
                              className="w-52 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-xs"
                            />
                            <button
                              onClick={() => void handleMoveVirtualFolder(selectedAsset)}
                              className="rounded-lg bg-indigo-600 px-2.5 py-1 text-xs font-medium text-white hover:bg-indigo-500"
                            >
                              Save Move
                            </button>
                            <button
                              onClick={() => setMovingFolder(false)}
                              className="rounded-lg border border-[var(--border-hairline)] px-2 py-1 text-xs"
                            >
                              Cancel
                            </button>
                          </div>
                        ) : (
                          <button
                            onClick={() => {
                              setMoveTargetPath(effectiveVirtualPath(selectedAsset));
                              setMovingFolder(true);
                            }}
                            className="shrink-0 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] font-medium hover:border-indigo-400"
                          >
                            Move Folder
                          </button>
                        )}
                      </div>

                      <div className="mt-3 grid gap-2 rounded-xl bg-[var(--bg-canvas)] p-3 text-[11px] sm:grid-cols-3">
                        <div>
                          <span className="text-[var(--ink-muted)]">Original Physical Path / URL</span>
                          <div className="font-mono-code mt-0.5 truncate">
                            {selectedAsset.source_url || selectedAsset.remote_prefix}
                          </div>
                        </div>
                        <div>
                          <span className="text-[var(--ink-muted)]">Size / Objects</span>
                          <div className="mt-0.5 font-medium">
                            {formatBytes(selectedAsset.byte_size)} · {selectedAsset.object_count} obj
                          </div>
                        </div>
                        <div>
                          <span className="text-[var(--ink-muted)]">MIME / Status</span>
                          <div className="mt-0.5 font-medium">
                            {selectedAsset.mime_type || 'unknown'} · {selectedAsset.verification_status}
                          </div>
                        </div>
                      </div>
                    </div>

                    {/* Semantic Data Card (Control Plane <-> Data Plane Bridge) */}
                    <div className="rounded-2xl border border-indigo-500/25 bg-[var(--bg-surface)] p-5">
                      <div className="flex items-center justify-between gap-2 border-b border-[var(--border-hairline)] pb-2.5">
                        <div className="flex items-center gap-1.5 text-xs font-semibold text-indigo-700 dark:text-indigo-300">
                          <Sparkles className="h-3.5 w-3.5" /> Semantic Data Card (Agent Routing Contract)
                        </div>
                        {selectedAsset.descriptor.coverage && !editingCard && (
                          <span className="rounded-md bg-[var(--bg-canvas)] px-2 py-0.5 font-mono-code text-[10px] text-[var(--ink-secondary)]">
                            Coverage: {selectedAsset.descriptor.coverage}
                          </span>
                        )}
                      </div>

                      {editingCard ? (
                        <div className="mt-3 space-y-2.5 text-xs">
                          <div className="grid gap-2.5 sm:grid-cols-2">
                            <input
                              value={cardTitle}
                              onChange={(e) => setCardTitle(e.target.value)}
                              placeholder="Display title"
                              className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                            />
                            <select
                              aria-label="Granularity"
                              value={cardGranularity}
                              onChange={(e) => setCardGranularity(e.target.value)}
                              className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                            >
                              <option value="artifact">artifact (single file / report)</option>
                              <option value="collection">collection (partitioned dataset / table)</option>
                            </select>
                          </div>
                          <input
                            list="wb-virtual-folders"
                            value={cardVirtualPath}
                            onChange={(e) => setCardVirtualPath(e.target.value)}
                            placeholder="Virtual folder path (logical only, e.g. Analytics/Telemetry/1min)"
                            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                          />
                          <input
                            value={cardDesc}
                            onChange={(e) => setCardDesc(e.target.value)}
                            placeholder="Short description"
                            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                          />
                          <textarea
                            rows={2}
                            value={cardWhenToUse}
                            onChange={(e) => setCardWhenToUse(e.target.value)}
                            placeholder="When should an Agent cite or query this asset?"
                            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                          />
                          <input
                            value={cardNotFor}
                            onChange={(e) => setCardNotFor(e.target.value)}
                            placeholder="Not for / boundaries (e.g. Do not use for production billing)"
                            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                          />
                          <div className="grid gap-2.5 sm:grid-cols-2">
                            <input
                              value={cardAliases}
                              onChange={(e) => setCardAliases(e.target.value)}
                              placeholder="Search aliases (comma-separated)"
                              className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                            />
                            <input
                              value={cardEntities}
                              onChange={(e) => setCardEntities(e.target.value)}
                              placeholder="Key entities / symbols (comma-separated)"
                              className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                            />
                          </div>
                          <div className="grid gap-2.5 sm:grid-cols-2">
                            <input
                              value={cardRecipe}
                              onChange={(e) => setCardRecipe(e.target.value)}
                              placeholder="Access recipe (SQL / DuckDB / Python snippet)"
                              className="font-mono-code rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                            />
                            <input
                              value={cardCoverage}
                              onChange={(e) => setCardCoverage(e.target.value)}
                              placeholder="Coverage window (e.g. 2025-01 ~ 2026-01)"
                              className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                            />
                          </div>
                          <div className="grid gap-2.5 sm:grid-cols-3">
                            <input
                              value={cardTags}
                              onChange={(e) => setCardTags(e.target.value)}
                              placeholder="Tags (comma-separated)"
                              className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                            />
                            <input
                              value={cardDerivedFrom}
                              onChange={(e) => setCardDerivedFrom(e.target.value)}
                              placeholder="Derived from URIs (comma-separated)"
                              className="font-mono-code rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                            />
                            <input
                              value={cardLinkMems}
                              onChange={(e) => setCardLinkMems(e.target.value)}
                              placeholder="Link memory keys (comma-separated)"
                              className="font-mono-code rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                            />
                          </div>
                          {cardError && (
                            <div className="rounded-lg border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-rose-700 dark:text-rose-300">
                              {cardError}
                            </div>
                          )}
                          <div className="flex justify-end gap-2 pt-1">
                            <button
                              onClick={() => setEditingCard(false)}
                              className="rounded-lg border border-[var(--border-hairline)] px-3 py-1.5"
                            >
                              Cancel
                            </button>
                            <button
                              disabled={cardSaving}
                              onClick={() => void handleSaveDataCard(selectedAsset)}
                              className="inline-flex items-center gap-1 rounded-lg bg-indigo-600 px-3.5 py-1.5 font-medium text-white hover:bg-indigo-500 disabled:opacity-50"
                            >
                              <Save className="h-3.5 w-3.5" /> {cardSaving ? 'Saving…' : 'Save Data Card'}
                            </button>
                          </div>
                        </div>
                      ) : selectedAsset.descriptor.when_to_use ||
                        selectedAsset.descriptor.not_for ||
                        selectedAsset.descriptor.aliases.length > 0 ||
                        selectedAsset.descriptor.entities.length > 0 ||
                        selectedAsset.descriptor.access_recipe ||
                        (selectedAsset.descriptor.catalog_status === 'described' && selectedAsset.description) ? (
                        <div className="mt-3 space-y-2.5 text-xs">
                          {(selectedAsset.descriptor.when_to_use || selectedAsset.description) && (
                            <div>
                              <span className="text-[10px] font-semibold uppercase tracking-wider text-emerald-600 dark:text-emerald-400">
                                {selectedAsset.descriptor.when_to_use ? 'When to Use' : 'Routing Summary'}
                              </span>
                              <p className="mt-0.5 leading-relaxed">
                                {selectedAsset.descriptor.when_to_use || selectedAsset.description}
                              </p>
                            </div>
                          )}
                          {selectedAsset.descriptor.not_for && (
                            <div>
                              <span className="text-[10px] font-semibold uppercase tracking-wider text-rose-600 dark:text-rose-400">
                                Not For / Boundaries
                              </span>
                              <p className="mt-0.5 text-[var(--ink-secondary)]">{selectedAsset.descriptor.not_for}</p>
                            </div>
                          )}
                          {selectedAsset.descriptor.access_recipe && (
                            <div>
                              <span className="text-[10px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
                                Access Recipe
                              </span>
                              <pre className="font-mono-code mt-1 overflow-x-auto rounded-lg bg-[var(--bg-canvas)] px-3 py-2 text-[11px]">
                                {selectedAsset.descriptor.access_recipe}
                              </pre>
                            </div>
                          )}
                          <div className="flex flex-wrap gap-1.5 pt-1">
                            {selectedAsset.descriptor.aliases.map((al) => (
                              <span
                                key={`al:${al}`}
                                className="rounded-full bg-indigo-500/12 px-2 py-0.5 text-[10px] font-medium text-indigo-700 dark:text-indigo-300"
                              >
                                alias: {al}
                              </span>
                            ))}
                            {selectedAsset.descriptor.entities.map((en) => (
                              <span
                                key={`en:${en}`}
                                className="rounded-full bg-sky-500/12 px-2 py-0.5 font-mono-code text-[10px] text-sky-700 dark:text-sky-300"
                              >
                                {en}
                              </span>
                            ))}
                            {selectedAsset.tags.map((tg) => (
                              <span
                                key={`tg:${tg}`}
                                className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] text-[var(--ink-secondary)]"
                              >
                                #{tg}
                              </span>
                            ))}
                          </div>
                        </div>
                      ) : (
                        <div className="mt-3 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-dashed border-amber-500/35 bg-amber-500/6 px-3.5 py-3 text-xs">
                          <span className="text-[var(--ink-secondary)]">
                            No semantic Data Card yet — add <code className="font-mono-code">when_to_use</code>, aliases, or entities so Agents know when to retrieve this asset.
                          </span>
                          <button
                            onClick={() => openCardEditor(selectedAsset)}
                            className="shrink-0 rounded-lg bg-indigo-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-indigo-500"
                          >
                            + Add Data Card
                          </button>
                        </div>
                      )}
                    </div>

                    {/* Automatically Attached Linked Memories (Pitfalls & Domain Rules) */}
                    {linkedMemories.length > 0 && (
                      <div className="rounded-2xl border border-amber-500/35 bg-amber-500/10 p-4">
                        <div className="flex items-center gap-1.5 text-xs font-semibold text-amber-800 dark:text-amber-200">
                          <Sparkles className="h-3.5 w-3.5" /> Governing Memories Auto-Attached ({linkedMemories.length})
                        </div>
                        <div className="mt-2 space-y-1.5">
                          {linkedMemories.map((m) => (
                            <button
                              key={m.key}
                              onClick={() => onOpenMemory(m.key)}
                              className="flex w-full items-center justify-between rounded-xl bg-[var(--bg-surface)] px-3 py-2 text-left text-xs hover:border-indigo-400"
                            >
                              <div>
                                <div className="font-semibold">{m.title}</div>
                                <div className="text-[11px] text-[var(--ink-secondary)]">{m.description}</div>
                              </div>
                              <ArrowUpRight className="h-3.5 w-3.5 shrink-0 text-indigo-500" />
                            </button>
                          ))}
                        </div>
                      </div>
                    )}

                    {/* Zero-Copy Folder / Cloud Prefix Object Browser */}
                    {isBrowsableCollection(selectedAsset) && (
                      <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5">
                        <div className="flex items-center justify-between gap-2">
                          <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-[var(--ink-secondary)]">
                            <FolderOpen className="h-3.5 w-3.5 text-indigo-500" /> Browse Directory / Cloud Prefix Objects (Zero-Copy)
                          </span>
                          <button
                            disabled={objectsBusy}
                            onClick={() => void handleBrowseObjects(selectedAsset)}
                            className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs font-medium hover:border-indigo-400"
                          >
                            {objectsBusy ? 'Listing…' : 'Browse Files'}
                          </button>
                        </div>
                        {objectsOpen && (
                          <div className="mt-3 space-y-1 text-xs">
                            {objectsError ? (
                              <div className="rounded-lg border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-rose-700 dark:text-rose-300">
                                {objectsError}
                              </div>
                            ) : objectsList.length === 0 ? (
                              <div className="text-[var(--ink-muted)]">No objects found under this prefix.</div>
                            ) : (
                              objectsList.map((obj) => (
                                <button
                                  key={obj.path}
                                  onClick={() =>
                                    obj.is_dir
                                      ? void handleBrowseObjects(selectedAsset, obj.path)
                                      : void handlePreviewSubpath(selectedAsset, obj.path)
                                  }
                                  className="flex w-full items-center justify-between rounded-lg bg-[var(--bg-canvas)] px-3 py-1.5 text-left hover:border-indigo-400"
                                >
                                  <span className="truncate font-mono-code">
                                    {obj.is_dir ? '📁 ' : '📄 '}
                                    {obj.path}
                                  </span>
                                  <span className="shrink-0 text-[10px] text-[var(--ink-muted)]">
                                    {obj.is_dir ? 'folder' : formatBytes(obj.byte_size)}
                                  </span>
                                </button>
                              ))
                            )}
                          </div>
                        )}
                      </div>
                    )}

                    {/* Live Content Preview */}
                    <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5">
                      <div className="mb-3 flex items-center justify-between border-b border-[var(--border-hairline)] pb-2 text-xs">
                        <span className="inline-flex items-center gap-1.5 font-semibold text-[var(--ink-secondary)]">
                          <FileCode className="h-3.5 w-3.5" /> Live Content Preview
                          {contentPreview?.subpath && (
                            <span className="font-mono-code text-[10px] text-indigo-600 dark:text-indigo-400">
                              ({contentPreview.subpath})
                            </span>
                          )}
                        </span>
                        <span className="font-mono-code text-[11px] text-[var(--ink-muted)]">
                          {contentPreview?.contentType || selectedAsset.mime_type}
                        </span>
                      </div>
                      {contentPreview ? (() => {
                        const tablePreview = contentPreview.contentType.includes(MIME_TYPES.tablePreview)
                          ? parseTablePreview(contentPreview.text)
                          : null;
                        if (tablePreview) {
                          return (
                            <DataTableExplorer
                              datasetKey={`${selectedAsset.id}:${contentPreview.subpath || ''}`}
                              title={contentPreview.subpath || selectedAsset.title}
                              formatLabel={tablePreview.format.toUpperCase()}
                              columns={tablePreview.columns}
                              rows={tablePreview.rows}
                              totalRows={tablePreview.total_rows}
                              truncated={tablePreview.truncated}
                            />
                          );
                        }
                        const binPreview = contentPreview.contentType.includes(MIME_TYPES.binaryPreview)
                          ? parseBinaryPreview(contentPreview.text)
                          : null;
                        if (binPreview) {
                          return (
                            <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-4 text-xs text-[var(--ink-secondary)]">
                              Binary content ({binPreview.mime_type}, {formatBytes(binPreview.byte_size)}) cannot be rendered as plain text. Query via SQL Studio or download raw bytes.
                            </div>
                          );
                        }
                        if (
                          contentPreview.contentType.includes('markdown') ||
                          (contentPreview.subpath || selectedAsset.remote_prefix).endsWith('.md')
                        ) {
                          return <MarkdownView content={contentPreview.text} />;
                        }
                        return (
                          <pre className="font-mono-code max-h-[520px] overflow-auto rounded-xl bg-[#14171f] p-4 text-xs text-slate-200">
                            {contentPreview.text.slice(0, 40000)}
                          </pre>
                        );
                      })() : contentError ? (
                        <div className="rounded-xl bg-[var(--bg-canvas)] p-4 text-xs text-[var(--ink-muted)]">
                          {contentError}
                        </div>
                      ) : isDirectoryOrPrefixCollection(selectedAsset) ? (
                        <div className="rounded-xl border border-dashed border-[var(--border-hairline)] bg-[var(--bg-canvas)]/60 px-4 py-6 text-center text-xs text-[var(--ink-secondary)]">
                          This asset is a directory / cloud prefix collection ({selectedAsset.object_count} object(s)). Click <strong>Browse Files</strong> above and select a file to preview its content.
                        </div>
                      ) : (
                        <div className="py-8 text-center text-xs text-[var(--ink-muted)]">Loading content…</div>
                      )}
                    </div>
                  </div>
                ) : (
                  <div className="flex h-full items-center justify-center text-sm text-[var(--ink-muted)]">
                    Select an asset or register an external S3 / cloud / file:// URL.
                  </div>
                )}
              </div>
            )}

            {/* LENS 2B: VISUAL GALLERY & AIRTABLE CATALOG TABLE */}
            {lens === 'gallery' && (
              <div className="flex-1 overflow-y-auto p-5">
                <div className="mx-auto max-w-5xl space-y-4">
                  <div className="flex items-center justify-between">
                    <span className="text-xs font-semibold text-[var(--ink-secondary)]">
                      Showing {visibleAssets.length} asset{visibleAssets.length === 1 ? '' : 's'}
                    </span>
                    <div className="flex rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-xs">
                      <button
                        onClick={() => setGalleryFormat('cards')}
                        className={`inline-flex items-center gap-1 rounded-md px-2.5 py-1 ${
                          galleryFormat === 'cards' ? 'bg-[var(--bg-surface)] font-medium shadow-xs' : 'text-[var(--ink-muted)]'
                        }`}
                      >
                        <LayoutGrid className="h-3.5 w-3.5" /> Cards
                      </button>
                      <button
                        onClick={() => setGalleryFormat('table')}
                        className={`inline-flex items-center gap-1 rounded-md px-2.5 py-1 ${
                          galleryFormat === 'table' ? 'bg-[var(--bg-surface)] font-medium shadow-xs' : 'text-[var(--ink-muted)]'
                        }`}
                      >
                        <List className="h-3.5 w-3.5" /> Table
                      </button>
                    </div>
                  </div>

                  {galleryFormat === 'cards' ? (
                    <div className="grid gap-3 md:grid-cols-2">
                      {visibleAssets.map((a) => {
                        const described = a.descriptor.catalog_status === 'described';
                        const rules = linkedMemoriesByUri[a.uri] ?? [];
                        return (
                          <div
                            key={a.id}
                            className="flex flex-col justify-between rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 transition hover:border-indigo-400/60"
                          >
                            <div>
                              <div className="flex items-center justify-between gap-2 text-[10px]">
                                <div className="flex items-center gap-1.5">
                                  <span
                                    className={`h-2 w-2 rounded-full ${
                                      described ? 'bg-emerald-500' : 'bg-amber-500'
                                    }`}
                                  />
                                  <span className="rounded bg-sky-500/15 px-1.5 py-0.5 font-semibold text-sky-700 dark:text-sky-300">
                                    {a.kind}
                                  </span>
                                  <span className="rounded bg-indigo-500/12 px-1.5 py-0.5 font-medium text-indigo-700 dark:text-indigo-300">
                                    {a.descriptor.granularity}
                                  </span>
                                </div>
                                <span className="text-[var(--ink-muted)]">{formatBytes(a.byte_size)}</span>
                              </div>
                              <h3 className="mt-2 text-sm font-bold">{a.title}</h3>
                              <div className="mt-0.5 truncate font-mono-code text-[10px] text-indigo-600 dark:text-indigo-400">
                                {effectiveVirtualPath(a)}
                              </div>
                              <div className="mt-0.5 truncate font-mono-code text-[10px] text-[var(--ink-muted)]">
                                {a.uri}
                              </div>
                              <p className="mt-2 line-clamp-2 text-xs text-[var(--ink-secondary)]">
                                {a.descriptor.when_to_use || a.description || 'No semantic description yet.'}
                              </p>
                              {(a.descriptor.entities.length > 0 || rules.length > 0) && (
                                <div className="mt-2.5 flex flex-wrap gap-1">
                                  {a.descriptor.entities.slice(0, 3).map((en) => (
                                    <span
                                      key={en}
                                      className="rounded-full bg-[var(--bg-canvas)] px-2 py-0.5 font-mono-code text-[10px] text-[var(--ink-secondary)]"
                                    >
                                      {en}
                                    </span>
                                  ))}
                                  {rules.map((mk) => (
                                    <button
                                      key={mk}
                                      onClick={() => onOpenMemory(mk)}
                                      className="rounded-full bg-amber-500/15 px-2 py-0.5 font-mono-code text-[10px] text-amber-800 hover:underline dark:text-amber-300"
                                    >
                                      rule: {mk}
                                    </button>
                                  ))}
                                </div>
                              )}
                            </div>
                            <div className="mt-3 flex items-center justify-between border-t border-[var(--border-hairline)]/70 pt-2.5 text-[11px]">
                              <span
                                title={formatUpdatedMeta(a.updated_at).full}
                                className="inline-flex items-center gap-1 text-[var(--ink-muted)]"
                              >
                                <Clock className="h-3 w-3 shrink-0" />
                                Updated {formatUpdatedMeta(a.updated_at).short}
                              </span>
                              <button
                                onClick={() => {
                                  void selectAsset(a);
                                  setLens('inspector');
                                }}
                                className="inline-flex items-center gap-1 font-medium text-indigo-600 hover:underline dark:text-indigo-400"
                              >
                                Inspect Data Card <ArrowUpRight className="h-3 w-3" />
                              </button>
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  ) : (
                    <div className="overflow-auto rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)]">
                      <table className="w-full text-left text-xs">
                        <thead className="bg-[var(--bg-subtle)] text-[11px] text-[var(--ink-secondary)]">
                          <tr>
                            <th className="px-3 py-2 font-semibold">Asset & URI</th>
                            <th className="px-3 py-2 font-semibold">Virtual Folder</th>
                            <th className="px-3 py-2 font-semibold">Catalog Status</th>
                            <th className="px-3 py-2 font-semibold">Kind / Size</th>
                            <th className="px-3 py-2 font-semibold">When to Use</th>
                            <th className="px-3 py-2 font-semibold">Updated</th>
                            <th className="px-3 py-2 font-semibold">Rules</th>
                          </tr>
                        </thead>
                        <tbody>
                          {visibleAssets.map((a) => {
                            const rules = linkedMemoriesByUri[a.uri] ?? [];
                            return (
                              <tr
                                key={a.id}
                                onClick={() => {
                                  void selectAsset(a);
                                  setLens('inspector');
                                }}
                                className="cursor-pointer border-t border-[var(--border-hairline)]/70 hover:bg-[var(--bg-canvas)]"
                              >
                                <td className="px-3 py-2">
                                  <div className="font-semibold">{a.title}</div>
                                  <div className="font-mono-code text-[10px] text-[var(--ink-muted)]">{a.uri}</div>
                                </td>
                                <td className="px-3 py-2 font-mono-code text-[10px] text-indigo-600 dark:text-indigo-400">
                                  {effectiveVirtualPath(a)}
                                </td>
                                <td className="px-3 py-2">
                                  <span
                                    className={`rounded-full px-2 py-0.5 text-[10px] font-medium ${
                                      a.descriptor.catalog_status === 'described'
                                        ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                                        : 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                                    }`}
                                  >
                                    {a.descriptor.catalog_status}
                                  </span>
                                </td>
                                <td className="px-3 py-2">
                                  {a.kind} · {formatBytes(a.byte_size)}
                                </td>
                                <td className="max-w-xs truncate px-3 py-2 text-[var(--ink-secondary)]">
                                  {a.descriptor.when_to_use || a.description || '—'}
                                </td>
                                <td
                                  title={formatUpdatedMeta(a.updated_at).full}
                                  className="whitespace-nowrap px-3 py-2 text-[var(--ink-muted)]"
                                >
                                  {formatUpdatedMeta(a.updated_at).exact}
                                </td>
                                <td className="px-3 py-2 tabular-nums">{rules.length}</td>
                              </tr>
                            );
                          })}
                        </tbody>
                      </table>
                    </div>
                  )}
                </div>
              </div>
            )}

            {/* LENS 3: INTERACTIVE ASSET LINEAGE DAG */}
            {lens === 'lineage' && (
              <div className="flex-1 overflow-y-auto p-6">
                <div className="mx-auto max-w-6xl space-y-4">
                  <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 text-xs text-[var(--ink-secondary)]">
                    <span className="font-semibold text-[var(--ink-primary)]">Asset Lineage & Semantic Governance Flow:</span>{' '}
                    Upstream sources flow into zero-copy Data Assets & Collections governed by Control Plane Memories, and crystallize into reproducible SQL Recipes.
                  </div>

                  <div className="grid gap-4 lg:grid-cols-11 lg:items-start">
                    <div className="space-y-2 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 lg:col-span-3">
                      <div className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
                        Upstream Sources ({upstreamSources.length})
                      </div>
                      {upstreamSources.length === 0 ? (
                        <div className="rounded-xl border border-dashed border-[var(--border-hairline)] p-3 text-[11px] text-[var(--ink-muted)]">
                          No upstream <code className="font-mono-code">derived_from</code> links declared yet. Edit a Data Card to connect lineage.
                        </div>
                      ) : (
                        upstreamSources.map((src) => (
                          <div
                            key={src}
                            className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-2 font-mono-code text-[11px] break-all"
                          >
                            {src}
                          </div>
                        ))
                      )}
                    </div>

                    <div className="hidden justify-center pt-10 text-[var(--ink-muted)] lg:flex lg:col-span-1">
                      <ArrowRight className="h-5 w-5" />
                    </div>

                    <div className="space-y-2 rounded-2xl border border-indigo-500/30 bg-[var(--bg-surface)] p-4 lg:col-span-4">
                      <div className="text-xs font-semibold uppercase tracking-wider text-indigo-700 dark:text-indigo-300">
                        Data Assets & Governing Rules ({visibleAssets.length})
                      </div>
                      {visibleAssets.map((a) => {
                        const rules = linkedMemoriesByUri[a.uri] ?? [];
                        return (
                          <div
                            key={a.id}
                            className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3 text-xs"
                          >
                            <button
                              onClick={() => {
                                void selectAsset(a);
                                setLens('inspector');
                              }}
                              className="flex w-full items-center justify-between gap-2 text-left hover:text-indigo-600"
                            >
                              <span className="truncate font-semibold">{a.title}</span>
                              <span className="shrink-0 rounded bg-sky-500/15 px-1.5 py-0.5 text-[10px] text-sky-700 dark:text-sky-300">
                                {a.descriptor.granularity}
                              </span>
                            </button>
                            <div className="mt-0.5 truncate font-mono-code text-[10px] text-[var(--ink-muted)]">
                              {a.uri}
                            </div>
                            {rules.length > 0 && (
                              <div className="mt-2 flex flex-wrap gap-1">
                                {rules.map((mk) => (
                                  <button
                                    key={mk}
                                    onClick={() => onOpenMemory(mk)}
                                    className="inline-flex items-center gap-1 rounded-full bg-amber-500/15 px-2 py-0.5 font-mono-code text-[10px] text-amber-800 hover:underline dark:text-amber-300"
                                  >
                                    <Sparkles className="h-2.5 w-2.5" /> {mk}
                                  </button>
                                ))}
                              </div>
                            )}
                          </div>
                        );
                      })}
                    </div>

                    <div className="hidden justify-center pt-10 text-[var(--ink-muted)] lg:flex lg:col-span-1">
                      <ArrowRight className="h-5 w-5" />
                    </div>

                    <div className="space-y-2 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 lg:col-span-2">
                      <div className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
                        SQL Recipes ({recipes.length})
                      </div>
                      {recipes.length === 0 ? (
                        <div className="rounded-xl border border-dashed border-[var(--border-hairline)] p-3 text-[11px] text-[var(--ink-muted)]">
                          No saved SQL recipes yet.
                        </div>
                      ) : (
                        recipes.map((r) => (
                          <button
                            key={r.id}
                            onClick={() => {
                              setSql(r.body);
                              setSubTab('sql');
                            }}
                            className="w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2.5 text-left text-xs hover:border-indigo-400"
                          >
                            <div className="font-semibold">{r.title}</div>
                            <div className="mt-0.5 truncate font-mono-code text-[10px] text-[var(--ink-muted)]">
                              {r.tier}
                            </div>
                          </button>
                        ))
                      )}
                    </div>
                  </div>
                </div>
              </div>
            )}
          </div>
        </div>
      )}

      {/* SQL & RECIPES STUDIO */}
      {subTab === 'sql' && (
        <div className="flex flex-1 flex-col overflow-y-auto md:flex-row md:overflow-hidden">
          <aside className="flex max-h-56 w-full shrink-0 flex-col space-y-3 overflow-y-auto border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] p-3 md:max-h-none md:w-72 md:space-y-4 md:border-b-0 md:border-r">
            <div>
              <div className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
                Crystallized Tables ({tables.length})
              </div>
              <div className="mt-2 space-y-1.5 text-xs">
                {tables.map((t) => (
                  <button
                    key={t.name}
                    onClick={() => setSql(`SELECT * FROM ${t.name} LIMIT 100`)}
                    className="w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2.5 text-left hover:border-indigo-400"
                  >
                    <div className="font-mono-code font-semibold">{t.name}</div>
                    <div className="mt-0.5 text-[10px] text-[var(--ink-muted)]">
                      {t.row_count} rows · {t.columns.map((c) => c.name).join(', ')}
                    </div>
                  </button>
                ))}
                {tables.length === 0 && (
                  <div className="rounded-xl border border-dashed border-[var(--border-hairline)] p-3 text-[11px] text-[var(--ink-muted)]">
                    No crystallized tables in <code className="font-mono-code">cache/tables.db</code> yet. Agents create them via <code className="font-mono-code">query_or_recipe(action=&apos;create_table&apos;)</code>.
                  </div>
                )}
              </div>
            </div>

            <div>
              <div className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
                DataFusion Catalog ({catalog.filter((c) => c.source_kind !== 'tables_db').length})
              </div>
              <div className="mt-2 space-y-1.5 text-xs">
                {catalog
                  .filter((c) => c.source_kind !== 'tables_db')
                  .map((c) => (
                    <button
                      key={c.table_name}
                      onClick={() => {
                        setActiveChart(null);
                        setSql(c.sample_sql);
                      }}
                      className="w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2.5 text-left hover:border-indigo-400"
                    >
                      <div className="flex items-center justify-between gap-1.5">
                        <span className="truncate font-mono-code font-semibold">
                          {c.table_name}
                        </span>
                        <span className="shrink-0 rounded bg-sky-500/15 px-1.5 py-0.5 text-[10px] font-medium text-sky-700 dark:text-sky-300">
                          {c.format}
                        </span>
                      </div>
                      <div className="mt-0.5 truncate text-[10px] text-[var(--ink-muted)]">
                        {c.source_kind} · {c.title}
                      </div>
                    </button>
                  ))}
              </div>
            </div>

            <div>
              <div className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
                Saved SQL & Chart Recipes ({recipes.length})
              </div>
              <div className="mt-2 space-y-1.5 text-xs">
                {recipes.map((r) => (
                  <button
                    key={r.id}
                    onClick={() => void handleSelectRecipe(r)}
                    className="w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2.5 text-left hover:border-indigo-400"
                  >
                    <div className="flex items-center justify-between gap-1.5">
                      <span className="truncate font-semibold">{r.title}</span>
                      <span className="shrink-0 rounded bg-indigo-500/12 px-1.5 py-0.5 font-mono-code text-[10px] text-indigo-700 dark:text-indigo-300">
                        {r.tier}
                      </span>
                    </div>
                    <div className="font-mono-code truncate text-[10px] text-[var(--ink-muted)]">
                      {r.uri}
                    </div>
                  </button>
                ))}
              </div>
            </div>
          </aside>

          <div className="flex flex-1 flex-col overflow-hidden p-5 space-y-4">
            <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 space-y-3">
              <div className="flex items-center justify-between text-xs">
                <span className="font-semibold">
                  Embedded Apache DataFusion Unified Analytical SQL
                </span>
                <span className="text-[11px] text-[var(--ink-muted)]">
                  Read-only SELECT / WITH across tables.db + Local & Cloud Parquet/CSV/JSONL
                </span>
              </div>
              <textarea
                rows={5}
                value={sql}
                onChange={(e) => setSql(e.target.value)}
                className="font-mono-code w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3 text-xs"
              />
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <input
                    value={recipeTitle}
                    onChange={(e) => setRecipeTitle(e.target.value)}
                    placeholder="Save query as Recipe title…"
                    className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
                  />
                  <button
                    onClick={() => void handleSaveRecipe()}
                    className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] px-3 py-1.5 text-xs hover:bg-[var(--bg-subtle)]"
                  >
                    <Save className="h-3.5 w-3.5" /> Save Recipe
                  </button>
                  <button
                    disabled={matBusy}
                    onClick={() => void handleMaterialize()}
                    className="inline-flex items-center gap-1 rounded-lg border border-emerald-500/40 bg-emerald-500/10 px-3 py-1.5 text-xs font-medium text-emerald-700 hover:bg-emerald-500/20 disabled:opacity-50 dark:text-emerald-300"
                  >
                    <Sparkles className="h-3.5 w-3.5" />
                    {matBusy ? 'Materializing…' : 'Materialize Parquet'}
                  </button>
                </div>
                <button
                  onClick={() => void handleRunSql()}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 px-4 py-1.5 text-xs font-semibold text-white hover:bg-indigo-500"
                >
                  <Play className="h-3.5 w-3.5" /> Run SELECT
                </button>
              </div>
            </div>

            {matErr && (
              <div className="flex items-center gap-2 rounded-xl border border-rose-500/35 bg-rose-500/10 px-4 py-2.5 text-xs text-rose-700 dark:text-rose-300">
                <AlertTriangle className="h-4 w-4 shrink-0" /> {matErr}
              </div>
            )}

            {matReport && (
              <div
                className={`rounded-xl border px-4 py-2.5 text-xs ${
                  matReport.ok
                    ? 'border-emerald-500/35 bg-emerald-500/10 text-emerald-800 dark:text-emerald-200'
                    : 'border-rose-500/35 bg-rose-500/10 text-rose-700 dark:text-rose-300'
                }`}
              >
                <div className="font-semibold">
                  Materialized {matReport.asset_uri} ({matReport.verification_status}) ·{' '}
                  {matReport.row_count} rows · {formatBytes(matReport.byte_size)}
                </div>
                <div className="mt-0.5 truncate font-mono-code text-[10px]">
                  {matReport.storage_location} · assertions {matReport.assertions.passed_count}/
                  {matReport.assertions.total}
                </div>
              </div>
            )}

            {sqlErr && (
              <div className="flex items-center gap-2 rounded-xl border border-rose-500/35 bg-rose-500/10 px-4 py-2.5 text-xs text-rose-700 dark:text-rose-300">
                <AlertTriangle className="h-4 w-4 shrink-0" /> {sqlErr}
              </div>
            )}

            {activeChart && sqlRes && (
              <LiveChartView
                title={activeChart.title}
                chartType={activeChart.chart_type}
                xField={activeChart.x_field}
                yField={activeChart.y_field}
                rows={sqlRes.rows}
              />
            )}

            {sqlRes && (
              <div className="flex-1 overflow-auto rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)]">
                <table className="w-full text-left text-xs">
                  <thead className="sticky top-0 bg-[var(--bg-subtle)]">
                    <tr>
                      {sqlRes.columns.map((c) => (
                        <th key={c} className="font-mono-code border-b border-[var(--border-hairline)] px-3 py-2 font-semibold">
                          {c}
                        </th>
                      ))}
                    </tr>
                  </thead>
                  <tbody>
                    {sqlRes.rows.map((row, idx) => (
                      <tr key={idx} className="border-b border-[var(--border-hairline)]/60">
                        {sqlRes.columns.map((c) => (
                          <td key={c} className="font-mono-code px-3 py-1.5">
                            {row[c] === null || row[c] === undefined ? 'NULL' : String(row[c])}
                          </td>
                        ))}
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        </div>
      )}

      {/* Discovered Hook Candidates Modal */}
      {candsOpen && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/35 p-4"
          onClick={() => setCandsOpen(false)}
        >
          <div
            className="w-full max-w-2xl space-y-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5 shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between">
              <h3 className="text-sm font-semibold">Discovered Data Candidates (Zero-Copy)</h3>
              <button onClick={() => setCandsOpen(false)} className="rounded p-1 hover:bg-[var(--bg-subtle)]">
                <X className="h-4 w-4" />
              </button>
            </div>
            <p className="text-xs text-[var(--ink-secondary)]">
              Data files & cloud paths passively observed during Agent sessions. Indexing creates a metadata pointer + virtual folder tag while leaving the original file completely untouched.
            </p>
            {candsBusy ? (
              <div className="py-6 text-center text-xs text-[var(--ink-muted)]">Loading candidates…</div>
            ) : candidates.length === 0 ? (
              <div className="rounded-xl border border-dashed border-[var(--border-hairline)] p-4 text-center text-xs text-[var(--ink-muted)]">
                No pending unindexed data candidates.
              </div>
            ) : (
              <div className="max-h-96 space-y-2 overflow-y-auto">
                {candidates.map((c) => (
                  <div
                    key={c.path}
                    className="space-y-2 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3 text-xs"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="truncate font-mono-code font-medium">{c.path}</span>
                      <span className="shrink-0 rounded bg-sky-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-sky-700 dark:text-sky-300">
                        {c.kind_hint} · {formatBytes(c.byte_size)} · ×{c.seen_count}
                      </span>
                    </div>
                    <div className="flex flex-wrap items-center gap-2">
                      <input
                        list="wb-virtual-folders"
                        aria-label={`Virtual path for ${c.path}`}
                        value={candPaths[c.path]}
                        onChange={(e) =>
                          setCandPaths((prev) => ({ ...prev, [c.path]: e.target.value }))
                        }
                        placeholder="Virtual folder path (e.g. Analytics/Events)"
                        className="min-w-0 flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs"
                      />
                      <button
                        onClick={() => void handleIndexCandidate(c)}
                        className="rounded-lg bg-indigo-600 px-3 py-1 text-xs font-medium text-white hover:bg-indigo-500"
                      >
                        Index Zero-Copy
                      </button>
                      <button
                        onClick={() => void handleDismissCandidate(c.path)}
                        className="rounded-lg border border-[var(--border-hairline)] px-2.5 py-1 text-xs hover:bg-[var(--bg-subtle)]"
                      >
                        Dismiss
                      </button>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </div>
        </div>
      )}

      {/* Register External Asset Modal */}
      {regOpen && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/35 p-4"
          onClick={() => setRegOpen(false)}
        >
          <div
            className="w-full max-w-lg space-y-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5 shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between">
              <h3 className="text-sm font-semibold">Zero-Copy External Asset Registration</h3>
              <button onClick={() => setRegOpen(false)} className="rounded p-1 hover:bg-[var(--bg-subtle)]">
                <X className="h-4 w-4" />
              </button>
            </div>
            <p className="text-xs text-[var(--ink-secondary)]">
              Paste a local path (<code className="font-mono-code">~/Downloads/...</code>, <code className="font-mono-code">file:///...</code>) or S3 / R2 / object-storage URL. {APP_NAME} probes metadata in place without moving or copying your files.
            </p>
            <div className="space-y-2 text-xs">
              <input
                value={regUrl}
                onChange={(e) => setRegUrl(e.target.value)}
                placeholder="s3://bucket/path.parquet  or  https://bucket.s3.us-east-1.amazonaws.com/...  or  file:///..."
                className="font-mono-code w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-2"
              />
              <div className="grid gap-2 sm:grid-cols-2">
                <input
                  value={regTitle}
                  onChange={(e) => setRegTitle(e.target.value)}
                  placeholder="Display title (optional)"
                  className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                />
                <select
                  aria-label="Registration granularity"
                  value={regGranularity}
                  onChange={(e) => setRegGranularity(e.target.value)}
                  className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                >
                  <option value="">Granularity: auto</option>
                  <option value="artifact">artifact</option>
                  <option value="collection">collection</option>
                </select>
              </div>
              <input
                list="wb-virtual-folders"
                value={regVirtualPath}
                onChange={(e) => setRegVirtualPath(e.target.value)}
                placeholder="Virtual folder path (optional, e.g. Engineering/Benchmarks/Latency)"
                className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
              />
              <input
                value={regDesc}
                onChange={(e) => setRegDesc(e.target.value)}
                placeholder="Description / schema notes (optional)"
                className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
              />
              <input
                value={regWhenToUse}
                onChange={(e) => setRegWhenToUse(e.target.value)}
                placeholder="When to use this asset (optional Data Card)"
                className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
              />
              <div className="grid gap-2 sm:grid-cols-2">
                <input
                  value={regAliases}
                  onChange={(e) => setRegAliases(e.target.value)}
                  placeholder="Aliases (comma-separated)"
                  className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                />
                <input
                  value={regEntities}
                  onChange={(e) => setRegEntities(e.target.value)}
                  placeholder="Entities / symbols (comma-separated)"
                  className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                />
              </div>
              <input
                value={regLinkMem}
                onChange={(e) => setRegLinkMem(e.target.value)}
                placeholder="Link governing Memory keys (comma-separated, e.g. engineering.api-architecture)"
                className="font-mono-code w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
              />
            </div>

            {regResult && (
              <div
                className={`rounded-xl border p-3 text-xs ${
                  regResult.status === 'ok'
                    ? 'border-emerald-500/35 bg-emerald-500/10 text-emerald-800 dark:text-emerald-200'
                    : regResult.status === 'credentials_required'
                      ? 'border-amber-500/35 bg-amber-500/10 text-amber-800 dark:text-amber-200'
                      : 'border-rose-500/35 bg-rose-500/10 text-rose-700 dark:text-rose-300'
                }`}
              >
                <div className="font-semibold">Status: {String(regResult.status)}</div>
                {typeof regResult.hint === 'string' && <p className="mt-1">{regResult.hint}</p>}
                {typeof regResult.uri === 'string' && (
                  <p className="mt-1 font-mono-code">Registered as {regResult.uri}</p>
                )}
                {typeof regResult.error === 'string' && <p className="mt-1">{regResult.error}</p>}
              </div>
            )}

            <div className="flex justify-end gap-2">
              <button
                onClick={() => setRegOpen(false)}
                className="rounded-lg border border-[var(--border-hairline)] px-3 py-1.5 text-xs"
              >
                Close
              </button>
              <button
                disabled={regBusy}
                onClick={() => void handleRegisterUrl()}
                className="inline-flex items-center gap-1 rounded-lg bg-indigo-600 px-4 py-1.5 text-xs font-medium text-white hover:bg-indigo-500"
              >
                <Plus className="h-3.5 w-3.5" /> {regBusy ? 'Probing…' : 'Register Zero-Copy'}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
