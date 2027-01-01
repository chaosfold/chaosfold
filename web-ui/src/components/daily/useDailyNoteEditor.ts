import { useCallback, useEffect, useRef, useState, type MutableRefObject } from 'react';
import {
  api,
  extractConflictActualRevision,
  extractConflictCurrent,
  formatApiError,
  getActiveSpace,
  isRevisionConflictError,
} from '../../lib/api';
import {
  useConflictRevisionTracker,
  type ConflictRevisionTracker,
} from '../../lib/useConflictRevisionTracker';
import { useDraftSaveGuard, type DraftSaveGuard } from '../../lib/useDraftSaveGuard';
import type { DailyDetailResponse, DailyNote } from '../../types';

export interface SaveDailyNoteParams {
  selectedDate: string;
  current: DailyDetailResponse;
  forceOverwrite: boolean;
  reloadAll: () => Promise<void>;
  reloadDetail: (opts?: { throwOnError?: boolean }) => Promise<DailyDetailResponse | null>;
}

export interface DailyNoteEditorState {
  editing: boolean;
  editingRef: MutableRefObject<boolean>;
  draftHeadline: string;
  draftSummary: string;
  draftNotes: string;
  draftTags: string;
  saveConflict: string | null;
  saveError: string | null;
  reloadingConflict: boolean;
  canOverwriteConflict: boolean;
  savingNote: boolean;
  setDraftHeadline: (v: string) => void;
  setDraftSummary: (v: string) => void;
  setDraftNotes: (v: string) => void;
  setDraftTags: (v: string) => void;
  syncDraftsFromNote: (note: DailyDetailResponse['note']) => void;
  observeNoteRevision: (rev: string | null) => void;
  reloadFromLatest: (
    fallback: DailyDetailResponse['note'],
    reloadDetail?: (opts?: { throwOnError?: boolean }) => Promise<DailyDetailResponse | null>
  ) => Promise<void>;
  beginEditNote: (current: DailyDetailResponse) => void;
  closeNoteEditor: () => void;
  resetForDate: () => void;
  handleSaveNote: (params: SaveDailyNoteParams) => Promise<void>;
}

function parseDailyTags(raw: string): string[] {
  return raw
    .split(',')
    .map((t) => t.trim())
    .filter(Boolean);
}

function isDailyNoteConflictRecord(
  value: Record<string, unknown>
): value is DailyNote & Record<string, unknown> {
  return (
    typeof value.headline === 'string' &&
    typeof value.summary === 'string' &&
    typeof value.user_notes === 'string' &&
    Array.isArray(value.tags) &&
    value.tags.every((t) => typeof t === 'string') &&
    typeof value.revision === 'string' &&
    value.revision.trim().length > 0
  );
}

function matchesDailyIdentity(value: Record<string, unknown>, selectedDate: string | null): boolean {
  return !('id' in value) && (!('date' in value) || !selectedDate || value.date === selectedDate);
}

function isMatchingDailyNoteRecord(
  value: unknown,
  selectedDate: string | null
): value is DailyNote {
  if (!value || typeof value !== 'object') return false;
  const obj = value as Record<string, unknown>;
  return matchesDailyIdentity(obj, selectedDate) && isDailyNoteConflictRecord(obj);
}

