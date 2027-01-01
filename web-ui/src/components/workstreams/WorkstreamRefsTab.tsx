import { useMemo, useState } from 'react';
import { ArrowLeft, Search } from 'lucide-react';
import { formatBytes } from '../../lib/api';
import { isRawPreferredRef, resolveEffectiveHighlightRegex } from '../../lib/textHighlight';
import type { WorkstreamRef, WorkstreamRefMeta } from '../../types';
import { MarkdownView } from '../MarkdownView';
import { RawSourceViewer } from '../markdown/RawSourceViewer';

function RefReaderHeader({
  activeRef,
  viewMode,
  onChangeViewMode,
}: {
  activeRef: WorkstreamRef;
  viewMode: 'rendered' | 'raw';
  onChangeViewMode: (mode: 'rendered' | 'raw') => void;
}) {
  const frontmatter =
    activeRef.metadata &&
    typeof activeRef.metadata === 'object' &&
    'frontmatter' in activeRef.metadata &&
    activeRef.metadata.frontmatter &&
    typeof activeRef.metadata.frontmatter === 'object'
      ? (activeRef.metadata.frontmatter as Record<string, string>)
      : null;

  return (
    <div className="mb-4 flex flex-wrap items-start justify-between gap-3 border-b border-[var(--border-hairline)] pb-3">
      <div className="min-w-0 flex-1">
        <div className="font-mono-code break-all text-sm font-bold">{activeRef.name}</div>
        <div className="mt-0.5 text-xs text-[var(--ink-muted)]">{activeRef.description}</div>
        {frontmatter && (
          <div className="mt-2 flex flex-wrap gap-1.5">
            {Object.entries(frontmatter)
              .filter(([k]) => k !== 'description')
              .map(([k, v]) => (
                <span
                  key={k}
                  className="font-mono-code rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[10px] text-[var(--ink-secondary)]"
                >
                  {k}: {String(v)}
                </span>
              ))}
          </div>
        )}
      </div>
      <div className="flex shrink-0 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-xs">
        <button
          type="button"
          onClick={() => onChangeViewMode('rendered')}
          className={`rounded-md px-2.5 py-0.5 font-medium ${
            viewMode === 'rendered'
              ? 'bg-[var(--bg-surface)] text-[var(--ink-primary)] shadow-xs'
              : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
          }`}
        >
          Rendered
        </button>
        <button
          type="button"
          onClick={() => onChangeViewMode('raw')}
          className={`rounded-md px-2.5 py-0.5 font-medium ${
            viewMode === 'raw'
              ? 'bg-[var(--bg-surface)] text-[var(--ink-primary)] shadow-xs'
              : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
          }`}
        >
          Raw
        </button>
      </div>
    </div>
  );
}

function RefReaderPane({
  activeRef,
  loading,
  error,
  highlightQuery,
  onClearHighlight,
  onClearActiveRef,
}: {
  activeRef: WorkstreamRef | null;
  loading: boolean;
  error: string | null;
  highlightQuery?: string | null;
  onClearHighlight?: () => void;
  onClearActiveRef: () => void;
}) {
  const [modeOverride, setModeOverride] = useState<{
    refId: string;
    mode: 'rendered' | 'raw';
  } | null>(null);

  const defaultMode: 'rendered' | 'raw' =
    activeRef && isRawPreferredRef(activeRef.name, activeRef.content_md) ? 'raw' : 'rendered';
  const viewMode: 'rendered' | 'raw' =
    activeRef && modeOverride?.refId === activeRef.id ? modeOverride.mode : defaultMode;

  const activeRefContent = activeRef?.content_md ?? '';
  const rawMatchCount = useMemo(
    () =>
      activeRefContent && highlightQuery?.trim()
        ? resolveEffectiveHighlightRegex(highlightQuery, activeRefContent).matchCount
        : 0,
    [activeRefContent, highlightQuery]
  );

  return (
    <div
      className={`${
        activeRef || error || loading ? 'block' : 'hidden md:block'
      } flex-1 overflow-y-auto p-3.5 sm:p-6`}
    >
      {error && (
        <div className="mx-auto mb-3 max-w-4xl space-y-2">
          {!activeRef && (
            <button
              type="button"
              aria-label="Back to reference list"
              onClick={onClearActiveRef}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs font-medium text-[var(--ink-secondary)] md:hidden"
            >
              <ArrowLeft className="h-3.5 w-3.5" /> All References
            </button>
          )}
          <div
            role="alert"
            className="rounded-xl border border-rose-500/35 bg-rose-500/10 px-4 py-2.5 text-xs text-rose-700 dark:text-rose-300"
          >
            {error}
          </div>
        </div>
      )}
      {loading && !activeRef ? (
        <div className="flex h-full items-center justify-center text-sm text-[var(--ink-muted)]">
          Loading reference document…
        </div>
      ) : activeRef ? (
        <div className="mx-auto max-w-4xl rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 sm:p-6">
          <button
            type="button"
            aria-label="Back to reference list"
            onClick={onClearActiveRef}
            className="mb-3 inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs font-medium text-[var(--ink-secondary)] md:hidden"
          >
            <ArrowLeft className="h-3.5 w-3.5" /> All References
          </button>
          <RefReaderHeader
            activeRef={activeRef}
            viewMode={viewMode}
            onChangeViewMode={(mode) => setModeOverride({ refId: activeRef.id, mode })}
          />
          {viewMode === 'raw' ? (
            <RawSourceViewer
              content={activeRef.content_md}
              highlightQuery={highlightQuery}
              highlightDocId={activeRef.id}
              onClearHighlight={onClearHighlight}
            />
          ) : (
            <MarkdownView
              content={activeRef.content_md}
              highlightQuery={highlightQuery}
              highlightDocId={activeRef.id}
              rawFallbackCount={rawMatchCount}
              onSwitchToRaw={() => setModeOverride({ refId: activeRef.id, mode: 'raw' })}
              onClearHighlight={onClearHighlight}
            />
          )}
        </div>
      ) : (
        <div className="flex h-full items-center justify-center text-sm text-[var(--ink-muted)]">
          Select a reference document on the left to inspect its preserved Markdown content.
        </div>
      )}
    </div>
  );
}

