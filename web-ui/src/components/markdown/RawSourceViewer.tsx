import { useMemo, useRef } from 'react';
import {
  createHighlightBudget,
  MAX_HIGHLIGHT_MARKS,
  resolveEffectiveHighlightRegex,
  splitTextWithHighlights,
  type HighlightSegment,
} from '../../lib/textHighlight';
import { DocumentHighlightBar } from './DocumentHighlightBar';
import { useDocumentHighlightNav } from './useDocumentHighlightNav';

interface RawSourceViewerProps {
  content: string;
  highlightQuery?: string | null;
  highlightDocId?: string;
  maxHeightClass?: string;
  onClearHighlight?: () => void;
}

export function RawSourceViewer({
  content,
  highlightQuery,
  highlightDocId = 'raw',
  maxHeightClass = 'max-h-[72vh]',
  onClearHighlight,
}: RawSourceViewerProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const trimmedQuery = highlightQuery?.trim() ?? '';

  const effective = useMemo(
    () => resolveEffectiveHighlightRegex(trimmedQuery, content),
    [trimmedQuery, content]
  );

  const renderedLines = useMemo(() => {
    const rawLines = content.replace(/\r\n/g, '\n').split('\n');
    const budget = createHighlightBudget(MAX_HIGHLIGHT_MARKS);
    const lines: HighlightSegment[][] = rawLines.map((line) =>
      splitTextWithHighlights(line, effective.regex, budget)
    );
    return { lines, truncated: budget.truncated || effective.truncated };
  }, [content, effective.regex, effective.truncated]);

  const nav = useDocumentHighlightNav({
    containerRef,
    highlightQuery: trimmedQuery,
    docIdentity: `raw:${highlightDocId}`,
    contentSignature: content,
  });

  return (
    <div ref={containerRef} data-testid="raw-source-viewer">
      <DocumentHighlightBar
        query={trimmedQuery}
        matchCount={nav.matchCount}
        activeIndex={nav.activeIndex}
        truncated={renderedLines.truncated}
        isFallback={effective.isFallback}
        onPrev={nav.prevMatch}
        onNext={nav.nextMatch}
        onClear={onClearHighlight}
      />
      <pre
        className={`font-mono-code ${maxHeightClass} overflow-auto rounded-xl bg-[#14171f] p-4 text-xs leading-relaxed text-slate-200`}
      >
        {renderedLines.lines.map((segments, idx) => (
          <div key={idx} className="flex">
            <span className="mr-4 w-9 shrink-0 select-none text-right text-slate-500">
              {idx + 1}
            </span>
            <span className="min-w-0 flex-1 whitespace-pre-wrap break-all">
              {segments.map((seg, segIdx) =>
                seg.hitIndex === null ? (
                  seg.text
                ) : (
                  <mark
                    key={segIdx}
                    data-search-hit="true"
                    data-hit-index={String(seg.hitIndex)}
                    className="wb-search-hit"
                  >
                    {seg.text}
                  </mark>
                )
              )}
            </span>
          </div>
        ))}
      </pre>
    </div>
  );
}
