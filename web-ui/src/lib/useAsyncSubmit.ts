import { useCallback, useMemo, useRef, useState } from 'react';

export interface AsyncSubmitGuard {
  /** True while a guarded submission is currently in flight. */
  submitting: boolean;
  /**
   * Execute an async submission exclusively: concurrent calls while an earlier submission is
   * still pending are dropped synchronously before React re-renders.
   */
  run: <T>(action: () => Promise<T>) => Promise<T | undefined>;
}

export function useAsyncSubmit(): AsyncSubmitGuard {
  const inFlightRef = useRef(false);
  const [submitting, setSubmitting] = useState(false);

  const run = useCallback(async <T,>(action: () => Promise<T>): Promise<T | undefined> => {
    if (inFlightRef.current) return undefined;
    inFlightRef.current = true;
    setSubmitting(true);
    try {
      return await action();
    } finally {
      inFlightRef.current = false;
      setSubmitting(false);
    }
  }, []);

  return useMemo(() => ({ submitting, run }), [submitting, run]);
}
