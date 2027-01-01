import type { Dispatch, MutableRefObject, SetStateAction } from 'react';
import {
  api,
  extractConflictActualRevision,
  extractConflictCurrent,
  formatApiError,
  getActiveSpace,
  isRevisionConflictError,
} from '../../lib/api';
import type { ConflictRevisionTracker } from '../../lib/useConflictRevisionTracker';
import type { DraftSaveGuard } from '../../lib/useDraftSaveGuard';
import type { MemoryRecord } from '../../types';
import type { InspectorMeta, MemoryDraft } from './inspectorTypes';

export interface InspectorLoaderRef {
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
  contextGenRef: MutableRefObject<number>;
  snapshotGenRef: MutableRefObject<number>;
  scopeGenRef: MutableRefObject<number>;
  load: (key: string, preserveDraft?: boolean) => Promise<MemoryRecord | null>;
}

export interface InspectorEditorRef {
  draft: MemoryDraft;
  saveConflict: string | null;
  reloadingConflict: boolean;
  reloadingConflictRef: MutableRefObject<boolean>;
  draftGuard: DraftSaveGuard;
  tracker: ConflictRevisionTracker<MemoryRecord>;
  activeSaveTokenRef: MutableRefObject<object | null>;
  latestRevRef: MutableRefObject<string | null>;
  setSaving: (v: boolean) => void;
  syncSaving: () => void;
  setSaveConflict: (v: string | null) => void;
  setReloadingConflict: (v: boolean) => void;
  clearConflictMeta: () => void;
  syncBaseRevision: (rev: string) => void;
  closeEditor: () => void;
}

function isMemoryConflictRecord(value: Record<string, unknown>): boolean {
  return (
    typeof value.key === 'string' &&
    typeof value.title === 'string' &&
    typeof value.description === 'string' &&
    typeof value.body === 'string' &&
    typeof value.revision === 'string' &&
    value.revision.trim().length > 0
  );
}

function syncConnectivityMeta(
  loader: InspectorLoaderRef,
  gc?: Awaited<ReturnType<typeof api.upsertMemory>>['graph_connectivity']
) {
  if (!gc) return;
  loader.setMeta((prev) => ({
    ...prev,
    parents: gc.parents ?? prev.parents,
    reachableFromInit: gc.reachable_from_init ?? prev.reachableFromInit,
    suggestedParents: gc.suggested_init_roots ?? prev.suggestedParents,
  }));
}

async function handleMemorySaveConflict(
  err: unknown,
  target: MemoryRecord,
  rejectedExpected: string,
  ticket: ReturnType<DraftSaveGuard['beginSave']>,
  loader: InspectorLoaderRef,
  editor: InspectorEditorRef
): Promise<void> {
  const current = extractConflictCurrent<MemoryRecord>(err, isMemoryConflictRecord);
  const matchingKey = current && current.key === target.key ? current : null;
  const actualRev = extractConflictActualRevision(err, (cur) => cur.key === target.key);
  const explicitRev = actualRev ?? matchingKey?.revision ?? null;
  const matchingRec = matchingKey && (!actualRev || matchingKey.revision === actualRev) ? matchingKey : null;
  const authRev = editor.tracker.recordConflict({
    rejectedExpected,
    explicitRev,
    explicitRecord: matchingRec,
    observedPropRev: editor.latestRevRef.current ?? target.revision,
  });
  editor.setSaveConflict(
    'Updated remotely while you were editing (409 Conflict). Reload latest or overwrite with your draft.'
  );
  const authGen = editor.tracker.captureAuthorityGen();
  const needsWait = !authRev;
  if (needsWait) editor.setReloadingConflict(true);
  const refreshed = await loader.load(loader.loadedKey ?? target.key, true);
  if (editor.draftGuard.isSessionCurrent(ticket)) {
    if (refreshed && refreshed.key === target.key) {
      editor.tracker.acceptFetchedCandidate(refreshed.revision, refreshed, authGen);
    }
    if (needsWait) editor.setReloadingConflict(false);
  }
}

