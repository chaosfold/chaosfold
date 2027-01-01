import { describe, expect, it } from 'vitest';
import fixtureData from '../../../../fixtures/http_409_wire_contracts.json';
import { ApiError } from './client';
import {
  extractConflictActualRevision,
  extractUpgradeRequiredError,
  isRevisionConflictError,
} from './errors';

interface Wire409Case {
  id: string;
  status: number;
  body: Record<string, unknown>;
  expect_is_revision_conflict: boolean;
  expect_extracted_revision: string | null;
}

interface Wire409Fixture {
  schema_v: number;
  cases: Wire409Case[];
}

const fixture: Wire409Fixture = fixtureData;

describe('Shared HTTP 409 wire-contract fixture parity', () => {
  it('classifies every shared daemon 409 contract fixture identically in TypeScript', () => {
    expect(fixture.schema_v).toBe(1);
    expect(fixture.cases.length).toBeGreaterThanOrEqual(8);

    for (const c of fixture.cases) {
      const msg =
        typeof c.body.error === 'string' && c.body.error.trim()
          ? c.body.error
          : `HTTP ${c.status}`;
      const err = new ApiError(c.status, msg, c.body);
      expect(isRevisionConflictError(err), `case=${c.id} isRevisionConflictError`).toBe(
        c.expect_is_revision_conflict
      );
      expect(
        extractConflictActualRevision(err),
        `case=${c.id} extractConflictActualRevision`
      ).toBe(c.expect_extracted_revision);
    }
  });

  it('extracts trimmed actual_revision, recognizes heuristic actual_revision, and honors matchesCurrent guard', () => {
    const errWithActualRev = new ApiError(409, 'revision conflict', {
      code: 'revision_conflict',
      actual_revision: '  rev_only_actual_revision  ',
    });
    expect(isRevisionConflictError(errWithActualRev)).toBe(true);
    expect(extractConflictActualRevision(errWithActualRev)).toBe('rev_only_actual_revision');

    const heuristicActualRev = new ApiError(409, 'revision conflict', {
      actual_revision: ' rev_heuristic_01 ',
    });
    expect(isRevisionConflictError(heuristicActualRev)).toBe(true);
    expect(extractConflictActualRevision(heuristicActualRev)).toBe('rev_heuristic_01');

    const errCurrentOnly = new ApiError(409, 'revision_conflict', {
      error: 'revision_conflict',
      current: { id: 'ws_other', revision: ' rev_current_only ' },
    });
    expect(
      extractConflictActualRevision(errCurrentOnly, (cur) => cur.id === 'ws_expected')
    ).toBeNull();
    expect(
      extractConflictActualRevision(errCurrentOnly, (cur) => cur.id === 'ws_other')
    ).toBe('rev_current_only');
  });

  it('gives explicit code precedence over a contradictory error field', () => {
    const nonRevWithConflictingError = new ApiError(409, 'revision_conflict', {
      code: 'dataset_conflict',
      error: 'revision_conflict',
      actual_revision: 'rev_2',
    });
    expect(isRevisionConflictError(nonRevWithConflictingError)).toBe(false);
    expect(extractConflictActualRevision(nonRevWithConflictingError)).toBeNull();

    const revCodeWithOtherError = new ApiError(409, 'dataset_conflict', {
      code: 'revision_conflict',
      error: 'dataset_conflict',
      actual_revision: 'rev_3',
    });
    expect(isRevisionConflictError(revCodeWithOtherError)).toBe(true);
    expect(extractConflictActualRevision(revCodeWithOtherError)).toBe('rev_3');
  });

  it('extracts structured storage_upgrade_required 409 payloads and rejects malformed shapes', () => {
    const upgCase = fixture.cases.find((c) => c.id === 'storage_upgrade_required');
    expect(upgCase).toBeDefined();
    const err = new ApiError(409, String(upgCase!.body.error), upgCase!.body);
    expect(isRevisionConflictError(err)).toBe(false);
    expect(extractUpgradeRequiredError(err)).toEqual({
      layer: 'snapshot',
      source: 'remote',
      observed_v: 5,
      supported_versions: [4],
      min_cli_version: '0.3.0',
      space_id: 'team',
      detected_at: '2026-01-15T00:00:00Z',
    });

    expect(extractUpgradeRequiredError(new Error('plain'))).toBeNull();
    expect(extractUpgradeRequiredError(new ApiError(400, 'bad', upgCase!.body))).toBeNull();
    expect(
      extractUpgradeRequiredError(new ApiError(409, 'bad', { code: 'upgrade_required' }))
    ).toBeNull();
    expect(
      extractUpgradeRequiredError(
        new ApiError(409, 'bad', {
          code: 'upgrade_required',
          upgrade_required: {
            layer: 'unknown_layer',
            source: 'remote',
            observed_v: 5,
            supported_versions: [4],
          },
        })
      )
    ).toBeNull();
  });
});
