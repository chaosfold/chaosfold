import { useEffect, useMemo, useRef, useState, type MutableRefObject } from 'react';
import { api, formatApiError, getActiveScopeFilter, getActiveSpace } from '../../lib/api';
import type { SkillInspectResponse, SkillSummary } from '../../types';
import { buildSkillFileTree } from './skillTree';

interface SkillsGuardRefs {
  mountedRef: MutableRefObject<boolean>;
  selectionGenRef: MutableRefObject<number>;
  listReqGenRef: MutableRefObject<number>;
  detailReqGenRef: MutableRefObject<number>;
  scopeGenRef: MutableRefObject<number>;
  scopeReconcilingRef: MutableRefObject<boolean>;
  loadedSkillIdRef: MutableRefObject<string | null>;
  selectedFileRef: MutableRefObject<string>;
  selectedTargetRef: MutableRefObject<string | null>;
  filtersRef: MutableRefObject<{ query: string; includeInactive: boolean }>;
  detailRef: MutableRefObject<SkillInspectResponse | null>;
}

interface SkillsFetchParams extends SkillsGuardRefs {
  initialSkill: string | null;
  initialFile: string | null;
  query: string;
  includeInactive: boolean;
  selectedTarget: string | null;
  selectedFile: string;
  refreshTick: number;
  scopeGen: number;
  onSelectSkill?: (target: string, file: string) => void;
  setSkills: (skills: SkillSummary[]) => void;
  setSelectedTarget: (target: string | null) => void;
  setSelectedFile: (file: string) => void;
  setDetail: (detail: SkillInspectResponse | null) => void;
  setListError: (err: string | null) => void;
  setDetailError: (err: string | null) => void;
  resetPerSkillUi: () => void;
  resetFiltersForScope: () => void;
}

function canonicalSkillTarget(sk: { skill_id?: string; uri?: string; slug: string }): string {
  return sk.skill_id || sk.uri || sk.slug;
}

function useSkillsDetailSync(
  p: SkillsFetchParams,
  onSelectRef: MutableRefObject<((target: string, file: string) => void) | undefined>,
  detailTrigger: number
) {
  useEffect(() => {
    const target = p.selectedTarget;
    if (!target || p.scopeReconcilingRef.current) return;
    let active = true;
    const originSpace = getActiveSpace();
    const originScopeGen = p.scopeGenRef.current;
    const selGen = p.selectionGenRef.current;
    const detailGen = ++p.detailReqGenRef.current;
    const isStale = () =>
      !active ||
      selGen !== p.selectionGenRef.current ||
      detailGen !== p.detailReqGenRef.current ||
      originScopeGen !== p.scopeGenRef.current ||
      getActiveSpace() !== originSpace;
    void (async () => {
      try {
        const res = await api.inspectSkill(target, p.selectedFile);
        if (isStale()) return;
        const canon = canonicalSkillTarget(res);
        p.loadedSkillIdRef.current = canon;
        p.setDetail(res);
        p.setDetailError(null);
        if (target !== canon) p.setSelectedTarget(canon);
        onSelectRef.current?.(canon, res.selected_file);
      } catch (e) {
        if (!isStale()) p.setDetailError(e instanceof Error ? e.message : 'Failed to inspect skill');
      }
    })();
    return () => {
      active = false;
    };
  }, [p.selectedTarget, p.selectedFile, p.refreshTick, detailTrigger]);
}

function skillMatchesTarget(sk: SkillSummary, target: string): boolean {
  return sk.skill_id === target || sk.uri === target || sk.slug === target;
}

function reconcileSkillListSelection(
  skills: SkillSummary[],
  curTarget: string | null,
  scopeChanged: boolean,
  setSelectedTarget: (t: string | null) => void,
  setSelectedFile: (f: string) => void
) {
  if (!curTarget && skills.length > 0) {
    setSelectedTarget(canonicalSkillTarget(skills[0]));
    setSelectedFile('SKILL.md');
  } else if (scopeChanged && curTarget && !skills.some((s) => skillMatchesTarget(s, curTarget))) {
    if (skills.length > 0) {
      setSelectedTarget(canonicalSkillTarget(skills[0]));
      setSelectedFile('SKILL.md');
    } else {
      setSelectedTarget(null);
    }
  }
}