async function handleDailyConflict(args: {
  err: unknown;
  selectedDate: string;
  rejectedExpected: string;
  observedPropRev: string | null;
  ticket: ReturnType<DraftSaveGuard['beginSave']>;
  draftGuard: DraftSaveGuard;
  tracker: ConflictRevisionTracker<DailyNote>;
  reloadDetail: (opts?: { throwOnError?: boolean }) => Promise<DailyDetailResponse | null>;
  setSaveConflict: (v: string | null) => void;
  setSaveError: (v: string | null) => void;
  setReloadingConflict: (v: boolean) => void;
}): Promise<void> {
  const matchesSelected = (cur: Record<string, unknown>) =>
    matchesDailyIdentity(cur, args.selectedDate);
  const current = extractConflictCurrent<DailyNote>(
    args.err,
    (cur): cur is DailyNote & Record<string, unknown> =>
      matchesSelected(cur) && isDailyNoteConflictRecord(cur)
  );
  const actualRev = extractConflictActualRevision(args.err, matchesSelected);
  const explicitRev = actualRev ?? current?.revision ?? null;
  const matchingCurrent = current && (!actualRev || current.revision === actualRev) ? current : null;
  const authRev = args.tracker.recordConflict({
    rejectedExpected: args.rejectedExpected,
    explicitRev,
    explicitRecord: matchingCurrent,
    observedPropRev: args.observedPropRev,
  });
  args.setSaveConflict(
    'Updated remotely while you were editing (409 Conflict). Reload latest or overwrite with your draft.'
  );
  const authGen = args.tracker.captureAuthorityGen();
  const needsWait = !authRev;
  if (needsWait) args.setReloadingConflict(true);
  try {
    const refreshed = await args.reloadDetail({ throwOnError: true });
    if (!args.draftGuard.isSessionCurrent(args.ticket)) return;
    if (isMatchingDailyNoteRecord(refreshed?.note, args.selectedDate)) {
      args.tracker.acceptFetchedCandidate(refreshed.note.revision, refreshed.note, authGen);
    }
  } catch (reloadErr) {
    if (!args.draftGuard.isSessionCurrent(args.ticket)) return;
    if (!authRev) {
      args.setSaveError(
        `Conflict detected, and reloading latest note failed: ${formatApiError(reloadErr, 'Unknown error')}`
      );
    }
  } finally {
    if (needsWait && args.draftGuard.isSessionCurrent(args.ticket)) {
      args.setReloadingConflict(false);
    }
  }
}

type DailyDraftFields = ReturnType<typeof useDailyNoteDraftFields>;

async function executeDailyNoteSave(
  params: SaveDailyNoteParams,
  fields: DailyDraftFields,
  draftGuard: DraftSaveGuard,
  tracker: ConflictRevisionTracker<DailyNote>,
  scopeGenRef: MutableRefObject<number>,
  mountedRef: MutableRefObject<boolean>,
  latestNoteRevRef: MutableRefObject<string | null>,
  closeNoteEditor: () => void
): Promise<void> {
  if (fields.reloadingConflictRef.current) return;
  if (!params.forceOverwrite && fields.saveConflict) return;
  const overwriteRev = params.forceOverwrite
    ? tracker.resolveOverwriteRevision(params.current.note?.revision ?? null)
    : null;
  if (params.forceOverwrite && !overwriteRev) return;
  const expectedRevision = params.forceOverwrite ? overwriteRev! : tracker.baseRevisionRef.current;

  const originSpace = getActiveSpace();
  const originScopeGen = scopeGenRef.current;
  const sameScope = () =>
    mountedRef.current && getActiveSpace() === originSpace && scopeGenRef.current === originScopeGen;
  tracker.beginSaveAttempt(latestNoteRevRef.current ?? params.current.note?.revision ?? null);
  const ticket = draftGuard.beginSave();
  fields.setSavingNote(true);
  fields.setSaveConflict(null);
  fields.setSaveError(null);
  tracker.clearActiveConflict();
  fields.setReloadingConflict(false);
  try {
    const res = await api.upsertDailyNote(params.selectedDate, {
      headline: fields.draftHeadline.trim(),
      summary: fields.draftSummary.trim(),
      user_notes: fields.draftNotes.trim(),
      tags: parseDailyTags(fields.draftTags),
      expected_revision: expectedRevision,
    });
    if (!sameScope()) return;
    if (draftGuard.isSessionCurrent(ticket)) {
      tracker.clearActiveConflict();
      if (draftGuard.hasNewerEdits(ticket)) {
        tracker.advanceBase(res.note.revision);
      } else {
        closeNoteEditor();
      }
    }
    if (sameScope()) await params.reloadAll().catch(() => {});
  } catch (err) {
    if (!sameScope() || !draftGuard.isSessionCurrent(ticket)) return;
    if (isRevisionConflictError(err)) {
      await handleDailyConflict({
        err,
        selectedDate: params.selectedDate,
        rejectedExpected: expectedRevision,
        observedPropRev: latestNoteRevRef.current ?? params.current.note?.revision ?? null,
        ticket,
        draftGuard,
        tracker,
        reloadDetail: params.reloadDetail,
        setSaveConflict: fields.setSaveConflict,
        setSaveError: fields.setSaveError,
        setReloadingConflict: fields.setReloadingConflict,
      });
    } else {
      fields.setSaveError(formatApiError(err, 'Failed to save daily note'));
    }
  } finally {
    if (draftGuard.isSessionCurrent(ticket)) fields.setSavingNote(false);
  }
}

