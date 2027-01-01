export const MAX_HIGHLIGHT_QUERY_CHARS = 200;
export const MAX_HIGHLIGHT_MARKS = 500;

const CJK_RE = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}]/u;
const RAW_EXT_RE =
  /(?:\.(?:html?|json|jsonl|xml|ya?ml|toml|css|jsx?|tsx?|rs|py|go|sh|bash|zsh|sql|csv|tsv|log|svg|txt|ini|conf)|-html)$/i;
const RAW_HTML_HEAD_RE = /^\s*(?:<!doctype\s+html|<html\b|<script\b|<style\b)/i;

export interface HighlightBudget {
  remaining: number;
  hitCount: number;
  truncated: boolean;
}

export interface HighlightSegment {
  text: string;
  hitIndex: number | null;
}

export interface EffectiveHighlightMatch {
  regex: RegExp | null;
  isFallback: boolean;
  matchCount: number;
  truncated: boolean;
}

function escapeRegExp(literal: string): string {
  return literal.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function dedupeLongestFirst(tokens: string[]): string[] {
  const seen = new Set<string>();
  const unique: string[] = [];
  for (const raw of tokens) {
    const trimmed = raw.trim();
    if (!trimmed) continue;
    const key = trimmed.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    unique.push(trimmed);
  }
  return unique.sort((a, b) => b.length - a.length);
}

export function normalizeHighlightQuery(rawQuery: string | null | undefined): string {
  const trimmed = rawQuery?.trim() ?? '';
  if (!trimmed) return '';
  return Array.from(trimmed).slice(0, MAX_HIGHLIGHT_QUERY_CHARS).join('').trim();
}

export function extractHighlightTerms(rawQuery: string): {
  primaryTerms: string[];
  fallbackTerms: string[];
} {
  const trimmed = normalizeHighlightQuery(rawQuery);
  if (!trimmed) return { primaryTerms: [], fallbackTerms: [] };

  const words = trimmed.split(/\s+/).filter(Boolean);
  const primaryCandidates: string[] = [];
  if (words.length > 1 && trimmed.length <= 80) {
    primaryCandidates.push(trimmed);
  }
  for (const w of words) {
    if (w.length >= 2 || CJK_RE.test(w)) {
      primaryCandidates.push(w);
    }
  }
  if (primaryCandidates.length === 0) {
    primaryCandidates.push(trimmed);
  }

  const fallbackCandidates: string[] = [];
  for (const w of words) {
    const parts = w.split(/[./:\\_-]+/).filter((p) => p.length >= 2 || CJK_RE.test(p));
    if (parts.length > 1) {
      fallbackCandidates.push(...parts);
    }
    if (CJK_RE.test(w) && w.length >= 3) {
      const chars = Array.from(w);
      for (let i = 0; i < chars.length - 1; i += 1) {
        fallbackCandidates.push(chars[i] + chars[i + 1]);
      }
    }
  }

  return {
    primaryTerms: dedupeLongestFirst(primaryCandidates),
    fallbackTerms: dedupeLongestFirst(fallbackCandidates),
  };
}

export function buildHighlightRegex(terms: string[]): RegExp | null {
  if (terms.length === 0) return null;
  const pattern = terms.map(escapeRegExp).join('|');
  return pattern ? new RegExp(pattern, 'gi') : null;
}

export function countRegexMatches(
  text: string,
  regex: RegExp | null,
  cap = MAX_HIGHLIGHT_MARKS
): { count: number; truncated: boolean } {
  if (!regex || !text) return { count: 0, truncated: false };
  const scanner = new RegExp(regex.source, 'gi');
  let count = 0;
  let match: RegExpExecArray | null;
  while ((match = scanner.exec(text)) !== null) {
    if (match[0].length === 0) {
      scanner.lastIndex += 1;
      continue;
    }
    count += 1;
    if (count > cap) {
      return { count: cap, truncated: true };
    }
  }
  return { count, truncated: false };
}

export function resolveEffectiveHighlightRegex(
  rawQuery: string | null | undefined,
  sourceText: string
): EffectiveHighlightMatch {
  const query = normalizeHighlightQuery(rawQuery);
  if (!query || !sourceText) {
    return { regex: null, isFallback: false, matchCount: 0, truncated: false };
  }
  const { primaryTerms, fallbackTerms } = extractHighlightTerms(query);
  const primaryRegex = buildHighlightRegex(primaryTerms);
  const primaryStats = countRegexMatches(sourceText, primaryRegex);
  if (primaryStats.count > 0) {
    return {
      regex: primaryRegex,
      isFallback: false,
      matchCount: primaryStats.count,
      truncated: primaryStats.truncated,
    };
  }
  const fallbackRegex = buildHighlightRegex(fallbackTerms);
  const fallbackStats = countRegexMatches(sourceText, fallbackRegex);
  if (fallbackStats.count > 0) {
    return {
      regex: fallbackRegex,
      isFallback: true,
      matchCount: fallbackStats.count,
      truncated: fallbackStats.truncated,
    };
  }
  return { regex: null, isFallback: false, matchCount: 0, truncated: false };
}

export function createHighlightBudget(maxMarks = MAX_HIGHLIGHT_MARKS): HighlightBudget {
  return { remaining: maxMarks, hitCount: 0, truncated: false };
}

export function splitTextWithHighlights(
  text: string,
  regex: RegExp | null,
  budget: HighlightBudget
): HighlightSegment[] {
  if (!regex || !text) return [{ text, hitIndex: null }];
  if (budget.remaining <= 0) {
    const extra = new RegExp(regex.source, 'gi');
    if (extra.test(text)) budget.truncated = true;
    return [{ text, hitIndex: null }];
  }

  const scanner = new RegExp(regex.source, 'gi');
  const out: HighlightSegment[] = [];
  let cursor = 0;
  let match: RegExpExecArray | null;
  while ((match = scanner.exec(text)) !== null) {
    if (match[0].length === 0) {
      scanner.lastIndex += 1;
      continue;
    }
    if (budget.remaining <= 0) {
      budget.truncated = true;
      break;
    }
    if (match.index > cursor) {
      out.push({ text: text.slice(cursor, match.index), hitIndex: null });
    }
    const hitIndex = budget.hitCount;
    budget.hitCount += 1;
    budget.remaining -= 1;
    out.push({ text: match[0], hitIndex });
    cursor = match.index + match[0].length;
  }
  if (cursor < text.length) {
    out.push({ text: text.slice(cursor), hitIndex: null });
  }
  return out.length > 0 ? out : [{ text, hitIndex: null }];
}

export function isRawPreferredRef(name: string, content: string): boolean {
  if (RAW_EXT_RE.test(name.trim())) return true;
  if (RAW_HTML_HEAD_RE.test(content)) return true;
  const trimmed = content.trim();
  if (
    trimmed.length >= 2 &&
    trimmed.length <= 500_000 &&
    ((trimmed.startsWith('{') && trimmed.endsWith('}')) ||
      (trimmed.startsWith('[') && trimmed.endsWith(']')))
  ) {
    try {
      JSON.parse(trimmed);
      return true;
    } catch {
      return false;
    }
  }
  return false;
}
