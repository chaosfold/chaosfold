import { useCallback, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';
import { useLatestRequest, type LatestRequestGuard } from '../useLatestRequest';
import { getActiveScopeFilterSeq, getActiveSpaceSnapshot, subscribeActiveSpace } from './client';
import { formatApiError } from './errors';

const EMPTY_BUSY_IDS = new Set<string>();

interface ScopedContextCommit {
  scopeGen: number;
  spaceSeq: number;
  scopeEpoch: number;
}

interface ScopedContextHandle {
  scopeEpoch: number;
  targetScopeEpoch: number;
  space: string;
  spaceSeq: number;
  transitioning: boolean;
  liveScopeEpochRef: React.MutableRefObject<number>;
  liveSpaceSeqRef: React.MutableRefObject<number>;
  lifecycleGenRef: React.MutableRefObject<number>;
  mountedRef: React.MutableRefObject<boolean>;
}

/**
 * Single authoritative monotonic context tracker unifying reactive `activeSpace`
 * (`useSyncExternalStore` with globally monotonic `spaceSeq`) and `scopeGen`
 * (monotonic `scopeEpoch`, incremented strictly on `scopeGen` changes).
 * Exposes `targetScopeEpoch` so child `useLayoutEffect`s and same-tick
 * `setActiveSpace()` + action handlers share the exact post-transition identity,
 * while layout-phase unmount cleanup revokes ownership synchronously and survives
 * React StrictMode replay without orphaning state.
 */
function useScopedContext(
  scopeGen: number,
  onReset?: (nextScopeEpoch: number, nextSpaceSeq: number) => void,
  onUnmount?: () => void
): ScopedContextHandle {
  const spaceSnap = useSyncExternalStore(subscribeActiveSpace, getActiveSpaceSnapshot);
  const [committed, setCommitted] = useState<ScopedContextCommit>(() => ({
    scopeGen,
    spaceSeq: spaceSnap.seq,
    scopeEpoch: 0,
  }));
  const onResetRef = useRef(onReset);
  const onUnmountRef = useRef(onUnmount);
  const liveScopeEpochRef = useRef(committed.scopeEpoch);
  const liveSpaceSeqRef = useRef(committed.spaceSeq);
  const lifecycleGenRef = useRef(0);
  const mountedRef = useRef(true);

  const scopeChanged = committed.scopeGen !== scopeGen;
  const spaceChanged = committed.spaceSeq !== spaceSnap.seq;
  const transitioning = scopeChanged || spaceChanged;
  const targetScopeEpoch = scopeChanged ? committed.scopeEpoch + 1 : committed.scopeEpoch;

  useLayoutEffect(() => {
    onResetRef.current = onReset;
    onUnmountRef.current = onUnmount;
  });

  useLayoutEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      lifecycleGenRef.current += 1;
      onUnmountRef.current?.();
    };
  }, []);

  useLayoutEffect(() => {
    if (!scopeChanged && !spaceChanged) return;
    const nextScopeEpoch = scopeChanged ? committed.scopeEpoch + 1 : committed.scopeEpoch;
    liveScopeEpochRef.current = nextScopeEpoch;
    liveSpaceSeqRef.current = spaceSnap.seq;
    onResetRef.current?.(nextScopeEpoch, spaceSnap.seq);
    setCommitted({ scopeGen, spaceSeq: spaceSnap.seq, scopeEpoch: nextScopeEpoch });
  }, [scopeGen, spaceSnap.seq, scopeChanged, spaceChanged, committed.scopeEpoch]);

  return {
    scopeEpoch: committed.scopeEpoch,
    targetScopeEpoch,
    space: spaceSnap.space,
    spaceSeq: spaceSnap.seq,
    transitioning,
    liveScopeEpochRef,
    liveSpaceSeqRef,
    lifecycleGenRef,
    mountedRef,
  };
}

interface ScopedContextTag {
  epoch: number;
  spaceSeq: number;
  queryKey: string;
}

interface ScopedErrorState extends ScopedContextTag {
  message: string;
}

