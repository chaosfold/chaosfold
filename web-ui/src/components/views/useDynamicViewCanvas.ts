import { useEffect, useMemo, useRef, useState, type MutableRefObject } from 'react';
import { api, ApiError, formatApiError } from '../../lib/api';
import {
  buildViewCategoryTree,
  effectiveViewCategory,
  sortViewsRecent,
} from '../../lib/viewTree';
import type {
  DetailDrawerSpec,
  ViewDiagnostic,
  ViewSnapshot,
  ViewSummary,
  WorkstreamRef,
} from '../../types';
import { computeRowKey } from './viewFormatters';

export interface BrokenViewValidation {
  uri: string;
  revision: string;
  archivable: boolean;
  diagnostics: ViewDiagnostic[];
}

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

function parseBrokenViewValidation(err: unknown, fallbackUri: string): BrokenViewValidation | null {
  if (!(err instanceof ApiError) || err.status !== 422 || !err.body || typeof err.body !== 'object') {
    return null;
  }
  const obj = err.body as Record<string, unknown>;
  const rawDiags = Array.isArray(obj.diagnostics) ? obj.diagnostics : [];
  const diagnostics: ViewDiagnostic[] = rawDiags.filter(
    (d): d is ViewDiagnostic =>
      Boolean(d) && typeof d === 'object' && typeof (d as Record<string, unknown>).message === 'string'
  );
  const rev = typeof obj.view_revision === 'string' ? obj.view_revision.trim() : '';
  if (diagnostics.length === 0 || !rev) return null;
  const uri =
    typeof obj.view_uri === 'string' && obj.view_uri.trim() ? obj.view_uri.trim() : fallbackUri;
  const archivable = obj.archivable !== false;
  return { uri, revision: rev, archivable, diagnostics };
}

function useViewSnapshotLoader(
  targetUri: string,
  workstreamSlug: string | undefined,
  refreshTick: number,
  reloadNonce: number,
  suppressedUrisRef?: MutableRefObject<Map<string, Set<symbol>>>,
  scopeGen = 0
) {
  const [snapshot, setSnapshot] = useState<ViewSnapshot | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [brokenValidation, setBrokenValidation] = useState<BrokenViewValidation | null>(null);

  useEffect(() => {
    setSnapshot(null);
    setError(null);
    setBrokenValidation(null);
  }, [targetUri, scopeGen]);

  useEffect(() => {
    const isSuppressed = () => (suppressedUrisRef?.current.get(targetUri)?.size ?? 0) > 0;
    if (isSuppressed()) return;
    let cancelled = false;
    const controller = new AbortController();
    api
      .runView(targetUri, workstreamSlug, { signal: controller.signal })
      .then((snap) => {
        if (cancelled || isSuppressed()) return;
        setSnapshot(snap);
        setError(null);
        setBrokenValidation(null);
      })
      .catch((e: unknown) => {
        if (cancelled || controller.signal.aborted || isSuppressed()) {
          return;
        }
        const parsed = parseBrokenViewValidation(e, targetUri);
        setBrokenValidation(parsed);
        setError(parsed ? parsed.diagnostics[0].message : e instanceof Error ? e.message : String(e));
      });
    return () => {
      cancelled = true;
      controller.abort();
    };
  }, [targetUri, workstreamSlug, refreshTick, reloadNonce, suppressedUrisRef, scopeGen]);

  return { snapshot, error, brokenValidation };
}

export interface DrawerRefState {
  status: 'empty' | 'loading' | 'loaded' | 'error';
  ref: WorkstreamRef | null;
  error: string | null;
}

