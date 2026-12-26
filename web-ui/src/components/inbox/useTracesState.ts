import { useEffect, useState } from 'react';
import { api, getActiveSpace } from '../../lib/api';
import { useLatestRequest } from '../../lib/useLatestRequest';
import type { RecallTraceRecord } from '../../types';

export function useTracesState(active: boolean, refreshTick: number) {
  const [traces, setTraces] = useState<RecallTraceRecord[]>([]);
  const req = useLatestRequest();

  useEffect(() => {
    if (!active) return;
    const ticket = req.begin();
    const originSpace = getActiveSpace();
    void api
      .traces(50)
      .then((res) => {
        if (!req.isCurrent(ticket) || getActiveSpace() !== originSpace) return;
        setTraces(res.traces);
      })
      .catch(() => {
        /* ignore transient trace load failures on tab/space switch */
      });
    return () => {
      req.invalidate();
    };
  }, [active, refreshTick, req]);

  return { traces };
}
