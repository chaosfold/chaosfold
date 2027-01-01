import { useEffect, useRef, useState, type MutableRefObject } from 'react';
import {
  extractConflictActualRevision,
  extractConflictCurrent,
  formatApiError,
  isRevisionConflictError,
} from '../../lib/api';
import {
  useConflictRevisionTracker,
  type ConflictRevisionTracker,
} from '../../lib/useConflictRevisionTracker';
import { useDraftSaveGuard, type DraftSaveGuard } from '../../lib/useDraftSaveGuard';
import { useUploadTokenSet } from '../../lib/useUploadTokenSet';
import type { Todo, TodoAttachment } from '../../types';
import {
  mergeUniqueTodoAttachments,
  type TodoEditorPane,
  type TodoEditPayload,
} from './todoSummary';

export type TodoSaveHandler = (
  todo: Todo,
  payload: TodoEditPayload
) => Promise<Todo | void> | Todo | void;

export type TodoConflictReloadResult = Todo | boolean | null | void;
export type TodoConflictReloadHandler = () =>
  | Promise<TodoConflictReloadResult>
  | TodoConflictReloadResult;

interface UseTodoDraftEditorArgs {
  todo: Todo | null;
  isEdit: boolean;
  onSave?: TodoSaveHandler;
  onClose?: () => void;
  onConflictReload?: TodoConflictReloadHandler;
}

export interface TodoDraftEditorState {
  draftTitle: string;
  draftDesc: string;
  draftPrio: number;
  draftAttachments: TodoAttachment[];
  saveConflict: string | null;
  reloadingConflict: boolean;
  canOverwriteConflict: boolean;
  uploadingCount: number;
  editErr: string | null;
  editorPane: TodoEditorPane;
  saving: boolean;
  canSave: boolean;
  setDraftTitle: (v: string) => void;
  setDraftDesc: (v: string) => void;
  setDraftPrio: (v: number) => void;
  setEditErr: (v: string | null) => void;
  setEditorPane: (v: TodoEditorPane) => void;
  syncDraftFromTodo: (source: Todo) => void;
  reloadFromLatest: (fallback: Todo) => Promise<void>;
  appendDraftAttachments: (added: TodoAttachment[]) => void;
  removeDraftAttachment: (blobFile: string) => void;
  beginUpload: () => () => void;
  captureUploadGuard: () => () => boolean;
  handleSave: (forceOverwrite?: boolean) => Promise<void>;
}

function isValidTodoAttachment(item: unknown): boolean {
  if (!item || typeof item !== 'object') return false;
  const obj = item as Record<string, unknown>;
  return typeof obj.blob_file === 'string' && typeof obj.filename === 'string';
}

function isTodoConflictRecord(value: Record<string, unknown>): value is Todo & Record<string, unknown> {
  return (
    typeof value.id === 'string' &&
    typeof value.title === 'string' &&
    typeof value.description === 'string' &&
    typeof value.priority === 'number' &&
    (value.attachments === undefined ||
      (Array.isArray(value.attachments) && value.attachments.every(isValidTodoAttachment))) &&
    typeof value.revision === 'string' &&
    value.revision.trim().length > 0
  );
}

function isMatchingTodoRecord(value: unknown, todoId: string): value is Todo {
  return Boolean(
    value &&
      typeof value === 'object' &&
      isTodoConflictRecord(value as Record<string, unknown>) &&
      (value as Todo).id === todoId
  );
}

