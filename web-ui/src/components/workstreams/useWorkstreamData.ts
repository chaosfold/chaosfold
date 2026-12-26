import { useRef, useState, type MutableRefObject } from 'react';
import { api, ApiError } from '../../lib/api';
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
  detailReqSeqRef: MutableRefObject<number>;
  refsReqSeqRef: MutableRefObject<number>;
  refDocReqSeqRef: MutableRefObject<number>;
  selectWorkstream: (slug: string) => void;
  runIfNav: (navGen: number, fn: () => void) => void;
  bumpResetSeqs: () => void;
}

export function useWorkstreamGuards(
  selectedSlug: string | null,
  setSelectedSlug: (slug: string | null) => void
): WorkstreamGuards {
  const selectedSlugRef = useRef(selectedSlug);
  selectedSlugRef.current = selectedSlug;
  const editingRef = useRef(false);
  const navGenRef = useRef(0);
  const editorGenRef = useRef(0);
  const detailReqSeqRef = useRef(0);
  const refsReqSeqRef = useRef(0);
  const refDocReqSeqRef = useRef(0);

  const selectWorkstream = (slug: string) => {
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
    editorGenRef.current += 1;
    detailReqSeqRef.current += 1;
    refsReqSeqRef.current += 1;
    refDocReqSeqRef.current += 1;
  };

  return {
    selectedSlugRef, editingRef, navGenRef, editorGenRef,
    detailReqSeqRef, refsReqSeqRef, refDocReqSeqRef,
    selectWorkstream, runIfNav, bumpResetSeqs,
  };
}

export function useWorkstreamDetailLoader(
  guards: WorkstreamGuards,
  onSyncDrafts: (ws: Workstream) => void
) {
  const [bundle, setBundle] = useState<WorkstreamDetailBundle>(EMPTY_DETAIL_BUNDLE);

  const loadDetail = async (slug: string) => {
    if (guards.selectedSlugRef.current !== slug) return;
    const reqSeq = ++guards.detailReqSeqRef.current;
    const res = await api.getWorkstreamDetail(slug);
    if (reqSeq !== guards.detailReqSeqRef.current) return;
    setBundle({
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
      swimlane: res.swimlane ?? null,
    });
    if (!guards.editingRef.current) {
      onSyncDrafts(res.workstream);
    }
  };

  return { bundle, loadDetail };
}

export function useWorkstreamRefsLoader(
  guards: WorkstreamGuards,
  setTab: (tab: WorkstreamTabMode) => void
) {
  const [refQuery, setRefQuery] = useState('');
  const [refPage, setRefPage] = useState(0);
  const [refsList, setRefsList] = useState<WorkstreamRefMeta[]>([]);
  const [refsListTotal, setRefsListTotal] = useState(0);
  const [activeRef, setActiveRef] = useState<WorkstreamRef | null>(null);

  const loadRefs = async (slug: string, q: string, page: number) => {
    const reqSeq = ++guards.refsReqSeqRef.current;
    const res = await api.listWorkstreamRefs(slug, q, 40, page * 40);
    if (reqSeq !== guards.refsReqSeqRef.current) return;
    setRefsList(res.refs);
    setRefsListTotal(res.total);
  };

  const openRefById = async (slug: string, refId: string) => {
    const reqSeq = ++guards.refDocReqSeqRef.current;
    setTab('refs');
    const res = await api.getWorkstreamRef(slug, refId);
    if (reqSeq !== guards.refDocReqSeqRef.current) return;
    setActiveRef(res.ref);
  };

  const resetRefs = () => {
    setRefQuery('');
    setRefPage(0);
    setRefsList([]);
    setRefsListTotal(0);
    setActiveRef(null);
  };

  return {
    refQuery, setRefQuery, refPage, setRefPage,
    refsList, refsListTotal, activeRef, setActiveRef,
    loadRefs, openRefById, resetRefs,
  };
}

