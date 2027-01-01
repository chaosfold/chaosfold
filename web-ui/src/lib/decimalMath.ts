export interface ExactDecimal {
  neg: boolean;
  /** Normalized significant digits without leading or trailing zeros ('0' for zero). */
  sig: string;
  /** Base-10 exponent such that value = (-1)^neg * BigInt(sig) * 10^exp (0 for zero). */
  exp: number;
}

const CANONICAL_DECIMAL_RE = /^([+-])?(?:0|[1-9]\d*)(?:\.(\d+))?(?:[eE]([+-]?\d+))?$/;
const MAX_STRING_ABS_EXP = 100;
const MAX_SIG_DIGITS = 256;
const MAX_FORMAT_PLACES = 76;
const MAX_FORMAT_OUTPUT_DIGITS = 400;

function normalizeExactDecimal(neg: boolean, rawDigits: string, rawExp: number): ExactDecimal {
  const noLead = rawDigits.replace(/^0+/, '');
  if (!noLead) return { neg: false, sig: '0', exp: 0 };
  const stripped = noLead.replace(/0+$/, '');
  const trailingZeros = noLead.length - stripped.length;
  return { neg, sig: stripped, exp: rawExp + trailingZeros };
}

function parseDecimalString(raw: string, enforceStringExpCap: boolean): ExactDecimal | null {
  const match = CANONICAL_DECIMAL_RE.exec(raw);
  if (!match) return null;
  const neg = match[1] === '-';
  const signOffset = match[1] ? 1 : 0;
  const expIdx = raw.search(/[eE]/);
  const mantissa = expIdx >= 0 ? raw.slice(signOffset, expIdx) : raw.slice(signOffset);
  const exp = match[3] !== undefined ? Number.parseInt(match[3], 10) : 0;
  if (!Number.isSafeInteger(exp)) return null;
  if (enforceStringExpCap && match[3] !== undefined && Math.abs(exp) > MAX_STRING_ABS_EXP) {
    return null;
  }
  const dotIdx = mantissa.indexOf('.');
  const intPart = dotIdx >= 0 ? mantissa.slice(0, dotIdx) : mantissa;
  const fracPart = dotIdx >= 0 ? mantissa.slice(dotIdx + 1) : '';
  const rawDigits = intPart + fracPart;
  if (rawDigits.length > MAX_SIG_DIGITS) return null;
  return normalizeExactDecimal(neg, rawDigits, exp - fracPart.length);
}

export function parseExactDecimal(val: unknown): ExactDecimal | null {
  if (typeof val === 'number') {
    if (!Number.isFinite(val)) return null;
    // Support the full finite IEEE-754 double range (±5e-324 .. ±1.797e308) with zero expansion cap
    // so numeric + string mixed sorting is guaranteed transitive everywhere.
    return parseDecimalString(String(val), false);
  }
  if (typeof val !== 'string') return null;
  return parseDecimalString(val.trim(), true);
}

export function compareExactDecimals(a: ExactDecimal, b: ExactDecimal): number {
  const aZero = a.sig === '0';
  const bZero = b.sig === '0';
  if (aZero && bZero) return 0;
  if (aZero) return b.neg ? 1 : -1;
  if (bZero) return a.neg ? -1 : 1;
  if (a.neg !== b.neg) return a.neg ? -1 : 1;

  // Order of magnitude = floor(log10(|x|)) = sig.length + exp - 1
  const orderA = a.sig.length + a.exp;
  const orderB = b.sig.length + b.exp;
  let magCmp = 0;
  if (orderA !== orderB) {
    magCmp = orderA < orderB ? -1 : 1;
  } else {
    const len = Math.max(a.sig.length, b.sig.length);
    const sa = a.sig.padEnd(len, '0');
    const sb = b.sig.padEnd(len, '0');
    magCmp = sa < sb ? -1 : sa > sb ? 1 : 0;
  }
  if (magCmp === 0) return 0;
  return a.neg ? -magCmp : magCmp;
}

