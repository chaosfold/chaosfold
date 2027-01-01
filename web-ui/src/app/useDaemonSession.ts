import { useEffect, useRef, useState, type MutableRefObject } from 'react';
import {
  api,
  ApiError,
  bootstrapAuthFromUrl,
  exchangeToken,
  extractUpgradeRequiredError,
  getLastUrlBootstrapOutcome,
  subscribeEvents,
} from '../lib/api';
import { CLI_BIN, HOME_DIR_NAME } from '../branding';
import type { ScopeSummary, SpaceSummary, StatusResponse, UpgradeRequiredInfo } from '../types';

export type AuthState = 'booting' | 'ready' | 'locked' | 'offline';

interface DaemonSessionDeps {
  activeSpace: string;
  spaceRef: MutableRefObject<string>;
  syncCurrentHistoryUrl: () => void;
  resetToDefaultSpace: () => void;
  bumpRefresh: () => void;
}

interface StatusLoaderContext {
  deps: DaemonSessionDeps;
  authStateRef: MutableRefObject<AuthState>;
  connErrRef: MutableRefObject<string | null>;
  sseConnectedRef: MutableRefObject<boolean>;
  needsCatchupRef: MutableRefObject<boolean>;
  loadSeqRef: MutableRefObject<number>;
  statusRevRef: MutableRefObject<number>;
  setStatus: (s: StatusResponse | null) => void;
  setLocalUpgradeRequired: (info: UpgradeRequiredInfo | null) => void;
  setSpaces: (spaces: SpaceSummary[]) => void;
  setScopes: (scopes: ScopeSummary[]) => void;
  setAuthState: (state: AuthState) => void;
  setAuthErr: (err: string | null) => void;
  setConnErr: (err: string | null) => void;
  setSseConnected: (ok: boolean) => void;
  bumpSseEpoch: () => void;
}

function stripAuthParamsIfPresent(ctx: StatusLoaderContext) {
  const curParams = new URLSearchParams(window.location.search);
  if (curParams.has('pair') || curParams.has('token')) {
    ctx.deps.syncCurrentHistoryUrl();
  }
}

async function fetchSpacesOnly(
  isStale: () => boolean,
  setSpaces: (spaces: SpaceSummary[]) => void
) {
  try {
    const spRes = await api.listSpaces();
    if (isStale()) return;
    setSpaces(spRes.spaces);
  } catch {
    // Optional endpoint fallback in older mocks
  }
}

async function fetchOptionalMetadata(
  isStale: () => boolean,
  setSpaces: (spaces: SpaceSummary[]) => void,
  setScopes: (scopes: ScopeSummary[]) => void
) {
  await fetchSpacesOnly(isStale, setSpaces);
  if (isStale()) return;
  try {
    const sc = await api.listScopes();
    if (isStale()) return;
    setScopes(sc.scopes);
  } catch {
    // Optional endpoint fallback in older mocks
  }
}

async function executeLoadStatus(
  ctx: StatusLoaderContext,
  spaceOverride?: string,
  lockAuthErr?: string | null
): Promise<void> {
  const seq = ++ctx.loadSeqRef.current;
  const isStale = () => ctx.loadSeqRef.current !== seq;
  const currentSp = spaceOverride ?? ctx.deps.spaceRef.current;
  const hadConnErr = ctx.connErrRef.current !== null;
  try {
    const s = await api.status();
    if (isStale()) return;
    if (typeof s?.status_revision === 'number') {
      ctx.statusRevRef.current = s.status_revision;
    }
    ctx.setStatus(s);
    ctx.setLocalUpgradeRequired(null);
    ctx.setAuthErr(null);
    ctx.setConnErr(null);
    ctx.connErrRef.current = null;
    stripAuthParamsIfPresent(ctx);
    const wasReady = ctx.authStateRef.current === 'ready';
    ctx.setAuthState('ready');
    ctx.authStateRef.current = 'ready';
    if (wasReady && hadConnErr && !ctx.sseConnectedRef.current) {
      ctx.bumpSseEpoch();
    }
    await fetchOptionalMetadata(isStale, ctx.setSpaces, ctx.setScopes);
  } catch (e) {
    if (isStale()) return;
    if (e instanceof ApiError && e.status === 404 && currentSp !== 'default') {
      ctx.deps.resetToDefaultSpace();
      await executeLoadStatus(ctx, 'default');
      return;
    }
    const upgradeErr = extractUpgradeRequiredError(e);
    if (upgradeErr) {
      ctx.setLocalUpgradeRequired(upgradeErr);
      ctx.setConnErr(null);
      ctx.connErrRef.current = null;
      ctx.setAuthErr(null);
      stripAuthParamsIfPresent(ctx);
      ctx.setAuthState('ready');
      ctx.authStateRef.current = 'ready';
      await fetchSpacesOnly(isStale, ctx.setSpaces);
      return;
    }
    if (e instanceof ApiError && e.status === 401) {
      ctx.setConnErr(null);
      ctx.connErrRef.current = null;
      ctx.setAuthErr(lockAuthErr ?? null);
      ctx.setAuthState('locked');
      ctx.authStateRef.current = 'locked';
    } else {
      const msg = e instanceof Error ? e.message : 'Cannot reach local daemon';
      if (ctx.authStateRef.current === 'ready') {
        ctx.needsCatchupRef.current = true;
        ctx.setConnErr(msg);
        ctx.connErrRef.current = msg;
        ctx.setSseConnected(false);
      } else {
        ctx.setAuthErr(msg);
        ctx.setAuthState('offline');
        ctx.authStateRef.current = 'offline';
      }
    }
  }
}