export function createMemorySaveAction(
  loader: InspectorLoaderRef,
  editor: InspectorEditorRef,
  flash: (msg: string) => void,
  onUpdated?: () => void
) {
  return async (target: MemoryRecord, forceOverwrite = false) => {
    if (editor.activeSaveTokenRef.current !== null || editor.reloadingConflictRef.current) return;
    if (!forceOverwrite && editor.saveConflict) return;
    const overwriteRev = forceOverwrite ? editor.tracker.resolveOverwriteRevision(target.revision) : null;
    if (forceOverwrite && !overwriteRev) return;
    const expectedRevision = forceOverwrite ? overwriteRev! : editor.tracker.baseRevisionRef.current;
    editor.tracker.beginSaveAttempt(editor.latestRevRef.current ?? target.revision);
    const token = {};
    const ticket = editor.draftGuard.beginSave();
    const snapGen = ++loader.snapshotGenRef.current;
    editor.activeSaveTokenRef.current = token;
    editor.setSaving(true);
    loader.setError(null);
    editor.setSaveConflict(null);
    editor.tracker.clearActiveConflict();
    try {
      const res = await api.upsertMemory(target.key, {
        title: editor.draft.title,
        description: editor.draft.description,
        body: editor.draft.body,
        layer: editor.draft.layer,
        status: editor.draft.status,
        freshness_profile: editor.draft.freshness,
        is_init: editor.draft.isInit,
        expected_revision: expectedRevision,
      });
      if (!editor.draftGuard.isSessionCurrent(ticket)) {
        onUpdated?.();
        return;
      }
      editor.clearConflictMeta();
      if (loader.snapshotGenRef.current === snapGen) {
        loader.setMemory(res.memory);
        syncConnectivityMeta(loader, res.graph_connectivity);
      }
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
      if (isRevisionConflictError(e)) {
        await handleMemorySaveConflict(e, target, expectedRevision, ticket, loader, editor);
      } else {
        loader.setError(formatApiError(e, 'Save failed'));
      }
    } finally {
      if (editor.activeSaveTokenRef.current === token) {
        editor.activeSaveTokenRef.current = null;
        if (editor.draftGuard.isSessionCurrent(ticket)) editor.syncSaving();
      }
    }
  };
}

export interface PromoteActionRefs {
  tokenRef: MutableRefObject<object | null>;
  recoveryRef: MutableRefObject<object | null>;
  rejectedRevRef: MutableRefObject<string | null>;
}

async function retryRejectedPromoteReload(
  target: MemoryRecord,
  reloadHandle: string,
  loader: InspectorLoaderRef,
  refs: PromoteActionRefs,
  isSameContext: () => boolean
) {
  const recoveryToken = {};
  refs.recoveryRef.current = recoveryToken;
  try {
    const loadPromise = loader.load(reloadHandle, true);
    const loadSnapGen = loader.snapshotGenRef.current;
    const fresh = await loadPromise;
    if (
      !isSameContext() ||
      refs.recoveryRef.current !== recoveryToken ||
      loader.snapshotGenRef.current !== loadSnapGen
    ) {
      return;
    }
    if (fresh && fresh.revision !== target.revision) {
      refs.rejectedRevRef.current = null;
      if (fresh.scope_id !== 'personal') {
        loader.setError('Loaded latest memory revision — click Promote again to confirm.');
      }
    } else {
      loader.setError(
        'Latest memory revision is still unavailable; reload before retrying Promote.'
      );
    }
  } finally {
    if (refs.recoveryRef.current === recoveryToken) refs.recoveryRef.current = null;
  }
}

async function recoverPromoteConflict(
  err: unknown,
  target: MemoryRecord,
  reloadHandle: string,
  snapGen: number,
  loader: InspectorLoaderRef,
  refs: PromoteActionRefs,
  isSameContext: () => boolean
) {
  if (loader.snapshotGenRef.current !== snapGen) return;
  const msg = formatApiError(err, 'Failed to promote scope');
  loader.setError(msg);
  if (!isRevisionConflictError(err)) return;

  refs.rejectedRevRef.current = target.revision;
  const recoveryToken = {};
  refs.recoveryRef.current = recoveryToken;
  try {
    const loadPromise = loader.load(reloadHandle, true);
    const loadSnapGen = loader.snapshotGenRef.current;
    const fresh = await loadPromise;
    if (
      !isSameContext() ||
      refs.recoveryRef.current !== recoveryToken ||
      loader.snapshotGenRef.current !== loadSnapGen
    ) {
      return;
    }
    if (fresh && fresh.revision !== target.revision) {
      refs.rejectedRevRef.current = null;
      loader.setError(msg);
      return;
    }
    const current = extractConflictCurrent<MemoryRecord>(err, isMemoryConflictRecord);
    if (current && current.key === target.key && current.revision !== target.revision) {
      loader.setMemory(current);
      refs.rejectedRevRef.current = null;
      loader.setError(msg);
      return;
    }
    loader.setError(`${msg} — latest revision could not be loaded; reload before retrying.`);
  } finally {
    if (refs.recoveryRef.current === recoveryToken) refs.recoveryRef.current = null;
  }
}

