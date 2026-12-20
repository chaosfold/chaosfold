import type { GraphOverviewNode, Todo } from '../types';

export const DEFAULT_SEARCH_SUGGESTIONS: readonly string[] = [
  'architecture',
  'deployment',
  'parquet',
  'git rebase',
];

const GENERIC_DOMAINS = new Set(['personal', 'workspace', 'root', 'general', 'misc']);

const DOMAIN_PALETTE = [
  '#6366f1',
  '#10b981',
  '#f59e0b',
  '#0ea5e9',
  '#ec4899',
  '#8b5cf6',
  '#14b8a6',
  '#f97316',
];

export function domainColor(domain: string): string {
  let hash = 2166136261;
  for (let i = 0; i < domain.length; i += 1) {
    hash ^= domain.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return DOMAIN_PALETTE[(hash >>> 0) % DOMAIN_PALETTE.length];
}

export function buildSearchSuggestions(
  nodes: readonly GraphOverviewNode[] | undefined,
  maxCount = 5
): string[] {
  const result: string[] = [];
  const seen = new Set<string>();

  const pushUnique = (raw: string) => {
    const cleaned = raw.trim();
    const key = cleaned.toLowerCase();
    if (cleaned.length < 3 || cleaned.length > 28 || seen.has(key) || result.length >= maxCount) {
      return;
    }
    seen.add(key);
    result.push(cleaned);
  };

  if (nodes && nodes.length > 0) {
    const ranked = [...nodes].sort((a, b) => {
      const wa = (a.is_init ? 100 : 0) + (a.activation_score ?? 0) * 10 + a.degree;
      const wb = (b.is_init ? 100 : 0) + (b.activation_score ?? 0) * 10 + b.degree;
      return wb - wa;
    });

    for (const node of ranked) {
      if (!GENERIC_DOMAINS.has(node.domain.toLowerCase())) {
        pushUnique(node.domain);
      }
      const keyParts = node.key.split('.');
      const lastSeg = keyParts[keyParts.length - 1];
      if (!GENERIC_DOMAINS.has(lastSeg.toLowerCase())) {
        pushUnique(lastSeg.replace(/[-_]+/g, ' '));
      }
      if (result.length >= maxCount) break;
    }
  }

  for (const fallback of DEFAULT_SEARCH_SUGGESTIONS) {
    if (result.length >= Math.min(4, maxCount)) break;
    pushUnique(fallback);
  }

  return result;
}

export function matchesTodoSearch(todo: Todo, query: string, wsSlug?: string): boolean {
  const q = query.trim().toLowerCase();
  if (!q) return true;
  const hay = [
    todo.id,
    todo.title,
    todo.description,
    todo.blocker_reason,
    todo.status,
    todo.source,
    ...(todo.tags ?? []),
    wsSlug ?? '',
  ]
    .join(' ')
    .toLowerCase();
  return hay.includes(q);
}

export function copyTextToClipboard(text: string): boolean {
  if (typeof navigator === 'undefined' || !navigator.clipboard) {
    return false;
  }
  void navigator.clipboard.writeText(text);
  return true;
}