export function formatExactDecimal(dec: ExactDecimal, places: number, shiftRight = 0): string | null {
  if (!Number.isInteger(places) || places < 0 || places > MAX_FORMAT_PLACES) {
    return null;
  }
  if (dec.sig === '0') {
    return places === 0 ? '0' : `0.${'0'.repeat(places)}`;
  }
  // Effective value to format is (-1)^neg * BigInt(sig) * 10^(exp + shiftRight).
  // Scaled by 10^places => BigInt(sig) * 10^(exp + shiftRight + places).
  const shift = dec.exp + shiftRight + places;
  if (shift > MAX_FORMAT_OUTPUT_DIGITS || dec.sig.length + Math.max(0, shift) > MAX_FORMAT_OUTPUT_DIGITS) {
    return null;
  }
  let scaledBig = BigInt(dec.sig);
  if (shift > 0) {
    scaledBig *= 10n ** BigInt(shift);
  } else if (shift < 0) {
    const drop = -shift;
    if (drop > dec.sig.length + 1) {
      scaledBig = 0n;
    } else {
      const divisor = 10n ** BigInt(drop);
      const half = divisor / 2n;
      const rem = scaledBig % divisor;
      scaledBig = scaledBig / divisor + (rem >= half ? 1n : 0n);
    }
  }
  const sign = dec.neg && scaledBig > 0n ? '-' : '';
  const str = scaledBig.toString();
  if (places === 0) return `${sign}${str}`;
  const padded = str.padStart(places + 1, '0');
  const splitIdx = padded.length - places;
  return `${sign}${padded.slice(0, splitIdx)}.${padded.slice(splitIdx)}`;
}

function addThousandsSeparators(intPart: string): string {
  const neg = intPart.startsWith('-');
  const digits = neg ? intPart.slice(1) : intPart;
  const grouped = digits.replace(/\B(?=(\d{3})+(?!\d))/g, ',');
  return neg ? `-${grouped}` : grouped;
}

export function formatCompactExactDecimal(dec: ExactDecimal, maxFracDigits: number): string | null {
  const places = Math.min(maxFracDigits, Math.max(0, -dec.exp));
  const raw = formatExactDecimal(dec, places);
  if (raw === null) return null;
  const [intPart, fracPart] = raw.split('.');
  const trimmedFrac = fracPart ? fracPart.replace(/0+$/, '') : '';
  const groupedInt = addThousandsSeparators(intPart);
  return trimmedFrac ? `${groupedInt}.${trimmedFrac}` : groupedInt;
}

export interface ExactKpiStats {
  latest: string;
  average: string;
  min: string;
  max: string;
}

export function computeExactKpiStats(rawValues: unknown[]): ExactKpiStats | null {
  if (rawValues.length === 0) return null;
  const decs: ExactDecimal[] = [];
  for (const v of rawValues) {
    const parsed = parseExactDecimal(v);
    if (!parsed) return null;
    decs.push(parsed);
  }
  let minDec = decs[0];
  let maxDec = decs[0];
  let minExp = decs[0].exp;
  let maxExp = decs[0].exp;
  for (let i = 1; i < decs.length; i++) {
    const d = decs[i];
    if (compareExactDecimals(d, minDec) < 0) minDec = d;
    if (compareExactDecimals(d, maxDec) > 0) maxDec = d;
    if (d.exp < minExp) minExp = d.exp;
    if (d.exp > maxExp) maxExp = d.exp;
  }
  const avgPlaces = 4;
  const shift = minExp + avgPlaces;
  if (maxExp - minExp > MAX_FORMAT_OUTPUT_DIGITS || Math.abs(shift) > MAX_FORMAT_OUTPUT_DIGITS) {
    return null;
  }
  let sumInt = 0n;
  for (const d of decs) {
    if (d.sig === '0') continue;
    const scaled = BigInt(d.sig) * (10n ** BigInt(d.exp - minExp));
    sumInt += d.neg ? -scaled : scaled;
  }
  const absSum = sumInt < 0n ? -sumInt : sumInt;
  const count = BigInt(decs.length);
  const num = shift >= 0 ? absSum * (10n ** BigInt(shift)) : absSum;
  const denom = shift >= 0 ? count : count * (10n ** BigInt(-shift));
  const rounded = num / denom + ((num % denom) * 2n >= denom ? 1n : 0n);
  const avgDec = normalizeExactDecimal(sumInt < 0n && rounded > 0n, rounded.toString(), -avgPlaces);

  const latest = formatCompactExactDecimal(decs[decs.length - 1], 4);
  const average = formatCompactExactDecimal(avgDec, 4);
  const min = formatCompactExactDecimal(minDec, 2);
  const max = formatCompactExactDecimal(maxDec, 2);
  if (latest === null || average === null || min === null || max === null) return null;
  return { latest, average, min, max };
}