interface MutationToken {
  epoch: number;
  spaceSeq: number;
}

export interface ScopedErrorChannel {
  error: string | null;
  /** Capture this channel's own prospective `(scopeEpoch, spaceSeq, lifecycle)` reporter. */
  bindOrigin: () => (message: string | null) => void;
  dismiss: () => void;
}

/**
 * Independent monotonic context-bound error channel for mutations so background query
 * refreshes never erase a user-visible mutation failure, Frame-1 errors (including from
 * child `useLayoutEffect`s and same-tick `setActiveSpace()` + action flows) survive cleanly,
 * and stale or post-unmount completions are dropped synchronously.
 */
function isScopedCallbackSuperseded(
  ctx: ScopedContextHandle,
  originEpoch: number,
  renderedSpaceSeq: number
): boolean {
  return (
    !ctx.mountedRef.current ||
    originEpoch < ctx.liveScopeEpochRef.current ||
    renderedSpaceSeq < ctx.liveSpaceSeqRef.current
  );
}

export function useScopedErrorChannel(scopeGen: number): ScopedErrorChannel {
  const [errState, setErrState] = useState<{ epoch: number; spaceSeq: number; message: string } | null>(null);
  const ctx = useScopedContext(scopeGen, undefined, () => setErrState(null));
  const renderedSpaceSeq = ctx.spaceSeq;
  const bindOrigin = useCallback(() => {
    if (isScopedCallbackSuperseded(ctx, ctx.targetScopeEpoch, renderedSpaceSeq)) return () => {};
    const originEpoch = ctx.targetScopeEpoch;
    const originSpaceSeq = getActiveSpaceSnapshot().seq;
    const originLifecycle = ctx.lifecycleGenRef.current;
    return (message: string | null) => {
      if (
        !ctx.mountedRef.current ||
        ctx.lifecycleGenRef.current !== originLifecycle ||
        ctx.liveScopeEpochRef.current > originEpoch ||
        getActiveSpaceSnapshot().seq !== originSpaceSeq
      ) {
        return;
      }
      setErrState(message === null ? null : { epoch: originEpoch, spaceSeq: originSpaceSeq, message });
    };
  }, [ctx.targetScopeEpoch, renderedSpaceSeq, ctx.liveScopeEpochRef, ctx.liveSpaceSeqRef, ctx.lifecycleGenRef, ctx.mountedRef]);

  const dismiss = useCallback(() => {
    if (isScopedCallbackSuperseded(ctx, ctx.targetScopeEpoch, renderedSpaceSeq)) return;
    setErrState((prev) =>
      prev !== null && prev.epoch === ctx.targetScopeEpoch && prev.spaceSeq === renderedSpaceSeq ? null : prev
    );
  }, [ctx.targetScopeEpoch, renderedSpaceSeq, ctx.liveScopeEpochRef, ctx.liveSpaceSeqRef, ctx.mountedRef]);
  const error =
    !ctx.transitioning &&
    errState !== null &&
    errState.epoch === ctx.scopeEpoch &&
    errState.spaceSeq === ctx.spaceSeq
      ? errState.message
      : null;

  return { error, bindOrigin, dismiss };
}

export interface ScopedQueryOptions<T> {
  active: boolean;
  scopeGen: number;
  refreshTick: number;
  queryKey?: string;
  deps?: readonly unknown[];
  initialData: T;
  errorFallback: string;
  clearOnError?: boolean;
  onScopeReset?: () => void;
  load: () => Promise<T>;
}

export interface ScopedQueryResult<T> {
  data: T;
  loaded: boolean;
  error: string | null;
  scopeStale: boolean;
  dismissError: () => void;
  reload: () => Promise<void>;
  retry: () => void;
}

interface QuerySnapshot<T> {
  data: T;
  loadedCtx: ScopedContextTag | null;
  errorCtx: ScopedErrorState | null;
}