async function submitOverviewSave(
  current: Workstream,
  draft: WorkstreamDraftFields,
  forceOverwrite: boolean,
  guards: WorkstreamGuards,
  draftDirtyGenRef: MutableRefObject<number>,
  advanceBaseRevision: (rev: string) => void,
  closeEditor: () => void,
  setSaveConflict: (msg: string | null) => void,
  loadList: () => Promise<void>,
  loadDetail: (slug: string) => Promise<void>
) {
  const saveEditorGen = guards.editorGenRef.current;
  const saveDraftGen = draftDirtyGenRef.current;
  try {
    const res = await api.manageWorkstream({
      action: 'update',
      slug: current.slug,
      goal: draft.goal,
      current_state: draft.currentState,
      decisions: splitDraftLines(draft.decisions),
      blockers: splitDraftLines(draft.blockers),
      next_steps: splitDraftLines(draft.nextSteps),
      open_questions: splitDraftLines(draft.openQuestions),
      expected_revision: forceOverwrite ? current.revision : draft.baseRevision,
    });
    if (guards.editorGenRef.current !== saveEditorGen) {
      await Promise.all([loadList(), loadDetail(current.slug)]);
      return;
    }
    if (draftDirtyGenRef.current !== saveDraftGen) {
      advanceBaseRevision(res.workstream.revision);
      await Promise.all([loadList(), loadDetail(current.slug)]);
      return;
    }
    closeEditor();
    await loadDetail(current.slug);
  } catch (err) {
    if (guards.editorGenRef.current !== saveEditorGen) return;
    if (err instanceof ApiError && err.status === 409) {
      setSaveConflict(
        'Updated remotely while you were editing (409 Conflict). Reload latest or overwrite with your draft.'
      );
      void loadDetail(current.slug);
    } else {
      setSaveConflict(err instanceof Error ? err.message : 'Failed to save workstream');
    }
  }
}

export function useWorkstreamEditor(
  guards: WorkstreamGuards,
  loadList: () => Promise<void>,
  loadDetailRef: MutableRefObject<(slug: string) => Promise<void>>
) {
  const [editing, setEditing] = useState(false);
  guards.editingRef.current = editing;
  const [draft, setDraft] = useState<WorkstreamDraftFields>(EMPTY_DRAFT_FIELDS);
  const [saveConflict, setSaveConflict] = useState<string | null>(null);
  const draftDirtyGenRef = useRef(0);

  const syncDraftsFromWorkstream = (ws: Workstream) => {
    setDraft(draftsFromWorkstream(ws));
    setSaveConflict(null);
  };

  const patchDraft = (patch: Partial<WorkstreamDraftFields>) => {
    draftDirtyGenRef.current += 1;
    setDraft((prev) => ({ ...prev, ...patch }));
  };

  const closeEditor = () => {
    guards.editorGenRef.current += 1;
    setSaveConflict(null);
    guards.editingRef.current = false;
    setEditing(false);
  };

  const beginEditOverview = (current: Workstream) => {
    guards.editorGenRef.current += 1;
    syncDraftsFromWorkstream(current);
    guards.editingRef.current = true;
    setEditing(true);
  };

  const resetEditor = () => {
    setDraft((prev) => ({ ...prev, baseRevision: '' }));
    setSaveConflict(null);
    guards.editingRef.current = false;
    setEditing(false);
  };

  const advanceBaseRevision = (revision: string) => {
    setDraft((prev) => ({ ...prev, baseRevision: revision }));
  };

  const handleSaveOverview = (current: Workstream, forceOverwrite = false) =>
    submitOverviewSave(
      current, draft, forceOverwrite, guards, draftDirtyGenRef, advanceBaseRevision,
      closeEditor, setSaveConflict, loadList, (slug) => loadDetailRef.current(slug)
    );

  return {
    editing, draft, saveConflict, syncDraftsFromWorkstream,
    patchDraft, beginEditOverview, closeEditor, resetEditor, handleSaveOverview,
  };
}