async function handleTodoConflictReload(args: {
  err: unknown;
  todoId: string;
  todoRevision: string;
  rejectedExpected: string;
  ticket: ReturnType<DraftSaveGuard['beginSave']>;
  guard: DraftSaveGuard;
  tracker: ConflictRevisionTracker<Todo>;
  onConflictReload?: TodoConflictReloadHandler;
  setSaveConflict: (v: string | null) => void;
  setReloadingConflict: (v: boolean) => void;
  setEditErr: (v: string | null) => void;
}): Promise<void> {
  const current = extractConflictCurrent<Todo>(args.err, isTodoConflictRecord);
  const matchingId = current && current.id === args.todoId ? current : null;
  const actualRev = extractConflictActualRevision(args.err, (cur) => cur.id === args.todoId);
  const explicitRev = actualRev ?? matchingId?.revision ?? null;
  const matchingRec = matchingId && (!actualRev || matchingId.revision === actualRev) ? matchingId : null;
  const authRev = args.tracker.recordConflict({
    rejectedExpected: args.rejectedExpected,
    explicitRev,
    explicitRecord: matchingRec,
    observedPropRev: args.todoRevision,
  });
  args.setSaveConflict(
    'Updated remotely while you were editing (409 Conflict). Reload latest or overwrite with your draft.'
  );
  if (!args.onConflictReload) return;
  const authGen = args.tracker.captureAuthorityGen();
  const needsWait = !authRev;
  if (needsWait) args.setReloadingConflict(true);
  try {
    const res = await args.onConflictReload();
    if (!args.guard.isSessionCurrent(args.ticket)) return;
    if (isMatchingTodoRecord(res, args.todoId)) {
      args.tracker.acceptFetchedCandidate(res.revision, res, authGen);
    }
  } catch (reloadErr) {
    if (!args.guard.isSessionCurrent(args.ticket)) return;
    if (!authRev) {
      args.setEditErr(
        `Conflict detected, and reloading latest todo failed: ${formatApiError(reloadErr, 'Unknown error')}`
      );
    }
  } finally {
    if (needsWait && args.guard.isSessionCurrent(args.ticket)) {
      args.setReloadingConflict(false);
    }
  }
}

async function runTodoSave(args: {
  todo: Todo;
  payload: TodoEditPayload;
  guard: DraftSaveGuard;
  tracker: ConflictRevisionTracker<Todo>;
  latestTodoRef: MutableRefObject<Todo | null>;
  onSave: TodoSaveHandler;
  onClose?: () => void;
  onConflictReload?: TodoConflictReloadHandler;
  setSaving: (v: boolean) => void;
  setSaveConflict: (v: string | null) => void;
  setReloadingConflict: (v: boolean) => void;
  setEditErr: (v: string | null) => void;
}): Promise<void> {
  const ticket = args.guard.beginSave();
  args.setSaving(true);
  args.setSaveConflict(null);
  args.setReloadingConflict(false);
  args.tracker.clearActiveConflict();
  args.setEditErr(null);
  try {
    const saved = await args.onSave(args.todo, args.payload);
    if (!args.guard.isSessionCurrent(ticket)) return;
    args.tracker.clearActiveConflict();
    if (saved && typeof saved === 'object' && 'revision' in saved && saved.revision) {
      args.tracker.advanceBase(saved.revision);
    }
    if (!args.guard.hasNewerEdits(ticket)) {
      args.onClose?.();
    }
  } catch (err) {
    if (!args.guard.isSessionCurrent(ticket)) return;
    if (isRevisionConflictError(err)) {
      await handleTodoConflictReload({
        err,
        todoId: args.todo.id,
        todoRevision: args.latestTodoRef.current?.revision ?? args.todo.revision,
        rejectedExpected: args.payload.expected_revision ?? '',
        ticket,
        guard: args.guard,
        tracker: args.tracker,
        onConflictReload: args.onConflictReload,
        setSaveConflict: args.setSaveConflict,
        setReloadingConflict: args.setReloadingConflict,
        setEditErr: args.setEditErr,
      });
    } else {
      args.setEditErr(formatApiError(err, 'Failed to save todo'));
    }
  } finally {
    if (args.guard.isSessionCurrent(ticket)) {
      args.setSaving(false);
    }
  }
}

