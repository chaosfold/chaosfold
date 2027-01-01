import { useRef, useState, type MutableRefObject } from 'react';
import {
  api,
  extractConflictActualRevision,
  formatApiError,
  getActiveSpace,
  isRevisionConflictError,
} from '../../lib/api';
import {
  useConflictRevisionTracker,
  type ConflictRevisionTracker,
} from '../../lib/useConflictRevisionTracker';
import type { Workstream, WorkstreamRef, WorkstreamRefMeta } from '../../types';
import {
  draftsFromWorkstream,
  EMPTY_DETAIL_BUNDLE,
  EMPTY_DRAFT_FIELDS,
  splitDraftLines,
  type WorkstreamDetailBundle,
  type WorkstreamDraftFields,
  type WorkstreamTabMode,
} from './workstreamModel';

export interface WorkstreamGuards {
  selectedSlugRef: MutableRefObject<string | null>;
  editingRef: MutableRefObject<boolean>;
  navGenRef: MutableRefObject<number>;
  editorGenRef: MutableRefObject<number>;
  scopeGenRef: MutableRefObject<number>;
  scopeReconcilingRef: MutableRefObject<boolean>;
  detailReqSeqRef: MutableRefObject<number>;
  refsReqSeqRef: MutableRefObject<number>;
  refDocReqSeqRef: MutableRefObject<number>;
  selectWorkstream: (slug: string | null) => void;
  runIfNav: (navGen: number, fn: () => void) => void;
  bumpResetSeqs: () => void;
}

export function useWorkstreamGuards(
  selectedSlug: string | null,
  setSelectedSlug: (slug: string | null) => void,
  scopeGen = 0
): WorkstreamGuards {
  const selectedSlugRef = useRef(selectedSlug);
  selectedSlugRef.current = selectedSlug;
  const editingRef = useRef(false);
  const navGenRef = useRef(0);
  const editorGenRef = useRef(0);
  const scopeGenRef = useRef(scopeGen);
  scopeGenRef.current = scopeGen;
  const scopeReconcilingRef = useRef(false);
  const detailReqSeqRef = useRef(0);
  const refsReqSeqRef = useRef(0);
  const refDocReqSeqRef = useRef(0);

  const selectWorkstream = (slug: string | null) => {
    if (selectedSlugRef.current === slug) return;
    selectedSlugRef.current = slug;
    navGenRef.current += 1;
    editorGenRef.current += 1;
    detailReqSeqRef.current += 1;
    refsReqSeqRef.current += 1;
    refDocReqSeqRef.current += 1;
    setSelectedSlug(slug);
  };

  const runIfNav = (navGen: number, fn: () => void) => {
    if (navGenRef.current === navGen) fn();
  };

  const bumpResetSeqs = () => {
    navGenRef.current += 1;
    editorGenRef.current += 1;
    detailReqSeqRef.current += 1;
    refsReqSeqRef.current += 1;
    refDocReqSeqRef.current += 1;
  };

  return {
    selectedSlugRef, editingRef, navGenRef, editorGenRef, scopeGenRef, scopeReconcilingRef,
    detailReqSeqRef, refsReqSeqRef, refDocReqSeqRef,
    selectWorkstream, runIfNav, bumpResetSeqs,
  };
}

