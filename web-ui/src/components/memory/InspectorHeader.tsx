import { ArrowLeft, Check, Clock, Edit3, Save, Sparkles, X } from 'lucide-react';
import { formatUpdatedMeta } from '../../lib/api';
import type { MemoryRecord } from '../../types';

interface InspectorHeaderProps {
  memoryKey: string;
  activeMemory: MemoryRecord | null;
  loading: boolean;
  editing: boolean;
  saving: boolean;
  saveDisabled?: boolean;
  savedToast: string | null;
  activationScore: number;
  citationDays: number;
  canGoBack: boolean;
  onBack?: () => void;
  onClose: () => void;
  onBeginEdit: (m: MemoryRecord) => void;
  onSave: (m: MemoryRecord) => void;
  onPromotePersonal: (m: MemoryRecord) => void;
}

export function InspectorHeader({
  memoryKey,
  activeMemory,
  loading,
  editing,
  saving,
  saveDisabled = false,
  savedToast,
  activationScore,
  citationDays,
  canGoBack,
  onBack,
  onClose,
  onBeginEdit,
  onSave,
  onPromotePersonal,
}: InspectorHeaderProps) {
  return (
    <div className="flex flex-wrap items-start justify-between gap-2.5 border-b border-[var(--border-hairline)] px-3.5 py-3.5 sm:flex-nowrap sm:gap-3 sm:px-5 sm:py-4">
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-1.5 text-xs">
          {canGoBack && onBack && (
            <button
              type="button"
              onClick={onBack}
              aria-label="Back to previous view"
              className="inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[11px] font-medium text-[var(--ink-primary)] hover:border-indigo-400"
            >
              <ArrowLeft className="h-3 w-3" /> Back
            </button>
          )}
          <span className="font-mono-code break-all rounded bg-[var(--bg-subtle)] px-2 py-0.5 text-[var(--ink-secondary)]">
            {memoryKey}
          </span>
          {activeMemory?.is_init && (
            <span className="inline-flex items-center gap-1 rounded-full bg-indigo-500/15 px-2 py-0.5 font-medium text-indigo-700 dark:text-indigo-300">
              <Sparkles className="h-3 w-3" /> init_set
            </span>
          )}
          {activeMemory && (
            <>
              <span className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[var(--ink-secondary)]">
                {activeMemory.layer}
              </span>
              <span
                className={`rounded-full px-2 py-0.5 font-medium ${
                  activeMemory.status === 'active'
                    ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                    : 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                }`}
              >
                {activeMemory.status}
              </span>
              <span className="rounded-full bg-sky-500/12 px-2 py-0.5 text-sky-700 dark:text-sky-300">
                freshness: {activeMemory.freshness_profile}
              </span>
              {activationScore > 0 && (
                <span
                  title="Two-component CRDT activation score and distinct citation days"
                  className="font-mono-code rounded-full bg-amber-500/12 px-2 py-0.5 text-amber-700 dark:text-amber-300"
                >
                  act:{activationScore.toFixed(2)} · {citationDays}d cited
                </span>
              )}
              <span className="font-mono-code rounded-full bg-violet-500/12 px-2 py-0.5 text-violet-700 dark:text-violet-300">
                {activeMemory.scope_id}
              </span>
              {activeMemory.scope_id !== 'personal' && !editing && (
                <button
                  onClick={() => onPromotePersonal(activeMemory)}
                  disabled={saving}
                  className="rounded-full border border-violet-500/35 bg-violet-500/10 px-2 py-0.5 font-medium text-violet-700 hover:bg-violet-500/20 disabled:opacity-50 dark:text-violet-300"
                >
                  Promote → personal
                </button>
              )}
            </>
          )}
        </div>
        <h2 className="mt-1.5 text-lg font-semibold leading-snug tracking-tight">
          {activeMemory?.title || (loading ? 'Loading memory…' : memoryKey)}
        </h2>
        {activeMemory && (
          <div className="mt-1 flex items-center gap-3 text-xs text-[var(--ink-muted)]">
            <span
              title={formatUpdatedMeta(activeMemory.last_updated_at).full}
              className="inline-flex items-center gap-1"
            >
              <Clock className="h-3 w-3 shrink-0" />
              {formatUpdatedMeta(activeMemory.last_updated_at).short}
            </span>
            <span className="font-mono-code">rev:{activeMemory.revision.slice(0, 8)}</span>
            {activeMemory.pattern_key && (
              <span className="font-mono-code max-w-[260px] truncate">
                pattern:{activeMemory.pattern_key}
              </span>
            )}
          </div>
        )}
      </div>
      <div className="flex items-center gap-1.5">
        {savedToast && (
          <span className="inline-flex items-center gap-1 rounded-md bg-emerald-500/15 px-2.5 py-1 text-xs font-medium text-emerald-700 dark:text-emerald-300">
            <Check className="h-3.5 w-3.5" /> {savedToast}
          </span>
        )}
        {activeMemory && !editing && (
          <button
            onClick={() => onBeginEdit(activeMemory)}
            className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-hairline)] px-3 py-1.5 text-xs font-medium hover:bg-[var(--bg-subtle)]"
          >
            <Edit3 className="h-3.5 w-3.5" /> Edit
          </button>
        )}
        {activeMemory && editing && (
          <button
            disabled={saving || saveDisabled}
            onClick={() => onSave(activeMemory)}
            className="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-indigo-500 disabled:opacity-50"
          >
            <Save className="h-3.5 w-3.5" /> {saving ? 'Saving…' : 'Save'}
          </button>
        )}
        <button
          onClick={onClose}
          className="rounded-lg p-1.5 text-[var(--ink-muted)] hover:bg-[var(--bg-subtle)] hover:text-[var(--ink-primary)]"
        >
          <X className="h-4 w-4" />
        </button>
      </div>
    </div>
  );
}
