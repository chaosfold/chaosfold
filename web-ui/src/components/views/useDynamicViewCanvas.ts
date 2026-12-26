import { useEffect, useMemo, useRef, useState } from 'react';
import { api } from '../../lib/api';
import {
  buildViewCategoryTree,
  effectiveViewCategory,
  sortViewsRecent,
} from '../../lib/viewTree';
import type { DetailDrawerSpec, ViewSnapshot, ViewSummary, WorkstreamRef } from '../../types';
import { computeRowKey } from './viewFormatters';

export interface SelectedRowState {
  query: string;
  keyCols: string[];
  key: string;
}

export interface SortOverride {
  blockId: string;
  column: string;
  dir: 'asc' | 'desc';
}

function useViewSnapshotLoader(
  targetUri: string,
  workstreamSlug: string | undefined,
  refreshTick: number
) {
  const [snapshot, setSnapshot] = useState<ViewSnapshot | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setSnapshot(null);
    setError(null);
  }, [targetUri]);

  useEffect(() => {
    let cancelled = false;
    api
      .runView(targetUri, workstreamSlug)
      .then((snap) => {
        if (cancelled) return;
        setSnapshot(snap);
        setError(null);
      })
      .catch((e: unknown) => {
        if (cancelled) return;
        setError(e instanceof Error ? e.message : String(e));
      });
    return () => {
      cancelled = true;
    };
  }, [targetUri, workstreamSlug, refreshTick]);

  return { snapshot, error };
}

function useDrawerRefLoader(
  linkedWsSlug: string,
  linkedRefId: string,
  refreshTick: number
): WorkstreamRef | null {
  const targetKey = linkedWsSlug && linkedRefId ? `${linkedWsSlug}\0${linkedRefId}` : '';
  const [loaded, setLoaded] = useState<{ key: string; ref: WorkstreamRef | null }>({
    key: '',
    ref: null,
  });

  useEffect(() => {
    if (!targetKey) {
      setLoaded({ key: '', ref: null });
      return;
    }
    let cancelled = false;
    api
      .getWorkstreamRef(linkedWsSlug, linkedRefId)
      .then((res) => {
        if (!cancelled) setLoaded({ key: targetKey, ref: res.ref });
      })
      .catch(() => {
        if (!cancelled) setLoaded({ key: targetKey, ref: null });
      });
    return () => {
      cancelled = true;
    };
  }, [targetKey, linkedWsSlug, linkedRefId, refreshTick]);

  return loaded.key === targetKey ? loaded.ref : null;
}

function extractDrawerLinks(
  selectedRow: Record<string, unknown> | null,
  drawerSpec?: DetailDrawerSpec
) {
  const read = (col?: string) => (selectedRow && col ? String(selectedRow[col] ?? '').trim() : '');
  return {
    linkedWsSlug: read(drawerSpec?.ref_link?.workstream_column),
    linkedRefId: read(drawerSpec?.ref_link?.ref_id_column),
    activeMemoryKey: read(drawerSpec?.memory_key_column),
  };
}

export function useDynamicViewCanvas(
  targetUri: string,
  workstreamSlug: string | undefined,
  refreshTick: number
) {
  const { snapshot, error } = useViewSnapshotLoader(targetUri, workstreamSlug, refreshTick);
  const [selectedRowState, setSelectedRowState] = useState<SelectedRowState | null>(null);
  const [filterValues, setFilterValues] = useState<Record<string, string>>({});
  const [sortOverride, setSortOverride] = useState<SortOverride | null>(null);
  const [copiedIdx, setCopiedIdx] = useState<number | null>(null);
  const [collapsedTables, setCollapsedTables] = useState<Record<string, boolean>>({});

  // Reset interactive UI state ONLY on explicit targetUri switch, NEVER on SSE `refreshTick`
  useEffect(() => {
    setSelectedRowState(null);
    setFilterValues({});
    setSortOverride(null);
    setCopiedIdx(null);
    setCollapsedTables({});
  }, [targetUri]);

  const drawerSpec = snapshot?.spec.detail_drawer;
  const selectedRow = useMemo(() => {
    if (!snapshot || !drawerSpec || !selectedRowState) return null;
    const rows = snapshot.queries[selectedRowState.query]?.rows ?? [];
    return rows.find((r) => computeRowKey(r, selectedRowState.keyCols) === selectedRowState.key) ?? null;
  }, [snapshot, drawerSpec, selectedRowState]);

  const { linkedWsSlug, linkedRefId, activeMemoryKey } = extractDrawerLinks(selectedRow, drawerSpec);
  const drawerRef = useDrawerRefLoader(linkedWsSlug, linkedRefId, refreshTick);

  return {
    snapshot, error, selectedRowState, setSelectedRowState, filterValues, setFilterValues,
    sortOverride, setSortOverride, copiedIdx, setCopiedIdx, collapsedTables, setCollapsedTables,
    drawerSpec, selectedRow, activeMemoryKey, drawerRef,
  };
}