interface WorkstreamRefsTabProps {
  refsTotal: number;
  refQuery: string;
  refPage: number;
  refsList: WorkstreamRefMeta[];
  refsListTotal: number;
  refsError?: string | null;
  activeRef: WorkstreamRef | null;
  refDocLoading?: boolean;
  refDocError?: string | null;
  highlightQuery?: string | null;
  onQueryChange: (query: string) => void;
  onPageChange: (nextPage: number) => void;
  onOpenRef: (refId: string) => void;
  onClearActiveRef: () => void;
  onClearHighlight?: () => void;
  onRetryRefs?: () => void;
}

export function WorkstreamRefsTab({
  refsTotal,
  refQuery,
  refPage,
  refsList,
  refsListTotal,
  refsError = null,
  activeRef,
  refDocLoading = false,
  refDocError = null,
  highlightQuery = null,
  onQueryChange,
  onPageChange,
  onOpenRef,
  onClearActiveRef,
  onClearHighlight,
  onRetryRefs,
}: WorkstreamRefsTabProps) {
  return (
    <div className="flex flex-1 overflow-hidden">
      <div
        className={`${
          activeRef || refDocLoading || refDocError ? 'hidden md:flex' : 'flex'
        } w-full shrink-0 flex-col border-r border-[var(--border-hairline)] bg-[var(--bg-surface)] md:w-80`}
      >
        <div className="space-y-2 border-b border-[var(--border-hairline)] p-3">
          <div className="relative">
            <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
            <input
              value={refQuery}
              onChange={(e) => onQueryChange(e.target.value)}
              placeholder={`Search ${refsTotal} reference docs…`}
              className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-2.5 text-xs"
            />
          </div>
          <div className="flex items-center justify-between text-[11px] text-[var(--ink-muted)]">
            <span>
              Showing {refsList.length} of {refsListTotal}
            </span>
            <div className="flex gap-1">
              <button
                disabled={refPage === 0}
                onClick={() => onPageChange(Math.max(0, refPage - 1))}
                className="rounded border border-[var(--border-hairline)] px-1.5 py-0.5 disabled:opacity-40"
              >
                Prev
              </button>
              <button
                disabled={(refPage + 1) * 40 >= refsListTotal}
                onClick={() => onPageChange(refPage + 1)}
                className="rounded border border-[var(--border-hairline)] px-1.5 py-0.5 disabled:opacity-40"
              >
                Next
              </button>
            </div>
          </div>
        </div>
        <div className="flex-1 space-y-1 overflow-y-auto p-2">
          {refsError && (
            <div
              role="alert"
              className="mb-2 flex items-center justify-between gap-2 rounded-lg border border-rose-500/35 bg-rose-500/10 px-2.5 py-2 text-[11px] text-rose-700 dark:text-rose-300"
            >
              <span>{refsError}</span>
              {onRetryRefs && (
                <button
                  type="button"
                  onClick={onRetryRefs}
                  className="shrink-0 rounded border border-rose-500/40 bg-[var(--bg-surface)] px-2 py-0.5 text-[10px] font-medium"
                >
                  Retry
                </button>
              )}
            </div>
          )}
          {refsList.map((r) => (
            <button
              key={r.id}
              onClick={() => onOpenRef(r.id)}
              className={`w-full rounded-lg px-2.5 py-2 text-left text-xs transition ${
                activeRef?.id === r.id
                  ? 'border border-indigo-500/35 bg-indigo-500/12'
                  : 'hover:bg-[var(--bg-canvas)]'
              }`}
            >
              <div className="font-mono-code truncate font-medium">{r.name}</div>
              <div className="mt-0.5 text-[10px] text-[var(--ink-muted)]">
                {formatBytes(r.content_bytes)} · {r.kind}
              </div>
            </button>
          ))}
        </div>
      </div>
      <RefReaderPane
        activeRef={activeRef}
        loading={refDocLoading}
        error={refDocError}
        highlightQuery={highlightQuery}
        onClearHighlight={onClearHighlight}
        onClearActiveRef={onClearActiveRef}
      />
    </div>
  );
}
