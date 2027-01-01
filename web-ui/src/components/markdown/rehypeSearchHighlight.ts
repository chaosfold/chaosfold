import {
  buildHighlightRegex,
  createHighlightBudget,
  extractHighlightTerms,
  MAX_HIGHLIGHT_MARKS,
  normalizeHighlightQuery,
  splitTextWithHighlights,
  type HighlightBudget,
} from '../../lib/textHighlight';

interface HastTextNode {
  type: 'text';
  value: string;
}

interface HastElementNode {
  type: 'element';
  tagName: string;
  properties?: Record<string, unknown>;
  children: HastNode[];
}

interface HastRootNode {
  type: 'root';
  children: HastNode[];
}

type HastNode = HastTextNode | HastElementNode | HastRootNode | { type: string; children?: HastNode[] };

const SKIP_TAGS = new Set(['svg', 'math', 'script', 'style', 'noscript', 'mark']);
const SKIP_CLASS_RE = /\b(?:katex|katex-display|katex-mathml|language-mermaid|language-mmd)\b/i;

function shouldSkipElement(node: HastElementNode): boolean {
  if (SKIP_TAGS.has(node.tagName.toLowerCase())) return true;
  const rawClass = node.properties?.className;
  const classStr = Array.isArray(rawClass)
    ? rawClass.map(String).join(' ')
    : typeof rawClass === 'string'
      ? rawClass
      : '';
  return Boolean(classStr && SKIP_CLASS_RE.test(classStr));
}

function anyVisibleTextMatches(nodes: HastNode[], regex: RegExp): boolean {
  for (const child of nodes) {
    if (child.type === 'text' && 'value' in child && typeof child.value === 'string') {
      const testRe = new RegExp(regex.source, 'gi');
      if (testRe.test(child.value)) return true;
      continue;
    }
    if (child.type === 'element' && 'tagName' in child && Array.isArray(child.children)) {
      const el = child as HastElementNode;
      if (!shouldSkipElement(el) && anyVisibleTextMatches(el.children, regex)) return true;
      continue;
    }
    if ('children' in child && Array.isArray(child.children) && anyVisibleTextMatches(child.children, regex)) {
      return true;
    }
  }
  return false;
}

function highlightChildren(children: HastNode[], regex: RegExp, budget: HighlightBudget): HastNode[] {
  const next: HastNode[] = [];
  for (const child of children) {
    if (child.type === 'text' && 'value' in child && typeof child.value === 'string') {
      const segments = splitTextWithHighlights(child.value, regex, budget);
      for (const seg of segments) {
        if (seg.hitIndex === null) {
          next.push({ type: 'text', value: seg.text });
        } else {
          next.push({
            type: 'element',
            tagName: 'mark',
            properties: {
              className: ['wb-search-hit'],
              'data-search-hit': 'true',
              'data-hit-index': String(seg.hitIndex),
            },
            children: [{ type: 'text', value: seg.text }],
          });
        }
      }
      continue;
    }
    if (child.type === 'element' && 'tagName' in child && Array.isArray(child.children)) {
      const el = child as HastElementNode;
      if (!shouldSkipElement(el)) {
        el.children = highlightChildren(el.children, regex, budget);
      }
      next.push(el);
      continue;
    }
    if ('children' in child && Array.isArray(child.children)) {
      child.children = highlightChildren(child.children, regex, budget);
    }
    next.push(child);
  }
  return next;
}

export function createRehypeSearchHighlight(rawQuery: string, maxMarks = MAX_HIGHLIGHT_MARKS) {
  const normalized = normalizeHighlightQuery(rawQuery);
  return function rehypeSearchHighlight() {
    return function transform(tree: HastRootNode) {
      if (!normalized || !tree || !Array.isArray(tree.children)) return;
      const { primaryTerms, fallbackTerms } = extractHighlightTerms(normalized);
      const primaryRegex = buildHighlightRegex(primaryTerms);
      const fallbackRegex = buildHighlightRegex(fallbackTerms);

      let chosen: RegExp | null = null;
      let isFallback = false;
      if (primaryRegex && anyVisibleTextMatches(tree.children, primaryRegex)) {
        chosen = primaryRegex;
      } else if (fallbackRegex && anyVisibleTextMatches(tree.children, fallbackRegex)) {
        chosen = fallbackRegex;
        isFallback = true;
      }
      if (!chosen) return;

      const budget = createHighlightBudget(maxMarks);
      const highlighted = highlightChildren(tree.children, chosen, budget);
      tree.children = [
        {
          type: 'element',
          tagName: 'div',
          properties: {
            'data-hl-meta': 'true',
            'data-hl-truncated': budget.truncated ? 'true' : 'false',
            'data-hl-fallback': isFallback ? 'true' : 'false',
          },
          children: highlighted,
        },
      ];
    };
  };
}
