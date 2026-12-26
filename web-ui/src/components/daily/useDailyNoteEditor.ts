import { useCallback, useRef, useState } from 'react';
import { api, ApiError } from '../../lib/api';
import { useDraftSaveGuard, type DraftSaveGuard } from '../../lib/useDraftSaveGuard';
import type { DailyDetailResponse } from '../../types';

export interface SaveDailyNoteParams {
  selectedDate: string;
  current: DailyDetailResponse;
  forceOverwrite: boolean;
  reloadAll: () => Promise<void>;
  reloadDetail: () => Promise<void>;
}

export interface DailyNoteEditorState {
  editing: boolean;
  editingRef: React.MutableRefObject<boolean>;
  draftHeadline: string;
  draftSummary: string;
  draftNotes: string;
  draftTags: string;
  saveConflict: string | null;
  savingNote: boolean;
  setDraftHeadline: (v: string) => void;
  setDraftSummary: (v: string) => void;
  setDraftNotes: (v: string) => void;
  setDraftTags: (v: string) => void;
  syncDraftsFromNote: (note: DailyDetailResponse['note']) => void;
  beginEditNote: (current: DailyDetailResponse) => void;
  closeNoteEditor: () => void;
  resetForDate: () => void;
  handleSaveNote: (params: SaveDailyNoteParams) => Promise<void>;
}

async function executeDailyNoteSave(args: {
  selectedDate: string;
  current: DailyDetailResponse;
  forceOverwrite: boolean;
  draftHeadline: string;
  draftSummary: string;
  draftNotes: string;
  draftTags: string;
  draftBaseRevision: string;
  draftGuard: DraftSaveGuard;
  setDraftBaseRevision: (v: string) => void;
  closeNoteEditor: () => void;
  setSavingNote: (v: boolean) => void;
  setSaveConflict: (v: string | null) => void;
  reloadAll: () => Promise<void>;
  reloadDetail: () => Promise<void>;
}): Promise<void> {
  const ticket = args.draftGuard.beginSave();
  args.setSavingNote(true);
  args.setSaveConflict(null);
  try {
    const tags = args.draftTags
      .split(',')
      .map((t) => t.trim())
      .filter(Boolean);
    const res = await api.upsertDailyNote(args.selectedDate, {
      headline: args.draftHeadline.trim(),
      summary: args.draftSummary.trim(),
      user_notes: args.draftNotes.trim(),
      tags,
      expected_revision: args.forceOverwrite
        ? (args.current.note?.revision ?? '')
        : args.draftBaseRevision,
    });
    if (args.draftGuard.isSessionCurrent(ticket)) {
      if (args.draftGuard.hasNewerEdits(ticket)) {
        args.setDraftBaseRevision(res.note.revision);
      } else {
        args.closeNoteEditor();
      }
    }
    await args.reloadAll();
  } catch (err) {
    if (!args.draftGuard.isSessionCurrent(ticket)) return;
    if (err instanceof ApiError && err.status === 409) {
      args.setSaveConflict(
        'Updated remotely while you were editing (409 Conflict). Reload latest or overwrite with your draft.'
      );
      void args.reloadDetail();
    } else {
      args.setSaveConflict(err instanceof Error ? err.message : 'Failed to save daily note');
    }
  } finally {
    if (args.draftGuard.isSessionCurrent(ticket)) {
      args.setSavingNote(false);
    }
  }
}

function useDailyNoteDraftFields(markDirty: () => void) {
  const [draftHeadline, setDraftHeadlineRaw] = useState('');
  const [draftSummary, setDraftSummaryRaw] = useState('');
  const [draftNotes, setDraftNotesRaw] = useState('');
  const [draftTags, setDraftTagsRaw] = useState('');
  const [draftBaseRevision, setDraftBaseRevision] = useState('');
  const [saveConflict, setSaveConflict] = useState<string | null>(null);
  const [savingNote, setSavingNote] = useState(false);

  const track = (setter: (v: string) => void) => (v: string) => {
    markDirty();
    setter(v);
  };

  const syncDraftsFromNote = useCallback((note: DailyDetailResponse['note']) => {
    setDraftHeadlineRaw(note?.headline ?? '');
    setDraftSummaryRaw(note?.summary ?? '');
    setDraftNotesRaw(note?.user_notes ?? '');
    setDraftTagsRaw((note?.tags ?? []).join(', '));
    setDraftBaseRevision(note?.revision ?? '');
    setSaveConflict(null);
  }, []);

  return {
    draftHeadline, draftSummary, draftNotes, draftTags, draftBaseRevision,
    saveConflict, savingNote,
    setDraftHeadline: track(setDraftHeadlineRaw),
    setDraftSummary: track(setDraftSummaryRaw),
    setDraftNotes: track(setDraftNotesRaw),
    setDraftTags: track(setDraftTagsRaw),
    setDraftBaseRevision, setSaveConflict, setSavingNote, syncDraftsFromNote,
  };
}

export function useDailyNoteEditor(): DailyNoteEditorState {
  const [editing, setEditing] = useState(false);
  const editingRef = useRef(false);
  editingRef.current = editing;
  const draftGuard = useDraftSaveGuard();
  const fields = useDailyNoteDraftFields(draftGuard.markDirty);

  const beginEditNote = (current: DailyDetailResponse) => {
    draftGuard.resetSession();
    fields.setSavingNote(false);
    fields.syncDraftsFromNote(current.note);
    editingRef.current = true;
    setEditing(true);
  };

  const closeNoteEditor = () => {
    draftGuard.resetSession();
    fields.setSaveConflict(null);
    fields.setSavingNote(false);
    editingRef.current = false;
    setEditing(false);
  };

  const resetForDate = useCallback(() => {
    draftGuard.resetSession();
    editingRef.current = false;
    fields.setSavingNote(false);
    setEditing(false);
    fields.setDraftBaseRevision('');
    fields.setSaveConflict(null);
  }, [draftGuard.resetSession, fields.setDraftBaseRevision, fields.setSaveConflict, fields.setSavingNote]);

  const handleSaveNote = async (params: SaveDailyNoteParams) => {
    await executeDailyNoteSave({
      ...params,
      draftHeadline: fields.draftHeadline,
      draftSummary: fields.draftSummary,
      draftNotes: fields.draftNotes,
      draftTags: fields.draftTags,
      draftBaseRevision: fields.draftBaseRevision,
      draftGuard,
      setDraftBaseRevision: fields.setDraftBaseRevision,
      closeNoteEditor,
      setSavingNote: fields.setSavingNote,
      setSaveConflict: fields.setSaveConflict,
    });
  };

  return {
    editing,
    editingRef,
    draftHeadline: fields.draftHeadline,
    draftSummary: fields.draftSummary,
    draftNotes: fields.draftNotes,
    draftTags: fields.draftTags,
    saveConflict: fields.saveConflict,
    savingNote: fields.savingNote,
    setDraftHeadline: fields.setDraftHeadline,
    setDraftSummary: fields.setDraftSummary,
    setDraftNotes: fields.setDraftNotes,
    setDraftTags: fields.setDraftTags,
    syncDraftsFromNote: fields.syncDraftsFromNote,
    beginEditNote,
    closeNoteEditor,
    resetForDate,
    handleSaveNote,
  };
}
