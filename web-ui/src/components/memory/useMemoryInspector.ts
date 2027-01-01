import { useEffect, useRef, useState } from 'react';
import { api, getActiveSpace } from '../../lib/api';
import { useConflictRevisionTracker } from '../../lib/useConflictRevisionTracker';
import { useDraftSaveGuard } from '../../lib/useDraftSaveGuard';
import type { MemoryConflictBranch, MemoryRecord } from '../../types';
import {
  draftFromMemory,
  EMPTY_INSPECTOR_META,
  EMPTY_MEMORY_DRAFT,
  type InspectorMeta,
  type MemoryDraft,
} from './inspectorTypes';
import {
  createMemorySaveAction,
  createPromotePersonalAction,
  useParentActions,
  type InspectorLoaderRef,
} from './useInspectorMutations';

function useFlashToast() {
  const [savedToast, setSavedToast] = useState<string | null>(null);
  const toastTimerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(toastTimerRef.current), []);

  const flash = (msg: string) => {
    setSavedToast(msg);
    clearTimeout(toastTimerRef.current);
    toastTimerRef.current = setTimeout(() => setSavedToast(null), 2400);
  };

  return { savedToast, flash };
}

function formatConflictBranchSnippet(m: MemoryRecord, branch: MemoryConflictBranch): string {
  const descSection =
    branch.description && branch.description !== m.description
      ? `Description: ${branch.description}\n\n`
      : '';
  return `\n\n## Conflict Branch (${branch.replica_id})\n${descSection}${branch.body}`;
}

function useInspectorBusyTokens() {
  const [saving, setSaving] = useState(false);
  const activeSaveTokenRef = useRef<object | null>(null);
  const promoteTokenRef = useRef<object | null>(null);
  const promoteRecoveryRef = useRef<object | null>(null);
  const attachTokenRef = useRef<object | null>(null);
  const rejectedPromoteRevRef = useRef<string | null>(null);
  const syncSaving = () => {
    setSaving(
      activeSaveTokenRef.current !== null ||
        promoteTokenRef.current !== null ||
        attachTokenRef.current !== null
    );
  };
  const resetBusyTokens = () => {
    activeSaveTokenRef.current = null;
    promoteTokenRef.current = null;
    promoteRecoveryRef.current = null;
    attachTokenRef.current = null;
    rejectedPromoteRevRef.current = null;
    setSaving(false);
  };
  const promoteRefs = {
    tokenRef: promoteTokenRef,
    recoveryRef: promoteRecoveryRef,
    rejectedRevRef: rejectedPromoteRevRef,
  };
  return {
    saving,
    setSaving,
    syncSaving,
    resetBusyTokens,
    promoteRefs,
    activeSaveTokenRef,
    promoteTokenRef,
    promoteRecoveryRef,
    attachTokenRef,
    rejectedPromoteRevRef,
  };
}

function useInspectorEditor() {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState<MemoryDraft>(EMPTY_MEMORY_DRAFT);
  const [saveConflict, setSaveConflict] = useState<string | null>(null);
  const [reloadingConflict, setReloadingConflictRaw] = useState(false);
  const reloadingConflictRef = useRef(false);
  const latestRevRef = useRef<string | null>(null);
  const tokens = useInspectorBusyTokens();
  const draftGuard = useDraftSaveGuard();
  const tracker = useConflictRevisionTracker<MemoryRecord>();

  const setReloadingConflict = (v: boolean) => {
    reloadingConflictRef.current = v;
    setReloadingConflictRaw(v);
  };

  const clearConflictMeta = () => {
    tracker.clearActiveConflict();
    setSaveConflict(null);
    setReloadingConflict(false);
  };
  const syncDraftsFromMemory = (m: MemoryRecord, preserveObsolete = false) => {
    draftGuard.resetSession();
    if (preserveObsolete) tracker.rebaseSession(m.revision);
    else tracker.resetSession(m.revision);
    setDraft(draftFromMemory(m));
    setSaveConflict(null);
    setReloadingConflict(false);
  };
  const beginEdit = (m: MemoryRecord) => {
    tokens.activeSaveTokenRef.current = null;
    tokens.promoteRecoveryRef.current = null;
    tokens.syncSaving();
    syncDraftsFromMemory(m);
    setEditing(true);
  };
  const beginConflictAppend = (m: MemoryRecord, branch: MemoryConflictBranch) => {
    const snippet = formatConflictBranchSnippet(m, branch);
    if (editing) {
      draftGuard.markDirty();
      setDraft((prev) => ({ ...prev, body: `${prev.body}${snippet}` }));
      return;
    }
    beginEdit(m);
    setDraft((prev) => ({ ...prev, body: `${m.body}${snippet}` }));
  };
  const closeEditor = () => {
    draftGuard.resetSession();
    tokens.activeSaveTokenRef.current = null;
    tracker.resetSession('');
    clearConflictMeta();
    tokens.syncSaving();
    setEditing(false);
  };
  const patchDraft = (patch: Partial<MemoryDraft>) => { draftGuard.markDirty(); setDraft((p) => ({ ...p, ...patch })); };
  const syncBaseRevision = (baseRevision: string) => {
    tracker.advanceBase(baseRevision);
    setDraft((p) => ({ ...p, baseRevision }));
  };

  return {
    editing, setEditing, ...tokens, draft, patchDraft, syncBaseRevision,
    saveConflict, setSaveConflict, reloadingConflict, reloadingConflictRef, setReloadingConflict,
    latestRevRef, tracker, clearConflictMeta, draftGuard, syncDraftsFromMemory, beginEdit,
    beginConflictAppend, closeEditor,
  };
}