function useSkillsListSync(
  p: SkillsFetchParams,
  prevScopeSigRef: MutableRefObject<string>,
  pendingScopeReconcileRef: MutableRefObject<boolean>,
  onScopeChanged: () => void
) {
  useEffect(() => {
    let active = true;
    const originSpace = getActiveSpace();
    const originScopeGen = p.scopeGen;
    const listGen = ++p.listReqGenRef.current;
    const scopeSig = `${p.scopeGen}:${getActiveScopeFilter() ?? 'all'}`;
    const scopeChanged = prevScopeSigRef.current !== scopeSig;
    if (scopeChanged) {
      prevScopeSigRef.current = scopeSig;
      pendingScopeReconcileRef.current = true;
      p.scopeReconcilingRef.current = true;
      p.detailReqGenRef.current += 1;
      p.loadedSkillIdRef.current = null;
      p.resetFiltersForScope();
      p.setSkills([]);
      p.setDetail(null);
      p.setListError(null);
      p.resetPerSkillUi();
    }
    const needsReconcile = scopeChanged || pendingScopeReconcileRef.current;
    if (needsReconcile) {
      p.scopeReconcilingRef.current = true;
    }
    void (async () => {
      try {
        const { query, includeInactive } = p.filtersRef.current;
        const res = await api.listSkills(query || undefined, 100, includeInactive || undefined);
        if (
          !active ||
          listGen !== p.listReqGenRef.current ||
          originScopeGen !== p.scopeGenRef.current ||
          getActiveSpace() !== originSpace
        ) {
          return;
        }
        pendingScopeReconcileRef.current = false;
        p.scopeReconcilingRef.current = false;
        p.setSkills(res.skills);
        p.setListError(null);
        reconcileSkillListSelection(
          res.skills, p.selectedTargetRef.current, needsReconcile,
          p.setSelectedTarget, p.setSelectedFile
        );
        if (needsReconcile) onScopeChanged();
      } catch (e) {
        if (
          !active ||
          listGen !== p.listReqGenRef.current ||
          originScopeGen !== p.scopeGenRef.current ||
          getActiveSpace() !== originSpace
        ) {
          return;
        }
        if (needsReconcile) {
          p.setSelectedTarget(null);
        } else {
          p.scopeReconcilingRef.current = false;
        }
        p.setListError(e instanceof Error ? e.message : 'Failed to load skills');
      }
    })();
    return () => { active = false; };
  }, [p.query, p.includeInactive, p.refreshTick, p.scopeGen]);
}

function useSkillsSyncEffects(p: SkillsFetchParams, detailNonce: number) {
  const onSelectRef = useRef(p.onSelectSkill);
  const prevScopeSigRef = useRef(`${p.scopeGen}:${getActiveScopeFilter() ?? 'all'}`);
  const pendingScopeReconcileRef = useRef(false);
  const [scopeDetailTrigger, setScopeDetailTrigger] = useState(0);
  onSelectRef.current = p.onSelectSkill;

  useEffect(() => {
    if (!p.initialSkill) return;
    const cur = p.detailRef.current;
    const sameLoaded =
      cur !== null &&
      (cur.skill_id === p.initialSkill || cur.uri === p.initialSkill || cur.slug === p.initialSkill);
    if (!sameLoaded) p.setSelectedTarget(p.initialSkill);
    p.setSelectedFile(p.initialFile || 'SKILL.md');
  }, [p.initialSkill, p.initialFile]);

  // Reset per-skill interactive state ONLY when switching to a genuinely different skill,
  // preserving state across SSE refreshTick and short-slug -> canonical skill_id upgrades.
  useEffect(() => {
    if (p.selectedTarget && p.selectedTarget === p.loadedSkillIdRef.current) return;
    p.loadedSkillIdRef.current = null;
    p.setDetail(null);
    p.resetPerSkillUi();
  }, [p.selectedTarget]);

  useSkillsListSync(
    p,
    prevScopeSigRef,
    pendingScopeReconcileRef,
    () => setScopeDetailTrigger((n) => n + 1)
  );
  useSkillsDetailSync(p, onSelectRef, scopeDetailTrigger + detailNonce);
}

