import { useEffect, useRef, useState, type Dispatch, type MutableRefObject, type SetStateAction } from 'react';
import { api, ApiError, getActiveSpace } from '../../lib/api';
import { useDraftSaveGuard } from '../../lib/useDraftSaveGuard';
import type { MemoryConflictBranch, MemoryRecord } from '../../types';
import {
  draftFromMemory,
  EMPTY_INSPECTOR_META,
  EMPTY_MEMORY_DRAFT,
  type InspectorMeta,
  type MemoryDraft,
} from './inspectorTypes';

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

function useInspectorEditor() {
  const [editing, setEditing] = useState(false);
  const [saving, setSaving] = useState(false);
  const [draft, setDraft] = useState<MemoryDraft>(EMPTY_MEMORY_DRAFT);
  const [saveConflict, setSaveConflict] = useState<string | null>(null);
  const draftGuard = useDraftSaveGuard();

  const syncDraftsFromMemory = (m: MemoryRecord) => {
    setDraft(draftFromMemory(m));
    setSaveConflict(null);
  };

  const beginEdit = (m: MemoryRecord) => {
    draftGuard.resetSession();
    setSaving(false);
    syncDraftsFromMemory(m);
    setEditing(true);
  };

  const beginConflictAppend = (m: MemoryRecord, branch: MemoryConflictBranch) => {
    draftGuard.resetSession();
    setSaving(false);
    const base = draftFromMemory(m);
    setDraft({
      ...base,
      body: `${m.body}\n\n## Conflict Branch (${branch.replica_id})\n${branch.body}`,
    });
    setSaveConflict(null);
    setEditing(true);
  };

  const closeEditor = () => {
    draftGuard.resetSession();
    setSaveConflict(null);
    setSaving(false);
    setEditing(false);
  };

  const patchDraft = (patch: Partial<MemoryDraft>) => {
    draftGuard.markDirty();
    setDraft((prev) => ({ ...prev, ...patch }));
  };

  const syncBaseRevision = (baseRevision: string) => {
    setDraft((prev) => ({ ...prev, baseRevision }));
  };

  return {
    editing,
    setEditing,
    saving,
    setSaving,
    draft,
    patchDraft,
    syncBaseRevision,
    saveConflict,
    setSaveConflict,
    draftGuard,
    syncDraftsFromMemory,
    beginEdit,
    beginConflictAppend,
    closeEditor,
  };
}

