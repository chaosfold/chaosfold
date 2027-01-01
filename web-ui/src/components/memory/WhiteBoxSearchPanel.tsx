import { useEffect, useRef, useState } from 'react';
import { Search } from 'lucide-react';
import type { NavEntry } from '../../app/routing';
import { copyTextWithFallback } from '../../lib/clipboard';
import type { CrossEntityHit, LocateHit, LocateResponse } from '../../types';
import { buildCrossEntityNavTarget } from './searchResultNavigation';
import type { LocateScope } from './useMemoryStudio';

const LOCATE_SCOPES: readonly LocateScope[] = [
  'all',
  'memories',
  'todos',
  'workstreams',
  'refs',
  'learnings',
];

function entityTypeBadgeClass(entityType: string): string {
  switch (entityType) {
    case 'todo':
      return 'bg-violet-500/15 text-violet-700 dark:text-violet-300';
    case 'workstream':
      return 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300';
    case 'workstream_ref':
      return 'bg-sky-500/15 text-sky-700 dark:text-sky-300';
    case 'transcript_turn':
      return 'bg-fuchsia-500/15 text-fuchsia-700 dark:text-fuchsia-300';
    case 'view':
      return 'bg-indigo-500/15 text-indigo-700 dark:text-indigo-300';
    case 'asset':
      return 'bg-teal-500/15 text-teal-700 dark:text-teal-300';
    default:
      return 'bg-amber-500/15 text-amber-700 dark:text-amber-300';
  }
}

function LocateSearchConsole({
  locateQuery,
  locateScope,
  locateFile,
  locateSymbol,
  locatePattern,
  locateLoading,
  suggestedQueries,
  onQueryChange,
  onScopeSelect,
  onFileChange,
  onSymbolChange,
  onPatternChange,
  onRunLocate,
  onRunSuggestion,
}: {
  locateQuery: string;
  locateScope: LocateScope;
  locateFile: string;
  locateSymbol: string;
  locatePattern: string;
  locateLoading: boolean;
  suggestedQueries: string[];
  onQueryChange: (v: string) => void;
  onScopeSelect: (sc: LocateScope) => void;
  onFileChange: (v: string) => void;
  onSymbolChange: (v: string) => void;
  onPatternChange: (v: string) => void;
  onRunLocate: () => void;
  onRunSuggestion: (q: string) => void;
}) {
  return (
    <div className="space-y-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
      <div className="flex flex-wrap gap-2">
        <div className="relative min-w-[240px] flex-1">
          <Search className="pointer-events-none absolute left-3 top-2.5 h-4 w-4 text-[var(--ink-muted)]" />
          <input
            value={locateQuery}
            onChange={(e) => onQueryChange(e.target.value)}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing) return;
              if (e.key === 'Enter') onRunLocate();
            }}
            placeholder="Search memories, todos, workstreams, refs, or exact IDs (e.g. tod_…, architecture)…"
            className="w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-2 pl-9 pr-3 text-sm"
          />
        </div>
        <button
          disabled={locateLoading}
          onClick={onRunLocate}
          className="rounded-xl bg-indigo-600 px-5 py-2 text-xs font-semibold text-white hover:bg-indigo-500"
        >
          {locateLoading ? 'Locating…' : 'Locate'}
        </button>
      </div>

      <div className="grid gap-2 sm:grid-cols-3">
        <input
          value={locateFile}
          onChange={(e) => onFileChange(e.target.value)}
          placeholder="Exact related_file filter…"
          className="font-mono-code rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
        />
        <input
          value={locateSymbol}
          onChange={(e) => onSymbolChange(e.target.value)}
          placeholder="Exact related_symbol filter…"
          className="font-mono-code rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
        />
        <input
          value={locatePattern}
          onChange={(e) => onPatternChange(e.target.value)}
          placeholder="Exact pattern_key filter…"
          className="font-mono-code rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
        />
      </div>

      <div className="flex flex-wrap items-center justify-between gap-2 text-[11px]">
        <div className="flex flex-wrap items-center gap-1">
          <span className="mr-1 text-[var(--ink-muted)]">Scope:</span>
          {LOCATE_SCOPES.map((sc) => (
            <button
              key={sc}
              type="button"
              onClick={() => onScopeSelect(sc)}
              className={`rounded-full px-2.5 py-0.5 capitalize ${
                locateScope === sc
                  ? 'bg-indigo-600 font-medium text-white'
                  : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)] hover:opacity-80'
              }`}
            >
              {sc === 'all' ? 'All Entities' : sc}
            </button>
          ))}
          <span aria-hidden="true" className="mx-1 h-3 w-px bg-[var(--border-hairline)]" />
          <button
            type="button"
            onClick={() => onScopeSelect('transcripts')}
            title="Opt-in Layer 0 raw conversation archive (excluded from All Entities)"
            className={`rounded-full border px-2.5 py-0.5 ${
              locateScope === 'transcripts'
                ? 'border-fuchsia-500 bg-fuchsia-600 font-medium text-white'
                : 'border-fuchsia-500/35 bg-fuchsia-500/10 text-fuchsia-700 hover:bg-fuchsia-500/20 dark:text-fuchsia-300'
            }`}
          >
            Transcripts (Cold)
          </button>
        </div>
        <div className="flex flex-wrap items-center gap-1.5">
          <span className="text-[var(--ink-muted)]">Try:</span>
          {suggestedQueries.map((q) => (
            <button
              key={q}
              onClick={() => onRunSuggestion(q)}
              className="rounded-full border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-0.5 hover:border-indigo-400"
            >
              {q}
            </button>
          ))}
        </div>
      </div>
    </div>
  );
}