export function useWorkstreamDetailLoader(
  guards: WorkstreamGuards,
  onSyncDrafts: (ws: Workstream) => void
) {
  const [bundle, setBundle] = useState<WorkstreamDetailBundle>(EMPTY_DETAIL_BUNDLE);
  const [detailError, setDetailError] = useState<string | null>(null);

  const clearBundle = () => {
    setBundle(EMPTY_DETAIL_BUNDLE);
    setDetailError(null);
  };

  const loadDetail = async (
    slug: string,
    opts?: { throwOnError?: boolean }
  ): Promise<WorkstreamDetailBundle | null> => {
    const originSpace = getActiveSpace();
    const originScopeGen = guards.scopeGenRef.current;
    if (guards.scopeReconcilingRef.current || guards.selectedSlugRef.current !== slug) return null;
    const reqSeq = ++guards.detailReqSeqRef.current;
    const isCurrent = () =>
      reqSeq === guards.detailReqSeqRef.current &&
      getActiveSpace() === originSpace &&
      guards.scopeGenRef.current === originScopeGen &&
      !guards.scopeReconcilingRef.current &&
      guards.selectedSlugRef.current === slug;
    try {
      const res = await api.getWorkstreamDetail(slug);
      if (!isCurrent()) return null;
      const nextBundle: WorkstreamDetailBundle = {
        detail: res.workstream,
        parentWorkstream: res.parent_workstream ?? null,
        inheritedCautions: res.inherited_cautions ?? [],
        upstreamDeps: res.upstream_dependencies ?? [],
        downstreamDeps: res.downstream_dependents ?? [],
        subDag: res.sub_workstreams_dag ?? null,
        refsTotal: res.refs_total,
        refsPreview: res.refs_preview,
        todos: res.todos,
        learnings: res.learnings,
        pendingCorrections: res.pending_corrections ?? [],
        structuredArtifacts: res.structured_artifacts ?? [],
        linkedAssets: res.linked_assets ?? [],
        activeViews: res.active_views ?? [],
        timeline: res.timeline ?? [],
        activitySummary: res.activity_summary ?? null,
      };
      setDetailError(null);
      setBundle(nextBundle);
      if (!guards.editingRef.current) onSyncDrafts(res.workstream);
      return nextBundle;
    } catch (err) {
      if (!isCurrent()) return null;
      setDetailError(formatApiError(err, `Failed to load workstream "${slug}"`));
      if (opts?.throwOnError) throw err;
      return null;
    }
  };

  return { bundle, detailError, setDetailError, loadDetail, clearBundle };
}

async function executeLoadWorkstreamRefs(args: {
  slug: string;
  q: string;
  page: number;
  guards: WorkstreamGuards;
  setRefsList: (v: WorkstreamRefMeta[]) => void;
  setRefsListTotal: (v: number) => void;
  setRefsError: (v: string | null) => void;
}) {
  if (args.guards.scopeReconcilingRef.current || args.guards.selectedSlugRef.current !== args.slug) {
    return;
  }
  const reqSeq = ++args.guards.refsReqSeqRef.current;
  const originSpace = getActiveSpace();
  const originScopeGen = args.guards.scopeGenRef.current;
  const isAlive = () =>
    reqSeq === args.guards.refsReqSeqRef.current &&
    getActiveSpace() === originSpace &&
    args.guards.scopeGenRef.current === originScopeGen &&
    !args.guards.scopeReconcilingRef.current &&
    args.guards.selectedSlugRef.current === args.slug;
  try {
    const res = await api.listWorkstreamRefs(args.slug, args.q, 40, args.page * 40);
    if (!isAlive()) return;
    args.setRefsList(res.refs);
    args.setRefsListTotal(res.total);
    args.setRefsError(null);
  } catch (err) {
    if (isAlive()) args.setRefsError(formatApiError(err, 'Failed to load references'));
  }
}

async function executeOpenWorkstreamRef(args: {
  slug: string;
  refId: string;
  guards: WorkstreamGuards;
  setTab: (tab: WorkstreamTabMode) => void;
  setRefDocLoading: (v: boolean) => void;
  setRefDocError: (v: string | null) => void;
  setActiveRef: (v: WorkstreamRef | null) => void;
}) {
  if (args.guards.scopeReconcilingRef.current || args.guards.selectedSlugRef.current !== args.slug) {
    return;
  }
  const reqSeq = ++args.guards.refDocReqSeqRef.current;
  const originSpace = getActiveSpace();
  const originScopeGen = args.guards.scopeGenRef.current;
  const isAlive = () =>
    reqSeq === args.guards.refDocReqSeqRef.current &&
    getActiveSpace() === originSpace &&
    args.guards.scopeGenRef.current === originScopeGen &&
    !args.guards.scopeReconcilingRef.current &&
    args.guards.selectedSlugRef.current === args.slug;
  args.setTab('refs');
  args.setActiveRef(null);
  args.setRefDocLoading(true);
  args.setRefDocError(null);
  try {
    const res = await api.getWorkstreamRef(args.slug, args.refId);
    if (isAlive()) args.setActiveRef(res.ref);
  } catch (err) {
    if (isAlive()) args.setRefDocError(formatApiError(err, 'Failed to load reference document'));
  } finally {
    if (isAlive()) args.setRefDocLoading(false);
  }
}

