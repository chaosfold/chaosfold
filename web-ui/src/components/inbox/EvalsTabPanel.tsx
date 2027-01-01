import { ArrowUpRight, CheckCircle2, Search, XCircle } from 'lucide-react';
import { formatShortDate } from '../../lib/api';
import type { EvalCaseRecord, EvalLatestRun } from '../../types';
import { HighlightedText } from '../markdown/HighlightedText';
import type { NewEvalDraft } from './useEvalsState';

function NewEvalFormCard({
  draft,
  creating = false,
  createError = null,
  onPatchDraft,
  onSubmit,
}: {
  draft: NewEvalDraft;
  creating?: boolean;
  createError?: string | null;
  onPatchDraft: (patch: Partial<NewEvalDraft>) => void;
  onSubmit: () => void;
}) {
  return (
    <div className="space-y-1.5 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2.5 text-xs">
      {createError && (
        <div
          role="alert"
          className="rounded-lg border border-rose-500/35 bg-rose-500/10 px-2.5 py-1.5 text-[11px] text-rose-700 dark:text-rose-300"
        >
          {createError}
        </div>
      )}
      <input
        value={draft.caseId}
        onChange={(e) => onPatchDraft({ caseId: e.target.value })}
        placeholder="case_id (e.g. eval.api.pagination)"
        className="w-full rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-xs"
      />
      <input
        value={draft.question}
        onChange={(e) => onPatchDraft({ question: e.target.value })}
        placeholder="Question to verify…"
        className="w-full rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-xs"
      />
      <input
        value={draft.answer}
        onChange={(e) => onPatchDraft({ answer: e.target.value })}
        placeholder="Reference answer"
        className="w-full rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-xs"
      />
      <textarea
        rows={2}
        value={draft.required}
        onChange={(e) => onPatchDraft({ required: e.target.value })}
        placeholder="Required facts (one per line)"
        className="w-full rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-xs"
      />
      <textarea
        rows={2}
        value={draft.forbidden}
        onChange={(e) => onPatchDraft({ forbidden: e.target.value })}
        placeholder="Forbidden claims (one per line)"
        className="w-full rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-xs"
      />
      <textarea
        rows={2}
        value={draft.sources}
        onChange={(e) => onPatchDraft({ sources: e.target.value })}
        placeholder="Source memory keys (one per line)"
        className="w-full rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-xs"
      />
      <button
        disabled={creating || !draft.caseId.trim() || !draft.question.trim()}
        onClick={onSubmit}
        className="w-full rounded-lg bg-indigo-600 py-1 text-xs font-medium text-white hover:bg-indigo-500 disabled:cursor-not-allowed disabled:opacity-50"
      >
        {creating ? 'Saving…' : 'Save Eval Case'}
      </button>
    </div>
  );
}