function useDrawerRefLoader(
  linkedWsSlug: string,
  linkedRefId: string,
  refreshTick: number
): DrawerRefState {
  const targetKey = linkedWsSlug && linkedRefId ? `${linkedWsSlug}\0${linkedRefId}` : '';
  const [loaded, setLoaded] = useState<{
    key: string;
    status: 'empty' | 'loaded' | 'error';
    ref: WorkstreamRef | null;
    error: string | null;
  }>({
    key: '',
    status: 'empty',
    ref: null,
    error: null,
  });

  useEffect(() => {
    if (!targetKey) {
      setLoaded({ key: '', status: 'empty', ref: null, error: null });
      return;
    }
    let cancelled = false;
    api
      .getWorkstreamRef(linkedWsSlug, linkedRefId)
      .then((res) => {
        if (!cancelled) setLoaded({ key: targetKey, status: 'loaded', ref: res.ref, error: null });
      })
      .catch((e: unknown) => {
        if (!cancelled) {
          setLoaded({
            key: targetKey,
            status: 'error',
            ref: null,
            error: formatApiError(e, 'Failed to load linked reference document'),
          });
        }
      });
    return () => {
      cancelled = true;
    };
  }, [targetKey, linkedWsSlug, linkedRefId, refreshTick]);

  if (!targetKey) return { status: 'empty', ref: null, error: null };
  if (loaded.key !== targetKey) return { status: 'loading', ref: null, error: null };
  return { status: loaded.status, ref: loaded.ref, error: loaded.error };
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
  refreshTick: number,
  reloadNonce = 0,
  suppressedUrisRef?: MutableRefObject<Map<string, Set<symbol>>>,
  scopeGen = 0
) {
  const { snapshot, error, brokenValidation } = useViewSnapshotLoader(
    targetUri,
    workstreamSlug,
    refreshTick,
    reloadNonce,
    suppressedUrisRef,
    scopeGen
  );
  const [selectedRowState, setSelectedRowState] = useState<SelectedRowState | null>(null);
  const [filterValues, setFilterValues] = useState<Record<string, string>>({});
  const [sortOverrides, setSortOverrides] = useState<Record<string, SortOverride>>({});
  const [copiedIdx, setCopiedIdx] = useState<number | null>(null);
  const [collapsedTables, setCollapsedTables] = useState<Record<string, boolean>>({});

  // Reset interactive UI state on explicit targetUri or scope switch, NEVER on SSE `refreshTick`
  useEffect(() => {
    setSelectedRowState(null);
    setFilterValues({});
    setSortOverrides({});
    setCopiedIdx(null);
    setCollapsedTables({});
  }, [targetUri, scopeGen]);

  useEffect(() => {
    setCopiedIdx(null);
  }, [selectedRowState]);

  const drawerSpec = snapshot?.spec.detail_drawer;
  const selectedRow = useMemo(() => {
    if (!snapshot || !drawerSpec || !selectedRowState) return null;
    if (drawerSpec.query && selectedRowState.query !== drawerSpec.query) return null;
    const rows = snapshot.queries[selectedRowState.query]?.rows ?? [];
    return rows.find((r) => computeRowKey(r, selectedRowState.keyCols) === selectedRowState.key) ?? null;
  }, [snapshot, drawerSpec, selectedRowState]);

  const { linkedWsSlug, linkedRefId, activeMemoryKey } = extractDrawerLinks(selectedRow, drawerSpec);
  const drawerRefState = useDrawerRefLoader(linkedWsSlug, linkedRefId, refreshTick);

  const setSortOverride = (next: SortOverride) =>
    setSortOverrides((prev) => ({ ...prev, [next.blockId]: next }));

  return {
    snapshot, error, brokenValidation, selectedRowState, setSelectedRowState, filterValues,
    setFilterValues, sortOverrides, setSortOverride, copiedIdx, setCopiedIdx, collapsedTables,
    setCollapsedTables, drawerSpec, selectedRow, activeMemoryKey, drawerRefState,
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

export async function archiveBrokenDynamicView(
  uri: string,
  expectedRevision?: string
): Promise<void> {
  if (expectedRevision) {
    await api.archiveBrokenView(uri, undefined, expectedRevision);
  } else {
    await api.archiveBrokenView(uri);
  }
}

async function executeLoadViewList(args: {
  scopeChanged: boolean;
  loadGenRef: MutableRefObject<number>;
  mountedRef: MutableRefObject<boolean>;
  pendingScopeReconcileRef: MutableRefObject<boolean>;
  viewsRef: MutableRefObject<ViewSummary[]>;
  setScopeReconciling: (v: boolean) => void;
  setViews: (v: ViewSummary[]) => void;
  setSelectedUri: React.Dispatch<React.SetStateAction<string | null>>;
  setLoading: (v: boolean) => void;
  setListError: (v: string | null) => void;
}) {
  const gen = ++args.loadGenRef.current;
  const reconciling = args.scopeChanged || args.pendingScopeReconcileRef.current;
  if (reconciling) {
    args.setScopeReconciling(true);
    args.viewsRef.current = [];
    args.setViews([]);
    args.setSelectedUri(null);
  }
  if (reconciling || args.viewsRef.current.length === 0) args.setLoading(true);
  args.setListError(null);
  try {
    const res = await api.listViews();
    if (!args.mountedRef.current || gen !== args.loadGenRef.current) return;
    const sorted = sortViewsRecent(res.items);
    args.viewsRef.current = sorted;
    args.setViews(sorted);
    args.pendingScopeReconcileRef.current = false;
    args.setScopeReconciling(false);
    args.setSelectedUri((prev) =>
      !reconciling && prev && sorted.some((v) => v.uri === prev) ? prev : (sorted[0]?.uri ?? null)
    );
  } catch (e) {
    if (!args.mountedRef.current || gen !== args.loadGenRef.current) return;
    args.pendingScopeReconcileRef.current = false;
    args.setScopeReconciling(false);
    args.setListError(formatApiError(e, 'Failed to load dynamic views'));
  } finally {
    if (args.mountedRef.current && gen === args.loadGenRef.current) args.setLoading(false);
  }
}

function useViewListLoader(
  initialViewUri: string | null | undefined,
  refreshTick: number,
  scopeGen: number
) {
  const loadGenRef = useRef(0);
  const mountedRef = useRef(true);
  const prevScopeGenRef = useRef(scopeGen);
  const pendingScopeReconcileRef = useRef(false);
  const [scopeReconciling, setScopeReconciling] = useState(false);
  const [views, setViews] = useState<ViewSummary[]>([]);
  const viewsRef = useRef<ViewSummary[]>(views);
  viewsRef.current = views;
  const [loading, setLoading] = useState(true);
  const [listError, setListError] = useState<string | null>(null);
  const [selectedUri, setSelectedUri] = useState<string | null>(initialViewUri ?? null);

  if (prevScopeGenRef.current !== scopeGen) {
    prevScopeGenRef.current = scopeGen;
    pendingScopeReconcileRef.current = true;
  }

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      loadGenRef.current += 1;
    };
  }, []);

  const loadViews = (scopeChanged = false) =>
    executeLoadViewList({
      scopeChanged, loadGenRef, mountedRef, pendingScopeReconcileRef, viewsRef,
      setScopeReconciling, setViews, setSelectedUri, setLoading, setListError,
    });

  useEffect(() => {
    void loadViews(pendingScopeReconcileRef.current);
  }, [refreshTick, scopeGen]);

  return {
    views, setViews, viewsRef, loading, listError, selectedUri, setSelectedUri, loadViews,
    scopeReconciling: scopeReconciling || pendingScopeReconcileRef.current,
  };
}

