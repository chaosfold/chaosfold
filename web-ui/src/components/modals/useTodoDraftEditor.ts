import { useEffect, useRef, useState } from 'react';
import { ApiError } from '../../lib/api';
import { useDraftSaveGuard, type DraftSaveGuard } from '../../lib/useDraftSaveGuard';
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

interface UseTodoDraftEditorArgs {
  todo: Todo | null;
  isEdit: boolean;
  onSave?: TodoSaveHandler;
  onClose?: () => void;
  onConflictReload?: () => Promise<void> | void;
}

export interface TodoDraftEditorState {
  draftTitle: string;
  draftDesc: string;
  draftPrio: number;
  draftAttachments: TodoAttachment[];
  saveConflict: string | null;
  editErr: string | null;
  editorPane: TodoEditorPane;
  saving: boolean;
  setDraftTitle: (v: string) => void;
  setDraftDesc: (v: string) => void;
  setDraftPrio: (v: number) => void;
  setEditErr: (v: string | null) => void;
  setEditorPane: (v: TodoEditorPane) => void;
  syncDraftFromTodo: (source: Todo) => void;
  appendDraftAttachments: (added: TodoAttachment[]) => void;
  removeDraftAttachment: (blobFile: string) => void;
  captureUploadGuard: () => () => boolean;
  handleSave: (forceOverwrite?: boolean) => Promise<void>;
}

async function runTodoSave(args: {
  todo: Todo;
  payload: TodoEditPayload;
  guard: DraftSaveGuard;
  onSave: TodoSaveHandler;
  onClose?: () => void;
  onConflictReload?: () => Promise<void> | void;
  setDraftBaseRevision: (v: string) => void;
  setSaving: (v: boolean) => void;
  setSaveConflict: (v: string | null) => void;
  setEditErr: (v: string | null) => void;
}): Promise<void> {
  const ticket = args.guard.beginSave();
  args.setSaving(true);
  args.setSaveConflict(null);
  args.setEditErr(null);
  try {
    const saved = await args.onSave(args.todo, args.payload);
    if (!args.guard.isSessionCurrent(ticket)) return;
    if (saved && typeof saved === 'object' && 'revision' in saved && saved.revision) {
      args.setDraftBaseRevision(saved.revision);
    }
    if (!args.guard.hasNewerEdits(ticket)) {
      args.onClose?.();
    }
  } catch (err) {
    if (!args.guard.isSessionCurrent(ticket)) return;
    if (err instanceof ApiError && err.status === 409) {
      args.setSaveConflict(
        'Updated remotely while you were editing (409 Conflict). Reload latest or overwrite with your draft.'
      );
      void args.onConflictReload?.();
    } else {
      args.setEditErr(err instanceof Error ? err.message : 'Failed to save todo');
    }
  } finally {
    if (args.guard.isSessionCurrent(ticket)) {
      args.setSaving(false);
    }
  }
}

function useTodoDraftFields(guard: DraftSaveGuard) {
  const [draftTitle, setDraftTitleRaw] = useState('');
  const [draftDesc, setDraftDescRaw] = useState('');
  const [draftPrio, setDraftPrioRaw] = useState(2);
  const [draftAttachments, setDraftAttachmentsRaw] = useState<TodoAttachment[]>([]);
  const [draftBaseRevision, setDraftBaseRevision] = useState('');
  const [saveConflict, setSaveConflict] = useState<string | null>(null);
  const [editErr, setEditErr] = useState<string | null>(null);
  const [editorPane, setEditorPane] = useState<TodoEditorPane>('split');
  const [saving, setSaving] = useState(false);

  const setDraftTitle = (v: string) => {
    guard.markDirty();
    setDraftTitleRaw(v);
  };
  const setDraftDesc = (v: string) => {
    guard.markDirty();
    setDraftDescRaw(v);
  };
  const setDraftPrio = (v: number) => {
    guard.markDirty();
    setDraftPrioRaw(v);
  };

  const syncDraftFromTodo = (source: Todo) => {
    guard.resetSession();
    setDraftTitleRaw(source.title);
    setDraftDescRaw(source.description);
    setDraftPrioRaw(source.priority);
    setDraftAttachmentsRaw(source.attachments ?? []);
    setDraftBaseRevision(source.revision);
    setSaveConflict(null);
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

  return {
    draftTitle,
    draftDesc,
    draftPrio,
    draftAttachments,
    draftBaseRevision,
    saveConflict,
    editErr,
    editorPane,
    saving,
    setDraftTitle,
    setDraftDesc,
    setDraftPrio,
    setDraftBaseRevision,
    setSaveConflict,
    setEditErr,
    setEditorPane,
    setSaving,
    syncDraftFromTodo,
    appendDraftAttachments,
    removeDraftAttachment,
  };
}

export function useTodoDraftEditor({
  todo,
  isEdit,
  onSave,
  onClose,
  onConflictReload,
}: UseTodoDraftEditorArgs): TodoDraftEditorState {
  const guard = useDraftSaveGuard();
  const fields = useTodoDraftFields(guard);
  const initializedEditIdRef = useRef<string | null>(null);

  // Seed draft ONLY when entering edit mode for a todo ID so background SSE
  // refreshes of `todo` never overwrite the user's unsaved edits or pane mode.
  useEffect(() => {
    if (!todo || !isEdit) {
      if (initializedEditIdRef.current !== null) {
        guard.resetSession();
      }
      initializedEditIdRef.current = null;
      fields.setSaveConflict(null);
      fields.setSaving(false);
      return;
    }
    if (initializedEditIdRef.current !== todo.id) {
      initializedEditIdRef.current = todo.id;
      fields.syncDraftFromTodo(todo);
      fields.setEditorPane('split');
    }
  }, [todo, isEdit]);

  const handleSave = async (forceOverwrite = false) => {
    const cleanTitle = fields.draftTitle.trim();
    if (!todo || !cleanTitle || !onSave) return;
    await runTodoSave({
      todo,
      payload: {
        title: cleanTitle,
        description: fields.draftDesc.trim(),
        priority: fields.draftPrio,
        attachments: fields.draftAttachments,
        expected_revision: forceOverwrite ? todo.revision : fields.draftBaseRevision,
      },
      guard,
      onSave,
      onClose,
      onConflictReload,
      setDraftBaseRevision: fields.setDraftBaseRevision,
      setSaving: fields.setSaving,
      setSaveConflict: fields.setSaveConflict,
      setEditErr: fields.setEditErr,
    });
  };

  const captureUploadGuard = () => {
    const ticket = guard.beginSave();
    return () => !guard.isSessionCurrent(ticket);
  };

  return { ...fields, captureUploadGuard, handleSave };
}