function EvalDetailPane({
  selectedEval,
  activeRun,
  highlightQuery = null,
  onOpenMemory,
}: {
  selectedEval: EvalCaseRecord;
  activeRun: EvalLatestRun | undefined;
  highlightQuery?: string | null;
  onOpenMemory: (key: string) => void;
}) {
  const ans = selectedEval.current_answer || {};
  const reqFacts = Array.isArray(ans.required_facts) ? (ans.required_facts as string[]) : [];
  const forbFacts = Array.isArray(ans.forbidden_facts) ? (ans.forbidden_facts as string[]) : [];
  const refAnswer =
    typeof ans.reference_answer === 'string'
      ? ans.reference_answer
      : typeof ans.answer === 'string'
        ? ans.answer
        : '';
  const evi = selectedEval.evidence || {};
  const srcMems = Array.isArray(evi.source_memory_ids) ? (evi.source_memory_ids as string[]) : [];

  return (
    <div className="mx-auto max-w-3xl space-y-4">
      <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5">
        <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
          <div className="flex flex-wrap items-center gap-2">
            <span className="font-mono-code rounded bg-[var(--bg-subtle)] px-2 py-0.5">
              {selectedEval.case_id}
            </span>
            <span className="rounded-full bg-emerald-500/15 px-2 py-0.5 font-medium text-emerald-700 dark:text-emerald-300">
              {selectedEval.status}
            </span>
            {selectedEval.tags.map((t) => (
              <span key={t} className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[11px]">
                #{t}
              </span>
            ))}
          </div>
        </div>
        {activeRun && (
          <div className="mt-3 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-2 text-xs">
            <span className="font-semibold">Latest Verdict: {activeRun.verdict.toUpperCase()}</span>
            <span className="ml-2 text-[var(--ink-muted)]">
              ({formatShortDate(activeRun.ran_at)})
            </span>
          </div>
        )}
        <h2 className="mt-3 text-base font-bold leading-snug">
          <HighlightedText text={selectedEval.question} highlightQuery={highlightQuery} />
        </h2>
        {refAnswer && (
          <div className="mt-4 rounded-xl border border-indigo-500/20 bg-indigo-500/[0.05] p-3.5 text-sm leading-relaxed">
            <div className="text-[10px] font-semibold uppercase tracking-wider text-indigo-600 dark:text-indigo-400">
              Active Reference Answer
            </div>
            <p className="mt-1 whitespace-pre-wrap">
              <HighlightedText text={refAnswer} highlightQuery={highlightQuery} />
            </p>
          </div>
        )}
      </div>

      {reqFacts.length > 0 && (
        <div className="rounded-2xl border border-emerald-500/30 bg-emerald-500/[0.06] p-4">
          <div className="text-xs font-semibold text-emerald-700 dark:text-emerald-300">
            Required Facts ({reqFacts.length})
          </div>
          <ul className="mt-2 space-y-1.5 text-xs">
            {reqFacts.map((f, i) => (
              <li key={i} className="flex items-start gap-2">
                <CheckCircle2 className="mt-0.5 h-3.5 w-3.5 shrink-0 text-emerald-600" />
                <span>{f}</span>
              </li>
            ))}
          </ul>
        </div>
      )}

      {forbFacts.length > 0 && (
        <div className="rounded-2xl border border-rose-500/30 bg-rose-500/[0.06] p-4">
          <div className="text-xs font-semibold text-rose-700 dark:text-rose-300">
            Forbidden Stale / Wrong Claims ({forbFacts.length})
          </div>
          <ul className="mt-2 space-y-1.5 text-xs">
            {forbFacts.map((f, i) => (
              <li key={i} className="flex items-start gap-2">
                <XCircle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-rose-500" />
                <span>{f}</span>
              </li>
            ))}
          </ul>
        </div>
      )}

      {srcMems.length > 0 && (
        <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
          <div className="text-xs font-semibold text-[var(--ink-secondary)]">
            Provenance Source Memories
          </div>
          <div className="mt-2 flex flex-wrap gap-1.5">
            {srcMems.map((m) => (
              <button
                key={m}
                onClick={() => onOpenMemory(m)}
                className="font-mono-code inline-flex items-center gap-1 rounded-md border border-indigo-500/30 bg-indigo-500/10 px-2.5 py-1 text-xs text-indigo-700 hover:bg-indigo-500/20 dark:text-indigo-300"
              >
                {m} <ArrowUpRight className="h-3 w-3" />
              </button>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}

interface EvalsTabPanelProps {
  evals: EvalCaseRecord[];
  evalsTotal: number;
  evalRunsByCase: Map<string, EvalLatestRun>;
  listError?: string | null;
  onRetryEvals?: () => void;
  eQuery: string;
  eStatus: string;
  ePage: number;
  selectedEval: EvalCaseRecord | null;
  highlightQuery?: string | null;
  newEvalOpen: boolean;
  newEvalDraft: NewEvalDraft;
  newEvalCreating?: boolean;
  newEvalError?: string | null;
  onQueryChange: (q: string) => void;
  onStatusChange: (st: string) => void;
  onPageChange: (p: number) => void;
  onClearHighlight?: () => void;
  onToggleNewEval: () => void;
  onPatchNewEval: (patch: Partial<NewEvalDraft>) => void;
  onCreateEval: () => void;
  onSelectEval: (ev: EvalCaseRecord) => void;
  onOpenMemory: (key: string) => void;
}

function EvalCaseListItem({
  ev,
  lastRun,
  selected,
  onSelect,
}: {
  ev: EvalCaseRecord;
  lastRun: EvalLatestRun | undefined;
  selected: boolean;
  onSelect: () => void;
}) {
  return (
    <button
      onClick={onSelect}
      className={`w-full rounded-xl p-2.5 text-left text-xs transition ${
        selected ? 'border border-indigo-500/35 bg-indigo-500/12' : 'hover:bg-[var(--bg-canvas)]'
      }`}
    >
      <div className="flex items-center justify-between gap-2">
        <span className="font-mono-code truncate text-[10px] text-[var(--ink-muted)]">
          {ev.case_id}
        </span>
        <div className="flex items-center gap-1">
          {lastRun && (
            <span
              className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${
                lastRun.verdict === 'pass'
                  ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                  : lastRun.verdict === 'warn'
                    ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                    : 'bg-rose-500/15 text-rose-700 dark:text-rose-300'
              }`}
            >
              {lastRun.verdict}
            </span>
          )}
          <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--ink-secondary)]">
            {ev.status}
          </span>
        </div>
      </div>
      <div className="mt-1 line-clamp-2 font-medium leading-snug">
        {ev.question || ev.description}
      </div>
    </button>
  );
}

export function EvalsTabPanel(props: EvalsTabPanelProps) {
  return (
    <div className="flex flex-1 flex-col overflow-y-auto md:flex-row md:overflow-hidden">
      <div
        className={`flex ${props.newEvalOpen ? '' : 'max-h-64 '}w-full shrink-0 flex-col border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] md:max-h-none md:w-96 md:border-b-0 md:border-r`}
      >
        <div className="space-y-2 border-b border-[var(--border-hairline)] p-3">
          <div className="relative">
            <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
            <input
              value={props.eQuery}
              onChange={(e) => props.onQueryChange(e.target.value)}
              placeholder={`Search ${props.evalsTotal} behavior eval cases…`}
              className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-2.5 text-xs"
            />
          </div>
          <div className="flex items-center justify-between text-[11px] text-[var(--ink-muted)]">
            <select
              value={props.eStatus}
              onChange={(e) => props.onStatusChange(e.target.value)}
              className="rounded border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5"
            >
              <option value="all">All statuses</option>
              <option value="active">active</option>
              <option value="draft">draft</option>
            </select>
            <div className="flex items-center gap-1">
              <button
                onClick={props.onToggleNewEval}
                className="rounded border border-[var(--border-hairline)] px-2 py-0.5 text-[11px] hover:border-indigo-400"
              >
                + New
              </button>
              <button
                disabled={props.ePage === 0}
                onClick={() => props.onPageChange(Math.max(0, props.ePage - 1))}
                className="rounded border border-[var(--border-hairline)] px-1.5 py-0.5 disabled:opacity-40"
              >
                Prev
              </button>
              <button
                disabled={(props.ePage + 1) * 30 >= props.evalsTotal}
                onClick={() => props.onPageChange(props.ePage + 1)}
                className="rounded border border-[var(--border-hairline)] px-1.5 py-0.5 disabled:opacity-40"
              >
                Next
              </button>
            </div>
          </div>
          <div className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-[11px] text-[var(--ink-muted)]">
            Case Registry · Automated LLM semantic &amp; behavior evaluation is planned.
          </div>
          {props.newEvalOpen && (
            <NewEvalFormCard
              draft={props.newEvalDraft}
              creating={props.newEvalCreating}
              createError={props.newEvalError}
              onPatchDraft={props.onPatchNewEval}
              onSubmit={props.onCreateEval}
            />
          )}
        </div>
        <div className="flex-1 space-y-1 overflow-y-auto p-2">
          {props.listError && (
            <div
              role="alert"
              className="flex items-center justify-between gap-2 rounded-xl border border-rose-500/35 bg-rose-500/10 p-2.5 text-xs text-rose-700 dark:text-rose-300"
            >
              <span>{props.listError}</span>
              {props.onRetryEvals && (
                <button
                  type="button"
                  onClick={props.onRetryEvals}
                  className="shrink-0 rounded border border-rose-500/40 bg-[var(--bg-surface)] px-2 py-0.5 font-medium"
                >
                  Retry
                </button>
              )}
            </div>
          )}
          {props.evals.map((ev) => (
            <EvalCaseListItem
              key={ev.id}
              ev={ev}
              lastRun={props.evalRunsByCase.get(ev.case_id)}
              selected={props.selectedEval?.id === ev.id}
              onSelect={() => props.onSelectEval(ev)}
            />
          ))}
        </div>
      </div>

      <div className="flex-1 overflow-y-auto p-6">
        {props.highlightQuery?.trim() && props.onClearHighlight && (
          <div className="mx-auto mb-3 flex max-w-3xl items-center justify-between rounded-xl border border-amber-500/35 bg-amber-500/10 px-3 py-1.5 text-xs text-amber-900 dark:text-amber-200">
            <span>
              Highlighting <code className="font-mono-code font-semibold">{props.highlightQuery.trim()}</code>
            </span>
            <button
              type="button"
              onClick={props.onClearHighlight}
              className="rounded px-1.5 py-0.5 text-[11px] font-medium hover:bg-black/10 dark:hover:bg-white/10"
            >
              Clear
            </button>
          </div>
        )}
        {props.selectedEval ? (
          <EvalDetailPane
            selectedEval={props.selectedEval}
            activeRun={props.evalRunsByCase.get(props.selectedEval.case_id)}
            highlightQuery={props.highlightQuery}
            onOpenMemory={props.onOpenMemory}
          />
        ) : (
          <div className="flex h-full items-center justify-center text-sm text-[var(--ink-muted)]">
            Select an eval case on the left.
          </div>
        )}
      </div>
    </div>
  );
}
