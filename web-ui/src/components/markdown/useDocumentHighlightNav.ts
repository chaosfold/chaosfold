import { useCallback, useEffect, useRef, useState, type RefObject } from 'react';
import { normalizeHighlightQuery } from '../../lib/textHighlight';

interface UseDocumentHighlightNavOptions {
  containerRef: RefObject<HTMLElement | null>;
  highlightQuery: string;
  docIdentity: string;
  contentSignature: string;
  autoScroll?: boolean;
}

function scrollHitIntoView(el: HTMLElement | undefined) {
  if (!el || typeof el.scrollIntoView !== 'function') return;
  el.scrollIntoView({ block: 'center', inline: 'nearest' });
}

function applyActiveHitAttribute(marks: HTMLElement[], activeIndex: number) {
  for (let i = 0; i < marks.length; i += 1) {
    if (i === activeIndex) {
      marks[i].setAttribute('data-hit-active', 'true');
    } else {
      marks[i].removeAttribute('data-hit-active');
    }
  }
}

function queryHighlightMarks(container: HTMLElement | null): HTMLElement[] {
  if (!container) return [];
  return Array.from(container.querySelectorAll<HTMLElement>('mark[data-search-hit="true"]'));
}

function readDomHighlightMeta(container: HTMLElement | null): { truncated: boolean; isFallback: boolean } {
  const meta = container?.querySelector<HTMLElement>('[data-hl-meta="true"]');
  if (!meta) return { truncated: false, isFallback: false };
  return {
    truncated: meta.getAttribute('data-hl-truncated') === 'true',
    isFallback: meta.getAttribute('data-hl-fallback') === 'true',
  };
}

function syncActiveHitInContainer(container: HTMLElement | null, activeIndex: number) {
  const marks = queryHighlightMarks(container);
  if (marks.length > 0) {
    applyActiveHitAttribute(marks, Math.min(activeIndex, marks.length - 1));
  }
}

export function useDocumentHighlightNav({
  containerRef,
  highlightQuery,
  docIdentity,
  contentSignature,
  autoScroll = true,
}: UseDocumentHighlightNavOptions) {
  const trimmedQuery = normalizeHighlightQuery(highlightQuery);
  const [matchCount, setMatchCount] = useState(0);
  const [activeIndex, setActiveIndex] = useState(0);
  const [domMeta, setDomMeta] = useState({ truncated: false, isFallback: false });
  const autoScrolledKeyRef = useRef<string | null>(null);
  const activeIndexRef = useRef(0);
  activeIndexRef.current = activeIndex;

  useEffect(() => {
    const marks = trimmedQuery ? queryHighlightMarks(containerRef.current) : [];
    setMatchCount(marks.length);
    setDomMeta(trimmedQuery ? readDomHighlightMeta(containerRef.current) : { truncated: false, isFallback: false });
    if (!trimmedQuery || marks.length === 0) {
      setActiveIndex(0);
      if (!trimmedQuery) autoScrolledKeyRef.current = null;
      return;
    }

    const navKey = `${docIdentity}\0${trimmedQuery}`;
    const isFreshNavigation = autoScrolledKeyRef.current !== navKey;
    const nextIdx = isFreshNavigation ? 0 : Math.min(activeIndexRef.current, marks.length - 1);
    activeIndexRef.current = nextIdx;
    setActiveIndex(nextIdx);
    applyActiveHitAttribute(marks, nextIdx);
    if (isFreshNavigation && autoScroll) {
      autoScrolledKeyRef.current = navKey;
      scrollHitIntoView(marks[nextIdx]);
    }
  }, [containerRef, trimmedQuery, docIdentity, contentSignature, autoScroll]);

  useEffect(() => {
    if (trimmedQuery) syncActiveHitInContainer(containerRef.current, activeIndex);
  }, [containerRef, trimmedQuery, activeIndex, matchCount, contentSignature]);

  const jumpToIndex = useCallback(
    (nextIndex: number) => {
      const marks = queryHighlightMarks(containerRef.current);
      if (marks.length === 0) return;
      const wrapped = ((nextIndex % marks.length) + marks.length) % marks.length;
      activeIndexRef.current = wrapped;
      setActiveIndex(wrapped);
      applyActiveHitAttribute(marks, wrapped);
      scrollHitIntoView(marks[wrapped]);
    },
    [containerRef]
  );

  const nextMatch = useCallback(() => jumpToIndex(activeIndexRef.current + 1), [jumpToIndex]);
  const prevMatch = useCallback(() => jumpToIndex(activeIndexRef.current - 1), [jumpToIndex]);

  return {
    matchCount, activeIndex, truncated: domMeta.truncated, isFallback: domMeta.isFallback,
    nextMatch, prevMatch, jumpToIndex,
  };
}