interface QueryAttemptArgs<T> {
  req: LatestRequestGuard;
  inFlightTicketRef: React.MutableRefObject<number | null>;
  ctx: ScopedContextHandle;
  originEpoch: number;
  liveRef: React.MutableRefObject<{ opts: ScopedQueryOptions<T>; active: boolean; queryKey: string }>;
  clearOnError: boolean;
  setSnap: React.Dispatch<React.SetStateAction<QuerySnapshot<T>>>;
}

function startScopedQueryAttempt<T>(args: QueryAttemptArgs<T>): {
  ticket: number;
  promise: Promise<void>;
} {
  const { ctx } = args;
  const ticket = args.req.begin();
  const originEpoch = args.originEpoch;
  const originSpaceSeq = getActiveSpaceSnapshot().seq;
  const originLifecycle = ctx.lifecycleGenRef.current;
  const originQueryKey = args.liveRef.current.queryKey;
  const loader = args.liveRef.current.opts.load;
  args.inFlightTicketRef.current = ticket;
  args.setSnap((prev) => (prev.errorCtx === null ? prev : { ...prev, errorCtx: null }));

  const isStillCurrent = () =>
    args.req.isCurrent(ticket) &&
    ctx.mountedRef.current &&
    ctx.lifecycleGenRef.current === originLifecycle &&
    args.liveRef.current.active &&
    ctx.liveScopeEpochRef.current <= originEpoch &&
    getActiveSpaceSnapshot().seq === originSpaceSeq &&
    args.liveRef.current.queryKey === originQueryKey;

  const promise = (async () => {
    try {
      const res = await loader();
      if (!isStillCurrent()) return;
      args.setSnap({
        data: res,
        loadedCtx: { epoch: originEpoch, spaceSeq: originSpaceSeq, queryKey: originQueryKey },
        errorCtx: null,
      });
    } catch (err) {
      if (!isStillCurrent()) return;
      const errState: ScopedErrorState = {
        epoch: originEpoch,
        spaceSeq: originSpaceSeq,
        queryKey: originQueryKey,
        message: formatApiError(err, args.liveRef.current.opts.errorFallback),
      };
      args.setSnap((prev) => ({
        data: args.clearOnError ? args.liveRef.current.opts.initialData : prev.data,
        loadedCtx: args.clearOnError ? null : prev.loadedCtx,
        errorCtx: errState,
      }));
    } finally {
      if (args.inFlightTicketRef.current === ticket) {
        args.inFlightTicketRef.current = null;
      }
    }
  })();

  return { ticket, promise };
}

function matchesQueryContext(
  tag: ScopedContextTag | null,
  ctx: ScopedContextHandle,
  queryKey: string
): boolean {
  return (
    !ctx.transitioning &&
    tag !== null &&
    tag.epoch === ctx.scopeEpoch &&
    tag.spaceSeq === ctx.spaceSeq &&
    tag.queryKey === queryKey
  );
}

function projectScopedQueryResult<T>(
  snap: QuerySnapshot<T>,
  ctx: ScopedContextHandle,
  queryKey: string,
  initialData: T,
  clearOnError: boolean
): Pick<ScopedQueryResult<T>, 'data' | 'loaded' | 'error' | 'scopeStale'> {
  const loaded = matchesQueryContext(snap.loadedCtx, ctx, queryKey);
  const error = matchesQueryContext(snap.errorCtx, ctx, queryKey) ? snap.errorCtx!.message : null;
  return {
    data: loaded && (!clearOnError || !error) ? snap.data : initialData,
    loaded,
    error,
    scopeStale: ctx.transitioning,
  };
}

function clearScopedQueryError<T>(
  ctx: ScopedContextHandle,
  renderedSpaceSeq: number,
  queryKey: string,
  liveQueryKey: string,
  setSnap: React.Dispatch<React.SetStateAction<QuerySnapshot<T>>>
) {
  if (queryKey !== liveQueryKey || isScopedCallbackSuperseded(ctx, ctx.targetScopeEpoch, renderedSpaceSeq)) return;
  setSnap((p) =>
    p.errorCtx !== null &&
    p.errorCtx.epoch === ctx.targetScopeEpoch &&
    p.errorCtx.spaceSeq === renderedSpaceSeq &&
    p.errorCtx.queryKey === queryKey
      ? { ...p, errorCtx: null }
      : p
  );
}

