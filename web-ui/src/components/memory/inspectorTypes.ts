import type { GoverningRouterBrief, MemoryEdge, MemoryRecord } from '../../types';

export interface MemoryDraft {
  title: string;
  description: string;
  body: string;
  layer: string;
  status: string;
  freshness: string;
  isInit: boolean;
  baseRevision: string;
}

export const EMPTY_MEMORY_DRAFT: MemoryDraft = {
  title: '',
  description: '',
  body: '',
  layer: 'detailed',
  status: 'active',
  freshness: 'workflow',
  isInit: false,
  baseRevision: '',
};

export function draftFromMemory(m: MemoryRecord): MemoryDraft {
  return {
    title: m.title,
    description: m.description,
    body: m.body,
    layer: m.layer,
    status: m.status,
    freshness: m.freshness_profile,
    isInit: m.is_init,
    baseRevision: m.revision,
  };
}

export interface InspectorMeta {
  activationScore: number;
  citationDays: number;
  parents: string[];
  governingRouters: GoverningRouterBrief[];
  supersededBy: string[];
  linkedSkills: string[];
  reachableFromInit: boolean;
  suggestedParents: string[];
}

export const EMPTY_INSPECTOR_META: InspectorMeta = {
  activationScore: 0,
  citationDays: 0,
  parents: [],
  governingRouters: [],
  supersededBy: [],
  linkedSkills: [],
  reachableFromInit: true,
  suggestedParents: [],
};

export interface GroupedMemoryEdges {
  load_next: MemoryEdge[];
  related: MemoryEdge[];
  supersedes: MemoryEdge[];
  other: MemoryEdge[];
}

export function groupMemoryEdges(memory: MemoryRecord | null): GroupedMemoryEdges {
  const edges = memory?.edges ?? [];
  return {
    load_next: edges.filter((e) => e.kind === 'load_next'),
    related: edges.filter((e) => e.kind === 'related'),
    supersedes: edges.filter((e) => e.kind === 'supersedes'),
    other: edges.filter((e) => !['load_next', 'related', 'supersedes'].includes(e.kind)),
  };
}