async function retryPendingUrlBootstrapOnLocked(
  ctx: StatusLoaderContext,
  hadPairParam: boolean,
  pairExpiredMsg: string
): Promise<void> {
  let retriedOk = false;
  try {
    retriedOk = await bootstrapAuthFromUrl();
  } catch (e) {
    const msg = e instanceof Error ? e.message : 'Cannot reach local daemon';
    ctx.setAuthErr(msg);
    ctx.setAuthState('offline');
    ctx.authStateRef.current = 'offline';
    return;
  }
  const retryOutcome = getLastUrlBootstrapOutcome();
  if (retriedOk) {
    ctx.deps.syncCurrentHistoryUrl();
    await executeLoadStatus(ctx);
    return;
  }
  const stillPending =
    new URLSearchParams(window.location.search).has('pair') ||
    new URLSearchParams(window.location.search).has('token');
  if (retryOutcome === 'offline' || stillPending) {
    ctx.setAuthErr('Cannot reach local daemon');
    ctx.setAuthState('offline');
    ctx.authStateRef.current = 'offline';
    return;
  }
  ctx.deps.syncCurrentHistoryUrl();
  if (hadPairParam) ctx.setAuthErr(pairExpiredMsg);
}

async function executeBootstrapAndLoad(
  ctx: StatusLoaderContext
): Promise<void> {
  const hadPairParam = new URLSearchParams(window.location.search).has('pair');
  const pairExpiredMsg = `Pairing link expired or already used. Run \`${CLI_BIN} remote pair\` on your host for a fresh QR code.`;
  let bootstrapped = false;
  try {
    bootstrapped = await bootstrapAuthFromUrl();
  } catch (e) {
    const msg = e instanceof Error ? e.message : 'Cannot reach local daemon';
    ctx.setAuthErr(msg);
    ctx.setAuthState('offline');
    ctx.authStateRef.current = 'offline';
    return;
  }
  const bootstrapOutcome = getLastUrlBootstrapOutcome();
  const remaining = new URLSearchParams(window.location.search);
  const pendingUrlAuth = remaining.has('pair') || remaining.has('token');
  if (!pendingUrlAuth) {
    ctx.deps.syncCurrentHistoryUrl();
  }
  const pairErr =
    hadPairParam && !bootstrapped && bootstrapOutcome !== 'offline' ? pairExpiredMsg : null;
  await executeLoadStatus(ctx, undefined, pairErr);
  if (ctx.authStateRef.current === 'ready' && pendingUrlAuth) {
    ctx.deps.syncCurrentHistoryUrl();
  } else if (
    ctx.authStateRef.current === 'locked' &&
    pendingUrlAuth &&
    bootstrapOutcome === 'offline'
  ) {
    await retryPendingUrlBootstrapOnLocked(ctx, hadPairParam, pairExpiredMsg);
  }
}

function useBootstrapAuthEffect(runBootstrap: () => Promise<void>) {
  const runRef = useRef(runBootstrap);
  runRef.current = runBootstrap;
  useEffect(() => {
    void runRef.current();
  }, []);
}

function useSseSubscription(
  authState: AuthState,
  activeSpace: string,
  sseEpoch: number,
  connErrRef: MutableRefObject<string | null>,
  needsCatchupRef: MutableRefObject<boolean>,
  statusRevRef: MutableRefObject<number>,
  setSseConnected: (ok: boolean) => void,
  bumpRefresh: () => void,
  reloadStatus: () => Promise<void>
) {
  const reloadRef = useRef(reloadStatus);
  const bumpRef = useRef(bumpRefresh);
  reloadRef.current = reloadStatus;
  bumpRef.current = bumpRefresh;

  useEffect(() => {
    if (authState !== 'ready') return;
    let wasDisconnected = false;
    const unsub = subscribeEvents(
      (ev) => {
        if (ev.event_type === 'system_status_changed') {
          const parsedRev =
            typeof ev.revision === 'string' && ev.revision.trim()
              ? Number(ev.revision)
              : Number.NaN;
          if (
            Number.isFinite(parsedRev) &&
            statusRevRef.current > 0 &&
            parsedRev <= statusRevRef.current
          ) {
            return;
          }
          void reloadRef.current();
          return;
        }
        bumpRef.current();
        void reloadRef.current();
      },
      (ok) => {
        setSseConnected(ok);
        if (!ok) {
          wasDisconnected = true;
          needsCatchupRef.current = true;
          statusRevRef.current = 0;
        } else if (wasDisconnected || needsCatchupRef.current || connErrRef.current) {
          wasDisconnected = false;
          needsCatchupRef.current = false;
          bumpRef.current();
          void reloadRef.current();
        }
      }
    );
    return unsub;
  }, [authState, activeSpace, sseEpoch, connErrRef, needsCatchupRef, statusRevRef, setSseConnected]);
}