/**
 * Minimal, reactive context-safe async query primitive unifying `useLatestRequest`
 * and monotonic `(activeSpace, scopeGen)` epochs. Automatically refetches on space,
 * scope, `queryKey`, or `refreshTick` transitions, masks stale rows on Frame 1, and
 * cancels in-flight attempts synchronously on deactivation or unmount.
 */
export function useScopedQuery<T>(opts: ScopedQueryOptions<T>): ScopedQueryResult<T> {
  const { active, scopeGen, refreshTick, initialData, clearOnError = false, queryKey = '' } = opts;
  const deps = opts.deps ?? [];
  const [snap, setSnap] = useState<QuerySnapshot<T>>({ data: initialData, loadedCtx: null, errorCtx: null });
  const inFlightTicketRef = useRef<number | null>(null);
  const req = useLatestRequest();
  const liveRef = useRef({ opts, active, queryKey });

  useLayoutEffect(() => {
    liveRef.current = { opts, active, queryKey };
    if (!active) {
      req.invalidate();
      inFlightTicketRef.current = null;
    }
  });

  const ctx = useScopedContext(
    scopeGen,
    () => {
      req.invalidate();
      inFlightTicketRef.current = null;
      setSnap({ data: liveRef.current.opts.initialData, loadedCtx: null, errorCtx: null });
      liveRef.current.opts.onScopeReset?.();
    },
    () => {
      req.invalidate();
      inFlightTicketRef.current = null;
    }
  );

  const renderedSpaceSeq = ctx.spaceSeq;
  const reload = useCallback(() => {
    if (
      !liveRef.current.active ||
      queryKey !== liveRef.current.queryKey ||
      getActiveSpaceSnapshot().seq !== renderedSpaceSeq ||
      isScopedCallbackSuperseded(ctx, ctx.targetScopeEpoch, renderedSpaceSeq)
    ) {
      return Promise.resolve();
    }
    return startScopedQueryAttempt({
      req, inFlightTicketRef, ctx, originEpoch: ctx.targetScopeEpoch, liveRef, clearOnError, setSnap,
    }).promise;
  }, [req, queryKey, ctx.targetScopeEpoch, renderedSpaceSeq, ctx.liveScopeEpochRef, ctx.liveSpaceSeqRef, ctx.lifecycleGenRef, ctx.mountedRef, clearOnError]);

  useEffect(() => {
    if (ctx.transitioning || !active) return;
    const { ticket } = startScopedQueryAttempt({
      req, inFlightTicketRef, ctx, originEpoch: ctx.scopeEpoch, liveRef, clearOnError, setSnap,
    });
    return () => {
      if (inFlightTicketRef.current === ticket) inFlightTicketRef.current = null;
      if (req.isCurrent(ticket)) req.invalidate();
    };
  }, [active, ctx.transitioning, ctx.scopeEpoch, ctx.spaceSeq, refreshTick, queryKey, req, ctx.liveScopeEpochRef, ctx.lifecycleGenRef, ctx.mountedRef, clearOnError, ...deps]);

  const dismissError = useCallback(
    () => clearScopedQueryError(ctx, renderedSpaceSeq, queryKey, liveRef.current.queryKey, setSnap),
    [queryKey, ctx.targetScopeEpoch, renderedSpaceSeq, ctx.liveScopeEpochRef, ctx.liveSpaceSeqRef, ctx.mountedRef]
  );
  const retry = useCallback(() => {
    if (!liveRef.current.active || !ctx.mountedRef.current || inFlightTicketRef.current !== null) return;
    void reload();
  }, [reload, ctx.mountedRef]);

  return { ...projectScopedQueryResult(snap, ctx, queryKey, initialData, clearOnError), dismissError, reload, retry };
}

export interface ScopedMutationRunOptions<T> {
  errorFallback: string;
  beforeRun?: () => void | Promise<void>;
  onSuccess?: (result: T) => void | Promise<void>;
}