interface SkillsActionDeps extends SkillsGuardRefs {
  depReason: string;
  depReplacedBy: string;
  activeActionTokenRef: MutableRefObject<object | null>;
  setActionBusy: (v: boolean) => void;
  setSkills: (skills: SkillSummary[]) => void;
  setSelectedTarget: (target: string | null) => void;
  setSelectedFile: (file: string) => void;
  setDetail: (detail: SkillInspectResponse | null) => void;
  setDeprecating: (v: boolean) => void;
  setDepReason: (v: string) => void;
  setDepReplacedBy: (v: string) => void;
  setMatNotice: (v: string | null) => void;
  setError: (v: string | null) => void;
}

function isSameSkillContext(
  d: SkillsGuardRefs,
  originTarget: string,
  originScopeGen: number,
  originSpace: string
): boolean {
  const curTarget = d.selectedTargetRef.current;
  const curDetail = d.detailRef.current;
  const matchesOrigin =
    curTarget === originTarget ||
    (curDetail !== null &&
      (curDetail.skill_id === originTarget ||
        curDetail.uri === originTarget ||
        curDetail.slug === originTarget));
  return (
    d.mountedRef.current &&
    d.scopeGenRef.current === originScopeGen &&
    getActiveSpace() === originSpace &&
    matchesOrigin
  );
}

async function refreshSkillsAfterMutation(
  d: SkillsActionDeps,
  target: string,
  actionFile: string,
  actionGen: number,
  originScopeGen: number,
  originSpace: string
): Promise<void> {
  if (
    !d.mountedRef.current ||
    d.scopeGenRef.current !== originScopeGen ||
    getActiveSpace() !== originSpace
  ) {
    return;
  }
  const { query, includeInactive } = d.filtersRef.current;
  const listGen = ++d.listReqGenRef.current;
  const sameFile = d.selectionGenRef.current === actionGen;
  const detailGen = sameFile ? ++d.detailReqGenRef.current : -1;
  const listPromise = api.listSkills(query || undefined, 100, includeInactive || undefined);
  const inspPromise = detailGen >= 0 ? api.inspectSkill(target, actionFile) : Promise.resolve(null);
  const [listSettled, inspSettled] = await Promise.allSettled([listPromise, inspPromise]);
  const stillSameScope =
    d.mountedRef.current &&
    d.scopeGenRef.current === originScopeGen &&
    getActiveSpace() === originSpace;
  if (!stillSameScope) return;

  let refreshErr: string | null = null;
  if (listSettled.status === 'fulfilled') {
    if (d.listReqGenRef.current === listGen) {
      d.setSkills(listSettled.value.skills);
      reconcileSkillListSelection(
        listSettled.value.skills,
        d.selectedTargetRef.current,
        false,
        d.setSelectedTarget,
        d.setSelectedFile
      );
    }
  } else {
    refreshErr = formatApiError(listSettled.reason, 'Failed to refresh skill catalog');
  }
  if (inspSettled.status === 'fulfilled') {
    if (
      inspSettled.value &&
      d.selectionGenRef.current === actionGen &&
      d.detailReqGenRef.current === detailGen
    ) {
      d.loadedSkillIdRef.current = canonicalSkillTarget(inspSettled.value);
      d.setDetail(inspSettled.value);
    }
  } else if (detailGen >= 0 && d.selectionGenRef.current === actionGen) {
    refreshErr = refreshErr ?? formatApiError(inspSettled.reason, 'Failed to refresh skill details');
  }
  if (refreshErr && isSameSkillContext(d, target, originScopeGen, originSpace)) {
    d.setError(`Action succeeded, but refresh failed: ${refreshErr}`);
  }
}

