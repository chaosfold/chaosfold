import { useEffect, useRef, useState } from 'react';
import { Brain, Copy, FileText, X } from 'lucide-react';
import type { DetailDrawerSpec } from '../../types';
import { MarkdownView } from '../MarkdownView';
import type { DrawerRefState } from './useDynamicViewCanvas';
import { copyTextWithFallback, formatCellValue, interpolatePrompt } from './viewFormatters';

interface DynamicViewDetailDrawerProps {
  drawerSpec: DetailDrawerSpec;
  selectedRow: Record<string, unknown>;
  activeMemoryKey: string;
  drawerRefState: DrawerRefState;
  copiedIdx: number | null;
  onCopiedIdx: (idx: number | null) => void;
  onOpenMemory: (key: string) => void;
  onClose: () => void;
}

export function DynamicViewDetailDrawer({
  drawerSpec,
  selectedRow,
  activeMemoryKey,
  drawerRefState,
  copiedIdx,
  onCopiedIdx,
  onOpenMemory,
  onClose,
}: DynamicViewDetailDrawerProps) {
  const copyGenRef = useRef(0);
  const [copyErr, setCopyErr] = useState<string | null>(null);
  useEffect(() => {
    copyGenRef.current += 1;
    setCopyErr(null);
    return () => {
      copyGenRef.current += 1;
    };
  }, [selectedRow]);

  return (
    <aside
      aria-label="Row detail drawer"
      className="fixed inset-0 z-40 flex w-full flex-col bg-[var(--bg-surface)] shadow-xl md:static md:inset-auto md:z-auto md:w-96 md:shrink-0 md:border-l md:border-[var(--border-hairline)]"
    >
      <div className="flex items-start justify-between gap-2 border-b border-[var(--border-hairline)] p-4">
        <div className="min-w-0">
          <div className="truncate text-sm font-bold">
            {formatCellValue(selectedRow[drawerSpec.title_column])}
          </div>
          {drawerSpec.subtitle_column && (
            <div className="font-mono-code text-xs text-[var(--ink-muted)]">
              {formatCellValue(selectedRow[drawerSpec.subtitle_column])}
            </div>
          )}
        </div>
        <button
          aria-label="Close detail drawer"
          onClick={onClose}
          className="rounded-lg p-1 text-[var(--ink-muted)] hover:bg-[var(--bg-subtle)]"
        >
          <X className="h-4 w-4" />
        </button>
      </div>

      <div className="flex-1 space-y-4 overflow-y-auto p-4 text-xs">
        <div className="flex flex-wrap gap-2">
          {activeMemoryKey !== '' && (
            <button
              onClick={() => onOpenMemory(activeMemoryKey)}
              className="inline-flex items-center gap-1.5 rounded-xl border border-indigo-500/35 bg-indigo-500/12 px-3 py-1.5 text-xs font-medium text-indigo-700 dark:text-indigo-300"
            >
              <Brain className="h-3.5 w-3.5" />
              Inspect Memory
            </button>
          )}

          {(drawerSpec.actions ?? []).map((act, idx) => {
            const matches = !act.when || selectedRow[act.when.column] === act.when.eq;
            if (!matches) return null;
            return (
              <button
                key={`${act.label}-${idx}`}
                onClick={async () => {
                  const gen = ++copyGenRef.current;
                  onCopiedIdx(null);
                  setCopyErr(null);
                  const prompt = interpolatePrompt(act.template, selectedRow);
                  const ok = await copyTextWithFallback(prompt);
                  if (copyGenRef.current === gen) {
                    if (ok) {
                      onCopiedIdx(idx);
                    } else {
                      onCopiedIdx(null);
                      setCopyErr(`Failed to copy "${act.label}" to clipboard.`);
                    }
                  }
                }}
                className="inline-flex items-center gap-1.5 rounded-xl bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-indigo-500"
              >
                <Copy className="h-3.5 w-3.5" />
                {copiedIdx === idx ? 'Copied!' : act.label}
              </button>
            );
          })}
        </div>

        {copyErr && (
          <div
            role="alert"
            className="rounded-lg border border-rose-500/35 bg-rose-500/10 px-2.5 py-1.5 text-[11px] text-rose-700 dark:text-rose-300"
          >
            {copyErr}
          </div>
        )}

        <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3 space-y-1.5">
          {Object.entries(selectedRow).map(([k, v]) => (
            <div key={k} className="flex items-center justify-between gap-3">
              <span className="font-mono-code text-[11px] text-[var(--ink-muted)]">{k}</span>
              <span className="font-mono-code truncate font-medium">{formatCellValue(v)}</span>
            </div>
          ))}
        </div>

        {drawerSpec.ref_link && (
          <div className="space-y-2">
            <div className="flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
              <FileText className="h-3.5 w-3.5" />
              Linked Reference Document
            </div>
            {drawerRefState.status === 'loading' ? (
              <div className="rounded-xl border border-dashed border-[var(--border-hairline)] p-3 text-[11px] text-[var(--ink-muted)]">
                Loading linked reference document…
              </div>
            ) : drawerRefState.status === 'error' ? (
              <div
                role="alert"
                className="rounded-xl border border-rose-500/35 bg-rose-500/10 p-3 text-[11px] text-rose-700 dark:text-rose-300"
              >
                {drawerRefState.error || 'Failed to load linked reference document.'}
              </div>
            ) : drawerRefState.ref ? (
              <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3.5">
                <div className="mb-2 font-mono-code text-xs font-semibold">
                  {drawerRefState.ref.name}
                </div>
                <MarkdownView content={drawerRefState.ref.content_md} parseFrontmatter />
              </div>
            ) : (
              <div className="rounded-xl border border-dashed border-[var(--border-hairline)] p-3 text-[11px] text-[var(--ink-muted)]">
                No linked reference document for this row.
              </div>
            )}
          </div>
        )}
      </div>
    </aside>
  );
}
