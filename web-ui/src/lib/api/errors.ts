import type { UpgradeLayer, UpgradeRequiredInfo, UpgradeSource } from '../../types';
import { ApiError } from './client';

const VALID_UPGRADE_LAYERS = new Set<UpgradeLayer>([
  'sync_protocol',
  'snapshot',
  'oplog',
  'wal_batch',
  'sqlite_projection',
]);

function isUpgradeLayer(val: unknown): val is UpgradeLayer {
  return typeof val === 'string' && VALID_UPGRADE_LAYERS.has(val as UpgradeLayer);
}

function isUpgradeSource(val: unknown): val is UpgradeSource {
  return val === 'local' || val === 'remote';
}

export function extractUpgradeRequiredError(err: unknown): UpgradeRequiredInfo | null {
  if (!(err instanceof ApiError) || err.status !== 409) return null;
  const body = err.body;
  if (!isRecord(body) || body.code !== 'upgrade_required') return null;
  const raw = body.upgrade_required;
  if (!isRecord(raw)) return null;
  if (
    !isUpgradeLayer(raw.layer) ||
    !isUpgradeSource(raw.source) ||
    typeof raw.observed_v !== 'number' ||
    !Array.isArray(raw.supported_versions) ||
    !raw.supported_versions.every((v) => typeof v === 'number')
  ) {
    return null;
  }
  return {
    layer: raw.layer,
    source: raw.source,
    observed_v: raw.observed_v,
    supported_versions: raw.supported_versions,
    min_cli_version: typeof raw.min_cli_version === 'string' ? raw.min_cli_version : null,
    space_id: typeof raw.space_id === 'string' ? raw.space_id : null,
    detected_at: typeof raw.detected_at === 'string' ? raw.detected_at : null,
  };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null;
}

const EXACT_REVISION_CODE_RE = /^(?:revision[_ ]conflict|revision[_ ]mismatch|occ[_ ]conflict)$/i;
const GENERIC_CONFLICT_CODE_RE = /^conflict$/i;
const STRICT_REVISION_TEXT_RE =
  /^(?:(?:daily|todo|memory|workstream|recipe|asset|canvas|view|eval|learning)\s+)?revision(?:[_ ]conflict|[_ ]mismatch)(?:[\s:.,(].*)?$/i;

function isNonEmptyString(val: unknown): val is string {
  return typeof val === 'string' && val.trim().length > 0;
}

function hasValidHeuristicRevisionFields(body: Record<string, unknown>): boolean {
  if ('actual' in body && body.actual !== undefined && !isNonEmptyString(body.actual)) return false;
  if (
    'actual_revision' in body &&
    body.actual_revision !== undefined &&
    !isNonEmptyString(body.actual_revision)
  ) {
    return false;
  }
  if ('expected' in body && body.expected !== undefined && !isNonEmptyString(body.expected)) return false;
  if (
    'expected_revision' in body &&
    body.expected_revision !== undefined &&
    !isNonEmptyString(body.expected_revision)
  ) {
    return false;
  }
  if (
    'current' in body &&
    body.current !== undefined &&
    (!isRecord(body.current) || !isNonEmptyString(body.current.revision))
  ) {
    return false;
  }
  return (
    isNonEmptyString(body.actual) ||
    isNonEmptyString(body.actual_revision) ||
    isNonEmptyString(body.expected) ||
    isNonEmptyString(body.expected_revision) ||
    (isRecord(body.current) && isNonEmptyString(body.current.revision))
  );
}

export function isRevisionConflictError(err: unknown): boolean {
  if (!(err instanceof ApiError) || err.status !== 409) return false;
  const body = err.body;
  if (isRecord(body)) {
    const code = typeof body.code === 'string' && body.code.trim().length > 0 ? body.code.trim() : null;
    const error = typeof body.error === 'string' && body.error.trim().length > 0 ? body.error.trim() : null;
    if (code !== null) {
      if (EXACT_REVISION_CODE_RE.test(code)) return true;
      if (GENERIC_CONFLICT_CODE_RE.test(code)) {
        return error !== null && EXACT_REVISION_CODE_RE.test(error);
      }
      return false;
    }
    if (error !== null) {
      return EXACT_REVISION_CODE_RE.test(error);
    }
    return STRICT_REVISION_TEXT_RE.test(err.message.trim()) && hasValidHeuristicRevisionFields(body);
  }
  if (typeof body === 'string') {
    return STRICT_REVISION_TEXT_RE.test(body.trim());
  }
  return STRICT_REVISION_TEXT_RE.test(err.message.trim());
}

export function extractConflictCurrent<T>(
  err: unknown,
  validate?: (value: Record<string, unknown>) => boolean
): T | null {
  if (!isRevisionConflictError(err) || !(err instanceof ApiError)) return null;
  if (!isRecord(err.body) || !isRecord(err.body.current)) return null;
  if (validate && !validate(err.body.current)) return null;
  return err.body.current as T;
}

export function extractConflictActualRevision(
  err: unknown,
  matchesCurrent?: (cur: Record<string, unknown>) => boolean
): string | null {
  if (!isRevisionConflictError(err) || !(err instanceof ApiError)) return null;
  if (!isRecord(err.body)) return null;
  if (typeof err.body.actual === 'string' && err.body.actual.trim()) {
    return err.body.actual.trim();
  }
  if (typeof err.body.actual_revision === 'string' && err.body.actual_revision.trim()) {
    return err.body.actual_revision.trim();
  }
  if (
    isRecord(err.body.current) &&
    (!matchesCurrent || matchesCurrent(err.body.current)) &&
    typeof err.body.current.revision === 'string' &&
    err.body.current.revision.trim()
  ) {
    return err.body.current.revision.trim();
  }
  return null;
}

export function formatApiError(err: unknown, fallback: string): string {
  if (err instanceof Error && err.message.trim()) {
    return err.message;
  }
  return fallback;
}