function createSkillsActions(d: SkillsActionDeps) {
  const runAction = async (
    target: string,
    fallbackErr: string,
    exec: (originScopeGen: number, originSpace: string) => Promise<void>
  ) => {
    if (d.activeActionTokenRef.current !== null) return;
    const originSpace = getActiveSpace();
    const originScopeGen = d.scopeGenRef.current;
    const actionGen = d.selectionGenRef.current;
    const actionFile = d.selectedFileRef.current;
    const token = {};
    d.activeActionTokenRef.current = token;
    d.setActionBusy(true);
    d.setError(null);
    d.setMatNotice(null);
    try {
      await exec(originScopeGen, originSpace);
      await refreshSkillsAfterMutation(d, target, actionFile, actionGen, originScopeGen, originSpace);
    } catch (e) {
      if (isSameSkillContext(d, target, originScopeGen, originSpace)) {
        d.setError(e instanceof Error ? e.message : fallbackErr);
      }
    } finally {
      if (d.activeActionTokenRef.current === token) {
        d.activeActionTokenRef.current = null;
        if (d.mountedRef.current) d.setActionBusy(false);
      }
    }
  };

  const handleMaterialize = (target: string) =>
    runAction(target, 'Failed to materialize skill', async (originScopeGen, originSpace) => {
      const res = await api.useSkill(target);
      if (isSameSkillContext(d, target, originScopeGen, originSpace)) {
        d.setMatNotice(
          `Materialized to ${res.local_dir} (${res.cache_hit ? 'cache hit' : 'unpacked'})`
        );
      }
    });

  const handleLifecycle = (action: 'disable' | 'enable' | 'deprecate', target: string) =>
    runAction(target, 'Failed to update skill lifecycle', async (originScopeGen, originSpace) => {
      const opts =
        action === 'deprecate'
          ? {
              reason: d.depReason.trim() || undefined,
              replaced_by: d.depReplacedBy.trim() || undefined,
            }
          : undefined;
      const res = await api.setSkillLifecycle(action, target, opts);
      if (isSameSkillContext(d, target, originScopeGen, originSpace)) {
        d.setDeprecating(false);
        d.setDepReason('');
        d.setDepReplacedBy('');
        d.setMatNotice(
          `Lifecycle updated: ${res.lifecycle_status}${res.cache_purged ? ' (local cache purged)' : ''}`
        );
      }
    });

  return { handleMaterialize, handleLifecycle };
}

function useSkillUiState() {
  const [collapsedDirs, setCollapsedDirs] = useState<Record<string, boolean>>({});
  const [viewMode, setViewMode] = useState<'rendered' | 'raw'>('rendered');
  const [deprecating, setDeprecating] = useState(false);
  const [depReason, setDepReason] = useState('');
  const [depReplacedBy, setDepReplacedBy] = useState('');
  const [matNotice, setMatNotice] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [actionBusy, setActionBusy] = useState(false);
  const activeActionTokenRef = useRef<object | null>(null);

  const resetPerSkillUi = () => {
    setCollapsedDirs({});
    setViewMode('rendered');
    setDeprecating(false);
    setDepReason('');
    setDepReplacedBy('');
    setMatNotice(null);
    setError(null);
    activeActionTokenRef.current = null;
    setActionBusy(false);
  };

  const toggleDir = (dirPath: string) => {
    setCollapsedDirs((prev) => ({ ...prev, [dirPath]: !prev[dirPath] }));
  };

  return {
    collapsedDirs,
    viewMode,
    setViewMode,
    deprecating,
    setDeprecating,
    depReason,
    setDepReason,
    depReplacedBy,
    setDepReplacedBy,
    matNotice,
    setMatNotice,
    error,
    setError,
    actionBusy,
    setActionBusy,
    activeActionTokenRef,
    resetPerSkillUi,
    toggleDir,
  };
}

