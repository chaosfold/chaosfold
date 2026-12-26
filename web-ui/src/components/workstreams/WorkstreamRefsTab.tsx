import { ArrowLeft, Search } from 'lucide-react';
import { formatBytes } from '../../lib/api';
import type { WorkstreamRef, WorkstreamRefMeta } from '../../types';
import { MarkdownView } from '../MarkdownView';

function RefReaderPane({
  activeRef,
  onClearActiveRef,
}: {
  activeRef: WorkstreamRef | null;
  onClearActiveRef: () => void;
}) {
  const frontmatter =
    activeRef?.metadata &&
    typeof activeRef.metadata === 'object' &&
    'frontmatter' in activeRef.metadata &&
    activeRef.metadata.frontmatter &&
    typeof activeRef.metadata.frontmatter === 'object'
      ? (activeRef.metadata.frontmatter as Record<string, string>)
      : null;

  return (
    <div
      className={`${
        activeRef ? 'block' : 'hidden md:block'
      } flex-1 overflow-y-auto p-3.5 sm:p-6`}
    >
      {activeRef ? (
        <div className="mx-auto max-w-4xl rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 sm:p-6">
          <button
            type="button"
            aria-label="Back to reference list"
            onClick={onClearActiveRef}
            className="mb-3 inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs font-medium text-[var(--ink-secondary)] md:hidden"
          >
            <ArrowLeft className="h-3.5 w-3.5" /> All References
          </button>
          <div className="mb-4 border-b border-[var(--border-hairline)] pb-3">
            <div className="font-mono-code text-sm font-bold">{activeRef.name}</div>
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
          <MarkdownView content={activeRef.content_md} />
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
  activeRef: WorkstreamRef | null;
  onQueryChange: (query: string) => void;
  onPageChange: (nextPage: number) => void;
  onOpenRef: (refId: string) => void;
  onClearActiveRef: () => void;
}

export function WorkstreamRefsTab({
  refsTotal,
  refQuery,
  refPage,
  refsList,
  refsListTotal,
  activeRef,
  onQueryChange,
  onPageChange,
  onOpenRef,
  onClearActiveRef,
}: WorkstreamRefsTabProps) {
  return (
    <div className="flex flex-1 overflow-hidden">
      <div
        className={`${
          activeRef ? 'hidden md:flex' : 'flex'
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
      <RefReaderPane activeRef={activeRef} onClearActiveRef={onClearActiveRef} />
    </div>
  );
}