interface MutationOrigin {
  epoch: number;
  spaceSeq: number;
  scopeFilterSeq: number;
  lifecycle: number;
}

function isMutationOriginLive(ctx: ScopedContextHandle, origin: MutationOrigin): boolean {
  return (
    ctx.mountedRef.current &&
    ctx.lifecycleGenRef.current === origin.lifecycle &&
    ctx.liveScopeEpochRef.current <= origin.epoch &&
    getActiveSpaceSnapshot().seq === origin.spaceSeq &&
    getActiveScopeFilterSeq() === origin.scopeFilterSeq
  );
}

async function executeScopedMutationOp<T>(
  op: () => Promise<T>,
  runOpts: ScopedMutationRunOptions<T>,
  isOwned: () => boolean,
  reportError: (msg: string | null) => void
): Promise<boolean> {
  try {
    const prep = runOpts.beforeRun?.();
    if (prep != null && typeof (prep as PromiseLike<void>).then === 'function') {
      await prep;
    }
    if (!isOwned()) return false;
    reportError(null);
    const res = await op();
    if (!isOwned()) return false;
    await runOpts.onSuccess?.(res);
    return isOwned();
  } catch (err) {
    if (isOwned()) reportError(formatApiError(err, runOpts.errorFallback));
    return false;
  }
}

function captureMutationOrigin(ctx: ScopedContextHandle): MutationOrigin {
  return {
    epoch: ctx.targetScopeEpoch,
    spaceSeq: getActiveSpaceSnapshot().seq,
    scopeFilterSeq: getActiveScopeFilterSeq(),
    lifecycle: ctx.lifecycleGenRef.current,
  };
}

/**
 * Single-flight monotonic context-safe async mutation guard. Preserves operations
 * launched for an incoming space/scope transition (including same-tick `setActiveSpace()`
 * + `run()` and child `useLayoutEffect`), revokes outgoing/unmounted ownership
 * synchronously, and catches both sync and async `beforeRun` failures inside `try/finally`.
 */
export function useScopedMutation(scopeGen: number, errorChannel: ScopedErrorChannel) {
  const [busyToken, setBusyToken] = useState<MutationToken | null>(null);
  const tokenRef = useRef<MutationToken | null>(null);
  const ctx = useScopedContext(
    scopeGen,
    (nextScopeEpoch, nextSpaceSeq) => {
      const cur = tokenRef.current;
      if (cur !== null && (cur.epoch < nextScopeEpoch || cur.spaceSeq < nextSpaceSeq)) {
        tokenRef.current = null;
        setBusyToken(null);
      }
    },
    () => {
      tokenRef.current = null;
      setBusyToken(null);
    }
  );
  const { bindOrigin } = errorChannel;
  const renderedSpaceSeq = ctx.spaceSeq;
  const run = useCallback(
    async <T,>(op: () => Promise<T>, runOpts: ScopedMutationRunOptions<T>): Promise<boolean> => {
      const origin = captureMutationOrigin(ctx);
      if (isScopedCallbackSuperseded(ctx, origin.epoch, renderedSpaceSeq)) return false;
      const existing = tokenRef.current;
      if (existing !== null && existing.epoch === origin.epoch && existing.spaceSeq === origin.spaceSeq) return false;
      const token: MutationToken = { epoch: origin.epoch, spaceSeq: origin.spaceSeq };
      const reportError = bindOrigin();
      const isOwned = () => tokenRef.current === token && isMutationOriginLive(ctx, origin);
      tokenRef.current = token;
      setBusyToken(token);
      try {
        return await executeScopedMutationOp(op, runOpts, isOwned, reportError);
      } finally {
        if (tokenRef.current === token) {
          tokenRef.current = null;
          setBusyToken(null);
        }
      }
    },
    [ctx.targetScopeEpoch, renderedSpaceSeq, ctx.liveScopeEpochRef, ctx.liveSpaceSeqRef, ctx.lifecycleGenRef, ctx.mountedRef, bindOrigin]
  );
  const activeBusy = !ctx.transitioning && busyToken !== null && busyToken.epoch === ctx.scopeEpoch && busyToken.spaceSeq === ctx.spaceSeq;
  return { busy: activeBusy, run };
}