export function useDynamicViewHub(
  initialViewUri: string | null | undefined,
  refreshTick: number,
  onSelectView?: (uri: string | null) => void,
  scopeGen = 0
) {
  const onSelectRef = useRef(onSelectView);
  onSelectRef.current = onSelectView;
  const loader = useViewListLoader(initialViewUri, refreshTick, scopeGen);
  const [search, setSearch] = useState('');
  const [viewMode, setViewMode] = useState<'recent' | 'categories'>('recent');
  const [mountFilter, setMountFilter] = useState<'all' | 'nav' | 'ws'>('all');
  const [collapsedPaths, setCollapsedPaths] = useState<Set<string>>(() => new Set());
  const [mobileShowViews, setMobileShowViews] = useState(false);

  const prevScopeGenRef = useRef(scopeGen);
  useEffect(() => {
    if (prevScopeGenRef.current === scopeGen) return;
    prevScopeGenRef.current = scopeGen;
    setSearch('');
    setMountFilter('all');
  }, [scopeGen]);
  useEffect(() => { if (initialViewUri) loader.setSelectedUri(initialViewUri); }, [initialViewUri]);
  useEffect(() => { onSelectRef.current?.(loader.selectedUri); }, [loader.selectedUri]);

  const filtered = useMemo(
    () => filterViewSummaries(loader.views, search, mountFilter),
    [loader.views, search, mountFilter]
  );
  const categoryTree = useMemo(() => buildViewCategoryTree(filtered), [filtered]);
  const navCount = useMemo(() => loader.views.filter((v) => v.mount === 'nav').length, [loader.views]);
  const toggleFolder = (path: string) =>
    setCollapsedPaths((prev) => {
      const next = new Set(prev);
      if (next.has(path)) next.delete(path); else next.add(path);
      return next;
    });

  const handleViewArchived = (archivedUri?: string) => {
    if (archivedUri) {
      const next = loader.viewsRef.current.filter((v) => v.uri !== archivedUri);
      loader.viewsRef.current = next;
      loader.setViews(next);
      loader.setSelectedUri((cur) => (cur === archivedUri ? (next[0]?.uri ?? null) : cur));
    }
    void loader.loadViews();
  };

  return {
    views: loader.views, loading: loader.loading, listError: loader.listError,
    scopeReconciling: loader.scopeReconciling,
    search, setSearch, viewMode, setViewMode, mountFilter, setMountFilter,
    collapsedPaths, selectedUri: loader.selectedUri, setSelectedUri: loader.setSelectedUri,
    mobileShowViews, setMobileShowViews, loadViews: loader.loadViews, handleViewArchived,
    filtered, categoryTree, navCount, wsCount: loader.views.length - navCount, toggleFolder,
  };
}
