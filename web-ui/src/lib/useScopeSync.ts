import { useEffect, useRef, useState } from 'react';

/**
 * Synchronously reports `true` (stale) on Frame 1 — including during `useLayoutEffect`
 * before browser paint — whenever `scopeGen` changes, then invokes `onScopeChange` and
 * updates `syncedScopeGen` inside the same React effect batch so stale cross-scope data
 * or errors never leak for even a single frame.
 */
export function useScopeSync(scopeGen: number, onScopeChange: () => void): boolean {
  const [syncedScopeGen, setSyncedScopeGen] = useState(scopeGen);
  const prevScopeGenRef = useRef(scopeGen);
  const onScopeChangeRef = useRef(onScopeChange);
  onScopeChangeRef.current = onScopeChange;

  useEffect(() => {
    if (prevScopeGenRef.current === scopeGen) return;
    prevScopeGenRef.current = scopeGen;
    onScopeChangeRef.current();
    setSyncedScopeGen(scopeGen);
  }, [scopeGen]);

  return syncedScopeGen !== scopeGen;
}