export function useWorkstreamRefsLoader(
  guards: WorkstreamGuards,
  setTab: (tab: WorkstreamTabMode) => void
) {
  const [refQuery, setRefQuery] = useState('');
  const [refPage, setRefPage] = useState(0);
  const [refsList, setRefsList] = useState<WorkstreamRefMeta[]>([]);
  const [refsListTotal, setRefsListTotal] = useState(0);
  const [refsError, setRefsError] = useState<string | null>(null);
  const [activeRef, setActiveRef] = useState<WorkstreamRef | null>(null);
  const [refDocLoading, setRefDocLoading] = useState(false);
  const [refDocError, setRefDocError] = useState<string | null>(null);

  const loadRefs = (slug: string, q: string, page: number) =>
    executeLoadWorkstreamRefs({ slug, q, page, guards, setRefsList, setRefsListTotal, setRefsError });
  const openRefById = (slug: string, refId: string) =>
    executeOpenWorkstreamRef({ slug, refId, guards, setTab, setRefDocLoading, setRefDocError, setActiveRef });
  const resetRefs = () => {
    setRefQuery(''); setRefPage(0); setRefsList([]); setRefsListTotal(0);
    setRefsError(null); setActiveRef(null); setRefDocLoading(false); setRefDocError(null);
  };

  return {
    refQuery, setRefQuery, refPage, setRefPage, refsList, refsListTotal, refsError,
    activeRef, setActiveRef, refDocLoading, refDocError, setRefDocError, loadRefs, openRefById, resetRefs,
  };
}

interface OverviewSaveArgs {
  current: Workstream;
  draft: WorkstreamDraftFields;
  forceOverwrite: boolean;
  saveConflict: string | null;
  guards: WorkstreamGuards;
  draftDirtyGenRef: MutableRefObject<number>;
  tracker: ConflictRevisionTracker<void>;
  activeSaveTokenRef: MutableRefObject<object | null>;
  reloadingConflictRef: MutableRefObject<boolean>;
  latestDetailRevRef: MutableRefObject<string | null>;
  advanceBaseRevision: (rev: string) => void;
  closeEditor: (nextBaseRev?: unknown) => void;
  setSaving: (v: boolean) => void;
  setReloadingConflict: (v: boolean) => void;
  setSaveConflict: (msg: string | null) => void;
  setSaveError: (msg: string | null) => void;
  loadList: () => Promise<void>;
  loadDetail: (slug: string, opts?: { throwOnError?: boolean }) => Promise<WorkstreamDetailBundle | null>;
}

async function handleOverviewConflict(
  err: unknown,
  rejectedExpected: string,
  saveEditorGen: number,
  args: OverviewSaveArgs
) {
  const actualRev = extractConflictActualRevision(err, (cur) => cur.id === args.current.id);
  const authoritative = args.tracker.recordConflict({
    rejectedExpected,
    explicitRev: actualRev,
    observedPropRev: args.latestDetailRevRef.current ?? args.current.revision,
  });
  args.setSaveConflict(
    'Updated remotely while you were editing (409 Conflict). Reload latest or overwrite with your draft.'
  );
  const authGen = args.tracker.captureAuthorityGen();
  const needsWait = !authoritative;
  if (needsWait) args.setReloadingConflict(true);
  try {
    const reloaded = await args.loadDetail(args.current.slug, { throwOnError: true });
    if (args.guards.editorGenRef.current === saveEditorGen && reloaded?.detail) {
      args.tracker.acceptFetchedCandidate(reloaded.detail.revision, undefined, authGen);
    }
  } catch (reloadErr) {
    if (args.guards.editorGenRef.current === saveEditorGen && !authoritative) {
      args.setSaveError(
        `Conflict detected, and reloading latest workstream failed: ${formatApiError(reloadErr, 'Unknown error')}`
      );
    }
  } finally {
    if (needsWait && args.guards.editorGenRef.current === saveEditorGen) {
      args.setReloadingConflict(false);
    }
  }
}