async function unlockWithToken(
  tokenInput: string,
  unlockBusyRef: MutableRefObject<boolean>,
  setUnlocking: (busy: boolean) => void,
  setAuthErr: (err: string | null) => void,
  setTokenInput: (v: string) => void,
  loadStatus: () => Promise<void>
): Promise<void> {
  if (unlockBusyRef.current) return;
  unlockBusyRef.current = true;
  setUnlocking(true);
  try {
    setAuthErr(null);
    const ok = await exchangeToken(tokenInput);
    if (!ok) {
      if (getLastUrlBootstrapOutcome() === 'offline') {
        setAuthErr('Cannot reach local daemon. Check that the daemon is running and retry.');
      } else {
        setAuthErr(
          `Invalid token. Copy the token from ~/${HOME_DIR_NAME}/run/auth.token or run \`${CLI_BIN} ui\`.`
        );
      }
      return;
    }
    setTokenInput('');
    await loadStatus();
  } finally {
    unlockBusyRef.current = false;
    setUnlocking(false);
  }
}

async function retryConnectionWithUrlCheck(
  ctx: StatusLoaderContext,
  loadStatus: () => Promise<void>
): Promise<void> {
  const params = new URLSearchParams(window.location.search);
  if (params.has('pair') || params.has('token')) {
    await executeBootstrapAndLoad(ctx);
    return;
  }
  await loadStatus();
}

export function useDaemonSession(deps: DaemonSessionDeps) {
  const [authState, setAuthState] = useState<AuthState>('booting');
  const [tokenInput, setTokenInput] = useState('');
  const [unlocking, setUnlocking] = useState(false);
  const [authErr, setAuthErr] = useState<string | null>(null);
  const [connErr, setConnErr] = useState<string | null>(null);
  const [status, setStatus] = useState<StatusResponse | null>(null);
  const [localUpgradeRequired, setLocalUpgradeRequired] = useState<UpgradeRequiredInfo | null>(null);
  const [spaces, setSpaces] = useState<SpaceSummary[]>([]);
  const [scopes, setScopes] = useState<ScopeSummary[]>([]);
  const [sseConnected, setSseConnected] = useState(false);
  const [sseEpoch, setSseEpoch] = useState(0);

  const authStateRef = useRef(authState);
  const connErrRef = useRef(connErr);
  const sseConnectedRef = useRef(sseConnected);
  const needsCatchupRef = useRef(false);
  const loadSeqRef = useRef(0);
  const statusRevRef = useRef(0);
  const unlockBusyRef = useRef(false);
  authStateRef.current = authState;
  connErrRef.current = connErr;
  sseConnectedRef.current = sseConnected;

  const bumpSseEpoch = () => setSseEpoch((n) => n + 1);

  const prepareSpaceSwitch = () => {
    needsCatchupRef.current = false;
    setStatus(null);
    setLocalUpgradeRequired(null);
    setScopes([]);
    setConnErr(null);
    connErrRef.current = null;
  };

  const buildStatusCtx = (): StatusLoaderContext => ({
    deps, authStateRef, connErrRef, sseConnectedRef, needsCatchupRef, loadSeqRef, statusRevRef,
    setStatus, setLocalUpgradeRequired, setSpaces, setScopes,
    setAuthState, setAuthErr, setConnErr, setSseConnected, bumpSseEpoch,
  });

  const loadStatus = (spaceOverride?: string, lockAuthErr?: string | null) =>
    executeLoadStatus(buildStatusCtx(), spaceOverride, lockAuthErr);

  const retryLiveConnection = async () => {
    if (!sseConnectedRef.current || connErrRef.current !== null) needsCatchupRef.current = true;
    bumpSseEpoch();
    await loadStatus();
  };

  const retryConnection = () => retryConnectionWithUrlCheck(buildStatusCtx(), () => loadStatus());

  useBootstrapAuthEffect(() => executeBootstrapAndLoad(buildStatusCtx()));
  useSseSubscription(
    authState, deps.activeSpace, sseEpoch, connErrRef, needsCatchupRef, statusRevRef,
    setSseConnected, deps.bumpRefresh, () => loadStatus()
  );

  const handleUnlock = () =>
    unlockWithToken(tokenInput, unlockBusyRef, setUnlocking, setAuthErr, setTokenInput, loadStatus);

  return {
    authState, tokenInput, setTokenInput, unlocking, authErr, connErr, status, localUpgradeRequired,
    spaces, scopes, sseConnected, loadStatus, prepareSpaceSwitch, retryLiveConnection,
    retryConnection, handleUnlock,
  };
}
