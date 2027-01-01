import { ArrowRight, Clock, Download, GitBranch } from 'lucide-react';
import { CLI_BIN } from '../../branding';
import { formatUpdatedMeta } from '../../lib/api';
import type { SkillInspectResponse } from '../../types';

interface SkillDeprecateFormProps {
  depReason: string;
  depReplacedBy: string;
  actionBusy?: boolean;
  onReasonChange: (v: string) => void;
  onReplacedByChange: (v: string) => void;
  onCancel: () => void;
  onConfirm: () => void;
}

function SkillDeprecateForm({
  depReason,
  depReplacedBy,
  actionBusy,
  onReasonChange,
  onReplacedByChange,
  onCancel,
  onConfirm,
}: SkillDeprecateFormProps) {
  return (
    <div className="mt-3 space-y-2 rounded-xl border border-rose-500/30 bg-rose-500/[0.06] p-3 text-xs">
      <div className="grid gap-2 sm:grid-cols-2">
        <input
          aria-label="Deprecation reason"
          value={depReason}
          onChange={(e) => onReasonChange(e.target.value)}
          placeholder="Deprecation reason (optional)"
          className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1.5"
        />
        <input
          aria-label="Replacement skill URI"
          value={depReplacedBy}
          onChange={(e) => onReplacedByChange(e.target.value)}
          placeholder="Replaced by URI (e.g. skill://workspace/new-sop)"
          className="font-mono-code rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1.5"
        />
      </div>
      <div className="flex justify-end gap-2">
        <button
          type="button"
          onClick={onCancel}
          className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1"
        >
          Cancel
        </button>
        <button
          type="button"
          disabled={actionBusy}
          onClick={onConfirm}
          className="rounded-lg bg-rose-600 px-3 py-1 font-medium text-white hover:bg-rose-500 disabled:opacity-50"
        >
          Confirm Deprecate
        </button>
      </div>
    </div>
  );
}

function SkillActionButtons({
  detail,
  isInactive,
  actionBusy,
  onToggleDeprecating,
  onMaterialize,
  onLifecycle,
}: {
  detail: SkillInspectResponse;
  isInactive: boolean;
  actionBusy?: boolean;
  onToggleDeprecating: () => void;
  onMaterialize: (target: string) => void;
  onLifecycle: (action: 'disable' | 'enable' | 'deprecate', target: string) => void;
}) {
  const canonicalTarget = detail.skill_id || detail.uri || detail.slug;
  return (
    <div className="flex shrink-0 flex-wrap items-center gap-1.5">
      {isInactive ? (
        <button
          type="button"
          disabled={actionBusy}
          onClick={() => onLifecycle('enable', canonicalTarget)}
          className="inline-flex items-center gap-1.5 rounded-xl bg-emerald-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
        >
          Enable Skill
        </button>
      ) : (
        <>
          <button
            type="button"
            disabled={actionBusy || !detail.inline_portable}
            title={
              !detail.inline_portable
                ? 'Only inline Control Plane skills can be materialized to local cache'
                : undefined
            }
            onClick={() => onMaterialize(canonicalTarget)}
            className="inline-flex items-center gap-1.5 rounded-xl bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-indigo-500 disabled:cursor-not-allowed disabled:opacity-50"
          >
            <Download className="h-3.5 w-3.5" />
            {detail.materialized ? 'Refresh Local Cache' : 'Materialize to Cache'}
          </button>
          <button
            type="button"
            disabled={actionBusy}
            onClick={() => onLifecycle('disable', canonicalTarget)}
            className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs font-medium text-[var(--ink-secondary)] hover:border-amber-400 hover:text-amber-700 disabled:opacity-50"
          >
            Disable
          </button>
          <button
            type="button"
            disabled={actionBusy}
            onClick={onToggleDeprecating}
            className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs font-medium text-rose-600 hover:border-rose-400 disabled:opacity-50 dark:text-rose-400"
          >
            Deprecate
          </button>
        </>
      )}
    </div>
  );
}

interface SkillMetadataCardProps {
  detail: SkillInspectResponse;
  deprecating: boolean;
  actionBusy?: boolean;
  depReason: string;
  depReplacedBy: string;
  matNotice: string | null;
  onToggleDeprecating: () => void;
  onCancelDeprecating: () => void;
  onDepReasonChange: (v: string) => void;
  onDepReplacedByChange: (v: string) => void;
  onMaterialize: (slug: string) => void;
  onLifecycle: (action: 'disable' | 'enable' | 'deprecate', slug: string) => void;
  onOpenMemory: (key: string) => void;
}