function LocateDiagnosticsPanel({ locateRes }: { locateRes: LocateResponse }) {
  return (
    <div className="space-y-2.5 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
          White-Box Term Diagnostics (CJK Bigram + Porter FTS5)
        </div>
        <span className="font-mono-code text-[11px] text-[var(--ink-muted)]">
          {locateRes.hits.length + (locateRes.related_evidence?.length ?? 0)} hits · trace{' '}
          {locateRes.trace_id}
        </span>
      </div>

      <div className="flex flex-wrap gap-2">
        {Object.entries(locateRes.diagnostics.term_doc_freq).map(([term, df]) => (
          <span
            key={term}
            className={`font-mono-code inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1 text-xs ${
              df === 0
                ? 'border-rose-500/35 bg-rose-500/10 text-rose-700 dark:text-rose-300'
                : 'border-emerald-500/35 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
            }`}
          >
            <span>{term}</span>
            <span className="rounded bg-black/10 px-1.5 py-0.2 text-[10px] font-bold">
              {df} docs
            </span>
          </span>
        ))}
        {Object.keys(locateRes.diagnostics.term_doc_freq).length === 0 && (
          <span className="text-xs text-[var(--ink-muted)]">
            Exact metadata filter mode (no FTS terms).
          </span>
        )}
      </div>

      {locateRes.diagnostics.fallback_used && (
        <div className="rounded-xl border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-xs text-amber-800 dark:text-amber-200">
          <strong>Transparent OR Relaxation:</strong> {locateRes.diagnostics.hint}
        </div>
      )}
    </div>
  );
}