function collectActiveBusyIds(
  map: Map<string, MutationToken>,
  epoch: number,
  spaceSeq: number
): Set<string> {
  const next = new Set<string>();
  for (const [k, tok] of map.entries()) {
    if (tok.epoch === epoch && tok.spaceSeq === spaceSeq) next.add(k);
  }
  return next;
}

/**
 * Per-entity keyed monotonic context-safe async mutation guard. Masks `busyIds` by
 * monotonic `(scopeEpoch, spaceSeq)` on render, preserves incoming-context operations,
 * and revokes outgoing/unmounted tokens synchronously (including StrictMode replay).
 */
export function useScopedKeyedMutation(scopeGen: number, errorChannel: ScopedErrorChannel) {
  const [busyState, setBusyState] = useState<{ epoch: number; spaceSeq: number; ids: Set<string> }>(() => ({
    epoch: 0,
    spaceSeq: getActiveSpaceSnapshot().seq,
    ids: EMPTY_BUSY_IDS,
  }));
  const busyMapRef = useRef<Map<string, MutationToken>>(new Map());
  const syncBusy = useCallback(
    (ep: number, spSeq: number) =>
      setBusyState({ epoch: ep, spaceSeq: spSeq, ids: collectActiveBusyIds(busyMapRef.current, ep, spSeq) }),
    []
  );
  const ctx = useScopedContext(
    scopeGen,
    (nextScopeEpoch, nextSpaceSeq) => {
      for (const [k, tok] of busyMapRef.current.entries()) {
        if (tok.epoch < nextScopeEpoch || tok.spaceSeq < nextSpaceSeq) busyMapRef.current.delete(k);
      }
      syncBusy(nextScopeEpoch, nextSpaceSeq);
    },
    () => {
      busyMapRef.current.clear();
      setBusyState({ epoch: -1, spaceSeq: -1, ids: EMPTY_BUSY_IDS });
    }
  );
  const { bindOrigin } = errorChannel;
  const renderedSpaceSeq = ctx.spaceSeq;
  const run = useCallback(
    async <T,>(id: string, op: () => Promise<T>, runOpts: ScopedMutationRunOptions<T>): Promise<boolean> => {
      const origin = captureMutationOrigin(ctx);
      if (isScopedCallbackSuperseded(ctx, origin.epoch, renderedSpaceSeq)) return false;
      const existing = busyMapRef.current.get(id);
      if (existing !== undefined && existing.epoch === origin.epoch && existing.spaceSeq === origin.spaceSeq) return false;
      const token: MutationToken = { epoch: origin.epoch, spaceSeq: origin.spaceSeq };
      const reportError = bindOrigin();
      const isOwned = () => busyMapRef.current.get(id) === token && isMutationOriginLive(ctx, origin);
      busyMapRef.current.set(id, token);
      syncBusy(origin.epoch, origin.spaceSeq);
      try {
        return await executeScopedMutationOp(op, runOpts, isOwned, reportError);
      } finally {
        if (busyMapRef.current.get(id) === token) {
          busyMapRef.current.delete(id);
          if (ctx.mountedRef.current && ctx.lifecycleGenRef.current === origin.lifecycle) {
            syncBusy(Math.max(ctx.liveScopeEpochRef.current, origin.epoch), getActiveSpaceSnapshot().seq);
          }
        }
      }
    },
    [ctx.targetScopeEpoch, renderedSpaceSeq, ctx.liveScopeEpochRef, ctx.liveSpaceSeqRef, ctx.lifecycleGenRef, ctx.mountedRef, bindOrigin, syncBusy]
  );
  const visibleIds = !ctx.transitioning && busyState.epoch === ctx.scopeEpoch && busyState.spaceSeq === ctx.spaceSeq ? busyState.ids : EMPTY_BUSY_IDS;
  return { busyIds: visibleIds, run };
}
