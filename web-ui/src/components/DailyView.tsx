import { CLI_BIN } from '../branding';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  BookOpen,
  CalendarDays,
  ChevronDown,
  ChevronRight,
  Edit3,
  FolderKanban,
  MessageSquare,
  RefreshCw,
  Save,
  Sparkles,
  X,
} from 'lucide-react';
import { api, ApiError } from '../lib/api';
import { MarkdownView } from './MarkdownView';
import type {
  DailyDaySummary,
  DailyDetailResponse,
  DailyEventItem,
  DailySessionSummary,
  TranscriptTurn,
} from '../types';

interface Props {
  initialDate?: string | null;
  refreshTick: number;
  onDateChange?: (date: string) => void;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
  onOpenMemory: (key: string) => void;
}

function localIsoDate(daysOffset = 0): string {
  const d = new Date();
  d.setDate(d.getDate() + daysOffset);
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, '0');
  const day = String(d.getDate()).padStart(2, '0');
  return `${y}-${m}-${day}`;
}

function formatTurnStamp(ts: string): string {
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return ts;
  const m = String(d.getMonth() + 1).padStart(2, '0');
  const day = String(d.getDate()).padStart(2, '0');
  const hh = String(d.getHours()).padStart(2, '0');
  const mm = String(d.getMinutes()).padStart(2, '0');
  return `${m}-${day} ${hh}:${mm}`;
}

interface CachedTurnSlice {
  turns: TranscriptTurn[];
  coveredUpTo: number;
  totalSessionTurns: number;
}

async function fetchTurnsInRange(
  sessionId: string,
  startTurn: number,
  expectedCount: number,
  maxTurnInclusive?: number
): Promise<CachedTurnSlice> {
  const collected: TranscriptTurn[] = [];
  let cursor = startTurn;
  let remaining = Math.max(expectedCount, 30);
  let totalSessionTurns = 0;
  while (remaining > 0) {
    const pageLimit = Math.min(remaining, 500);
    const res = await api.getTranscriptSession(sessionId, cursor, pageLimit);
    totalSessionTurns = res.session.turn_count;
    const batch =
      maxTurnInclusive !== undefined
        ? res.turns.filter((t) => t.turn_index <= maxTurnInclusive)
        : res.turns;
    collected.push(...batch);
    if (res.turns.length < pageLimit) break;
    cursor = res.turns[res.turns.length - 1].turn_index + 1;
    remaining -= res.turns.length;
  }
  const lastLoaded = collected.length > 0 ? collected[collected.length - 1].turn_index : 0;
  const coveredUpTo = Math.max(lastLoaded, maxTurnInclusive ?? expectedCount - 1);
  return { turns: collected, coveredUpTo, totalSessionTurns };
}

const SOURCE_LABELS: Record<string, string> = {
  all: 'All',
  timeline: 'Milestones',
  workstream: 'Workstreams',
  workstream_ref: 'Docs',
  todo: 'Todos',
  learning: 'Learnings',
  memory: 'Memories',
  asset: 'Assets',
  session: 'Sessions',
};

const SOURCE_BADGE: Record<string, string> = {
  timeline: 'bg-indigo-500/15 text-indigo-700 dark:text-indigo-300',
  workstream: 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300',
  workstream_ref: 'bg-sky-500/15 text-sky-700 dark:text-sky-300',
  todo: 'bg-amber-500/15 text-amber-800 dark:text-amber-300',
  learning: 'bg-violet-500/15 text-violet-700 dark:text-violet-300',
  memory: 'bg-fuchsia-500/15 text-fuchsia-700 dark:text-fuchsia-300',
  asset: 'bg-teal-500/15 text-teal-700 dark:text-teal-300',
  session: 'bg-rose-500/15 text-rose-700 dark:text-rose-300',
};