function useTodoDraftFields(guard: DraftSaveGuard, tracker: ConflictRevisionTracker<Todo>) {
  const [draftTitle, setDraftTitleRaw] = useState('');
  const [draftDesc, setDraftDescRaw] = useState('');
  const [draftPrio, setDraftPrioRaw] = useState(2);
  const [draftAttachments, setDraftAttachmentsRaw] = useState<TodoAttachment[]>([]);
  const [saveConflict, setSaveConflict] = useState<string | null>(null);
  const [reloadingConflict, setReloadingConflictRaw] = useState(false);
  const reloadingConflictRef = useRef(false);
  const [editErr, setEditErr] = useState<string | null>(null);
  const [editorPane, setEditorPane] = useState<TodoEditorPane>('split');
  const [saving, setSaving] = useState(false);
  const uploads = useUploadTokenSet();

  const setReloadingConflict = (v: boolean) => {
    reloadingConflictRef.current = v;
    setReloadingConflictRaw(v);
  };

  const track = <T,>(setter: (v: T) => void) => (v: T) => { guard.markDirty(); setter(v); };
  const syncDraftFromTodo = (source: Todo, preserveObsolete = false) => {
    guard.resetSession();
    if (preserveObsolete) tracker.rebaseSession(source.revision);
    else tracker.resetSession(source.revision);
    uploads.resetUploads();
    setDraftTitleRaw(source.title);
    setDraftDescRaw(source.description);
    setDraftPrioRaw(source.priority);
    setDraftAttachmentsRaw(source.attachments ?? []);
    setSaveConflict(null);
    setReloadingConflict(false);
    setEditErr(null);
    setSaving(false);
  };
  const appendDraftAttachments = (added: TodoAttachment[]) => {
    guard.markDirty();
    setDraftAttachmentsRaw((prev) => mergeUniqueTodoAttachments(prev, added));
  };
  const removeDraftAttachment = (blobFile: string) => {
    guard.markDirty();
    setDraftAttachmentsRaw((prev) => prev.filter((a) => a.blob_file !== blobFile));
  };

  const beginDraftUpload = () => {
    guard.markDirty();
    return uploads.beginUpload();
  };

  return {
    draftTitle, draftDesc, draftPrio, draftAttachments, saveConflict, reloadingConflict,
    reloadingConflictRef, uploadingCount: uploads.uploadingCount, hasActiveUploads: uploads.hasActiveUploads,
    beginUpload: beginDraftUpload, resetUploading: uploads.resetUploads,
    editErr, editorPane, saving,
    setDraftTitle: track(setDraftTitleRaw), setDraftDesc: track(setDraftDescRaw),
    setDraftPrio: track(setDraftPrioRaw), setSaveConflict, setReloadingConflict,
    setEditErr, setEditorPane, setSaving, syncDraftFromTodo, appendDraftAttachments, removeDraftAttachment,
  };
}

function deriveEffectiveDraft(
  todo: Todo | null,
  isEdit: boolean,
  syncedEditId: string | null,
  fields: ReturnType<typeof useTodoDraftFields>
) {
  const isPendingSync = Boolean(todo && isEdit && syncedEditId !== todo.id);
  return {
    isPendingSync,
    title: isPendingSync && todo ? todo.title : fields.draftTitle,
    description: isPendingSync && todo ? todo.description : fields.draftDesc,
    priority: isPendingSync && todo ? todo.priority : fields.draftPrio,
    attachments: isPendingSync && todo ? (todo.attachments ?? []) : fields.draftAttachments,
  };
}

