import { ArrowUpRight, Check, Moon, RefreshCw } from 'lucide-react';
import { DREAM_CMD } from '../../branding';
import { formatShortDate } from '../../lib/api';
import type { DreamStatusResponse, ReflectionProposal } from '../../types';
import type { ProposalStatusFilter } from './useReflectionsState';

const PROPOSAL_STATUSES: readonly ProposalStatusFilter[] = [
  'pending',
  'applied',
  'rejected',
  'all',
];

function DreamStatusBanner({
  dreamStatus,
  abortingLease,
  onAbortLease,
}: {
  dreamStatus: DreamStatusResponse;
  abortingLease: boolean;
  onAbortLease: (runId: string) => void;
}) {
  return (
    <div className="space-y-2.5 rounded-2xl border border-indigo-500/25 bg-indigo-500/[0.04] p-4 text-xs">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <Moon className="h-4 w-4 text-indigo-600 dark:text-indigo-400" />
          <span className="text-sm font-semibold">Dreaming Backlog (Mode 0/1)</span>
          <span
            className={`rounded-full px-2 py-0.5 text-[10px] font-semibold ${
              dreamStatus.active_lease
                ? 'bg-sky-500/15 text-sky-700 dark:text-sky-300'
                : dreamStatus.recommended
                  ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                  : 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
            }`}
          >
            {dreamStatus.active_lease
              ? 'Active Lease'
              : dreamStatus.recommended
                ? 'Dream Recommended'
                : 'Caught Up'}
          </span>
        </div>
        {dreamStatus.active_lease && (
          <button
            disabled={abortingLease}
            onClick={() => onAbortLease(dreamStatus.active_lease!.run_id)}
            className="rounded-lg border border-rose-500/35 px-2.5 py-1 text-[11px] font-medium text-rose-600 hover:bg-rose-500/10 disabled:opacity-50"
          >
            {abortingLease ? 'Aborting…' : 'Abort Active Lease'}
          </button>
        )}
      </div>
      <div className="flex flex-wrap items-center gap-3 text-[var(--ink-secondary)]">
        <span>
          <strong>{dreamStatus.undreamed_sessions}</strong> undreamed sessions
        </span>
        <span>
          <strong>{dreamStatus.undreamed_turns}</strong> undreamed turns
        </span>
        <span>
          <strong>{dreamStatus.undreamed_signal_turns}</strong> high-signal turns
        </span>
        <span className="text-[var(--ink-muted)]">· {dreamStatus.recommendation_reason}</span>
      </div>
      <div className="text-[11px] text-[var(--ink-muted)]">
        Run <code className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5">{DREAM_CMD}</code>{' '}
        in Claude Code, Codex, Cursor, Antigravity, or any connected agent to consolidate with your
        host agent (zero extra LLM API key).
      </div>
      {dreamStatus.recent_runs.length > 0 && (
        <div className="flex flex-wrap gap-1.5 pt-1">
          {dreamStatus.recent_runs.slice(0, 5).map((r) => (
            <span
              key={r.run_id}
              className="font-mono-code rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-0.5 text-[10px]"
            >
              {r.run_id.slice(0, 12)} · {r.executor} · {r.status} · +{r.proposals_created}
            </span>
          ))}
        </div>
      )}
    </div>
  );
}