interface LoaderState {
  memory: MemoryRecord | null;
  setMemory: Dispatch<SetStateAction<MemoryRecord | null>>;
  loadedKey: string | null;
  setLoadedKey: Dispatch<SetStateAction<string | null>>;
  loading: boolean;
  error: string | null;
  setError: Dispatch<SetStateAction<string | null>>;
  meta: InspectorMeta;
  setMeta: Dispatch<SetStateAction<InspectorMeta>>;
  attachParentKey: string;
  setAttachParentKey: Dispatch<SetStateAction<string>>;
  loadReqSeqRef: MutableRefObject<number>;
  applyMemoryResponse: (res: Awaited<ReturnType<typeof api.getMemory>>) => void;
  load: (key: string, preserveDraft?: boolean) => Promise<void>;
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

function useInspectorLoader(
  syncDraftsFromMemory: (m: MemoryRecord) => void,
  setEditing: (v: boolean) => void,
  setSaveConflict: (v: string | null) => void
): LoaderState {
  const [memory, setMemory] = useState<MemoryRecord | null>(null);
  const [loadedKey, setLoadedKey] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [meta, setMeta] = useState<InspectorMeta>(EMPTY_INSPECTOR_META);
  const [attachParentKey, setAttachParentKey] = useState('');
  const loadReqSeqRef = useRef(0);

  const applyMemoryResponse = (res: Awaited<ReturnType<typeof api.getMemory>>) => {
    const nextMeta = toInspectorMeta(res);
    setMemory(res.memory);
    setMeta(nextMeta);
    setAttachParentKey(nextMeta.suggestedParents[0] ?? '');
  };

  const load = async (key: string, preserveDraft = false) => {
    const reqSeq = ++loadReqSeqRef.current;
    if (!preserveDraft) {
      setLoading(true);
      setError(null);
      setSaveConflict(null);
    }
    try {
      const res = await api.getMemory(key);
      if (reqSeq !== loadReqSeqRef.current) return;
      applyMemoryResponse(res);
      setLoadedKey(key);
      if (!preserveDraft) {
        syncDraftsFromMemory(res.memory);
        setEditing(false);
      }
    } catch (e) {
      if (reqSeq !== loadReqSeqRef.current) return;
      setError(e instanceof Error ? e.message : 'Failed to load memory');
    } finally {
      if (reqSeq === loadReqSeqRef.current && !preserveDraft) setLoading(false);
    }
  };

  return {
    memory, setMemory, loadedKey, setLoadedKey, loading, error, setError, meta, setMeta,
    attachParentKey, setAttachParentKey, loadReqSeqRef, applyMemoryResponse, load,
  };
}

function createSaveAction(
  loader: LoaderState,
  editor: ReturnType<typeof useInspectorEditor>,
  flash: (msg: string) => void,
  onUpdated?: () => void
) {
  return async (target: MemoryRecord, forceOverwrite = false) => {
    const ticket = editor.draftGuard.beginSave();
    editor.setSaving(true);
    loader.setError(null);
    editor.setSaveConflict(null);
    try {
      const res = await api.upsertMemory(target.key, {
        title: editor.draft.title,
        description: editor.draft.description,
        body: editor.draft.body,
        layer: editor.draft.layer,
        status: editor.draft.status,
        freshness_profile: editor.draft.freshness,
        is_init: editor.draft.isInit,
        expected_revision: forceOverwrite ? target.revision : editor.draft.baseRevision,
      });
      if (!editor.draftGuard.isSessionCurrent(ticket)) {
        onUpdated?.();
        return;
      }
      loader.setMemory(res.memory);
      editor.syncBaseRevision(res.memory.revision);
      if (editor.draftGuard.hasNewerEdits(ticket)) {
        flash('Saved earlier draft — unsaved edits preserved');
      } else {
        editor.closeEditor();
        flash('Saved to OpLog');
      }
      onUpdated?.();
    } catch (e) {
      if (!editor.draftGuard.isSessionCurrent(ticket)) return;
      if (e instanceof ApiError && e.status === 409) {
        editor.setSaveConflict(
          'Updated remotely while you were editing (409 Conflict). Reload latest or overwrite with your draft.'
        );
        await loader.load(target.key, true);
      } else {
        loader.setError(e instanceof Error ? e.message : 'Save failed');
      }
    } finally {
      if (editor.draftGuard.isSessionCurrent(ticket)) editor.setSaving(false);
    }
  };
}

function createPromotePersonalAction(
  loader: LoaderState,
  setSaving: (v: boolean) => void,
  flash: (msg: string) => void,
  onUpdated?: () => void
) {
  return async (target: MemoryRecord) => {
    const startSeq = loader.loadReqSeqRef.current;
    setSaving(true);
    loader.setError(null);
    try {
      const res = await api.upsertMemory(target.key, {
        scope_id: 'personal',
        expected_revision: target.revision,
      });
      if (loader.loadReqSeqRef.current === startSeq) {
        loader.setMemory(res.memory);
        flash('Promoted to personal scope');
      }
      onUpdated?.();
    } catch (e) {
      if (loader.loadReqSeqRef.current === startSeq) {
        loader.setError(e instanceof Error ? e.message : 'Failed to promote scope');
      }
    } finally {
      setSaving(false);
    }
  };
}

async function executeAliasMutation(
  loader: LoaderState,
  aliasBusyRef: MutableRefObject<boolean>,
  setAliasBusy: Dispatch<SetStateAction<boolean>>,
  targetKey: string,
  payload: { add_aliases?: string[]; remove_aliases?: string[] },
  onSuccess: () => void,
  onUpdated: (() => void) | undefined,
  fallbackError: string
) {
  if (aliasBusyRef.current) return;
  const startSeq = loader.loadReqSeqRef.current;
  const startSpace = getActiveSpace();
  const isCurrent = () =>
    getActiveSpace() === startSpace && loader.loadReqSeqRef.current === startSeq;
  aliasBusyRef.current = true;
  setAliasBusy(true);
  loader.setError(null);
  try {
    const res = await api.upsertMemory(targetKey, payload);
    if (isCurrent()) {
      loader.setMemory(res.memory);
      loader.setError(null);
      onSuccess();
      onUpdated?.();
    }
  } catch (e) {
    if (isCurrent()) {
      loader.setError(e instanceof Error ? e.message : fallbackError);
    }
  } finally {
    if (isCurrent()) {
      aliasBusyRef.current = false;
      setAliasBusy(false);
    }
  }
}

function useAliasActions(loader: LoaderState, flash: (msg: string) => void, onUpdated?: () => void) {
  const [newAlias, setNewAlias] = useState('');
  const [aliasBusy, setAliasBusy] = useState(false);
  const aliasBusyRef = useRef(false);

  const resetAliasDraft = () => {
    setNewAlias('');
    aliasBusyRef.current = false;
    setAliasBusy(false);
  };

  const handleAddAlias = async (target: MemoryRecord) => {
    const val = newAlias.trim();
    if (!val) return;
    await executeAliasMutation(
      loader,
      aliasBusyRef,
      setAliasBusy,
      target.key,
      { add_aliases: [val] },
      () => {
        setNewAlias((cur) => (cur.trim() === val ? '' : cur));
        flash(`Alias "${val}" added`);
      },
      onUpdated,
      'Failed to add alias'
    );
  };

  const handleRemoveAlias = async (target: MemoryRecord, alias: string) => {
    await executeAliasMutation(
      loader,
      aliasBusyRef,
      setAliasBusy,
      target.key,
      { remove_aliases: [alias] },
      () => flash(`Removed alias "${alias}"`),
      onUpdated,
      'Failed to remove alias'
    );
  };

  return { newAlias, setNewAlias, aliasBusy, resetAliasDraft, handleAddAlias, handleRemoveAlias };
}

function useEdgeActions(loader: LoaderState, flash: (msg: string) => void, onUpdated?: () => void) {
  const [newEdgeKind, setNewEdgeKind] = useState('load_next');
  const [newEdgeDst, setNewEdgeDst] = useState('');

  const handleAddEdge = async (target: MemoryRecord) => {
    if (!newEdgeDst.trim()) return;
    const startSeq = loader.loadReqSeqRef.current;
    const dst = newEdgeDst.trim();
    setNewEdgeDst('');
    try {
      if (newEdgeKind === 'parent') {
        const res = await api.upsertMemory(target.key, { add_parents: [dst] });
        if (loader.loadReqSeqRef.current === startSeq) {
          loader.setMemory(res.memory);
          loader.setMeta((prev) => ({
            ...prev,
            parents: res.graph_connectivity?.parents ?? [...prev.parents, dst],
            reachableFromInit: res.graph_connectivity?.reachable_from_init ?? true,
          }));
          flash(`Parent ${dst} attached`);
        }
      } else {
        const res = await api.upsertMemory(target.key, {
          add_edges: [{ kind: newEdgeKind, dst }],
        });
        if (loader.loadReqSeqRef.current === startSeq) {
          loader.setMemory(res.memory);
          flash(`Edge ${newEdgeKind} → ${dst} added`);
        }
      }
      onUpdated?.();
    } catch (e) {
      if (loader.loadReqSeqRef.current === startSeq) {
        loader.setError(e instanceof Error ? e.message : 'Failed to add edge');
      }
    }
  };

  return { newEdgeKind, setNewEdgeKind, newEdgeDst, setNewEdgeDst, handleAddEdge };
}

function createParentActions(
  loader: LoaderState,
  setSaving: (v: boolean) => void,
  flash: (msg: string) => void,
  onUpdated?: () => void
) {
  const handleDetachParent = async (target: MemoryRecord, parentKey: string) => {
    const startSeq = loader.loadReqSeqRef.current;
    loader.setError(null);
    try {
      await api.upsertMemory(parentKey, {
        remove_edges: [{ kind: 'load_next', dst: target.key }],
      });
      const refreshed = await api.getMemory(target.key);
      if (loader.loadReqSeqRef.current === startSeq) {
        loader.applyMemoryResponse(refreshed);
        flash(`Detached parent ${parentKey}`);
      }
      onUpdated?.();
    } catch (e) {
      if (loader.loadReqSeqRef.current === startSeq) {
        loader.setError(e instanceof Error ? e.message : 'Failed to detach parent');
      }
    }
  };

  const handleAttachParent = async (target: MemoryRecord) => {
    const startSeq = loader.loadReqSeqRef.current;
    const parent = loader.attachParentKey.trim();
    setSaving(true);
    loader.setError(null);
    try {
      const res = await api.upsertMemory(target.key, { add_parents: [parent] });
      if (loader.loadReqSeqRef.current === startSeq) {
        loader.setMemory(res.memory);
        loader.setMeta((prev) => ({
          ...prev,
          parents: res.graph_connectivity?.parents ?? [parent],
          reachableFromInit: res.graph_connectivity?.reachable_from_init ?? true,
        }));
        flash(`Attached to ${parent}`);
      }
      onUpdated?.();
    } catch (e) {
      if (loader.loadReqSeqRef.current === startSeq) {
        loader.setError(e instanceof Error ? e.message : 'Failed to attach parent');
      }
    } finally {
      setSaving(false);
    }
  };

  return { handleDetachParent, handleAttachParent };
}

export function useMemoryInspector(memoryKey: string | null, onUpdated?: () => void) {
  const { savedToast, flash } = useFlashToast();
  const editor = useInspectorEditor();
  const loader = useInspectorLoader(
    editor.syncDraftsFromMemory,
    editor.setEditing,
    editor.setSaveConflict
  );
  const aliases = useAliasActions(loader, flash, onUpdated);
  const edges = useEdgeActions(loader, flash, onUpdated);
  const activeSpace = getActiveSpace();

  useEffect(() => {
    loader.loadReqSeqRef.current += 1;
    editor.draftGuard.resetSession();
    editor.setSaving(false);
    editor.setEditing(false);
    editor.setSaveConflict(null);
    loader.setError(null);
    aliases.resetAliasDraft();
    edges.setNewEdgeDst('');
    if (memoryKey) {
      void loader.load(memoryKey);
    } else {
      loader.setMemory(null);
      loader.setLoadedKey(null);
    }
  }, [memoryKey, activeSpace]);

  const handleSave = createSaveAction(loader, editor, flash, onUpdated);
  const handlePromotePersonal = createPromotePersonalAction(loader, editor.setSaving, flash, onUpdated);
  const parents = createParentActions(loader, editor.setSaving, flash, onUpdated);

  return {
    activeMemory: loader.memory && loader.loadedKey === memoryKey ? loader.memory : null,
    loading: loader.loading,
    error: loader.error,
    meta: loader.meta,
    attachParentKey: loader.attachParentKey,
    setAttachParentKey: loader.setAttachParentKey,
    savedToast,
    ...editor,
    handleSave,
    handlePromotePersonal,
    ...aliases,
    ...edges,
    ...parents,
  };
}