function buildOverviewUpdatePayload(
  slug: string,
  draft: WorkstreamDraftFields,
  expectedRevision: string
) {
  return {
    action: 'update' as const,
    slug,
    goal: draft.goal,
    current_state: draft.currentState,
    decisions: splitDraftLines(draft.decisions),
    blockers: splitDraftLines(draft.blockers),
    next_steps: splitDraftLines(draft.nextSteps),
    open_questions: splitDraftLines(draft.openQuestions),
    expected_revision: expectedRevision,
  };
}

async function submitOverviewSave(args: OverviewSaveArgs) {
  if (args.activeSaveTokenRef.current !== null || args.reloadingConflictRef.current) return;
  if (!args.forceOverwrite && args.saveConflict) return;
  const overwriteRev = args.forceOverwrite
    ? args.tracker.resolveOverwriteRevision(args.current.revision)
    : null;
  if (args.forceOverwrite && !overwriteRev) return;
  const expectedRevision = args.forceOverwrite ? overwriteRev! : args.tracker.baseRevisionRef.current;
  args.tracker.beginSaveAttempt(args.latestDetailRevRef.current ?? args.current.revision);

  const token = {};
  args.activeSaveTokenRef.current = token;
  const originSpace = getActiveSpace();
  const originScopeGen = args.guards.scopeGenRef.current;
  const saveEditorGen = args.guards.editorGenRef.current;
  const saveDraftGen = args.draftDirtyGenRef.current;
  const sameScope = () =>
    getActiveSpace() === originSpace && args.guards.scopeGenRef.current === originScopeGen;

  args.setSaving(true);
  args.setSaveError(null);
  args.setSaveConflict(null);
  args.tracker.clearActiveConflict();
  args.setReloadingConflict(false);
  try {
    const res = await api.manageWorkstream(
      buildOverviewUpdatePayload(args.current.slug, args.draft, expectedRevision)
    );
    if (!sameScope()) return;
    if (args.guards.editorGenRef.current !== saveEditorGen) {
      await Promise.allSettled([args.loadList(), args.loadDetail(args.current.slug)]);
      return;
    }
    args.tracker.clearActiveConflict();
    if (args.draftDirtyGenRef.current !== saveDraftGen) {
      args.advanceBaseRevision(res.workstream.revision);
      const [, detailRes] = await Promise.allSettled([
        args.loadList(),
        args.loadDetail(args.current.slug, { throwOnError: true }),
      ]);
      if (detailRes.status === 'rejected' && args.guards.editorGenRef.current === saveEditorGen) {
        args.setSaveError(
          `Saved changes, but refreshing latest state failed: ${formatApiError(detailRes.reason, 'Unknown error')}`
        );
      }
      return;
    }
    args.closeEditor(res.workstream.revision);
    await Promise.allSettled([args.loadList(), args.loadDetail(args.current.slug)]);
  } catch (err) {
    if (!sameScope() || args.guards.editorGenRef.current !== saveEditorGen) return;
    if (isRevisionConflictError(err)) {
      await handleOverviewConflict(err, expectedRevision, saveEditorGen, args);
    } else {
      args.setSaveError(formatApiError(err, 'Failed to save workstream'));
    }
  } finally {
    if (args.activeSaveTokenRef.current === token) {
      args.activeSaveTokenRef.current = null;
      if (sameScope() && args.guards.editorGenRef.current === saveEditorGen) args.setSaving(false);
    }
  }
}