export function createPromotePersonalAction(
  loader: InspectorLoaderRef,
  refs: PromoteActionRefs,
  setSaving: (v: boolean) => void,
  syncSaving: () => void,
  flash: (msg: string) => void,
  onUpdated?: () => void
) {
  return async (target: MemoryRecord) => {
    if (refs.tokenRef.current !== null || refs.recoveryRef.current !== null) return;
    const startSpace = getActiveSpace();
    const startScopeGen = loader.scopeGenRef.current;
    const startCtxGen = loader.contextGenRef.current;
    const isSameContext = () =>
      getActiveSpace() === startSpace &&
      loader.scopeGenRef.current === startScopeGen &&
      loader.contextGenRef.current === startCtxGen;
    const reloadHandle = loader.loadedKey ?? target.key;
    loader.setError(null);
    if (refs.rejectedRevRef.current === target.revision) {
      await retryRejectedPromoteReload(target, reloadHandle, loader, refs, isSameContext);
      return;
    }
    const token = {};
    const snapGen = ++loader.snapshotGenRef.current;
    refs.tokenRef.current = token;
    setSaving(true);
    try {
      const res = await api.upsertMemory(target.key, {
        scope_id: 'personal',
        expected_revision: target.revision,
      });
      if (isSameContext() && refs.tokenRef.current === token) {
        refs.rejectedRevRef.current = null;
        if (loader.snapshotGenRef.current === snapGen) {
          loader.setMemory(res.memory);
          syncConnectivityMeta(loader, res.graph_connectivity);
        } else {
          void loader.load(reloadHandle, true);
        }
        flash('Promoted to personal scope');
      }
      onUpdated?.();
    } catch (e) {
      const owned = refs.tokenRef.current === token;
      if (owned) {
        refs.tokenRef.current = null;
        if (isSameContext()) syncSaving();
      }
      if (owned && isSameContext()) {
        await recoverPromoteConflict(e, target, reloadHandle, snapGen, loader, refs, isSameContext);
      }
    } finally {
      if (refs.tokenRef.current === token) {
        refs.tokenRef.current = null;
        if (isSameContext()) syncSaving();
      }
    }
  };
}

async function runAttachParent(
  loader: InspectorLoaderRef,
  attachTokenRef: MutableRefObject<object | null>,
  setSaving: (v: boolean) => void,
  syncSaving: () => void,
  target: MemoryRecord,
  flash: (msg: string) => void,
  onUpdated?: () => void
) {
  if (attachTokenRef.current !== null) return;
  const token = {};
  const startSpace = getActiveSpace();
  const startScopeGen = loader.scopeGenRef.current;
  const startCtxGen = loader.contextGenRef.current;
  const parent = loader.attachParentKey.trim();
  const snapGen = ++loader.snapshotGenRef.current;
  const isSameContext = () =>
    getActiveSpace() === startSpace &&
    loader.scopeGenRef.current === startScopeGen &&
    loader.contextGenRef.current === startCtxGen;
  attachTokenRef.current = token;
  setSaving(true);
  loader.setError(null);
  try {
    const res = await api.upsertMemory(target.key, { add_parents: [parent] });
    if (isSameContext()) {
      if (loader.snapshotGenRef.current === snapGen) loader.setMemory(res.memory);
      else void loader.load(loader.loadedKey ?? target.key, true);
      loader.setMeta((prev) => ({
        ...prev,
        parents: res.graph_connectivity?.parents ?? [parent],
        reachableFromInit: res.graph_connectivity?.reachable_from_init ?? true,
      }));
      flash(`Attached to ${parent}`);
    }
    onUpdated?.();
  } catch (e) {
    if (isSameContext()) {
      loader.setError(e instanceof Error ? e.message : 'Failed to attach parent');
    }
  } finally {
    if (attachTokenRef.current === token) {
      attachTokenRef.current = null;
      if (isSameContext()) syncSaving();
    }
  }
}

export function useParentActions(
  loader: InspectorLoaderRef,
  attachTokenRef: MutableRefObject<object | null>,
  setSaving: (v: boolean) => void,
  syncSaving: () => void,
  flash: (msg: string) => void,
  onUpdated?: () => void
) {
  const resetParentActions = () => {
    attachTokenRef.current = null;
  };

  return {
    resetParentActions,
    handleAttachParent: (target: MemoryRecord) =>
      runAttachParent(loader, attachTokenRef, setSaving, syncSaving, target, flash, onUpdated),
  };
}