function useDailyNoteDraftFields(
  markDirty: () => void,
  tracker: ConflictRevisionTracker<DailyNote>
) {
  const [draftHeadline, setDraftHeadlineRaw] = useState('');
  const [draftSummary, setDraftSummaryRaw] = useState('');
  const [draftNotes, setDraftNotesRaw] = useState('');
  const [draftTags, setDraftTagsRaw] = useState('');
  const [saveConflict, setSaveConflict] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [reloadingConflict, setReloadingConflictRaw] = useState(false);
  const reloadingConflictRef = useRef(false);
  const [savingNote, setSavingNote] = useState(false);
  const { clearActiveConflict, resetSession, rebaseSession } = tracker;

  const setReloadingConflict = useCallback((v: boolean) => {
    reloadingConflictRef.current = v;
    setReloadingConflictRaw(v);
  }, []);
  const track = (setter: (v: string) => void) => (v: string) => { markDirty(); setter(v); };
  const clearTransient = useCallback(() => {
    clearActiveConflict();
    setSaveConflict(null);
    setSaveError(null);
    setReloadingConflict(false);
  }, [clearActiveConflict, setReloadingConflict]);

  const syncDraftsFromNote = useCallback(
    (note: DailyDetailResponse['note'], preserveObsolete = false) => {
      const nextHeadline = note?.headline ?? '';
      const nextSummary = note?.summary ?? '';
      const nextNotes = note?.user_notes ?? '';
      const nextTags = Array.isArray(note?.tags) ? note.tags.join(', ') : '';
      if (preserveObsolete) rebaseSession(note?.revision ?? '');
      else resetSession(note?.revision ?? '');
      setSaveConflict(null);
      setSaveError(null);
      setReloadingConflict(false);
      setDraftHeadlineRaw(nextHeadline);
      setDraftSummaryRaw(nextSummary);
      setDraftNotesRaw(nextNotes);
      setDraftTagsRaw(nextTags);
    },
    [resetSession, rebaseSession, setReloadingConflict]
  );

  return {
    draftHeadline, draftSummary, draftNotes, draftTags,
    saveConflict, saveError, reloadingConflict, reloadingConflictRef, savingNote,
    setDraftHeadline: track(setDraftHeadlineRaw), setDraftSummary: track(setDraftSummaryRaw),
    setDraftNotes: track(setDraftNotesRaw), setDraftTags: track(setDraftTagsRaw),
    setSaveConflict, setSaveError, setReloadingConflict, setSavingNote,
    clearTransient, syncDraftsFromNote,
  };
}

async function runDailyReloadFromLatest(
  fallback: DailyDetailResponse['note'],
  reloadDetail: ((opts?: { throwOnError?: boolean }) => Promise<DailyDetailResponse | null>) | undefined,
  fields: DailyDraftFields,
  draftGuard: DraftSaveGuard,
  tracker: ConflictRevisionTracker<DailyNote>,
  activeSaveRef: MutableRefObject<object | null>,
  selectedDate: string | null
) {
  if (fields.reloadingConflictRef.current || activeSaveRef.current !== null) return;
  const cached = tracker.conflictRecordRef.current;
  if (isMatchingDailyNoteRecord(cached, selectedDate) && tracker.isFreshCandidate(cached.revision)) {
    fields.syncDraftsFromNote(cached, true);
    return;
  }
  if (isMatchingDailyNoteRecord(fallback, selectedDate) && tracker.canUseFallbackRecord(fallback.revision)) {
    fields.syncDraftsFromNote(fallback, true);
    return;
  }
  if (!reloadDetail) {
    fields.setSaveError('Latest note revision is not yet available; click Reload Latest again.');
    return;
  }
  const authGen = tracker.captureAuthorityGen();
  const ticket = draftGuard.beginSave();
  fields.setReloadingConflict(true);
  fields.setSaveError(null);
  try {
    const refreshed = await reloadDetail({ throwOnError: true });
    if (!draftGuard.isSessionCurrent(ticket)) return;
    if (!refreshed) {
      fields.setSaveError('Reload was superseded by a newer update; click Reload Latest again.');
      return;
    }
    if (
      !isMatchingDailyNoteRecord(refreshed.note, selectedDate) ||
      !tracker.isFreshCandidate(refreshed.note.revision) ||
      tracker.captureAuthorityGen() !== authGen
    ) {
      fields.setSaveError('Latest note revision is not yet available; click Reload Latest again.');
      return;
    }
    if (draftGuard.hasNewerEdits(ticket)) {
      tracker.acceptFetchedCandidate(refreshed.note.revision, refreshed.note, authGen);
      return;
    }
    fields.syncDraftsFromNote(refreshed.note, true);
  } catch (reloadErr) {
    if (!draftGuard.isSessionCurrent(ticket)) return;
    fields.setSaveError(
      `Reloading latest note failed: ${formatApiError(reloadErr, 'Unknown error')}`
    );
  } finally {
    if (draftGuard.isSessionCurrent(ticket)) fields.setReloadingConflict(false);
  }
}