function filterViewSummaries(
  views: ViewSummary[],
  search: string,
  mountFilter: 'all' | 'nav' | 'ws'
): ViewSummary[] {
  const q = search.trim().toLowerCase();
  return views.filter((v) => {
    if (mountFilter !== 'all' && v.mount !== mountFilter) return false;
    if (!q) return true;
    const hay = `${v.title} ${v.shorthand} ${v.uri} ${effectiveViewCategory(v)} ${v.workstream_slug ?? ''}`.toLowerCase();
    return hay.includes(q);
  });
}

export async function archiveBrokenDynamicView(uri: string): Promise<void> {
  await api.archiveBrokenView(uri);
}

export function useDynamicViewHub(
  initialViewUri: string | null | undefined,
  refreshTick: number,
  onSelectView?: (uri: string) => void
) {
  const onSelectRef = useRef(onSelectView);
  onSelectRef.current = onSelectView;
  const loadGenRef = useRef(0);
  const mountedRef = useRef(true);
  const [views, setViews] = useState<ViewSummary[]>([]);
  const [search, setSearch] = useState('');
  const [viewMode, setViewMode] = useState<'recent' | 'categories'>('recent');
  const [mountFilter, setMountFilter] = useState<'all' | 'nav' | 'ws'>('all');
  const [collapsedPaths, setCollapsedPaths] = useState<Set<string>>(() => new Set());
  const [selectedUri, setSelectedUri] = useState<string | null>(initialViewUri ?? null);
  const [mobileShowViews, setMobileShowViews] = useState(false);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      loadGenRef.current += 1;
    };
  }, []);

  const loadViews = async () => {
    const gen = ++loadGenRef.current;
    const res = await api.listViews({ scope: 'all' });
    if (!mountedRef.current || gen !== loadGenRef.current) return;
    const sorted = sortViewsRecent(res.items);
    setViews(sorted);
    setSelectedUri((prev) =>
      prev && sorted.some((v) => v.uri === prev) ? prev : (sorted[0]?.uri ?? null)
    );
  };

  useEffect(() => { void loadViews(); }, [refreshTick]);
  useEffect(() => { if (initialViewUri) setSelectedUri(initialViewUri); }, [initialViewUri]);
  useEffect(() => { if (selectedUri) onSelectRef.current?.(selectedUri); }, [selectedUri]);

  const filtered = useMemo(
    () => filterViewSummaries(views, search, mountFilter),
    [views, search, mountFilter]
  );
  const categoryTree = useMemo(() => buildViewCategoryTree(filtered), [filtered]);
  const navCount = useMemo(() => views.filter((v) => v.mount === 'nav').length, [views]);
  const toggleFolder = (path: string) => {
    setCollapsedPaths((prev) => {
      const next = new Set(prev);
      if (next.has(path)) next.delete(path);
      else next.add(path);
      return next;
    });
  };

  return {
    views, search, setSearch, viewMode, setViewMode, mountFilter, setMountFilter,
    collapsedPaths, selectedUri, setSelectedUri, mobileShowViews, setMobileShowViews,
    loadViews, filtered, categoryTree, navCount, wsCount: views.length - navCount, toggleFolder,
  };
}