function ReflectionProposalCard({
  proposal: p,
  isBusy,
  onOpenMemory,
  onOpenTurnRef,
  onApply,
  onReject,
}: {
  proposal: ReflectionProposal;
  isBusy: boolean;
  onOpenMemory: (key: string) => void;
  onOpenTurnRef: (tref: string) => void;
  onApply: (id: string) => void;
  onReject: (id: string, archiveSources: boolean) => void;
}) {
  return (
    <div className="space-y-2.5 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 text-xs">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-1.5">
          <span
            className={`rounded-full px-2.5 py-0.5 text-[10px] font-semibold uppercase ${
              p.kind === 'supersede_memory' || p.kind === 'prune_memory'
                ? 'bg-rose-500/15 text-rose-700 dark:text-rose-300'
                : p.kind === 'update_ws_cautions' || p.kind === 'archive_learning'
                  ? 'bg-amber-500/15 text-amber-800 dark:text-amber-300'
                  : 'bg-indigo-500/15 text-indigo-700 dark:text-indigo-300'
            }`}
          >
            {p.kind}
          </span>
          <span
            className={`rounded-full px-2 py-0.5 text-[10px] font-medium ${
              p.status === 'applied'
                ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                : p.status === 'rejected'
                  ? 'bg-rose-500/15 text-rose-700 dark:text-rose-300'
                  : 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
            }`}
          >
            {p.status}
          </span>
          {p.dream_run_id && (
            <span className="font-mono-code rounded bg-indigo-500/10 px-1.5 py-0.5 text-[10px] text-indigo-700 dark:text-indigo-300">
              dream:{p.dream_run_id}
            </span>
          )}
          {p.target_memory_key &&
            (p.target_memory_key.startsWith('ws:') || p.target_memory_key === 'inbox:archive' ? (
              <span className="font-mono-code inline-flex items-center rounded bg-amber-500/10 px-2 py-0.5 text-[11px] text-amber-800 dark:text-amber-300">
                {p.target_memory_key}
              </span>
            ) : (
              <button
                onClick={() => onOpenMemory(p.target_memory_key)}
                className="font-mono-code inline-flex items-center gap-0.5 rounded bg-[var(--bg-subtle)] px-2 py-0.5 text-[11px] hover:text-indigo-600"
              >
                {p.target_memory_key} <ArrowUpRight className="h-3 w-3" />
              </button>
            ))}
        </div>
        <span className="text-[11px] text-[var(--ink-muted)]">{formatShortDate(p.created_at)}</span>
      </div>

      <div className="text-sm font-semibold">{p.title}</div>
      {p.rationale && (
        <p className="text-xs leading-relaxed text-[var(--ink-secondary)]">{p.rationale}</p>
      )}

      <pre className="font-mono-code max-h-40 overflow-auto rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2.5 text-[11px] text-[var(--ink-secondary)]">
        {JSON.stringify(p.payload, null, 2)}
      </pre>

      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-hairline)]/60 pt-2">
        <div className="flex flex-wrap gap-1.5 text-[10px] text-[var(--ink-muted)]">
          {p.source_trace_ids.map((tid) => (
            <span key={tid} className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5">
              trace:{tid}
            </span>
          ))}
          {p.source_learning_ids.map((lid) => (
            <span
              key={lid}
              className="font-mono-code rounded bg-amber-500/10 px-1.5 py-0.5 text-amber-700 dark:text-amber-300"
            >
              {lid}
            </span>
          ))}
          {(p.source_turn_refs ?? []).map((tref) => (
            <button
              key={tref}
              onClick={() => onOpenTurnRef(tref)}
              className="font-mono-code inline-flex items-center gap-0.5 rounded bg-sky-500/12 px-1.5 py-0.5 text-sky-700 hover:bg-sky-500/20 dark:text-sky-300"
            >
              turn:{tref} <ArrowUpRight className="h-2.5 w-2.5" />
            </button>
          ))}
        </div>
        {p.status === 'pending' && (
          <div className="flex items-center gap-2">
            <button
              disabled={isBusy}
              onClick={() => onReject(p.id, false)}
              className="rounded-lg border border-[var(--border-hairline)] px-3 py-1 text-[11px] text-[var(--ink-secondary)] hover:border-rose-400 hover:text-rose-600 disabled:opacity-50"
            >
              Reject
            </button>
            {p.source_learning_ids.length > 0 && (
              <button
                disabled={isBusy}
                onClick={() => onReject(p.id, true)}
                className="rounded-lg border border-amber-500/40 px-3 py-1 text-[11px] text-amber-700 hover:bg-amber-500/10 disabled:opacity-50 dark:text-amber-300"
              >
                Reject & Archive
              </button>
            )}
            <button
              disabled={isBusy}
              onClick={() => onApply(p.id)}
              className="inline-flex items-center gap-1 rounded-lg bg-emerald-600 px-3 py-1 text-[11px] font-semibold text-white hover:bg-emerald-500 disabled:opacity-50"
            >
              <Check className="h-3 w-3" />
              {isBusy ? 'Applying…' : 'Approve & Apply'}
            </button>
          </div>
        )}
      </div>
    </div>
  );
}