function LocateHitCard({
  hit: h,
  highlightQuery,
  onWalkNode,
  onOpenMemory,
  onNavigateResult,
}: {
  hit: LocateHit;
  highlightQuery: string;
  onWalkNode: (key: string) => void;
  onOpenMemory: (key: string) => void;
  onNavigateResult?: (patch: Partial<NavEntry>) => void;
}) {
  const hitAct = h.activation_score ?? 0;
  const hitCiteDays = h.citation_days ?? 0;

  return (
    <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 transition hover:border-indigo-400/60">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-1.5 text-xs">
          <span className="font-mono-code rounded bg-[var(--bg-subtle)] px-2 py-0.5 font-medium">
            {h.key}
          </span>
          {hitAct > 0 && (
            <span className="font-mono-code rounded-full bg-amber-500/12 px-2 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300">
              act:{hitAct.toFixed(2)} · {hitCiteDays}d
            </span>
          )}
          {(h.match_reasons ?? []).map((m) => (
            <span
              key={m}
              className="rounded-full bg-indigo-500/12 px-2 py-0.5 text-[10px] font-medium text-indigo-700 dark:text-indigo-300"
            >
              {m}
            </span>
          ))}
        </div>
        <div className="flex items-center gap-1.5">
          <button
            onClick={() => onWalkNode(h.key)}
            className="rounded-lg border border-[var(--border-hairline)] px-2.5 py-1 text-[11px] hover:border-indigo-400"
          >
            Walk Graph
          </button>
          <button
            onClick={() =>
              onNavigateResult
                ? onNavigateResult({ inspectorKey: h.key, highlight: highlightQuery })
                : onOpenMemory(h.key)
            }
            className="rounded-lg bg-indigo-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-indigo-500"
          >
            Inspect Memory
          </button>
        </div>
      </div>
      <h3 className="mt-1.5 text-sm font-semibold">{h.title}</h3>
      <p className="mt-1 text-xs text-[var(--ink-secondary)]">{h.description}</p>
      {h.governing_routers && h.governing_routers.length > 0 && (
        <div className="mt-2 rounded-lg border border-emerald-500/20 bg-emerald-500/[0.06] px-2.5 py-1 text-[11px] text-emerald-800 dark:text-emerald-300">
          Guardrail ({h.governing_routers[0].key}): {h.governing_routers[0].description}
        </div>
      )}
      {h.load_next.length > 0 && (
        <div className="mt-2 flex flex-wrap gap-1 text-[11px]">
          <span className="text-[var(--ink-muted)]">load_next:</span>
          {h.load_next.slice(0, 5).map((c) => (
            <button
              key={c}
              onClick={() => onOpenMemory(c)}
              className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 hover:text-indigo-600"
            >
              {c}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

function CrossEntityEvidenceList({
  items,
  highlightQuery,
  copiedEvidenceId,
  onCopyEvidenceId,
  onOpenWorkstream,
  onNavigateResult,
}: {
  items: CrossEntityHit[];
  highlightQuery: string;
  copiedEvidenceId: string | null;
  onCopyEvidenceId: (id: string) => void;
  onOpenWorkstream?: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
  onNavigateResult?: (patch: Partial<NavEntry>) => void;
}) {
  const [copyErr, setCopyErr] = useState<string | null>(null);
  const copyGenRef = useRef(0);
  useEffect(() => {
    copyGenRef.current += 1;
    setCopyErr(null);
    return () => {
      copyGenRef.current += 1;
    };
  }, [items]);

  return (
    <div className="space-y-2.5 pt-2">
      <div className="flex items-center justify-between text-xs">
        <span className="font-semibold uppercase tracking-wider text-emerald-700 dark:text-emerald-400">
          Cross-Entity Evidence Matches ({items.length})
        </span>
        <span className="text-[11px] text-[var(--ink-muted)]">
          Direct hits across Todos, Workstreams, References & Daily Learnings
        </span>
      </div>
      {copyErr && (
        <div
          role="alert"
          className="rounded-lg border border-rose-500/35 bg-rose-500/10 px-3 py-1.5 text-xs text-rose-700 dark:text-rose-300"
        >
          {copyErr}
        </div>
      )}
      {items.map((ev) => (
        <div
          key={`${ev.entity_type}:${ev.id}`}
          className="rounded-2xl border border-emerald-500/25 bg-[var(--bg-surface)] p-4 text-xs"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-1.5">
              <span
                className={`rounded-full px-2 py-0.5 text-[10px] font-semibold uppercase ${entityTypeBadgeClass(ev.entity_type)}`}
              >
                {ev.entity_type}
              </span>
              <span className="font-mono-code text-[11px] text-[var(--ink-muted)]">
                {ev.subtitle}
              </span>
            </div>
            <div className="flex items-center gap-1.5">
              {ev.entity_type === 'todo' && (
                <button
                  type="button"
                  onClick={() => {
                    const gen = ++copyGenRef.current;
                    setCopyErr(null);
                    void copyTextWithFallback(ev.id).then((ok) => {
                      if (copyGenRef.current !== gen) return;
                      if (ok) {
                        onCopyEvidenceId(ev.id);
                      } else {
                        setCopyErr(`Could not copy ID ${ev.id} to clipboard.`);
                      }
                    });
                  }}
                  className="font-mono-code rounded-lg border border-[var(--border-hairline)] px-2 py-1 text-[10px] text-[var(--ink-secondary)] hover:border-indigo-400"
                >
                  {copiedEvidenceId === ev.id ? 'Copied ID' : 'Copy ID'}
                </button>
              )}
              {(() => {
                const target = buildCrossEntityNavTarget(ev, highlightQuery);
                if (target && onNavigateResult) {
                  return (
                    <button
                      type="button"
                      onClick={() => onNavigateResult(target.patch)}
                      className="rounded-lg border border-[var(--border-hairline)] px-2.5 py-1 text-[11px] font-medium hover:border-indigo-400"
                    >
                      {target.label}
                    </button>
                  );
                }
                if (ev.workstream_slug && onOpenWorkstream) {
                  return (
                    <button
                      type="button"
                      onClick={() =>
                        onOpenWorkstream(
                          ev.workstream_slug,
                          ev.entity_type === 'workstream_ref' ? 'refs' : 'overview'
                        )
                      }
                      className="rounded-lg border border-[var(--border-hairline)] px-2.5 py-1 text-[11px] font-medium hover:border-indigo-400"
                    >
                      Open in {ev.workstream_slug} →
                    </button>
                  );
                }
                return null;
              })()}
            </div>
          </div>
          <div className="mt-1.5 text-sm font-semibold">{ev.title}</div>
          {ev.snippet && (
            <p className="mt-1 line-clamp-3 text-xs text-[var(--ink-secondary)]">{ev.snippet}</p>
          )}
        </div>
      ))}
    </div>
  );
}

interface WhiteBoxSearchPanelProps {
  locateQuery: string;
  committedQuery?: string;
  locateScope: LocateScope;
  locateFile: string;
  locateSymbol: string;
  locatePattern: string;
  locateRes: LocateResponse | null;
  locateLoading: boolean;
  locateError?: string | null;
  copiedEvidenceId: string | null;
  suggestedQueries: string[];
  initRootCount: number;
  onQueryChange: (v: string) => void;
  onScopeSelect: (sc: LocateScope) => void;
  onFileChange: (v: string) => void;
  onSymbolChange: (v: string) => void;
  onPatternChange: (v: string) => void;
  onRunLocate: () => void;
  onRunSuggestion: (q: string) => void;
  onCopyEvidenceId: (id: string) => void;
  onWalkNode: (key: string) => void;
  onOpenMemory: (key: string) => void;
  onOpenWorkstream?: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
  onNavigateResult?: (patch: Partial<NavEntry>) => void;
}

export function WhiteBoxSearchPanel(props: WhiteBoxSearchPanelProps) {
  const res = props.locateRes;
  const evidence = res?.related_evidence ?? [];
  const activeQuery = (props.committedQuery ?? props.locateQuery).trim();

  return (
    <div className="flex-1 overflow-y-auto p-6">
      <div className="mx-auto max-w-5xl space-y-5">
        <LocateSearchConsole
          locateQuery={props.locateQuery}
          locateScope={props.locateScope}
          locateFile={props.locateFile}
          locateSymbol={props.locateSymbol}
          locatePattern={props.locatePattern}
          locateLoading={props.locateLoading}
          suggestedQueries={props.suggestedQueries}
          onQueryChange={props.onQueryChange}
          onScopeSelect={props.onScopeSelect}
          onFileChange={props.onFileChange}
          onSymbolChange={props.onSymbolChange}
          onPatternChange={props.onPatternChange}
          onRunLocate={props.onRunLocate}
          onRunSuggestion={props.onRunSuggestion}
        />

        {props.locateScope === 'transcripts' && (
          <div className="rounded-xl border border-fuchsia-500/30 bg-fuchsia-500/[0.07] px-4 py-2 text-xs text-fuchsia-800 dark:text-fuchsia-200">
            Opt-in Layer 0 Cold Archive search — raw conversation turns are excluded from All
            Entities and default memory recall.
          </div>
        )}

        {props.locateError && (
          <div
            role="alert"
            className="rounded-xl border border-rose-500/35 bg-rose-500/10 px-4 py-2.5 text-xs text-rose-700 dark:text-rose-300"
          >
            {props.locateError}
          </div>
        )}

        {res && <LocateDiagnosticsPanel locateRes={res} />}

        {res && (
          <div className="space-y-3">
            {res.hits.map((h) => (
              <LocateHitCard
                key={h.key}
                hit={h}
                highlightQuery={activeQuery}
                onWalkNode={props.onWalkNode}
                onOpenMemory={props.onOpenMemory}
                onNavigateResult={props.onNavigateResult}
              />
            ))}
            {res.hits.length === 0 && evidence.length === 0 && (
              <div className="rounded-2xl border border-dashed border-[var(--border-hairline)] py-12 text-center text-xs text-[var(--ink-muted)]">
                No matching memories or cross-entity records. Check the 0-doc terms above or switch
                to Graph-First Walk from the {props.initRootCount} init roots.
              </div>
            )}
            {evidence.length > 0 && (
              <CrossEntityEvidenceList
                items={evidence}
                highlightQuery={activeQuery}
                copiedEvidenceId={props.copiedEvidenceId}
                onCopyEvidenceId={props.onCopyEvidenceId}
                onOpenWorkstream={props.onOpenWorkstream}
                onNavigateResult={props.onNavigateResult}
              />
            )}
          </div>
        )}
      </div>
    </div>
  );
}