async function executeLockedTodoSave(args: {
  todo: Todo | null;
  effective: ReturnType<typeof deriveEffectiveDraft>;
  forceOverwrite: boolean;
  fields: ReturnType<typeof useTodoDraftFields>;
  guard: DraftSaveGuard;
  tracker: ConflictRevisionTracker<Todo>;
  activeSaveRef: MutableRefObject<object | null>;
  latestTodoRef: MutableRefObject<Todo | null>;
  onSave?: TodoSaveHandler;
  onClose?: () => void;
  onConflictReload?: TodoConflictReloadHandler;
}): Promise<void> {
  const cleanTitle = args.effective.title.trim();
  if (
    !args.todo ||
    !cleanTitle ||
    !args.onSave ||
    args.activeSaveRef.current !== null ||
    args.fields.reloadingConflictRef.current ||
    args.fields.hasActiveUploads()
  ) {
    return;
  }
  if (!args.forceOverwrite && args.fields.saveConflict) return;
  const overwriteRev = args.forceOverwrite
    ? args.tracker.resolveOverwriteRevision(args.todo.revision)
    : null;
  if (args.forceOverwrite && !overwriteRev) return;
  const expectedRevision = args.forceOverwrite
    ? overwriteRev!
    : args.effective.isPendingSync
      ? args.todo.revision
      : args.tracker.baseRevisionRef.current;
  args.tracker.beginSaveAttempt(args.latestTodoRef.current?.revision ?? args.todo.revision);
  const saveToken = {};
  args.activeSaveRef.current = saveToken;
  try {
    await runTodoSave({
      todo: args.todo,
      payload: {
        title: cleanTitle,
        description: args.effective.description.trim(),
        priority: args.effective.priority,
        attachments: args.effective.attachments,
        expected_revision: expectedRevision,
      },
      guard: args.guard,
      tracker: args.tracker,
      latestTodoRef: args.latestTodoRef,
      onSave: args.onSave,
      onClose: args.onClose,
      onConflictReload: args.onConflictReload,
      setSaving: args.fields.setSaving,
      setSaveConflict: args.fields.setSaveConflict,
      setReloadingConflict: args.fields.setReloadingConflict,
      setEditErr: args.fields.setEditErr,
    });
  } finally {
    if (args.activeSaveRef.current === saveToken) {
      args.activeSaveRef.current = null;
    }
  }
}

function pickReloadedTodoCandidate(
  res: TodoConflictReloadResult,
  fallbackId: string,
  latest: Todo | null,
  conflictRev: string | null,
  preReloadPropRev: string | null,
  tracker: ConflictRevisionTracker<Todo>
): Todo | null {
  if (res && typeof res === 'object') {
    return isMatchingTodoRecord(res, fallbackId) && tracker.isFreshCandidate(res.revision)
      ? res
      : null;
  }
  const latestFresh = Boolean(
    isMatchingTodoRecord(latest, fallbackId) &&
      tracker.isFreshCandidate(latest.revision) &&
      (latest.revision !== preReloadPropRev || tracker.canUseFallbackRecord(latest.revision)) &&
      (!conflictRev || latest.revision === conflictRev || latest.revision !== preReloadPropRev)
  );
  return latestFresh ? latest : null;
}

async function runTodoReloadLatest(args: {
  fallback: Todo;
  fields: ReturnType<typeof useTodoDraftFields>;
  guard: DraftSaveGuard;
  tracker: ConflictRevisionTracker<Todo>;
  activeSaveRef: MutableRefObject<object | null>;
  latestTodoRef: MutableRefObject<Todo | null>;
  onConflictReload?: TodoConflictReloadHandler;
}): Promise<void> {
  if (args.fields.reloadingConflictRef.current || args.activeSaveRef.current !== null) return;
  const cached = args.tracker.conflictRecordRef.current;
  if (isMatchingTodoRecord(cached, args.fallback.id) && args.tracker.isFreshCandidate(cached.revision)) {
    args.fields.syncDraftFromTodo(cached, true);
    return;
  }
  const conflictRev = args.tracker.conflictRevisionRef.current;
  if (
    isMatchingTodoRecord(args.fallback, args.fallback.id) &&
    args.tracker.canUseFallbackRecord(args.fallback.revision)
  ) {
    args.fields.syncDraftFromTodo(args.fallback, true);
    return;
  }
  if (!args.onConflictReload) {
    args.fields.setEditErr('Latest todo revision is not yet available; click Reload Latest again.');
    return;
  }
  const preReloadPropRev = args.latestTodoRef.current?.revision ?? null;
  const authGen = args.tracker.captureAuthorityGen();
  const ticket = args.guard.beginSave();
  args.fields.setReloadingConflict(true);
  args.fields.setEditErr(null);
  try {
    const res = await args.onConflictReload();
    if (!args.guard.isSessionCurrent(ticket)) return;
    if (res === false) {
      args.fields.setEditErr('Reload was superseded by a live refresh; click Reload Latest again.');
      return;
    }
    if (res === null) {
      args.fields.setEditErr('This todo is no longer present in the latest board.');
      return;
    }
    const candidate = pickReloadedTodoCandidate(
      res, args.fallback.id, args.latestTodoRef.current, conflictRev, preReloadPropRev, args.tracker
    );
    if (!candidate || args.tracker.captureAuthorityGen() !== authGen) {
      args.fields.setEditErr('Latest todo revision is not yet available; click Reload Latest again.');
      return;
    }
    if (args.guard.hasNewerEdits(ticket)) {
      args.tracker.acceptFetchedCandidate(candidate.revision, candidate, authGen);
      return;
    }
    args.fields.syncDraftFromTodo(candidate, true);
  } catch (reloadErr) {
    if (!args.guard.isSessionCurrent(ticket)) return;
    args.fields.setEditErr(`Reloading latest todo failed: ${formatApiError(reloadErr, 'Unknown error')}`);
  } finally {
    if (args.guard.isSessionCurrent(ticket)) args.fields.setReloadingConflict(false);
  }
}

