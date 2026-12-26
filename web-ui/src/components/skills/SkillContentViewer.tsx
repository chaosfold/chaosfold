import { formatBytes } from '../../lib/api';
import type { SkillInspectResponse } from '../../types';
import { MarkdownView } from '../MarkdownView';

interface SkillContentViewerProps {
  detail: SkillInspectResponse;
  viewMode: 'rendered' | 'raw';
  onViewModeChange: (mode: 'rendered' | 'raw') => void;
}

export function SkillContentViewer({
  detail,
  viewMode,
  onViewModeChange,
}: SkillContentViewerProps) {
  const isMarkdownFile = detail.selected_file.endsWith('.md');

  return (
    <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
      <div className="mb-3 flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-hairline)] pb-2.5">
        <div className="flex items-center gap-2">
          <span className="font-mono-code text-xs font-semibold text-[var(--ink-primary)]">
            {detail.selected_file}
          </span>
          <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--ink-muted)]">
            {formatBytes(detail.file_sizes[detail.selected_file] ?? detail.content.length)}
          </span>
        </div>

        {isMarkdownFile && (
          <div className="flex rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-xs">
            <button
              type="button"
              onClick={() => onViewModeChange('rendered')}
              className={`rounded-md px-2.5 py-0.5 font-medium ${
                viewMode === 'rendered'
                  ? 'bg-[var(--bg-surface)] shadow-xs'
                  : 'text-[var(--ink-muted)]'
              }`}
            >
              Rendered
            </button>
            <button
              type="button"
              onClick={() => onViewModeChange('raw')}
              className={`rounded-md px-2.5 py-0.5 font-medium ${
                viewMode === 'raw' ? 'bg-[var(--bg-surface)] shadow-xs' : 'text-[var(--ink-muted)]'
              }`}
            >
              Raw
            </button>
          </div>
        )}
      </div>

      {isMarkdownFile && viewMode === 'rendered' ? (
        <MarkdownView content={detail.content} />
      ) : (
        <pre className="font-mono-code max-h-[600px] overflow-auto rounded-xl bg-[#14171f] p-4 text-xs leading-relaxed text-slate-200">
          {detail.content.split('\n').map((line, idx) => (
            <div key={idx} className="flex">
              <span className="mr-4 w-8 shrink-0 select-none text-right text-slate-500">
                {idx + 1}
              </span>
              <span className="whitespace-pre-wrap break-all">{line}</span>
            </div>
          ))}
        </pre>
      )}
    </div>
  );
}
