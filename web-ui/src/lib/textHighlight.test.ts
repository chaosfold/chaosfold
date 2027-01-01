import { describe, expect, it } from 'vitest';
import {
  buildHighlightRegex,
  countRegexMatches,
  createHighlightBudget,
  extractHighlightTerms,
  isRawPreferredRef,
  normalizeHighlightQuery,
  resolveEffectiveHighlightRegex,
  splitTextWithHighlights,
} from './textHighlight';

describe('textHighlight utilities', () => {
  it('extracts primary and fallback terms cleanly for technical identifiers, multi-word, and CJK queries', () => {
    expect(extractHighlightTerms('   ')).toEqual({ primaryTerms: [], fallbackTerms: [] });

    const rustSym = extractHighlightTerms('fs::write');
    expect(rustSym.primaryTerms).toEqual(['fs::write']);
    expect(rustSym.fallbackTerms).toEqual(['write', 'fs']);

    const multi = extractHighlightTerms('atomic_write_bytes fs::write');
    expect(multi.primaryTerms[0]).toBe('atomic_write_bytes fs::write');
    expect(multi.primaryTerms).toContain('atomic_write_bytes');
    expect(multi.primaryTerms).toContain('fs::write');

    const cjk = extractHighlightTerms('存储引擎');
    expect(cjk.primaryTerms).toEqual(['存储引擎']);
    expect(cjk.fallbackTerms).toEqual(['存储', '储引', '引擎']);
  });

  it('prefers exact primary matches and falls back to sub-tokens only when primary has zero matches', () => {
    const exact = resolveEffectiveHighlightRegex(
      'fs::write',
      'Use atomic_write_bytes instead of direct fs::write in Rust.'
    );
    expect(exact.isFallback).toBe(false);
    expect(exact.matchCount).toBe(1);
    expect(exact.truncated).toBe(false);

    const fallback = resolveEffectiveHighlightRegex(
      'fs::write',
      'We inspect fs helpers and write buffers separately.'
    );
    expect(fallback.isFallback).toBe(true);
    expect(fallback.matchCount).toBe(2);

    const none = resolveEffectiveHighlightRegex('fs::write', 'completely unrelated document');
    expect(none.regex).toBeNull();
    expect(none.matchCount).toBe(0);
  });

  it('caps highlight marks deterministically and marks truncation', () => {
    const repeated = Array.from({ length: 12 }, () => 'fs::write').join(' ');
    const regex = buildHighlightRegex(['fs::write']);
    expect(countRegexMatches(repeated, regex, 5)).toEqual({ count: 5, truncated: true });

    const budget = createHighlightBudget(3);
    const segments = splitTextWithHighlights(repeated, regex, budget);
    const highlighted = segments.filter((s) => s.hitIndex !== null);
    expect(highlighted).toHaveLength(3);
    expect(highlighted.map((s) => s.hitIndex)).toEqual([0, 1, 2]);
    expect(budget.truncated).toBe(true);
    expect(segments.map((s) => s.text).join('')).toBe(repeated);
  });

  it('detects raw-preferred refs for HTML, JSON, and code files while keeping Markdown rendered', () => {
    expect(isRawPreferredRef('architecture-cockpit-html', '<div>ok</div>')).toBe(true);
    expect(isRawPreferredRef('report.json', '{"a": 1}')).toBe(true);
    expect(isRawPreferredRef('index.html', '<html><body>hi</body></html>')).toBe(true);
    expect(isRawPreferredRef('unnamed-doc', '<!DOCTYPE html><html></html>')).toBe(true);
    expect(isRawPreferredRef('unnamed-json', '{"replacement":"use atomic_fs"}')).toBe(true);
    expect(isRawPreferredRef('design-notes.md', '# Architecture\n\nUse `fs::write` carefully.')).toBe(
      false
    );
    expect(isRawPreferredRef('notes', '{not valid json}')).toBe(false);
  });

  it('normalizes highlight queries by Unicode code points without splitting surrogate pairs', () => {
    const rockets = '🚀'.repeat(205);
    const normalized = normalizeHighlightQuery(`  ${rockets}  `);
    expect(Array.from(normalized)).toHaveLength(200);
    expect(normalized).toBe('🚀'.repeat(200));
    expect(normalizeHighlightQuery('   ')).toBe('');
  });
});