export function useDailyNoteEditor(scopeGen = 0): DailyNoteEditorState {
  const [editing, setEditing] = useState(false);
  const editingRef = useRef(false);
  editingRef.current = editing;
  const scopeGenRef = useRef(scopeGen);
  scopeGenRef.current = scopeGen;
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => { mountedRef.current = false; };
  }, []);
  const activeSaveRef = useRef<object | null>(null);
  const latestNoteRevRef = useRef<string | null>(null);
  const editingDateRef = useRef<string | null>(null);
  const draftGuard = useDraftSaveGuard();
  const tracker = useConflictRevisionTracker<DailyNote>();
  const fields = useDailyNoteDraftFields(draftGuard.markDirty, tracker);
  const resetTrackerSession = tracker.resetSession;

  const beginEditNote = (current: DailyDetailResponse) => {
    draftGuard.resetSession(); activeSaveRef.current = null;
    editingDateRef.current = current.from_date;
    fields.setSavingNote(false); fields.syncDraftsFromNote(current.note);
    editingRef.current = true; setEditing(true);
  };
  const closeNoteEditor = useCallback(() => {
    draftGuard.resetSession(); activeSaveRef.current = null;
    editingDateRef.current = null;
    resetTrackerSession(''); fields.clearTransient();
    fields.setSavingNote(false); editingRef.current = false; setEditing(false);
  }, [draftGuard.resetSession, resetTrackerSession, fields.clearTransient, fields.setSavingNote]);

  const handleSaveNote = async (params: SaveDailyNoteParams) => {
    if (activeSaveRef.current !== null || fields.reloadingConflictRef.current) return;
    editingDateRef.current = params.selectedDate;
    const token = {};
    activeSaveRef.current = token;
    try {
      await executeDailyNoteSave(
        params, fields, draftGuard, tracker, scopeGenRef, mountedRef, latestNoteRevRef, closeNoteEditor
      );
    } finally {
      if (activeSaveRef.current === token) activeSaveRef.current = null;
    }
  };
  const observeNoteRevision = useCallback(
    (rev: string | null) => {
      latestNoteRevRef.current = rev;
      tracker.observePropRevision(rev, Boolean(fields.saveConflict), activeSaveRef.current !== null);
    },
    [tracker.observePropRevision, fields.saveConflict]
  );

  return {
    editing, editingRef, draftHeadline: fields.draftHeadline, draftSummary: fields.draftSummary,
    draftNotes: fields.draftNotes, draftTags: fields.draftTags, saveConflict: fields.saveConflict,
    saveError: fields.saveError, reloadingConflict: fields.reloadingConflict,
    canOverwriteConflict: tracker.canOverwriteWith(), savingNote: fields.savingNote,
    setDraftHeadline: fields.setDraftHeadline, setDraftSummary: fields.setDraftSummary,
    setDraftNotes: fields.setDraftNotes, setDraftTags: fields.setDraftTags,
    syncDraftsFromNote: fields.syncDraftsFromNote, observeNoteRevision,
    reloadFromLatest: (fallback, reloadDetail) =>
      runDailyReloadFromLatest(
        fallback, reloadDetail, fields, draftGuard, tracker, activeSaveRef, editingDateRef.current
      ),
    beginEditNote, closeNoteEditor, resetForDate: closeNoteEditor, handleSaveNote,
  };
}