async function executeReloadLatestWorkstream(args: {
  slug: string;
  guards: WorkstreamGuards;
  draftDirtyGenRef: MutableRefObject<number>;
  tracker: ConflictRevisionTracker<void>;
  activeSaveTokenRef: MutableRefObject<object | null>;
  reloadingConflictRef: MutableRefObject<boolean>;
  loadDetail: (slug: string, opts?: { throwOnError?: boolean }) => Promise<WorkstreamDetailBundle | null>;
  closeEditor: (nextBaseRev?: unknown) => void;
  setReloadingConflict: (v: boolean) => void;
  setSaveError: (msg: string | null) => void;
}) {
  if (args.reloadingConflictRef.current || args.activeSaveTokenRef.current !== null) return;
  const startGen = args.guards.editorGenRef.current;
  const startDraftGen = args.draftDirtyGenRef.current;
  const authGen = args.tracker.captureAuthorityGen();
  args.setReloadingConflict(true);
  args.setSaveError(null);
  try {
    const reloaded = await args.loadDetail(args.slug, { throwOnError: true });
    if (args.guards.editorGenRef.current !== startGen) return;
    if (!reloaded?.detail) {
      args.setSaveError('Reload was superseded by a newer update; click Reload Latest again.');
      return;
    }
    if (
      !args.tracker.isFreshCandidate(reloaded.detail.revision) ||
      args.tracker.captureAuthorityGen() !== authGen
    ) {
      args.setSaveError('Latest workstream revision is not yet available; click Reload Latest again.');
      return;
    }
    if (args.draftDirtyGenRef.current !== startDraftGen) {
      args.tracker.acceptFetchedCandidate(reloaded.detail.revision, undefined, authGen);
      return;
    }
    args.closeEditor(reloaded.detail.revision);
  } catch (err) {
    if (args.guards.editorGenRef.current !== startGen) return;
    args.setSaveError(
      `Failed to reload latest workstream (your draft is preserved): ${formatApiError(err, 'Unknown error')}`
    );
  } finally {
    if (args.guards.editorGenRef.current === startGen) {
      args.setReloadingConflict(false);
    }
  }
}

function useWorkstreamEditorState() {
  const [draft, setDraft] = useState<WorkstreamDraftFields>(EMPTY_DRAFT_FIELDS);
  const [saving, setSaving] = useState(false);
  const [reloadingConflict, setReloadingConflictRaw] = useState(false);
  const reloadingConflictRef = useRef(false);
  const [saveConflict, setSaveConflict] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const draftDirtyGenRef = useRef(0);
  const activeSaveTokenRef = useRef<object | null>(null);
  const latestDetailRevRef = useRef<string | null>(null);
  const trackedWsIdRef = useRef<string | null>(null);
  const tracker = useConflictRevisionTracker<void>();

  const setReloadingConflict = (v: boolean) => {
    reloadingConflictRef.current = v;
    setReloadingConflictRaw(v);
  };
  const clearErrors = () => {
    tracker.clearActiveConflict();
    setSaveConflict(null);
    setSaveError(null);
    setReloadingConflict(false);
  };
  const syncDraftsFromWorkstream = (ws: Workstream) => {
    if (trackedWsIdRef.current === ws.id) tracker.rebaseSession(ws.revision);
    else {
      trackedWsIdRef.current = ws.id;
      tracker.resetSession(ws.revision);
    }
    setDraft(draftsFromWorkstream(ws));
    setSaveConflict(null);
    setSaveError(null);
    setReloadingConflict(false);
  };
  const patchDraft = (patch: Partial<WorkstreamDraftFields>) => {
    draftDirtyGenRef.current += 1;
    setDraft((prev) => ({ ...prev, ...patch }));
  };
  const advanceBaseRevision = (revision: string) => {
    tracker.advanceBase(revision);
    setDraft((p) => ({ ...p, baseRevision: revision }));
  };

  return {
    draft, setDraft, saving, setSaving, reloadingConflict, reloadingConflictRef,
    setReloadingConflict, saveConflict, setSaveConflict, saveError, setSaveError,
    draftDirtyGenRef, tracker, activeSaveTokenRef, latestDetailRevRef, trackedWsIdRef,
    clearErrors, syncDraftsFromWorkstream, patchDraft, advanceBaseRevision,
  };
}