interface ReflectionsTabPanelProps {
  proposals: ReflectionProposal[];
  pStatus: ProposalStatusFilter;
  scanning: boolean;
  scanMsg: string | null;
  error?: string | null;
  onRetry?: () => void;
  onDismissError?: () => void;
  busyProposalIds: Set<string>;
  dreamStatus: DreamStatusResponse | null;
  abortingLease: boolean;
  onStatusChange: (st: ProposalStatusFilter) => void;
  onRunScan: () => void;
  onAbortLease: (runId: string) => void;
  onApply: (id: string) => void;
  onReject: (id: string, archiveSources: boolean) => void;
  onOpenMemory: (key: string) => void;
  onOpenTurnRef: (tref: string) => void;
}

export function ReflectionsTabPanel(props: ReflectionsTabPanelProps) {
  return (
    <div className="flex-1 overflow-y-auto p-6">
      <div className="mx-auto max-w-5xl space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
          <div>
            <h2 className="text-sm font-semibold">Structured Memory Reflection Queue</h2>
            <p className="mt-0.5 text-xs text-[var(--ink-secondary)]">
              Zero-token CPU scanner compiles missed recall traces, unpromoted learnings, and stale
              init roots into atomic graph patches.
            </p>
          </div>
          <div className="flex items-center gap-2">
            <div className="flex gap-1 text-[11px]">
              {PROPOSAL_STATUSES.map((st) => (
                <button
                  key={st}
                  onClick={() => props.onStatusChange(st)}
                  className={`rounded-full px-2.5 py-1 capitalize ${
                    props.pStatus === st
                      ? 'bg-[var(--ink-primary)] font-medium text-[var(--bg-surface)]'
                      : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)]'
                  }`}
                >
                  {st}
                </button>
              ))}
            </div>
            <button
              disabled={props.scanning}
              onClick={props.onRunScan}
              className="inline-flex items-center gap-1.5 rounded-xl bg-indigo-600 px-3.5 py-1.5 text-xs font-semibold text-white hover:bg-indigo-500 disabled:opacity-50"
            >
              <RefreshCw className={`h-3.5 w-3.5 ${props.scanning ? 'animate-spin' : ''}`} />
              {props.scanning ? 'Scanning…' : 'Run Reflection Scan'}
            </button>
          </div>
        </div>

        {props.error && (
          <div
            role="alert"
            className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-rose-500/35 bg-rose-500/10 px-4 py-2.5 text-xs text-rose-700 dark:text-rose-300"
          >
            <span>{props.error}</span>
            <div className="flex items-center gap-2">
              {props.onRetry && (
                <button
                  type="button"
                  onClick={props.onRetry}
                  className="rounded-md border border-rose-500/40 bg-[var(--bg-surface)] px-2.5 py-0.5 font-medium"
                >
                  Retry
                </button>
              )}
              {props.onDismissError && (
                <button type="button" onClick={props.onDismissError} className="underline">
                  Dismiss
                </button>
              )}
            </div>
          </div>
        )}

        {props.scanMsg && (
          <div className="rounded-xl border border-emerald-500/30 bg-emerald-500/10 px-4 py-2.5 text-xs text-emerald-800 dark:text-emerald-200">
            {props.scanMsg}
          </div>
        )}

        {props.dreamStatus && (
          <DreamStatusBanner
            dreamStatus={props.dreamStatus}
            abortingLease={props.abortingLease}
            onAbortLease={props.onAbortLease}
          />
        )}

        {!props.error && props.proposals.length === 0 ? (
          <div className="rounded-2xl border border-dashed border-[var(--border-hairline)] p-12 text-center text-xs text-[var(--ink-muted)]">
            No {props.pStatus === 'all' ? '' : props.pStatus} reflection proposals yet. Click{' '}
            <strong>Run Reflection Scan</strong> to analyze recall traces, inbox learnings, and
            stale memories.
          </div>
        ) : (
          <div className="space-y-3">
            {props.proposals.map((p) => (
              <ReflectionProposalCard
                key={p.id}
                proposal={p}
                isBusy={props.busyProposalIds.has(p.id)}
                onOpenMemory={props.onOpenMemory}
                onOpenTurnRef={props.onOpenTurnRef}
                onApply={props.onApply}
                onReject={props.onReject}
              />
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