function useTodoEditSessionSync(args: {
  todo: Todo | null;
  isEdit: boolean;
  guard: DraftSaveGuard;
  tracker: ConflictRevisionTracker<Todo>;
  fields: ReturnType<typeof useTodoDraftFields>;
  initializedEditIdRef: MutableRefObject<string | null>;
  activeSaveRef: MutableRefObject<object | null>;
  setSyncedEditId: (id: string | null) => void;
}) {
  const { todo, isEdit, guard, tracker, fields, initializedEditIdRef, activeSaveRef, setSyncedEditId } = args;
  useEffect(() => {
    if (!todo || !isEdit) {
      if (initializedEditIdRef.current !== null) guard.resetSession();
      initializedEditIdRef.current = null;
      activeSaveRef.current = null;
      tracker.resetSession('');
      fields.resetUploading();
      setSyncedEditId(null);
      fields.setSaveConflict(null);
      fields.setReloadingConflict(false);
      fields.setSaving(false);
      return;
    }
    if (initializedEditIdRef.current !== todo.id) {
      initializedEditIdRef.current = todo.id;
      activeSaveRef.current = null;
      fields.syncDraftFromTodo(todo);
      fields.setEditorPane('split');
      setSyncedEditId(todo.id);
      return;
    }
    tracker.observePropRevision(todo.revision, Boolean(fields.saveConflict), activeSaveRef.current !== null);
  }, [todo, isEdit]);
}

export function useTodoDraftEditor({
  todo,
  isEdit,
  onSave,
  onClose,
  onConflictReload,
}: UseTodoDraftEditorArgs): TodoDraftEditorState {
  const guard = useDraftSaveGuard();
  const tracker = useConflictRevisionTracker<Todo>();
  const fields = useTodoDraftFields(guard, tracker);
  const initializedEditIdRef = useRef<string | null>(null);
  const activeSaveRef = useRef<object | null>(null);
  const latestTodoRef = useRef<Todo | null>(todo);
  latestTodoRef.current = todo;
  const [syncedEditId, setSyncedEditId] = useState<string | null>(null);

  useTodoEditSessionSync({
    todo, isEdit, guard, tracker, fields, initializedEditIdRef, activeSaveRef, setSyncedEditId,
  });

  const effective = deriveEffectiveDraft(todo, isEdit, syncedEditId, fields);
  const reloadFromLatest = (fallback: Todo) =>
    runTodoReloadLatest({ fallback, fields, guard, tracker, activeSaveRef, latestTodoRef, onConflictReload });

  const canOverwriteConflict = tracker.canOverwriteWith(todo?.revision);

  const handleSave = (forceOverwrite = false) =>
    executeLockedTodoSave({
      todo, effective, forceOverwrite, fields, guard, tracker, activeSaveRef, latestTodoRef,
      onSave, onClose, onConflictReload,
    });

  const captureUploadGuard = () => {
    const ticket = guard.beginSave();
    return () => !guard.isSessionCurrent(ticket);
  };

  return {
    ...fields,
    canOverwriteConflict,
    reloadFromLatest,
    draftTitle: effective.title,
    draftDesc: effective.description,
    draftPrio: effective.priority,
    draftAttachments: effective.attachments,
    canSave: effective.title.trim().length > 0,
    captureUploadGuard,
    handleSave,
  };
}
