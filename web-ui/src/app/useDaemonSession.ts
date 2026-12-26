import { useEffect, useRef, useState, type MutableRefObject } from 'react';
import { api, ApiError, bootstrapAuthFromUrl, exchangeToken, subscribeEvents } from '../lib/api';
import { CLI_BIN, HOME_DIR_NAME } from '../branding';
import type { ScopeSummary, SpaceSummary, StatusResponse } from '../types';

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
  loadSeqRef: MutableRefObject<number>;
  setStatus: (s: StatusResponse) => void;
  setSpaces: (spaces: SpaceSummary[]) => void;
  setScopes: (scopes: ScopeSummary[]) => void;
  setAuthState: (state: AuthState) => void;
  setAuthErr: (err: string | null) => void;
  setConnErr: (err: string | null) => void;
  setSseConnected: (ok: boolean) => void;
}

async function fetchOptionalMetadata(
  isStale: () => boolean,
  setSpaces: (spaces: SpaceSummary[]) => void,
  setScopes: (scopes: ScopeSummary[]) => void
) {
  try {
    const spRes = await api.listSpaces();
    if (isStale()) return;
    setSpaces(spRes.spaces);
  } catch {
    // Optional endpoint fallback in older mocks
  }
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
  try {
    const s = await api.status();
    if (isStale()) return;
    ctx.setStatus(s);
    ctx.setAuthErr(null);
    ctx.setConnErr(null);
    ctx.connErrRef.current = null;
    ctx.setAuthState('ready');
    ctx.authStateRef.current = 'ready';
    await fetchOptionalMetadata(isStale, ctx.setSpaces, ctx.setScopes);
  } catch (e) {
    if (isStale()) return;
    if (e instanceof ApiError && e.status === 404 && currentSp !== 'default') {
      ctx.deps.resetToDefaultSpace();
      await executeLoadStatus(ctx, 'default');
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

function useBootstrapAuthEffect(
  syncCurrentHistoryUrl: () => void,
  loadStatus: (spaceOverride?: string, lockAuthErr?: string | null) => Promise<void>
) {
  useEffect(() => {
    void (async () => {
      const hadPairParam = new URLSearchParams(window.location.search).has('pair');
      const bootstrapped = await bootstrapAuthFromUrl();
      const pairErr =
        hadPairParam && !bootstrapped
          ? `Pairing link expired or already used. Run \`${CLI_BIN} remote pair\` on your host for a fresh QR code.`
          : null;
      syncCurrentHistoryUrl();
      await loadStatus(undefined, pairErr);
    })();
  }, []);
}

function useSseSubscription(
  authState: AuthState,
  activeSpace: string,
  connErrRef: MutableRefObject<string | null>,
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
      () => {
        bumpRef.current();
        void reloadRef.current();
      },
      (ok) => {
        setSseConnected(ok);
        if (!ok) {
          wasDisconnected = true;
        } else if (wasDisconnected || connErrRef.current) {
          wasDisconnected = false;
          bumpRef.current();
          void reloadRef.current();
        }
      }
    );
    return unsub;
  }, [authState, activeSpace, connErrRef, setSseConnected]);
}

export function useDaemonSession(deps: DaemonSessionDeps) {
  const [authState, setAuthState] = useState<AuthState>('booting');
  const [tokenInput, setTokenInput] = useState('');
  const [authErr, setAuthErr] = useState<string | null>(null);
  const [connErr, setConnErr] = useState<string | null>(null);
  const [status, setStatus] = useState<StatusResponse | null>(null);
  const [spaces, setSpaces] = useState<SpaceSummary[]>([]);
  const [scopes, setScopes] = useState<ScopeSummary[]>([]);
  const [sseConnected, setSseConnected] = useState(false);

  const authStateRef = useRef(authState);
  const connErrRef = useRef(connErr);
  const loadSeqRef = useRef(0);
  authStateRef.current = authState;
  connErrRef.current = connErr;

  const loadStatus = (spaceOverride?: string, lockAuthErr?: string | null) =>
    executeLoadStatus(
      {
        deps,
        authStateRef,
        connErrRef,
        loadSeqRef,
        setStatus,
        setSpaces,
        setScopes,
        setAuthState,
        setAuthErr,
        setConnErr,
        setSseConnected,
      },
      spaceOverride,
      lockAuthErr
    );

  useBootstrapAuthEffect(deps.syncCurrentHistoryUrl, loadStatus);
  useSseSubscription(authState, deps.activeSpace, connErrRef, setSseConnected, deps.bumpRefresh, () =>
    loadStatus()
  );

  const handleUnlock = async () => {
    setAuthErr(null);
    const ok = await exchangeToken(tokenInput);
    if (!ok) {
      setAuthErr(
        `Invalid token. Copy the token from ~/${HOME_DIR_NAME}/run/auth.token or run \`${CLI_BIN} ui\`.`
      );
      return;
    }
    setTokenInput('');
    await loadStatus();
  };

  return {
    authState,
    tokenInput,
    setTokenInput,
    authErr,
    connErr,
    status,
    spaces,
    scopes,
    sseConnected,
    loadStatus,
    handleUnlock,
  };
}