function toInspectorMeta(res: Awaited<ReturnType<typeof api.getMemory>>): InspectorMeta {
  return {
    activationScore: res.activation_score ?? 0,
    citationDays: res.citation_days ?? 0,
    parents: res.parents ?? [],
    governingRouters: res.governing_routers ?? [],
    supersededBy: res.superseded_by ?? [],
    linkedSkills: res.linked_skills,
    reachableFromInit: res.reachable_from_init ?? true,
    suggestedParents: res.suggested_init_roots ?? [],
  };
}

async function executeLoadInspectorMemory(args: {
  key: string;
  preserveDraft: boolean;
  loadReqSeqRef: React.MutableRefObject<number>;
  snapshotGenRef: React.MutableRefObject<number>;
  scopeGenRef: React.MutableRefObject<number>;
  setLoading: (v: boolean) => void;
  setError: (v: string | null) => void;
  setSaveConflict: (v: string | null) => void;
  setLoadedKey: (k: string | null) => void;
  setEditing: (v: boolean) => void;
  applyMemoryResponse: (res: Awaited<ReturnType<typeof api.getMemory>>) => void;
  syncDraftsFromMemory: (m: MemoryRecord) => void;
}): Promise<MemoryRecord | null> {
  const reqSeq = ++args.loadReqSeqRef.current;
  const snapGen = ++args.snapshotGenRef.current;
  const originSpace = getActiveSpace();
  const originScopeGen = args.scopeGenRef.current;
  if (!args.preserveDraft) {
    args.setLoading(true);
    args.setError(null);
    args.setSaveConflict(null);
  }
  try {
    const res = await api.getMemory(args.key);
    if (
      reqSeq !== args.loadReqSeqRef.current ||
      args.snapshotGenRef.current !== snapGen ||
      getActiveSpace() !== originSpace ||
      args.scopeGenRef.current !== originScopeGen
    ) {
      return null;
    }
    args.applyMemoryResponse(res);
    args.setLoadedKey(args.key);
    if (!args.preserveDraft) {
      args.syncDraftsFromMemory(res.memory);
      args.setEditing(false);
    }
    return res.memory;
  } catch (e) {
    if (
      reqSeq !== args.loadReqSeqRef.current ||
      args.snapshotGenRef.current !== snapGen ||
      getActiveSpace() !== originSpace ||
      args.scopeGenRef.current !== originScopeGen
    ) {
      return null;
    }
    args.setError(e instanceof Error ? e.message : 'Failed to load memory');
    return null;
  } finally {
    if (
      reqSeq === args.loadReqSeqRef.current &&
      args.scopeGenRef.current === originScopeGen &&
      !args.preserveDraft
    ) {
      args.setLoading(false);
    }
  }
}

function useInspectorLoader(
  scopeGen: number,
  syncDraftsFromMemory: (m: MemoryRecord) => void,
  setEditing: (v: boolean) => void,
  setSaveConflict: (v: string | null) => void
): InspectorLoaderRef {
  const [memory, setMemory] = useState<MemoryRecord | null>(null);
  const [loadedKey, setLoadedKey] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [meta, setMeta] = useState<InspectorMeta>(EMPTY_INSPECTOR_META);
  const [attachParentKey, setAttachParentKey] = useState('');
  const loadReqSeqRef = useRef(0);
  const contextGenRef = useRef(0);
  const snapshotGenRef = useRef(0);
  const scopeGenRef = useRef(scopeGen);
  scopeGenRef.current = scopeGen;

  const applyMemoryResponse = (res: Awaited<ReturnType<typeof api.getMemory>>) => {
    const nextMeta = toInspectorMeta(res);
    setMemory(res.memory);
    setMeta(nextMeta);
    setAttachParentKey(nextMeta.suggestedParents[0] ?? '');
  };
  const load = (key: string, preserveDraft = false) =>
    executeLoadInspectorMemory({
      key, preserveDraft, loadReqSeqRef, snapshotGenRef, scopeGenRef,
      setLoading, setError, setSaveConflict, setLoadedKey, setEditing,
      applyMemoryResponse, syncDraftsFromMemory,
    });

  return {
    memory, setMemory, loadedKey, setLoadedKey, loading, error, setError, meta, setMeta,
    attachParentKey, setAttachParentKey, loadReqSeqRef, contextGenRef, snapshotGenRef, scopeGenRef,
    load,
  };
}

