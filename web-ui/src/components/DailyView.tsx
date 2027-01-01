import { useEffect, useRef, useState } from 'react';
import { CalendarDays, Edit3, X } from 'lucide-react';
import type { DailyDetailResponse, DailyEventItem } from '../types';
import {
  DailyChronologicalFeedSection,
  DailyWorkstreamGroupsSection,
} from './daily/DailyEventsSections';
import { DailyNoteCard } from './daily/DailyNoteCard';
import { DailySessionsSection } from './daily/DailySessionsSection';
import { DailySidebar } from './daily/DailySidebar';
import { useDailyData } from './daily/useDailyData';
import { useDailyNoteEditor } from './daily/useDailyNoteEditor';
import { useDailySessions } from './daily/useDailySessions';

interface Props {
  initialDate?: string | null;
  demoMode?: boolean;
  statusPending?: boolean;
  refreshTick: number;
  scopeGen?: number;
  onDateChange?: (date: string) => void;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
  onOpenMemory: (key: string) => void;
}

function DailyDossierHeader({
  selectedDate,
  activeDetail,
  detailError,
  editing,
  onShowMobileDays,
  onToggleEdit,
}: {
  selectedDate: string;
  activeDetail: DailyDetailResponse | null;
  detailError: string | null;
  editing: boolean;
  onShowMobileDays: () => void;
  onToggleEdit: (current: DailyDetailResponse) => void;
}) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-3">
      <div>
        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            aria-label="Browse all days"
            onClick={onShowMobileDays}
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
            : detailError
              ? 'Unable to load daily dossier.'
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
          onClick={() => onToggleEdit(activeDetail)}
          className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-medium hover:border-indigo-400"
        >
          {editing ? <X className="h-3.5 w-3.5" /> : <Edit3 className="h-3.5 w-3.5" />}
          <span>{editing ? 'Cancel Edit' : 'Edit Brief / Note'}</span>
        </button>
      )}
    </div>
  );
}

export function DailyView({
  initialDate,
  demoMode,
  statusPending,
  refreshTick,
  scopeGen = 0,
  onDateChange,
  onOpenWorkstream,
  onOpenMemory,
}: Props) {
  const [mobileShowDays, setMobileShowDays] = useState(false);
  const noteEditor = useDailyNoteEditor(scopeGen);
  const resetOnDateChangeRef = useRef<() => void>(() => {});

  const daily = useDailyData({
    initialDate,
    refreshTick,
    scopeGen,
    onDateChange,
    editingRef: noteEditor.editingRef,
    syncDraftsFromNote: noteEditor.syncDraftsFromNote,
    resetOnDateChangeRef,
  });

  const sessionsState = useDailySessions({
    selectedDate: daily.selectedDate,
    activeDetail: daily.activeDetail,
    reloadAll: daily.reloadAll,
    scopeGen,
  });

  resetOnDateChangeRef.current = () => {
    noteEditor.resetForDate();
    sessionsState.resetForDate();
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

  const { activeDetail } = daily;
  const activeNoteRev = activeDetail?.note?.revision ?? null;
  const observeNoteRevision = noteEditor.observeNoteRevision;
  useEffect(() => {
    observeNoteRevision(activeNoteRev);
  }, [activeNoteRev, observeNoteRevision]);

  return (
    <div className="flex h-full overflow-hidden">
      <DailySidebar
        mobileShowDays={mobileShowDays}
        rangeDays={daily.rangeDays}
        days={daily.days}
        rollupError={daily.rollupError}
        onRetryRollup={() => void daily.retryRollup()}
        selectedDate={daily.selectedDate}
        todayStr={daily.todayStr}
        yesterdayStr={daily.yesterdayStr}
        maxDayEvents={daily.maxDayEvents}
        demoMode={demoMode || sessionsState.demoBlocked}
        statusPending={statusPending}
        syncing={sessionsState.syncing}
        syncMessage={sessionsState.syncMessage}
        syncError={sessionsState.syncError}
        onSelectRangeDays={daily.setRangeDays}
        onSelectDate={daily.setSelectedDate}
        onCloseMobileDays={() => setMobileShowDays(false)}
        onSyncSessions={() => void sessionsState.handleSyncSessions()}
      />

      <div
        className={`${
          mobileShowDays ? 'hidden md:block' : 'block'
        } flex-1 overflow-y-auto p-3.5 sm:p-6`}
      >
        <div className="mx-auto max-w-5xl space-y-6">
          <DailyDossierHeader
            selectedDate={daily.selectedDate}
            activeDetail={activeDetail}
            detailError={daily.detailError}
            editing={noteEditor.editing}
            onShowMobileDays={() => setMobileShowDays(true)}
            onToggleEdit={(current) =>
              noteEditor.editing
                ? noteEditor.closeNoteEditor()
                : noteEditor.beginEditNote(current)
            }
          />

          <DailyNoteCard
            selectedDate={daily.selectedDate}
            activeDetail={activeDetail}
            detailError={daily.detailError}
            onRetryDetail={() => void daily.loadDetail()}
            onReloadLatestNote={() =>
              void noteEditor.reloadFromLatest(activeDetail?.note ?? null, daily.loadDetail)
            }
            editor={noteEditor}
            onSave={(current, forceOverwrite) =>
              void noteEditor.handleSaveNote({
                selectedDate: daily.selectedDate,
                current,
                forceOverwrite,
                reloadAll: daily.reloadAll,
                reloadDetail: daily.loadDetail,
              })
            }
          />

          {activeDetail && activeDetail.workstream_groups.length > 0 && (
            <DailyWorkstreamGroupsSection
              groups={activeDetail.workstream_groups}
              onOpenWorkstream={onOpenWorkstream}
            />
          )}

          {activeDetail && activeDetail.sessions.length > 0 && (
            <DailySessionsSection
              sessions={activeDetail.sessions}
              selectedDate={daily.selectedDate}
              sessionsState={sessionsState}
              onOpenWorkstream={onOpenWorkstream}
            />
          )}

          <DailyChronologicalFeedSection
            selectedDate={daily.selectedDate}
            sourceFilter={daily.sourceFilter}
            filteredItems={daily.filteredItems}
            detailLoading={daily.detailLoading}
            detailError={daily.detailError}
            onSelectSourceFilter={daily.setSourceFilter}
            onOpenItem={handleOpenItem}
          />
        </div>
      </div>
    </div>
  );
}