export function DailyView({
  initialDate,
  refreshTick,
  onDateChange,
  onOpenWorkstream,
  onOpenMemory,
}: Props) {
  const todayStr = useMemo(() => localIsoDate(0), []);
  const yesterdayStr = useMemo(() => localIsoDate(-1), []);

  const [rangeDays, setRangeDays] = useState<number>(30);
  const [days, setDays] = useState<DailyDaySummary[]>([]);
  const [selectedDate, setSelectedDate] = useState<string>(initialDate || todayStr);
  const [detail, setDetail] = useState<DailyDetailResponse | null>(null);
  const [loadedDate, setLoadedDate] = useState<string | null>(null);
  const [sourceFilter, setSourceFilter] = useState<string>('all');

  // Daily Note editor state (preserved across live SSE refreshTick!)
  const [editing, setEditing] = useState(false);
  const editingRef = useRef(false);
  editingRef.current = editing;
  const detailReqSeqRef = useRef(0);
  const editorGenRef = useRef(0);
  const [draftHeadline, setDraftHeadline] = useState('');
  const [draftSummary, setDraftSummary] = useState('');
  const [draftNotes, setDraftNotes] = useState('');
  const [draftTags, setDraftTags] = useState('');
  const [draftBaseRevision, setDraftBaseRevision] = useState('');
  const [saveConflict, setSaveConflict] = useState<string | null>(null);
  const [savingNote, setSavingNote] = useState(false);
  const [mobileShowDays, setMobileShowDays] = useState(false);

  // Expanded session turns inspection (preserved across live SSE refreshTick!)
  const [expandedSessionId, setExpandedSessionId] = useState<string | null>(null);
  const [markdownSessions, setMarkdownSessions] = useState<Record<string, boolean>>({});
  const [allTurnsSessions, setAllTurnsSessions] = useState<Record<string, boolean>>({});
  const [oldestFirstSessions, setOldestFirstSessions] = useState<Record<string, boolean>>({});
  const [daySessionTurns, setDaySessionTurns] = useState<Record<string, CachedTurnSlice>>({});
  const [fullSessionTurns, setFullSessionTurns] = useState<Record<string, CachedTurnSlice>>({});
  const [syncMessage, setSyncMessage] = useState<string | null>(null);
  const [syncing, setSyncing] = useState(false);

  const loadRollup = useCallback(async () => {
    try {
      const res = await api.listDaily({ days: rangeDays });
      setDays(res.days);
    } catch {
      // Keep previous rollup on transient errors
    }
  }, [rangeDays]);

  const syncDraftsFromNote = useCallback((note: DailyDetailResponse['note']) => {
    setDraftHeadline(note?.headline ?? '');
    setDraftSummary(note?.summary ?? '');
    setDraftNotes(note?.user_notes ?? '');
    setDraftTags((note?.tags ?? []).join(', '));
    setDraftBaseRevision(note?.revision ?? '');
    setSaveConflict(null);
  }, []);

  const beginEditNote = (current: DailyDetailResponse) => {
    editorGenRef.current += 1;
    syncDraftsFromNote(current.note);
    editingRef.current = true;
    setEditing(true);
  };

  const closeNoteEditor = () => {
    editorGenRef.current += 1;
    setSaveConflict(null);
    setSavingNote(false);
    editingRef.current = false;
    setEditing(false);
  };

  const loadDetail = useCallback(async () => {
    const targetDate = selectedDate;
    const reqSeq = ++detailReqSeqRef.current;
    try {
      const res = await api.getDaily(targetDate);
      if (reqSeq !== detailReqSeqRef.current) {
        return;
      }
      setDetail(res);
      setLoadedDate(targetDate);
      if (!editingRef.current) {
        syncDraftsFromNote(res.note);
      }
    } catch {
      // Keep previous detail on transient errors
    }
  }, [selectedDate, syncDraftsFromNote]);

  const loadDayTurnsForSession = useCallback(
    async (s: DailySessionSummary) => {
      const cacheKey = `${selectedDate}:${s.session_id}`;
      const startTurn = s.first_turn_index ?? 0;
      const expectedCount =
        s.last_turn_index !== undefined
          ? Math.max(s.last_turn_index - startTurn + 1, s.turn_count)
          : s.turn_count;
      const slice = await fetchTurnsInRange(
        s.session_id,
        startTurn,
        expectedCount,
        s.last_turn_index
      );
      setDaySessionTurns((prev) => ({ ...prev, [cacheKey]: slice }));
    },
    [selectedDate]
  );

  const loadFullTurnsForSession = useCallback(
    async (sessionId: string, expectedTotal: number) => {
      const slice = await fetchTurnsInRange(sessionId, 0, expectedTotal);
      setFullSessionTurns((prev) => ({ ...prev, [sessionId]: slice }));
    },
    []
  );

  const onDateChangeRef = useRef(onDateChange);
  onDateChangeRef.current = onDateChange;

  // Entity-selection reset: ONLY runs when user explicitly switches selectedDate!
  useEffect(() => {
    detailReqSeqRef.current += 1;
    editorGenRef.current += 1;
    editingRef.current = false;
    setSavingNote(false);
    setEditing(false);
    setDraftBaseRevision('');
    setSaveConflict(null);
    setSourceFilter('all');
    setExpandedSessionId(null);
    setMarkdownSessions({});
    setAllTurnsSessions({});
    setOldestFirstSessions({});
    onDateChangeRef.current?.(selectedDate);
  }, [selectedDate]);

  // Background SSE / filter revalidation: NEVER resets editing, filters, or expanded sessions!
  useEffect(() => {
    void loadRollup();
  }, [loadRollup, refreshTick]);

  useEffect(() => {
    void loadDetail();
  }, [loadDetail, refreshTick]);

  const activeDetail = detail && loadedDate === selectedDate ? detail : null;

  // Live refresh of newly arrived turns for an already-expanded session without closing it!
  useEffect(() => {
    if (!expandedSessionId || !activeDetail) return;
    const activeSession = activeDetail.sessions.find((x) => x.session_id === expandedSessionId);
    if (!activeSession || activeSession.last_turn_index === undefined) return;
    if (allTurnsSessions[expandedSessionId]) {
      const cachedFull = fullSessionTurns[expandedSessionId];
      if (cachedFull && cachedFull.coveredUpTo < activeSession.last_turn_index) {
        const total = Math.max(
          activeSession.session_turn_count ?? 0,
          activeSession.last_turn_index + 1
        );
        void loadFullTurnsForSession(expandedSessionId, total);
      }
    } else {
      const cachedDay = daySessionTurns[`${selectedDate}:${expandedSessionId}`];
      if (cachedDay && cachedDay.coveredUpTo < activeSession.last_turn_index) {
        void loadDayTurnsForSession(activeSession);
      }
    }
  }, [
    activeDetail,
    expandedSessionId,
    selectedDate,
    allTurnsSessions,
    daySessionTurns,
    fullSessionTurns,
    loadDayTurnsForSession,
    loadFullTurnsForSession,
  ]);

  const handleSaveNote = async (current: DailyDetailResponse, forceOverwrite = false) => {
    const saveEditorGen = editorGenRef.current;
    setSavingNote(true);
    setSaveConflict(null);
    try {
      const tags = draftTags
        .split(',')
        .map((t) => t.trim())
        .filter(Boolean);
      await api.upsertDailyNote(selectedDate, {
        headline: draftHeadline.trim(),
        summary: draftSummary.trim(),
        user_notes: draftNotes.trim(),
        tags,
        expected_revision: forceOverwrite ? (current.note?.revision ?? '') : draftBaseRevision,
      });
      if (editorGenRef.current === saveEditorGen) {
        closeNoteEditor();
      }
      await Promise.all([loadRollup(), loadDetail()]);
    } catch (err) {
      if (editorGenRef.current !== saveEditorGen) {
        return;
      }
      if (err instanceof ApiError && err.status === 409) {
        setSaveConflict(
          'Updated remotely while you were editing (409 Conflict). Reload latest or overwrite with your draft.'
        );
        void loadDetail();
      } else {
        setSaveConflict(err instanceof Error ? err.message : 'Failed to save daily note');
      }
    } finally {
      if (editorGenRef.current === saveEditorGen) {
        setSavingNote(false);
      }
    }
  };

  const handleSyncSessions = async () => {
    setSyncing(true);
    setSyncMessage(null);
    try {
      const rep = await api.syncLocalTranscripts();
      setSyncMessage(
        `Scanned ${rep.scanned} local chats · +${rep.new_turns} turns (${rep.ingested_sessions} updated)`
      );
      await Promise.all([loadRollup(), loadDetail()]);
    } finally {
      setSyncing(false);
    }
  };

  const handleToggleSession = async (s: DailySessionSummary) => {
    if (expandedSessionId === s.session_id) {
      setExpandedSessionId(null);
      return;
    }
    setExpandedSessionId(s.session_id);
    const cached = daySessionTurns[`${selectedDate}:${s.session_id}`];
    if (!cached || (s.last_turn_index !== undefined && cached.coveredUpTo < s.last_turn_index)) {
      await loadDayTurnsForSession(s);
    }
  };

  const handleToggleAllTurns = async (s: DailySessionSummary, totalTurns: number) => {
    const nextAll = !allTurnsSessions[s.session_id];
    setAllTurnsSessions((prev) => ({ ...prev, [s.session_id]: nextAll }));
    if (nextAll) {
      const cachedFull = fullSessionTurns[s.session_id];
      if (!cachedFull || cachedFull.coveredUpTo < totalTurns - 1) {
        await loadFullTurnsForSession(s.session_id, totalTurns);
      }
    }
  };

  const handleOpenItem = (item: DailyEventItem) => {
    if (item.source_type === 'memory') {
      onOpenMemory(item.entity_ref);
      return;
    }
    if (item.workstream_slug) {
      const mode = item.source_type === 'workstream_ref' ? 'refs' : 'overview';
      onOpenWorkstream(item.workstream_slug, mode);
    }
  };

  const filteredItems = useMemo(() => {
    const items = activeDetail?.items ?? [];
    if (sourceFilter === 'all') return items;
    return items.filter((i) => i.source_type === sourceFilter);
  }, [activeDetail, sourceFilter]);

  const maxDayEvents = useMemo(
    () => Math.max(1, ...days.map((d) => d.total_events)),
    [days]
  );

  return (
    <div className="flex h-full overflow-hidden">
      {/* Left Rail: Episodic Calendar & Recent Days */}
      <aside
        className={`${
          mobileShowDays ? 'flex' : 'hidden md:flex'
        } w-full shrink-0 flex-col border-r border-[var(--border-hairline)] bg-[var(--bg-surface)] md:w-76`}
      >
        <div className="space-y-2.5 border-b border-[var(--border-hairline)] p-3.5">
          <div className="flex items-center justify-between">
            <div className="flex items-center gap-1.5 text-xs font-semibold">
              <CalendarDays className="h-4 w-4 text-indigo-600 dark:text-indigo-400" />
              <span>Daily Episodic Log</span>
            </div>
            <div className="flex rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-[10px]">
              {[14, 30, 90].map((d) => (
                <button
                  key={d}
                  onClick={() => setRangeDays(d)}
                  className={`rounded px-1.5 py-0.5 font-medium transition ${
                    rangeDays === d
                      ? 'bg-[var(--bg-surface)] text-[var(--ink-primary)] shadow-xs'
                      : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                  }`}
                >
                  {d}d
                </button>
              ))}
            </div>
          </div>

          <div className="flex items-center gap-1.5">
            <button
              onClick={() => {
                setSelectedDate(todayStr);
                setMobileShowDays(false);
              }}
              className={`flex-1 rounded-lg border px-2 py-1 text-[11px] font-medium transition ${
                selectedDate === todayStr
                  ? 'border-indigo-500 bg-indigo-500/10 text-indigo-700 dark:text-indigo-300'
                  : 'border-[var(--border-hairline)] bg-[var(--bg-canvas)] text-[var(--ink-secondary)] hover:border-indigo-400'
              }`}
            >
              Today
            </button>
            <button
              onClick={() => {
                setSelectedDate(yesterdayStr);
                setMobileShowDays(false);
              }}
              className={`flex-1 rounded-lg border px-2 py-1 text-[11px] font-medium transition ${
                selectedDate === yesterdayStr
                  ? 'border-indigo-500 bg-indigo-500/10 text-indigo-700 dark:text-indigo-300'
                  : 'border-[var(--border-hairline)] bg-[var(--bg-canvas)] text-[var(--ink-secondary)] hover:border-indigo-400'
              }`}
            >
              Yesterday
            </button>
          </div>

          <input
            type="date"
            aria-label="Jump to date"
            value={selectedDate}
            onChange={(e) => {
              if (e.target.value) setSelectedDate(e.target.value);
            }}
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs"
          />

          <div className="flex items-center justify-end gap-2 text-[11px]">
            <button
              onClick={() => void handleSyncSessions()}
              disabled={syncing}
              className="inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[10px] font-medium text-[var(--ink-secondary)] hover:border-indigo-400 disabled:opacity-50"
            >
              <RefreshCw className={`h-3 w-3 ${syncing ? 'animate-spin' : ''}`} />
              <span>Sync Chats</span>
            </button>
          </div>
          {syncMessage && (
            <div className="rounded-lg bg-emerald-500/10 px-2 py-1 text-[10px] text-emerald-700 dark:text-emerald-300">
              {syncMessage}
            </div>
          )}
        </div>

        {/* Scrollable Daily Rollup Cards */}
        <div className="flex-1 space-y-1.5 overflow-y-auto p-2.5">
          {days.length === 0 ? (
            <div className="rounded-xl border border-dashed border-[var(--border-hairline)] p-6 text-center text-xs text-[var(--ink-muted)]">
              No recorded activity in the last {rangeDays} days.
            </div>
          ) : (
            days.map((d) => {
              const active = d.date === selectedDate;
              const barPct = Math.max(8, Math.round((d.total_events / maxDayEvents) * 100));
              return (
                <button
                  key={d.date}
                  onClick={() => {
                    setSelectedDate(d.date);
                    setMobileShowDays(false);
                  }}
                  className={`w-full rounded-xl border p-2.5 text-left transition ${
                    active
                      ? 'border-indigo-500 bg-indigo-500/8 shadow-xs'
                      : 'border-[var(--border-hairline)] bg-[var(--bg-canvas)]/60 hover:border-indigo-400/60'
                  }`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-1.5">
                      <span className="font-mono-code text-xs font-semibold">{d.date}</span>
                      <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.2 text-[10px] text-[var(--ink-muted)]">
                        {d.weekday}
                      </span>
                      {d.has_note && (
                        <Sparkles className="h-3 w-3 text-amber-500" aria-label="Has Daily Note" />
                      )}
                    </div>
                    <span className="text-[10px] tabular-nums text-[var(--ink-muted)]">
                      {d.total_events} events
                    </span>
                  </div>
                  {d.headline && (
                    <div className="mt-1 truncate text-[11px] font-medium text-[var(--ink-primary)]">
                      {d.headline}
                    </div>
                  )}
                  <div className="mt-1.5 h-1 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
                    <div
                      className="h-full rounded-full bg-indigo-500/75"
                      style={{ width: `${barPct}%` }}
                    />
                  </div>
                  <div className="mt-1 flex flex-wrap items-center gap-1 text-[10px] text-[var(--ink-muted)]">
                    {d.session_count > 0 && (
                      <span className="rounded bg-rose-500/12 px-1.5 py-0.2 text-rose-700 dark:text-rose-300">
                        {d.session_count} chat{d.session_count > 1 ? 's' : ''}
                      </span>
                    )}
                    {d.workstreams.slice(0, 2).map((ws) => (
                      <span
                        key={ws}
                        className="max-w-[110px] truncate rounded bg-[var(--bg-subtle)] px-1.5 py-0.2"
                      >
                        {ws}
                      </span>
                    ))}
                  </div>
                </button>
              );
            })
          )}
        </div>
      </aside>

      {/* Main Daily Dossier */}
      <div
        className={`${
          mobileShowDays ? 'hidden md:block' : 'block'
        } flex-1 overflow-y-auto p-3.5 sm:p-6`}
      >
        <div className="mx-auto max-w-5xl space-y-6">
          {/* Header */}
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div>
              <div className="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  aria-label="Browse all days"
                  onClick={() => setMobileShowDays(true)}
                  className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs font-medium text-[var(--ink-secondary)] md:hidden"
                >
                  <CalendarDays className="h-3.5 w-3.5 text-indigo-500" /> All Days
                </button>
                <h1 className="font-mono-code text-xl font-bold">{selectedDate}</h1>
                {activeDetail && (
                  <span className="rounded-full bg-indigo-500/15 px-2.5 py-0.5 text-xs font-semibold text-indigo-700 dark:text-indigo-300">
                    {activeDetail.weekday}
                  </span>
                )}
              </div>
              <p className="mt-1 text-xs text-[var(--ink-secondary)]">
                {activeDetail
                  ? `${activeDetail.total_events} recorded event(s) · ${activeDetail.sessions.length} conversation(s)`
                  : 'Loading daily dossier…'}
                {activeDetail && activeDetail.imported_events_hidden > 0 && (
                  <span className="ml-2 rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--ink-muted)]">
                    {activeDetail.imported_events_hidden} historical import(s) hidden
                  </span>
                )}
              </p>
            </div>

            {activeDetail && (
              <button
                onClick={() => (editing ? closeNoteEditor() : beginEditNote(activeDetail))}
                className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-medium hover:border-indigo-400"
              >
                {editing ? <X className="h-3.5 w-3.5" /> : <Edit3 className="h-3.5 w-3.5" />}
                <span>{editing ? 'Cancel Edit' : 'Edit Brief / Note'}</span>
              </button>
            )}
          </div>

          {/* 1. Daily Brief & Journal Card */}
          <section className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
            <div className="mb-2 flex items-center gap-2 text-xs font-semibold text-[var(--ink-secondary)]">
              <BookOpen className="h-4 w-4 text-amber-500" />
              <span>Daily Brief & Personal Notes</span>
            </div>

            {!activeDetail ? (
              <p className="text-xs text-[var(--ink-muted)]">Loading daily dossier for {selectedDate}…</p>
            ) : editing ? (
              <div className="space-y-3">
                {saveConflict && (
                  <div
                    role="alert"
                    className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-xs text-amber-900 dark:text-amber-200"
                  >
                    <div className="flex items-center gap-2">
                      <AlertTriangle className="h-4 w-4 shrink-0 text-amber-600 dark:text-amber-400" />
                      <span>{saveConflict}</span>
                    </div>
                    <div className="flex items-center gap-1.5">
                      <button
                        type="button"
                        onClick={() => syncDraftsFromNote(activeDetail.note)}
                        className="rounded-md border border-amber-500/40 bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-amber-900 hover:bg-amber-500/15 dark:text-amber-200"
                      >
                        Reload Latest
                      </button>
                      <button
                        type="button"
                        disabled={savingNote}
                        onClick={() => void handleSaveNote(activeDetail, true)}
                        className="rounded-md bg-amber-600 px-2.5 py-1 text-[11px] font-semibold text-white hover:bg-amber-500 disabled:opacity-50"
                      >
                        Overwrite with My Draft
                      </button>
                    </div>
                  </div>
                )}
                <input
                  aria-label="Daily headline"
                  value={draftHeadline}
                  onChange={(e) => setDraftHeadline(e.target.value)}
                  placeholder="Headline for the day (e.g., Shipped Daily Episodic Log)…"
                  className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
                />
                <textarea
                  aria-label="Daily summary"
                  rows={2}
                  value={draftSummary}
                  onChange={(e) => setDraftSummary(e.target.value)}
                  placeholder="Key technical summary or takeaways…"
                  className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
                />
                <textarea
                  aria-label="Personal journal notes"
                  rows={3}
                  value={draftNotes}
                  onChange={(e) => setDraftNotes(e.target.value)}
                  placeholder="Offline meetings, decisions, or non-code context to remember…"
                  className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
                />
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <input
                    aria-label="Daily tags"
                    value={draftTags}
                    onChange={(e) => setDraftTags(e.target.value)}
                    placeholder="Tags (comma-separated, e.g. architecture, meeting)"
                    className="min-w-[240px] flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
                  />
                  <button
                    onClick={() => void handleSaveNote(activeDetail)}
                    disabled={savingNote}
                    className="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-semibold text-white hover:bg-indigo-500 disabled:opacity-50"
                  >
                    <Save className="h-3.5 w-3.5" />
                    <span>{savingNote ? 'Saving…' : 'Save Daily Note'}</span>
                  </button>
                </div>
              </div>
            ) : activeDetail.note ? (
              <div className="space-y-2 text-xs">
                {activeDetail.note.headline && (
                  <div className="text-sm font-semibold text-[var(--ink-primary)]">
                    {activeDetail.note.headline}
                  </div>
                )}
                {activeDetail.note.summary && (
                  <MarkdownView
                    content={activeDetail.note.summary}
                    parseFrontmatter={false}
                    className="text-[var(--ink-secondary)]"
                  />
                )}
                {activeDetail.note.user_notes && (
                  <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-2.5">
                    <MarkdownView content={activeDetail.note.user_notes} parseFrontmatter={false} />
                  </div>
                )}
                {activeDetail.note.tags.length > 0 && (
                  <div className="flex flex-wrap gap-1.5 pt-1">
                    {activeDetail.note.tags.map((t) => (
                      <span
                        key={t}
                        className="rounded-full bg-indigo-500/12 px-2 py-0.5 text-[10px] font-medium text-indigo-700 dark:text-indigo-300"
                      >
                        #{t}
                      </span>
                    ))}
                  </div>
                )}
              </div>
            ) : (
              <p className="text-xs text-[var(--ink-muted)]">
                No Daily Brief saved for {selectedDate}. Click <strong>Edit Brief / Note</strong> or run{' '}
                <code className="font-mono-code">{CLI_BIN} daily note {selectedDate} --headline "..."</code> to capture key context.
              </p>
            )}
          </section>

          {/* 2. Workstream-Grouped Progress */}
          {activeDetail && activeDetail.workstream_groups.length > 0 && (
            <section className="space-y-2.5">
              <div className="flex items-center gap-2 text-xs font-semibold text-[var(--ink-secondary)]">
                <FolderKanban className="h-4 w-4 text-emerald-600 dark:text-emerald-400" />
                <span>Progress by Workstream ({activeDetail.workstream_groups.length})</span>
              </div>
              <div className="grid gap-3 md:grid-cols-2">
                {activeDetail.workstream_groups.map((grp) => (
                  <div
                    key={grp.workstream_id}
                    className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-3.5"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <button
                        onClick={() => onOpenWorkstream(grp.workstream_slug, 'overview')}
                        className="truncate text-left text-xs font-semibold text-indigo-600 hover:underline dark:text-indigo-400"
                      >
                        {grp.workstream_title}
                      </button>
                      <span className="shrink-0 rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] text-[var(--ink-muted)]">
                        {grp.item_count} item{grp.item_count > 1 ? 's' : ''}
                      </span>
                    </div>
                    <div className="mt-2 space-y-1.5">
                      {grp.items.slice(0, 5).map((item) => (
                        <div key={item.id} className="flex items-start gap-2 text-[11px]">
                          <span className="font-mono-code shrink-0 text-[10px] text-[var(--ink-muted)]">
                            {item.local_time}
                          </span>
                          <span
                            className={`shrink-0 rounded px-1.5 py-0.2 text-[10px] font-medium ${
                              SOURCE_BADGE[item.source_type] ?? 'bg-[var(--bg-subtle)]'
                            }`}
                          >
                            {SOURCE_LABELS[item.source_type] ?? item.source_type}
                          </span>
                          <span className="truncate text-[var(--ink-primary)]">{item.title}</span>
                        </div>
                      ))}
                    </div>
                  </div>
                ))}
              </div>
            </section>
          )}

          {/* 3. Conversations (Layer 0 Archived Sessions) */}
          {activeDetail && activeDetail.sessions.length > 0 && (
            <section className="space-y-2.5">
              <div className="flex items-center gap-2 text-xs font-semibold text-[var(--ink-secondary)]">
                <MessageSquare className="h-4 w-4 text-rose-500" />
                <span>Archived Conversations ({activeDetail.sessions.length})</span>
              </div>
              <div className="space-y-2">
                {activeDetail.sessions.map((s) => {
                  const isOpen = expandedSessionId === s.session_id;
                  const isMarkdown = Boolean(markdownSessions[s.session_id]);
                  const isAllTurns = Boolean(allTurnsSessions[s.session_id]);
                  const isOldestFirst = Boolean(oldestFirstSessions[s.session_id]);
                  const daySlice = daySessionTurns[`${selectedDate}:${s.session_id}`];
                  const fullSlice = fullSessionTurns[s.session_id];
                  const totalSessionTurns = Math.max(
                    s.session_turn_count ?? 0,
                    daySlice?.totalSessionTurns ?? 0,
                    fullSlice?.totalSessionTurns ?? 0,
                    (s.last_turn_index ?? -1) + 1,
                    s.turn_count
                  );
                  const hasExtraSessionTurns = totalSessionTurns > s.turn_count;
                  const activeSlice = isAllTurns ? fullSlice : daySlice;
                  const rawTurns = activeSlice?.turns ?? [];
                  const turns = isOldestFirst ? rawTurns : [...rawTurns].reverse();
                  return (
                    <div
                      key={s.session_id}
                      className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-3.5 text-xs"
                    >
                      <div className="flex items-start justify-between gap-3">
                        <div className="min-w-0 flex-1">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span className="font-mono-code text-[10px] text-[var(--ink-muted)]">
                              {s.local_time}
                            </span>
                            <span className="rounded bg-rose-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-rose-700 dark:text-rose-300">
                              {s.host}
                            </span>
                            <span className="font-mono-code text-[10px] text-[var(--ink-muted)]">
                              {s.turn_count} turns · {s.user_turn_count} user
                              {totalSessionTurns > s.turn_count
                                ? ` (of ${totalSessionTurns} total)`
                                : ''}
                            </span>
                            {s.deep_discussion && (
                              <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-amber-800 dark:text-amber-300">
                                Deep Discussion · {((s.total_chars ?? 0) / 1000).toFixed(1)}k chars
                              </span>
                            )}
                            {s.workstream_slug && (
                              <button
                                onClick={() => onOpenWorkstream(s.workstream_slug, 'overview')}
                                className="rounded bg-emerald-500/12 px-1.5 py-0.5 text-[10px] font-medium text-emerald-700 hover:underline dark:text-emerald-300"
                              >
                                {s.workstream_slug}
                              </button>
                            )}
                          </div>
                          <div className="mt-1 line-clamp-2 font-medium text-[var(--ink-primary)]">
                            {s.latest_preview || s.preview || s.session_id}
                          </div>
                        </div>
                        <div className="flex shrink-0 items-center gap-1.5">
                          {isOpen && (
                            <button
                              type="button"
                              aria-pressed={isMarkdown}
                              onClick={() =>
                                setMarkdownSessions((prev) => ({
                                  ...prev,
                                  [s.session_id]: !prev[s.session_id],
                                }))
                              }
                              className={`inline-flex items-center gap-1 rounded-lg border px-2.5 py-1 text-[11px] font-medium transition ${
                                isMarkdown
                                  ? 'border-indigo-500 bg-indigo-500/12 text-indigo-700 dark:text-indigo-300'
                                  : 'border-[var(--border-hairline)] bg-[var(--bg-canvas)] text-[var(--ink-secondary)] hover:border-indigo-400'
                              }`}
                            >
                              <span>Markdown</span>
                            </button>
                          )}
                          <button
                            onClick={() => void handleToggleSession(s)}
                            className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-[11px] font-medium hover:border-indigo-400"
                          >
                            {isOpen ? (
                              <ChevronDown className="h-3.5 w-3.5" />
                            ) : (
                              <ChevronRight className="h-3.5 w-3.5" />
                            )}
                            <span>{isOpen ? 'Hide turns' : 'Inspect turns'}</span>
                          </button>
                        </div>
                      </div>

                      {isOpen && (
                        <div className="mt-3 border-t border-[var(--border-hairline)] pt-2.5">
                          <div className="mb-2 flex flex-wrap items-center justify-between gap-2 text-[11px] text-[var(--ink-secondary)]">
                            <span className="font-mono-code">
                              {isAllTurns
                                ? `Showing all ${turns.length} session turn(s)`
                                : `Showing ${turns.length} turn(s) on ${selectedDate}`}
                            </span>
                            <div className="flex flex-wrap items-center gap-1.5">
                              {turns.length > 1 && (
                                <button
                                  type="button"
                                  aria-pressed={isOldestFirst}
                                  onClick={() =>
                                    setOldestFirstSessions((prev) => ({
                                      ...prev,
                                      [s.session_id]: !prev[s.session_id],
                                    }))
                                  }
                                  className={`inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[10px] font-medium transition ${
                                    isOldestFirst
                                      ? 'border-indigo-500 bg-indigo-500/12 text-indigo-700 dark:text-indigo-300'
                                      : 'border-[var(--border-hairline)] bg-[var(--bg-canvas)] text-[var(--ink-secondary)] hover:border-indigo-400'
                                  }`}
                                >
                                  Oldest first
                                </button>
                              )}
                              {hasExtraSessionTurns && (
                                <button
                                  type="button"
                                  onClick={() => void handleToggleAllTurns(s, totalSessionTurns)}
                                  className={`inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[10px] font-medium transition ${
                                    isAllTurns
                                      ? 'border-indigo-500 bg-indigo-500/12 text-indigo-700 dark:text-indigo-300'
                                      : 'border-[var(--border-hairline)] bg-[var(--bg-canvas)] text-[var(--ink-secondary)] hover:border-indigo-400'
                                  }`}
                                >
                                  {isAllTurns
                                    ? `Selected day only (${s.turn_count})`
                                    : `Load all turns (${totalSessionTurns})`}
                                </button>
                              )}
                            </div>
                          </div>
                          <div className="max-h-[32rem] space-y-2.5 overflow-y-auto">
                            {turns.map((t) => (
                              <div
                                key={t.turn_id}
                                className={`rounded-xl border border-[var(--border-hairline)] p-3 text-xs ${
                                  t.role === 'user' ? 'bg-indigo-500/[0.04]' : 'bg-[var(--bg-canvas)]/70'
                                }`}
                              >
                                <div className="mb-1.5 flex items-center justify-between gap-2 text-[10px] text-[var(--ink-muted)]">
                                  <div className="flex items-center gap-2">
                                    <span className="font-semibold uppercase">{t.role}</span>
                                    <span>#{t.turn_index}</span>
                                  </div>
                                  <span className="font-mono-code">
                                    {formatTurnStamp(t.timestamp)}
                                  </span>
                                </div>
                                {isMarkdown ? (
                                  <MarkdownView content={t.content} parseFrontmatter={false} />
                                ) : (
                                  <p className="whitespace-pre-wrap leading-relaxed text-[var(--ink-primary)]">
                                    {t.content}
                                  </p>
                                )}
                              </div>
                            ))}
                          </div>
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            </section>
          )}

          {/* 4. Full Chronological Event Feed */}
          <section className="space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h2 className="text-xs font-semibold text-[var(--ink-secondary)]">
                Chronological Log ({filteredItems.length})
              </h2>
              <div className="flex flex-wrap gap-1 text-[10px]">
                {Object.keys(SOURCE_LABELS).map((k) => (
                  <button
                    key={k}
                    onClick={() => setSourceFilter(k)}
                    className={`rounded-full px-2 py-0.5 font-medium transition ${
                      sourceFilter === k
                        ? 'bg-indigo-600 text-white'
                        : 'bg-[var(--bg-surface)] text-[var(--ink-secondary)] hover:bg-[var(--bg-subtle)]'
                    }`}
                  >
                    {SOURCE_LABELS[k]}
                  </button>
                ))}
              </div>
            </div>

            {filteredItems.length === 0 ? (
              <div className="rounded-2xl border border-dashed border-[var(--border-hairline)] bg-[var(--bg-surface)] p-8 text-center text-xs text-[var(--ink-muted)]">
                No events matching this filter for {selectedDate}.
              </div>
            ) : (
              <div className="space-y-2">
                {filteredItems.map((item) => {
                  const clickable = item.source_type === 'memory' || Boolean(item.workstream_slug);
                  return (
                    <div
                      key={item.id}
                      className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-3 text-xs"
                    >
                      <div className="flex items-start justify-between gap-2">
                        <div className="min-w-0 flex-1">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span className="font-mono-code text-[10px] text-[var(--ink-muted)]">
                              {item.local_time}
                            </span>
                            <span
                              className={`rounded px-1.5 py-0.5 text-[10px] font-semibold ${
                                SOURCE_BADGE[item.source_type] ?? 'bg-[var(--bg-subtle)]'
                              }`}
                            >
                              {SOURCE_LABELS[item.source_type] ?? item.source_type}
                            </span>
                            {item.workstream_slug && (
                              <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--ink-secondary)]">
                                {item.workstream_slug}
                              </span>
                            )}
                            {item.is_imported && (
                              <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] text-amber-700 dark:text-amber-300">
                                imported
                              </span>
                            )}
                          </div>
                          {clickable ? (
                            <button
                              onClick={() => handleOpenItem(item)}
                              className="mt-1 text-left font-semibold text-indigo-600 hover:underline dark:text-indigo-400"
                            >
                              {item.title}
                            </button>
                          ) : (
                            <div className="mt-1 font-semibold text-[var(--ink-primary)]">
                              {item.title}
                            </div>
                          )}
                          {item.summary && (
                            <p className="mt-0.5 line-clamp-2 text-[11px] text-[var(--ink-secondary)]">
                              {item.summary}
                            </p>
                          )}
                        </div>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </section>
        </div>
      </div>
    </div>
  );
}
