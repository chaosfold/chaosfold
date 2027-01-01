import type { TodoAttachment } from '../../types';

export interface TodoSummaryResult {
  text: string;
  truncated: boolean;
}

export type TodoModalMode = 'view' | 'edit';
export type TodoEditorPane = 'write' | 'split' | 'preview';

export interface TodoEditPayload {
  title: string;
  description: string;
  priority: number;
  attachments: TodoAttachment[];
  expected_revision: string;
}

/**
 * Collapses a potentially long Markdown todo description into a compact plain-text
 * summary suitable for narrow inline todo cards.
 */
export function summarizeTodoDescription(
  raw: string,
  maxChars = 140
): TodoSummaryResult {
  const plain = raw
    .replace(/```[^\n]*\n?/g, ' ')
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/^\s{0,3}#{1,6}\s+/gm, '')
    .replace(/^\s*>\s?/gm, '')
    .replace(/^\s*[-*+]\s+/gm, '')
    .replace(/^\s*\d+\.\s+/gm, '')
    .replace(/[*_`~]/g, '')
    .replace(/\s+/g, ' ')
    .trim();

  const chars = Array.from(plain);
  if (chars.length <= maxChars) {
    return { text: plain, truncated: false };
  }
  return {
    text: `${chars.slice(0, maxChars).join('').trimEnd()}…`,
    truncated: true,
  };
}

export function todoStatusBadgeClass(status: string): string {
  if (status === 'done') {
    return 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300';
  }
  if (status === 'blocked') {
    return 'bg-rose-500/15 text-rose-700 dark:text-rose-300';
  }
  if (status === 'in_progress') {
    return 'bg-amber-500/15 text-amber-700 dark:text-amber-300';
  }
  return 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)]';
}

export function mergeUniqueTodoAttachments(
  prev: TodoAttachment[],
  added: TodoAttachment[]
): TodoAttachment[] {
  const seen = new Set(prev.map((a) => a.blob_file));
  return [...prev, ...added.filter((a) => !seen.has(a.blob_file))];
}

/**
 * Single semantic authority for resolving the effective title of a Todo creation draft:
 * uses the trimmed user title, falling back to the first attachment with a nonblank filename.
 */
export function resolveEffectiveTodoTitle(
  rawTitle: string,
  attachments: readonly TodoAttachment[] = []
): string {
  const trimmed = rawTitle.trim();
  if (trimmed) return trimmed;
  for (const att of attachments) {
    const name = (att.filename ?? '').trim();
    if (name) return name;
  }
  return '';
}