export function SkillMetadataCard({
  detail,
  deprecating,
  actionBusy,
  depReason,
  depReplacedBy,
  matNotice,
  onToggleDeprecating,
  onCancelDeprecating,
  onDepReasonChange,
  onDepReplacedByChange,
  onMaterialize,
  onLifecycle,
  onOpenMemory,
}: SkillMetadataCardProps) {
  const summaryText = detail.descriptor.when_to_use || detail.description;
  const lifecycleStatus = detail.lifecycle_status || 'verified';
  const isInactive = lifecycleStatus === 'disabled' || lifecycleStatus === 'deprecated';
  const inactiveReason = detail.deprecation_reason || detail.disabled_reason || null;

  return (
    <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
            <span className="font-mono-code rounded-full bg-indigo-500/15 px-2 py-0.5 font-semibold text-indigo-700 dark:text-indigo-300">
              {detail.version}
            </span>
            <span
              className={`rounded-full px-2 py-0.5 font-medium ${
                detail.inline_portable
                  ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                  : 'bg-amber-500/15 text-amber-800 dark:text-amber-300'
              }`}
            >
              {detail.inline_portable ? 'Inline Control Plane' : 'Local Directory'}
            </span>
            <span className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 font-mono-code text-[var(--ink-secondary)]">
              {detail.scope_id}
            </span>
            {isInactive && (
              <span
                className={`rounded-full px-2 py-0.5 font-semibold uppercase ${
                  lifecycleStatus === 'deprecated'
                    ? 'bg-rose-500/15 text-rose-700 dark:text-rose-300'
                    : 'bg-amber-500/15 text-amber-800 dark:text-amber-300'
                }`}
              >
                {lifecycleStatus}
              </span>
            )}
            <span className="font-mono-code text-[var(--ink-muted)]">{detail.uri}</span>
            <span
              title={formatUpdatedMeta(detail.updated_at).full}
              className="inline-flex items-center gap-1 rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] font-medium text-[var(--ink-muted)]"
            >
              <Clock className="h-3 w-3 shrink-0" />
              {formatUpdatedMeta(detail.updated_at).short}
            </span>
          </div>
          <h2 className="mt-1.5 text-base font-bold">{detail.title}</h2>
          {summaryText && (
            <p className="mt-1 text-xs leading-relaxed text-[var(--ink-secondary)]">
              {summaryText}
            </p>
          )}
        </div>

        <SkillActionButtons
          detail={detail}
          isInactive={isInactive}
          actionBusy={actionBusy}
          onToggleDeprecating={onToggleDeprecating}
          onMaterialize={onMaterialize}
          onLifecycle={onLifecycle}
        />
      </div>

      {isInactive && (
        <div
          className={`mt-3 rounded-xl border px-3 py-2 text-xs ${
            lifecycleStatus === 'deprecated'
              ? 'border-rose-500/30 bg-rose-500/10 text-rose-800 dark:text-rose-200'
              : 'border-amber-500/30 bg-amber-500/10 text-amber-900 dark:text-amber-200'
          }`}
        >
          <span className="font-semibold capitalize">{lifecycleStatus}</span>
          {inactiveReason ? `: ${inactiveReason}` : ''}
          {detail.replaced_by ? ` — Replaced by ${detail.replaced_by}` : ''}
        </div>
      )}

      {deprecating && (
        <SkillDeprecateForm
          depReason={depReason}
          depReplacedBy={depReplacedBy}
          actionBusy={actionBusy}
          onReasonChange={onDepReasonChange}
          onReplacedByChange={onDepReplacedByChange}
          onCancel={onCancelDeprecating}
          onConfirm={() => onLifecycle('deprecate', detail.skill_id || detail.uri || detail.slug)}
        />
      )}

      <div className="mt-3 flex flex-wrap items-center justify-between gap-2 rounded-xl bg-[var(--bg-canvas)] px-3 py-2 text-xs">
        <code className="font-mono-code text-[11px] text-[var(--ink-primary)]">
          {CLI_BIN} skill use {detail.uri || detail.slug}
        </code>
        {detail.local_dir && (
          <span className="truncate font-mono-code text-[11px] text-[var(--ink-muted)]">
            cache: {detail.local_dir}
          </span>
        )}
      </div>

      {matNotice && (
        <div className="mt-2.5 rounded-xl border border-emerald-500/30 bg-emerald-500/10 px-3 py-2 font-mono-code text-[11px] text-emerald-800 dark:text-emerald-300">
          {matNotice}
        </div>
      )}

      {detail.linked_memories.length > 0 && (
        <div className="mt-3 border-t border-[var(--border-hairline)] pt-3">
          <div className="mb-1.5 flex items-center gap-1 text-[10px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
            <GitBranch className="h-3 w-3" /> Governing Memories ({detail.linked_memories.length})
          </div>
          <div className="flex flex-wrap gap-1.5">
            {detail.linked_memories.map((m) => (
              <button
                key={m.key}
                type="button"
                onClick={() => onOpenMemory(m.key)}
                className="inline-flex items-center gap-1 rounded-lg border border-indigo-500/25 bg-indigo-500/[0.08] px-2.5 py-1 text-xs font-medium text-indigo-700 hover:bg-indigo-500/15 dark:text-indigo-300"
              >
                <span>{m.title}</span>
                <ArrowRight className="h-3 w-3" />
              </button>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}