export function useWorkstreamEditor(
  guards: WorkstreamGuards,
  loadList: () => Promise<void>,
  loadDetailRef: MutableRefObject<
    (slug: string, opts?: { throwOnError?: boolean }) => Promise<WorkstreamDetailBundle | null>
  >
) {
  const [editing, setEditing] = useState(false);
  guards.editingRef.current = editing;
  const st = useWorkstreamEditorState();

  const closeEditor = (nextBaseRev?: unknown) => {
    guards.editorGenRef.current += 1;
    st.activeSaveTokenRef.current = null;
    if (typeof nextBaseRev === 'string' && nextBaseRev.trim()) st.tracker.rebaseSession(nextBaseRev);
    st.setSaving(false); st.clearErrors(); guards.editingRef.current = false; setEditing(false);
  };
  const beginEditOverview = (current: Workstream) => {
    guards.editorGenRef.current += 1;
    st.activeSaveTokenRef.current = null; st.setSaving(false);
    st.syncDraftsFromWorkstream(current); guards.editingRef.current = true; setEditing(true);
  };
  const resetEditor = () => {
    st.activeSaveTokenRef.current = null; st.trackedWsIdRef.current = null; st.tracker.resetSession('');
    st.setSaving(false); st.setDraft((prev) => ({ ...prev, baseRevision: '' }));
    st.clearErrors(); guards.editingRef.current = false; setEditing(false);
  };

  const handleReloadLatest = (slug: string) =>
    executeReloadLatestWorkstream({
      slug, guards, draftDirtyGenRef: st.draftDirtyGenRef, tracker: st.tracker,
      activeSaveTokenRef: st.activeSaveTokenRef, reloadingConflictRef: st.reloadingConflictRef,
      loadDetail: (s, opts) => loadDetailRef.current(s, opts),
      closeEditor, setReloadingConflict: st.setReloadingConflict, setSaveError: st.setSaveError,
    });

  const handleSaveOverview = (current: Workstream, forceOverwrite = false) =>
    submitOverviewSave({
      current, draft: st.draft, forceOverwrite, saveConflict: st.saveConflict, guards, draftDirtyGenRef: st.draftDirtyGenRef,
      tracker: st.tracker, activeSaveTokenRef: st.activeSaveTokenRef,
      reloadingConflictRef: st.reloadingConflictRef, latestDetailRevRef: st.latestDetailRevRef,
      advanceBaseRevision: st.advanceBaseRevision,
      closeEditor, setSaving: st.setSaving, setReloadingConflict: st.setReloadingConflict,
      setSaveConflict: st.setSaveConflict, setSaveError: st.setSaveError, loadList,
      loadDetail: (slug, opts) => loadDetailRef.current(slug, opts),
    });

  return {
    editing, draft: st.draft, saving: st.saving, reloadingConflict: st.reloadingConflict,
    canOverwriteConflict: (detailRev?: string) => st.tracker.canOverwriteWith(detailRev),
    observeDetailRevision: (detailRev: string) => {
      st.latestDetailRevRef.current = detailRev;
      st.tracker.observePropRevision(detailRev, Boolean(st.saveConflict), st.saving);
    },
    saveConflict: st.saveConflict, saveError: st.saveError,
    syncDraftsFromWorkstream: st.syncDraftsFromWorkstream, patchDraft: st.patchDraft,
    beginEditOverview, closeEditor, resetEditor, handleReloadLatest, handleSaveOverview,
  };
}
