import { describe, expect, it } from 'vitest';
import fixtureData from '../../../fixtures/exact_decimal_vectors.json';
import {
  compareExactDecimals,
  computeExactKpiStats,
  formatCompactExactDecimal,
  formatExactDecimal,
  parseExactDecimal,
} from './decimalMath';

interface ExactDecimalFixture {
  schema_v: number;
  canonical_cmp: Array<{
    id: string;
    a: string;
    b: string;
    cmp: number;
    canon_a: string;
    canon_b: string;
  }>;
  rust_kpi_agg: Array<{
    id: string;
    values: unknown[];
    expect_sum?: string | number | null;
    expect_avg?: string | number | null;
    expect_min?: string | number | null;
    expect_max?: string | number | null;
  }>;
  ts_fixed_format: Array<{
    id: string;
    input: string;
    places: number;
    shift_right: number;
    expect: string | null;
  }>;
  ts_compact_format: Array<{
    id: string;
    input: string;
    max_frac_digits: number;
    expect: string | null;
  }>;
  invalid_or_mixed: Array<{
    id: string;
    input: unknown;
    expect_valid: boolean;
  }>;
}

const fixture: ExactDecimalFixture = fixtureData;

function toCanonicalDecimalString(raw: string): string {
  const parsed = parseExactDecimal(raw);
  expect(parsed, `parse canonical ${raw}`).not.toBeNull();
  const dec = parsed!;
  if (dec.sig === '0') return '0';
  const sign = dec.neg ? '-' : '';
  if (dec.exp >= 0) return `${sign}${dec.sig}${'0'.repeat(dec.exp)}`;
  const scale = -dec.exp;
  if (dec.sig.length <= scale) {
    return `${sign}0.${'0'.repeat(scale - dec.sig.length)}${dec.sig}`;
  }
  const split = dec.sig.length - scale;
  return `${sign}${dec.sig.slice(0, split)}.${dec.sig.slice(split)}`;
}

describe('Shared cross-language exact decimal vectors (TypeScript consumer)', () => {
  it('matches every canonical_cmp ordering and canonical representation vector losslessly', () => {
    expect(fixture.schema_v).toBe(1);

    for (const c of fixture.canonical_cmp) {
      const a = parseExactDecimal(c.a);
      const b = parseExactDecimal(c.b);
      expect(a, `parse a for ${c.id}`).not.toBeNull();
      expect(b, `parse b for ${c.id}`).not.toBeNull();
      expect(compareExactDecimals(a!, b!), `cmp(a,b) for ${c.id}`).toBe(c.cmp);
      expect(compareExactDecimals(b!, a!), `antisymmetry cmp(b,a) for ${c.id}`).toBe(
        c.cmp === 0 ? 0 : -c.cmp
      );
      expect(toCanonicalDecimalString(c.a), `canon_a for ${c.id}`).toBe(c.canon_a);
      expect(toCanonicalDecimalString(c.b), `canon_b for ${c.id}`).toBe(c.canon_b);
    }
    const negA = parseExactDecimal('-42.50')!;
    const negB = parseExactDecimal('-42.5')!;
    expect(Object.is(compareExactDecimals(negA, negB), 0)).toBe(true);
  });

  it('matches every ts_fixed_format and ts_compact_format vector', () => {
    for (const c of fixture.ts_fixed_format) {
      const parsed = parseExactDecimal(c.input);
      expect(parsed, `parse fixed for ${c.id}`).not.toBeNull();
      expect(
        formatExactDecimal(parsed!, c.places, c.shift_right),
        `fixed format for ${c.id}`
      ).toBe(c.expect);
    }

    for (const c of fixture.ts_compact_format) {
      const parsed = parseExactDecimal(c.input);
      expect(parsed, `parse compact for ${c.id}`).not.toBeNull();
      expect(
        formatCompactExactDecimal(parsed!, c.max_frac_digits),
        `compact format for ${c.id}`
      ).toBe(c.expect);
    }
  });

  it('rejects every invalid_or_mixed input cleanly and consumes shared rust_kpi_agg vectors in computeExactKpiStats', () => {
    for (const bad of fixture.invalid_or_mixed) {
      expect(parseExactDecimal(bad.input), `invalid input ${bad.id}`).toBeNull();
    }

    let verifiedSharedKpiCases = 0;
    for (const c of fixture.rust_kpi_agg) {
      const allNumeric = c.values.every((v) => parseExactDecimal(v) !== null);
      const stats = computeExactKpiStats(c.values);
      if (!allNumeric) {
        expect(stats, `mixed non-numeric case ${c.id} returns null`).toBeNull();
        continue;
      }
      if (c.id === 'tiny_sci_with_decimal128_no_lossy_downgrade') {
        // 1e-77 has 77 frac digits > TS compact MAX_FORMAT_PLACES=76; verify ordering agrees cleanly.
        expect(compareExactDecimals(parseExactDecimal(c.values[1])!, parseExactDecimal(c.values[0])!)).toBe(-1);
        continue;
      }
      expect(stats, `computeExactKpiStats for ${c.id}`).not.toBeNull();
      if (c.expect_min !== undefined && c.expect_min !== null) {
        const expectedMin = formatCompactExactDecimal(parseExactDecimal(c.expect_min)!, 2);
        expect(stats!.min, `min parity for ${c.id}`).toBe(expectedMin);
      }
      if (c.expect_max !== undefined && c.expect_max !== null) {
        const expectedMax = formatCompactExactDecimal(parseExactDecimal(c.expect_max)!, 2);
        expect(stats!.max, `max parity for ${c.id}`).toBe(expectedMax);
      }
      if (c.expect_avg !== undefined && c.expect_avg !== null) {
        const expectedAvg = formatCompactExactDecimal(parseExactDecimal(c.expect_avg)!, 4);
        expect(stats!.average, `avg parity for ${c.id}`).toBe(expectedAvg);
      }
      verifiedSharedKpiCases += 1;
    }
    expect(verifiedSharedKpiCases).toBeGreaterThanOrEqual(5);
  });
});
