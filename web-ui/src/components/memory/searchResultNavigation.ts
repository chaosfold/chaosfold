import type { NavEntry } from '../../app/routing';
import { normalizeHighlightQuery } from '../../lib/textHighlight';
import type { CrossEntityHit } from '../../types';

export interface CrossEntityNavTarget {
  label: string;
  patch: Partial<NavEntry>;
}

function createClearedSearchBase(rawQuery: string): Partial<NavEntry> {
  return {
    inspectorKey: null,
    wsRefId: null,
    wsTodoId: null,
    nowTodoId: null,
    inboxFilter: '',
    inboxTargetId: null,
    transcriptRef: null,
    highlight: normalizeHighlightQuery(rawQuery),
  };
}

function buildWorkstreamOrTodoTarget(
  hit: CrossEntityHit,
  base: Partial<NavEntry>
): CrossEntityNavTarget | null {
  if (hit.entity_type === 'workstream_ref' && hit.workstream_slug) {
    return {
      label: `Open ref in ${hit.workstream_slug} →`,
      patch: { ...base, tab: 'workstreams', wsSlug: hit.workstream_slug, wsMode: 'refs', wsRefId: hit.id },
    };
  }
  if (hit.entity_type === 'workstream' && hit.workstream_slug) {
    return {
      label: `Open in ${hit.workstream_slug} →`,
      patch: { ...base, tab: 'workstreams', wsSlug: hit.workstream_slug, wsMode: 'overview' },
    };
  }
  if (hit.entity_type === 'todo') {
    return hit.workstream_slug
      ? {
          label: `Open todo in ${hit.workstream_slug} →`,
          patch: { ...base, tab: 'workstreams', wsSlug: hit.workstream_slug, wsMode: 'overview', wsTodoId: hit.id },
        }
      : {
          label: 'Open todo in Now →',
          patch: { ...base, tab: 'now', nowTodoId: hit.id },
        };
  }
  return null;
}

function buildCatalogOrInboxTarget(
  hit: CrossEntityHit,
  base: Partial<NavEntry>
): CrossEntityNavTarget | null {
  if (!hit.id) return null;
  if (hit.entity_type === 'view') {
    return { label: 'Open view →', patch: { ...base, tab: 'views', viewUri: hit.id } };
  }
  if (hit.entity_type === 'asset') {
    return { label: 'Open asset →', patch: { ...base, tab: 'assets', assetId: hit.id } };
  }
  if (hit.entity_type === 'learning') {
    return {
      label: 'Open in Inbox →',
      patch: { ...base, tab: 'inbox', inboxTab: 'learnings', inboxFilter: hit.id, inboxTargetId: hit.id },
    };
  }
  if (hit.entity_type === 'eval_case') {
    return {
      label: 'Open eval →',
      patch: { ...base, tab: 'inbox', inboxTab: 'evals', inboxFilter: hit.title || hit.id, inboxTargetId: hit.id },
    };
  }
  if (hit.entity_type === 'transcript_turn') {
    return {
      label: 'Open conversation turn →',
      patch: { ...base, tab: 'inbox', inboxTab: 'conversations', transcriptRef: hit.id },
    };
  }
  return null;
}

export function buildCrossEntityNavTarget(
  hit: CrossEntityHit,
  rawQuery: string
): CrossEntityNavTarget | null {
  const base = createClearedSearchBase(rawQuery);
  const direct = buildWorkstreamOrTodoTarget(hit, base) ?? buildCatalogOrInboxTarget(hit, base);
  if (direct) return direct;
  if (!hit.workstream_slug) return null;
  return {
    label: `Open in ${hit.workstream_slug} →`,
    patch: { ...base, tab: 'workstreams', wsSlug: hit.workstream_slug, wsMode: 'overview' },
  };
}
