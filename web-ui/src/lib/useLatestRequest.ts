import { useCallback, useMemo, useRef } from 'react';

export interface LatestRequestGuard {
  /** Advance request generation and return a ticket for an in-flight async call. */
  begin: () => number;
  /** True only while `ticket` remains the latest non-invalidated generation. */
  isCurrent: (ticket: number) => boolean;
  /** Invalidate any in-flight requests (e.g., on query clear, entity purge, or navigation). */
  invalidate: () => void;
  /** Execute an async loader and commit its result only if this request is still current. */
  runLatest: <T>(loader: () => Promise<T>, onCurrent: (result: T) => void) => Promise<void>;
}

export function useLatestRequest(): LatestRequestGuard {
  const seqRef = useRef(0);

  const begin = useCallback(() => {
    seqRef.current += 1;
    return seqRef.current;
  }, []);

  const isCurrent = useCallback((ticket: number) => seqRef.current === ticket, []);

  const invalidate = useCallback(() => {
    seqRef.current += 1;
  }, []);

  const runLatest = useCallback(
    async <T,>(loader: () => Promise<T>, onCurrent: (result: T) => void) => {
      const ticket = begin();
      const result = await loader();
      if (isCurrent(ticket)) {
        onCurrent(result);
      }
    },
    [begin, isCurrent]
  );

  return useMemo(
    () => ({ begin, isCurrent, invalidate, runLatest }),
    [begin, isCurrent, invalidate, runLatest]
  );
}
