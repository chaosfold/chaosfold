import { useEffect, useMemo, useRef, useState, type MutableRefObject } from 'react';
import { api } from '../../lib/api';
import type { SkillInspectResponse, SkillSummary } from '../../types';
import { buildSkillFileTree } from './skillTree';

interface SkillsGuardRefs {
  mountedRef: MutableRefObject<boolean>;
  selectionGenRef: MutableRefObject<number>;
  listReqGenRef: MutableRefObject<number>;
  selectedFileRef: MutableRefObject<string>;
}

interface SkillsFetchParams extends SkillsGuardRefs {
  initialSkill: string | null;
  initialFile: string | null;
  query: string;
  includeInactive: boolean;
  selectedSlug: string | null;
  selectedFile: string;
  refreshTick: number;
  onSelectSkill?: (slug: string, file: string) => void;
  setSkills: (skills: SkillSummary[]) => void;
  setSelectedSlug: (slug: string | null) => void;
  setSelectedFile: (file: string) => void;
  setDetail: (detail: SkillInspectResponse | null) => void;
  setError: (err: string | null) => void;
  resetPerSkillUi: () => void;
}

function useSkillsSyncEffects(p: SkillsFetchParams) {
  const selectedSlugRef = useRef(p.selectedSlug);
  const onSelectRef = useRef(p.onSelectSkill);
  selectedSlugRef.current = p.selectedSlug;
  onSelectRef.current = p.onSelectSkill;

  useEffect(() => {
    if (p.initialSkill) {
      p.setSelectedSlug(p.initialSkill);
      p.setSelectedFile(p.initialFile || 'SKILL.md');
    }
  }, [p.initialSkill, p.initialFile]);

  // Reset per-skill interactive state ONLY when switching skills, never on SSE refreshTick.
  useEffect(() => {
    p.setDetail(null);
    p.resetPerSkillUi();
  }, [p.selectedSlug]);

  useEffect(() => {
    let active = true;
    const listGen = ++p.listReqGenRef.current;
    void (async () => {
      try {
        const res = await api.listSkills(p.query || undefined, 100, p.includeInactive || undefined);
        if (!active || listGen !== p.listReqGenRef.current) return;
        p.setSkills(res.skills);
        if (!selectedSlugRef.current && res.skills.length > 0) {
          p.setSelectedSlug(res.skills[0].slug);
          p.setSelectedFile('SKILL.md');
        }
      } catch (e) {
        if (!active || listGen !== p.listReqGenRef.current) return;
        p.setError(e instanceof Error ? e.message : 'Failed to load skills');
      }
    })();
    return () => {
      active = false;
    };
  }, [p.query, p.includeInactive, p.refreshTick]);

  useEffect(() => {
    const slug = p.selectedSlug;
    if (!slug) return;
    let active = true;
    const selGen = p.selectionGenRef.current;
    void (async () => {
      try {
        const res = await api.inspectSkill(slug, p.selectedFile);
        if (!active || selGen !== p.selectionGenRef.current) return;
        p.setDetail(res);
        p.setError(null);
        onSelectRef.current?.(res.slug, res.selected_file);
      } catch (e) {
        if (!active || selGen !== p.selectionGenRef.current) return;
        p.setError(e instanceof Error ? e.message : 'Failed to inspect skill');
      }
    })();
    return () => {
      active = false;
    };
  }, [p.selectedSlug, p.selectedFile, p.refreshTick]);
}

interface SkillsActionDeps extends SkillsGuardRefs {
  query: string;
  includeInactive: boolean;
  depReason: string;
  depReplacedBy: string;
  setSkills: (skills: SkillSummary[]) => void;
  setDetail: (detail: SkillInspectResponse | null) => void;
  setDeprecating: (v: boolean) => void;
  setDepReason: (v: string) => void;
  setDepReplacedBy: (v: string) => void;
  setMatNotice: (v: string | null) => void;
  setError: (v: string | null) => void;
}