function useSkillsGuardRefs(
  selectedTarget: string | null,
  selectedFile: string,
  query: string,
  includeInactive: boolean,
  detail: SkillInspectResponse | null,
  scopeGen: number
): SkillsGuardRefs {
  const mountedRef = useRef(true);
  const selectionGenRef = useRef(0);
  const listReqGenRef = useRef(0);
  const detailReqGenRef = useRef(0);
  const scopeGenRef = useRef(scopeGen);
  scopeGenRef.current = scopeGen;
  const scopeReconcilingRef = useRef(false);
  const loadedSkillIdRef = useRef<string | null>(null);
  const prevSelectionRef = useRef({ target: selectedTarget ?? '', file: selectedFile });
  const selectedFileRef = useRef(selectedFile);
  selectedFileRef.current = selectedFile;
  const selectedTargetRef = useRef(selectedTarget);
  selectedTargetRef.current = selectedTarget;
  const filtersRef = useRef({ query, includeInactive });
  filtersRef.current = { query, includeInactive };
  const detailRef = useRef<SkillInspectResponse | null>(detail);
  detailRef.current = detail;

  const curTarget = selectedTarget ?? '';
  if (
    prevSelectionRef.current.target !== curTarget ||
    prevSelectionRef.current.file !== selectedFile
  ) {
    const fileChanged = prevSelectionRef.current.file !== selectedFile;
    prevSelectionRef.current = { target: curTarget, file: selectedFile };
    if (fileChanged || !curTarget || curTarget !== loadedSkillIdRef.current) {
      selectionGenRef.current += 1;
    }
  }
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      selectionGenRef.current += 1;
      listReqGenRef.current += 1;
      detailReqGenRef.current += 1;
    };
  }, []);

  return {
    mountedRef,
    selectionGenRef,
    listReqGenRef,
    detailReqGenRef,
    scopeGenRef,
    scopeReconcilingRef,
    loadedSkillIdRef,
    selectedFileRef,
    selectedTargetRef,
    filtersRef,
    detailRef,
  };
}

export function useSkillsStudio(
  initialSkill: string | null,
  initialFile: string | null,
  refreshTick: number,
  onSelectSkill?: (target: string, file: string) => void,
  scopeGen = 0
) {
  const [skills, setSkills] = useState<SkillSummary[]>([]);
  const [query, setQuery] = useState('');
  const [includeInactive, setIncludeInactive] = useState(false);
  const [listError, setListError] = useState<string | null>(null);
  const [detailNonce, setDetailNonce] = useState(0);
  const [selectedTarget, setSelectedTarget] = useState<string | null>(initialSkill || null);
  const [selectedFile, setSelectedFileRaw] = useState<string>(initialFile || 'SKILL.md');
  const [detail, setDetail] = useState<SkillInspectResponse | null>(null);
  const ui = useSkillUiState();
  const guards = useSkillsGuardRefs(
    selectedTarget,
    selectedFile,
    query,
    includeInactive,
    detail,
    scopeGen
  );
  const setSelectedFile = (file: string) => {
    setSelectedFileRaw(file);
    setDetailNonce((n) => n + 1);
  };
  const resetFiltersForScope = () => {
    guards.filtersRef.current = { query: '', includeInactive: false };
    setQuery('');
    setIncludeInactive(false);
  };
  useSkillsSyncEffects(
    {
      ...guards, initialSkill, initialFile, query, includeInactive, selectedTarget, selectedFile,
      refreshTick, scopeGen, onSelectSkill, setSkills, setSelectedTarget,
      setSelectedFile: setSelectedFileRaw, setDetail,
      setListError, setDetailError: ui.setError, resetPerSkillUi: ui.resetPerSkillUi,
      resetFiltersForScope,
    },
    detailNonce
  );

  const fileTree = useMemo(
    () => (detail ? buildSkillFileTree(detail.files, detail.file_sizes) : null),
    [detail]
  );
  const actions = createSkillsActions({
    ...guards, depReason: ui.depReason, depReplacedBy: ui.depReplacedBy,
    activeActionTokenRef: ui.activeActionTokenRef, setActionBusy: ui.setActionBusy,
    setSkills, setSelectedTarget, setSelectedFile: setSelectedFileRaw, setDetail,
    setDeprecating: ui.setDeprecating, setDepReason: ui.setDepReason,
    setDepReplacedBy: ui.setDepReplacedBy, setMatNotice: ui.setMatNotice, setError: ui.setError,
  });
  const selectSkill = (target: string) => {
    setSelectedTarget(target);
    setSelectedFileRaw('SKILL.md');
    setDetailNonce((n) => n + 1);
  };

  return {
    skills, query, setQuery, includeInactive, setIncludeInactive, selectedTarget,
    selectedSlug: detail?.slug ?? selectedTarget, setSelectedFile, selectSkill,
    detail, fileTree, ...ui, error: ui.error || listError, ...actions,
  };
}