async function reloadLatestMemoryForConflict(
  fallback: MemoryRecord,
  loader: InspectorLoaderRef,
  editor: ReturnType<typeof useInspectorEditor>
) {
  if (editor.reloadingConflictRef.current || editor.activeSaveTokenRef.current !== null) return;
  const cached = editor.tracker.conflictRecordRef.current;
  if (cached && cached.key === fallback.key && editor.tracker.isFreshCandidate(cached.revision)) {
    editor.syncDraftsFromMemory(cached, true);
    return;
  }
  if (editor.tracker.canUseFallbackRecord(fallback.revision)) {
    editor.syncDraftsFromMemory(fallback, true);
    return;
  }
  const authGen = editor.tracker.captureAuthorityGen();
  const ticket = editor.draftGuard.beginSave();
  editor.setReloadingConflict(true);
  const refreshed = await loader.load(loader.loadedKey ?? fallback.key, true);
  if (!editor.draftGuard.isSessionCurrent(ticket)) return;
  editor.setReloadingConflict(false);
  if (refreshed) {
    if (
      !editor.tracker.isFreshCandidate(refreshed.revision) ||
      editor.tracker.captureAuthorityGen() !== authGen
    ) {
      loader.setError('Latest memory revision is not yet available; click Reload Latest again.');
      return;
    }
    if (editor.draftGuard.hasNewerEdits(ticket)) {
      editor.tracker.acceptFetchedCandidate(refreshed.revision, refreshed, authGen);
    } else {
      editor.syncDraftsFromMemory(refreshed, true);
    }
  }
}

export function useMemoryInspector(
  memoryKey: string | null,
  onUpdated?: () => void,
  scopeGen = 0
) {
  const { savedToast, flash } = useFlashToast();
  const editor = useInspectorEditor();
  const loader = useInspectorLoader(
    scopeGen,
    editor.syncDraftsFromMemory,
    editor.setEditing,
    editor.setSaveConflict
  );
  const parents = useParentActions(
    loader, editor.attachTokenRef, editor.setSaving, editor.syncSaving, flash, onUpdated
  );
  const activeSpace = getActiveSpace();

  useEffect(() => {
    loader.loadReqSeqRef.current += 1;
    loader.contextGenRef.current += 1;
    loader.snapshotGenRef.current += 1;
    editor.draftGuard.resetSession();
    editor.resetBusyTokens();
    editor.tracker.resetSession('');
    editor.setEditing(false);
    editor.clearConflictMeta();
    loader.setError(null);
    parents.resetParentActions();
    if (memoryKey) {
      void loader.load(memoryKey);
    } else {
      loader.setMemory(null);
      loader.setLoadedKey(null);
    }
  }, [memoryKey, activeSpace, scopeGen]);

  const handleSave = createMemorySaveAction(loader, editor, flash, onUpdated);
  const handlePromotePersonal = createPromotePersonalAction(
    loader, editor.promoteRefs, editor.setSaving, editor.syncSaving, flash, onUpdated
  );
  const activeMemory = loader.memory && loader.loadedKey === memoryKey ? loader.memory : null;
  const observePropRevision = editor.tracker.observePropRevision;
  const activeMemRev = activeMemory?.revision ?? null;
  editor.latestRevRef.current = activeMemRev;
  useEffect(() => {
    observePropRevision(activeMemRev, Boolean(editor.saveConflict), editor.saving);
  }, [activeMemRev, editor.saveConflict, editor.saving, observePropRevision]);
  const canOverwriteConflict = editor.tracker.canOverwriteWith(activeMemory?.revision);

  return {
    activeMemory, loading: loader.loading, error: loader.error, meta: loader.meta,
    attachParentKey: loader.attachParentKey, setAttachParentKey: loader.setAttachParentKey,
    savedToast, ...editor, canOverwriteConflict,
    handleReloadLatest: (fallback: MemoryRecord) =>
      reloadLatestMemoryForConflict(fallback, loader, editor),
    handleSave, handlePromotePersonal, ...parents,
  };
}
