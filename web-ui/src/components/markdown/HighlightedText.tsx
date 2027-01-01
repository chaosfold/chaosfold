import {
  createHighlightBudget,
  resolveEffectiveHighlightRegex,
  splitTextWithHighlights,
} from '../../lib/textHighlight';

export function HighlightedText({
  text,
  highlightQuery,
  maxMarks = 60,
}: {
  text: string;
  highlightQuery?: string | null;
  maxMarks?: number;
}) {
  const effective = resolveEffectiveHighlightRegex(highlightQuery, text);
  if (!effective.regex) {
    return <>{text}</>;
  }
  const segments = splitTextWithHighlights(text, effective.regex, createHighlightBudget(maxMarks));
  return (
    <>
      {segments.map((seg, idx) =>
        seg.hitIndex === null ? (
          seg.text
        ) : (
          <mark key={idx} className="wb-search-hit">
            {seg.text}
          </mark>
        )
      )}
    </>
  );
}
