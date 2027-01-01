import { api, useScopedQuery } from '../../lib/api';
import type { RecallTraceRecord } from '../../types';

const EMPTY_TRACES: RecallTraceRecord[] = [];

export function useTracesState(active: boolean, refreshTick: number, scopeGen = 0) {
  const query = useScopedQuery<RecallTraceRecord[]>({
    active,
    scopeGen,
    refreshTick,
    initialData: EMPTY_TRACES,
    errorFallback: 'Failed to load recall traces',
    clearOnError: true,
    load: async () => (await api.traces(50)).traces,
  });

  return {
    traces: query.data,
    loaded: query.loaded,
    error: query.error,
    retry: query.retry,
  };
}
