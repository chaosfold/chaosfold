import { useCallback, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';
import { getActiveSpaceSnapshot, subscribeActiveSpace } from '../lib/api';
import { copyTextWithFallback } from '../lib/clipboard';

export interface GuardedCopyState {
  copying: boolean;
  copiedId: string | null;
  copyError: string | null;
  dismissCopyError: () => void;
  runCopy: (id: string, text: string, label: string) => Promise<void>;
}

interface CopyStateSnapshot {
  epoch: number;
  spaceSeq: number;
  copying: boolean;
  copiedId: string | null;
  copyError: string | null;
}

interface CopyTokenEntry {
  epoch: number;
  spaceSeq: number;
  token: object;
}

interface CopyCommit {
  scopeGen: number;
  spaceSeq: number;
  epoch: number;
}

async function executeGuardedCopy(args: {
  id: string;
  text: string;
  label: string;
  originEpoch: number;
  renderedSpaceSeq: number;
  tokenRef: React.MutableRefObject<CopyTokenEntry | null>;
  mountedRef: React.MutableRefObject<boolean>;
  liveEpochRef: React.MutableRefObject<number>;
  liveSpaceSeqRef: React.MutableRefObject<number>;
  setState: React.Dispatch<React.SetStateAction<CopyStateSnapshot>>;
}) {
  const originSpaceSeq = getActiveSpaceSnapshot().seq;
  if (
    !args.mountedRef.current ||
    args.originEpoch < args.liveEpochRef.current ||
    args.renderedSpaceSeq < args.liveSpaceSeqRef.current
  ) {
    return;
  }
  const existing = args.tokenRef.current;
  if (existing && existing.epoch === args.originEpoch && existing.spaceSeq === originSpaceSeq) return;
  const entry: CopyTokenEntry = { epoch: args.originEpoch, spaceSeq: originSpaceSeq, token: {} };
  const isAlive = () =>
    args.mountedRef.current &&
    args.tokenRef.current === entry &&
    getActiveSpaceSnapshot().seq === originSpaceSeq &&
    args.liveEpochRef.current <= args.originEpoch;

  args.tokenRef.current = entry;
  args.setState((prev) => ({
    epoch: args.originEpoch,
    spaceSeq: originSpaceSeq,
    copying: true,
    copiedId: prev.epoch === args.originEpoch && prev.spaceSeq === originSpaceSeq ? prev.copiedId : null,
    copyError: null,
  }));
  try {
    const ok = await copyTextWithFallback(args.text);
    if (!isAlive()) return;
    args.setState((prev) => ({
      ...prev,
      epoch: args.originEpoch,
      spaceSeq: originSpaceSeq,
      copiedId: ok ? args.id : null,
      copyError: ok ? null : `Could not copy ${args.label} to clipboard.`,
    }));
  } catch {
    if (isAlive()) {
      args.setState((prev) => ({
        ...prev,
        epoch: args.originEpoch,
        spaceSeq: originSpaceSeq,
        copiedId: null,
        copyError: `Could not copy ${args.label} to clipboard.`,
      }));
    }
  } finally {
    if (args.tokenRef.current === entry) {
      args.tokenRef.current = null;
      if (args.mountedRef.current) {
        args.setState((prev) =>
          prev.epoch === args.originEpoch && prev.spaceSeq === originSpaceSeq
            ? { ...prev, copying: false }
            : prev
        );
      }
    }
  }
}

function useCopyContextCommit(
  scopeGen: number,
  tokenRef: React.MutableRefObject<CopyTokenEntry | null>,
  setState: React.Dispatch<React.SetStateAction<CopyStateSnapshot>>
) {
  const spaceSnap = useSyncExternalStore(subscribeActiveSpace, getActiveSpaceSnapshot);
  const [committed, setCommitted] = useState<CopyCommit>(() => ({
    scopeGen,
    spaceSeq: spaceSnap.seq,
    epoch: 0,
  }));
  const liveEpochRef = useRef(committed.epoch);
  const liveSpaceSeqRef = useRef(committed.spaceSeq);
  const scopeChanged = committed.scopeGen !== scopeGen;
  const spaceChanged = committed.spaceSeq !== spaceSnap.seq;
  const transitioning = scopeChanged || spaceChanged;
  const targetEpoch = scopeChanged ? committed.epoch + 1 : committed.epoch;

  useLayoutEffect(() => {
    if (!scopeChanged && !spaceChanged) return;
    const nextEpoch = scopeChanged ? committed.epoch + 1 : committed.epoch;
    liveEpochRef.current = nextEpoch;
    liveSpaceSeqRef.current = spaceSnap.seq;
    if (
      tokenRef.current &&
      (tokenRef.current.epoch < nextEpoch || tokenRef.current.spaceSeq < spaceSnap.seq)
    ) {
      tokenRef.current = null;
    }
    setCommitted({ scopeGen, spaceSeq: spaceSnap.seq, epoch: nextEpoch });
    setState((prev) =>
      prev.epoch === nextEpoch && prev.spaceSeq === spaceSnap.seq
        ? prev
        : { epoch: nextEpoch, spaceSeq: spaceSnap.seq, copying: false, copiedId: null, copyError: null }
    );
  }, [scopeGen, spaceSnap.seq, scopeChanged, spaceChanged, committed.epoch, tokenRef, setState]);

  return {
    committedEpoch: committed.epoch,
    targetEpoch,
    spaceSeq: spaceSnap.seq,
    transitioning,
    liveEpochRef,
    liveSpaceSeqRef,
  };
}

/**
 * Single semantic authority for guarded async clipboard copy actions across onboarding cards and
 * toolbars: prevents concurrent duplicate writes, tracks reactive monotonic `(scopeEpoch, spaceSeq)`
 * via `useSyncExternalStore` + `useLayoutEffect` (zero render-body ref mutations), and masks stale
 * UI state synchronously on Frame 1.
 */
export function useGuardedCopy(scopeGen = 0): GuardedCopyState {
  const [state, setState] = useState<CopyStateSnapshot>(() => ({
    epoch: 0,
    spaceSeq: getActiveSpaceSnapshot().seq,
    copying: false,
    copiedId: null,
    copyError: null,
  }));
  const tokenRef = useRef<CopyTokenEntry | null>(null);
  const mountedRef = useRef(true);
  const ctx = useCopyContextCommit(scopeGen, tokenRef, setState);

  useLayoutEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (tokenRef.current !== null) {
        tokenRef.current = null;
        setState((prev) => (prev.copying ? { ...prev, copying: false } : prev));
      }
    };
  }, []);

  const { targetEpoch, spaceSeq, liveEpochRef, liveSpaceSeqRef } = ctx;
  const runCopy = useCallback(
    (id: string, text: string, label: string) =>
      executeGuardedCopy({
        id,
        text,
        label,
        originEpoch: targetEpoch,
        renderedSpaceSeq: spaceSeq,
        tokenRef,
        mountedRef,
        liveEpochRef,
        liveSpaceSeqRef,
        setState,
      }),
    [targetEpoch, spaceSeq, liveEpochRef, liveSpaceSeqRef]
  );
  const dismissCopyError = useCallback(
    () => {
      if (spaceSeq < liveSpaceSeqRef.current || targetEpoch < liveEpochRef.current) return;
      setState((prev) =>
        prev.epoch === targetEpoch &&
        prev.spaceSeq === spaceSeq &&
        prev.copyError !== null
          ? { ...prev, copyError: null }
          : prev
      );
    },
    [targetEpoch, spaceSeq, liveEpochRef, liveSpaceSeqRef]
  );

  const current =
    !ctx.transitioning && state.epoch === ctx.committedEpoch && state.spaceSeq === ctx.spaceSeq;
  return {
    copying: current ? state.copying : false,
    copiedId: current ? state.copiedId : null,
    copyError: current ? state.copyError : null,
    dismissCopyError,
    runCopy,
  };
}