function createSkillsActions(d: SkillsActionDeps) {
  const isSameSelection = (gen: number) =>
    d.mountedRef.current && d.selectionGenRef.current === gen;

  const refreshAfterMutation = async (slug: string, actionFile: string, actionGen: number) => {
    const listGen = ++d.listReqGenRef.current;
    const listPromise = api.listSkills(d.query || undefined, 100, d.includeInactive || undefined);
    const inspPromise = isSameSelection(actionGen) ? api.inspectSkill(slug, actionFile) : null;
    const listRes = await listPromise;
    if (d.mountedRef.current && d.listReqGenRef.current === listGen) {
      d.setSkills(listRes.skills);
    }
    if (inspPromise) {
      const inspRes = await inspPromise;
      if (isSameSelection(actionGen)) d.setDetail(inspRes);
    }
  };

  const handleMaterialize = async (slug: string) => {
    const actionGen = d.selectionGenRef.current;
    const actionFile = d.selectedFileRef.current;
    try {
      const res = await api.useSkill(slug);
      if (isSameSelection(actionGen)) {
        d.setMatNotice(
          `Materialized to ${res.local_dir} (${res.cache_hit ? 'cache hit' : 'unpacked'})`
        );
      }
      await refreshAfterMutation(slug, actionFile, actionGen);
    } catch (e) {
      if (isSameSelection(actionGen)) {
        d.setError(e instanceof Error ? e.message : 'Failed to materialize skill');
      }
    }
  };

  const handleLifecycle = async (action: 'disable' | 'enable' | 'deprecate', slug: string) => {
    const actionGen = d.selectionGenRef.current;
    const actionFile = d.selectedFileRef.current;
    try {
      const opts =
        action === 'deprecate'
          ? {
              reason: d.depReason.trim() || undefined,
              replaced_by: d.depReplacedBy.trim() || undefined,
            }
          : undefined;
      const res = await api.setSkillLifecycle(action, slug, opts);
      if (isSameSelection(actionGen)) {
        d.setDeprecating(false);
        d.setDepReason('');
        d.setDepReplacedBy('');
        d.setMatNotice(
          `Lifecycle updated: ${res.lifecycle_status}${res.cache_purged ? ' (local cache purged)' : ''}`
        );
      }
      await refreshAfterMutation(slug, actionFile, actionGen);
    } catch (e) {
      if (isSameSelection(actionGen)) {
        d.setError(e instanceof Error ? e.message : 'Failed to update skill lifecycle');
      }
    }
  };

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

  const resetPerSkillUi = () => {
    setCollapsedDirs({});
    setViewMode('rendered');
    setDeprecating(false);
    setDepReason('');
    setDepReplacedBy('');
    setMatNotice(null);
    setError(null);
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
    resetPerSkillUi,
    toggleDir,
  };
}

export function useSkillsStudio(
  initialSkill: string | null,
  initialFile: string | null,
  refreshTick: number,
  onSelectSkill?: (slug: string, file: string) => void
) {
  const [skills, setSkills] = useState<SkillSummary[]>([]);
  const [query, setQuery] = useState('');
  const [includeInactive, setIncludeInactive] = useState(false);
  const [selectedSlug, setSelectedSlug] = useState<string | null>(initialSkill || null);
  const [selectedFile, setSelectedFile] = useState<string>(initialFile || 'SKILL.md');
  const [detail, setDetail] = useState<SkillInspectResponse | null>(null);
  const ui = useSkillUiState();

  const mountedRef = useRef(true);
  const selectionGenRef = useRef(0);
  const listReqGenRef = useRef(0);
  const prevSelectionKeyRef = useRef(`${selectedSlug ?? ''}\0${selectedFile}`);
  const selectedFileRef = useRef(selectedFile);
  selectedFileRef.current = selectedFile;
  const curSelectionKey = `${selectedSlug ?? ''}\0${selectedFile}`;
  if (prevSelectionKeyRef.current !== curSelectionKey) {
    prevSelectionKeyRef.current = curSelectionKey;
    selectionGenRef.current += 1;
  }
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      selectionGenRef.current += 1;
      listReqGenRef.current += 1;
    };
  }, []);

  const guards: SkillsGuardRefs = { mountedRef, selectionGenRef, listReqGenRef, selectedFileRef };
  useSkillsSyncEffects({
    ...guards,
    initialSkill, initialFile, query, includeInactive, selectedSlug, selectedFile,
    refreshTick, onSelectSkill, setSkills, setSelectedSlug, setSelectedFile, setDetail,
    setError: ui.setError, resetPerSkillUi: ui.resetPerSkillUi,
  });

  const fileTree = useMemo(
    () => (detail ? buildSkillFileTree(detail.files, detail.file_sizes) : null),
    [detail]
  );

  const actions = createSkillsActions({
    ...guards,
    query, includeInactive, depReason: ui.depReason, depReplacedBy: ui.depReplacedBy,
    setSkills, setDetail, setDeprecating: ui.setDeprecating, setDepReason: ui.setDepReason,
    setDepReplacedBy: ui.setDepReplacedBy, setMatNotice: ui.setMatNotice, setError: ui.setError,
  });

  const selectSkill = (slug: string) => {
    setSelectedSlug(slug);
    setSelectedFile('SKILL.md');
  };

  return {
    skills, query, setQuery, includeInactive, setIncludeInactive, selectedSlug,
    setSelectedFile, selectSkill, detail, fileTree, ...ui, ...actions,
  };
}
