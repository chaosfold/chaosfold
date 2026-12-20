import { useCallback, useEffect, useRef, useState } from 'react';
import {
  BarChart3,
  Brain,
  CalendarDays,
  Database,
  FolderKanban,
  Inbox,
  LayoutDashboard,
  Moon,
  Package,
  Search,
  ShieldCheck,
  Sun,
  WifiOff,
} from 'lucide-react';
import {
  api,
  ApiError,
  bootstrapAuthFromUrl,
  exchangeToken,
  setActiveScopeFilter,
  setActiveSpace,
  subscribeEvents,
} from './lib/api';
import { APP_NAME, CLI_BIN, HOME_DIR_NAME, STORAGE_KEYS } from './branding';
import type { ScopeSummary, SpaceSummary, StatusResponse } from './types';
import { NowDashboard } from './components/NowDashboard';
import { DailyView } from './components/DailyView';
import { WorkstreamsView } from './components/WorkstreamsView';
import { DynamicView } from './components/DynamicView';
import { MemoryStudioView, type MemoryStudioMode } from './components/MemoryStudioView';
import { SkillsView } from './components/SkillsView';
import { InboxEvalsView } from './components/InboxEvalsView';
import { AssetsSqlView } from './components/AssetsSqlView';
import { MemoryInspector } from './components/MemoryInspector';
import { SystemStatusModal } from './components/SystemStatusModal';
import { ChaosfoldMark } from './components/ChaosfoldMark';

type TabId = 'now' | 'daily' | 'workstreams' | 'views' | 'memory' | 'skills' | 'inbox' | 'assets';

interface NavEntry {
  tab: TabId;
  wsSlug: string | null;
  wsMode: 'overview' | 'dag' | 'canvas' | 'refs' | 'assets' | 'views';
  wsStatus: 'active' | 'done' | 'all';
  viewUri: string | null;
  memoryMode: MemoryStudioMode;
  memoryQuery: string;
  skillSlug: string | null;
  skillFile: string | null;
  assetId: string | null;
  inspectorKey: string | null;
  dailyDate: string | null;
}

const INITIAL_NAV: NavEntry = {
  tab: 'now',
  wsSlug: null,
  wsMode: 'overview',
  wsStatus: 'active',
  viewUri: null,
  memoryMode: 'map',
  memoryQuery: '',
  skillSlug: null,
  skillFile: null,
  assetId: null,
  inspectorKey: null,
  dailyDate: null,
};

const VALID_TABS = new Set<TabId>([
  'now',
  'daily',
  'workstreams',
  'views',
  'memory',
  'skills',
  'inbox',
  'assets',
]);
const VALID_WS_MODES = new Set<NavEntry['wsMode']>([
  'overview',
  'dag',
  'canvas',
  'refs',
  'assets',
  'views',
]);
const VALID_WS_STATUSES = new Set<NavEntry['wsStatus']>(['active', 'done', 'all']);
const VALID_MEM_MODES = new Set<NavEntry['memoryMode']>(['navigate', 'map', 'recent', 'locate']);

function parseRouteFromSearch(search: string): NavEntry {
  const params = new URLSearchParams(search);
  const rawTab = params.get('tab') as TabId | null;
  const rawWsMode = params.get('wsMode') as NavEntry['wsMode'] | null;
  const rawWsStatus = params.get('wsStatus') as NavEntry['wsStatus'] | null;
  const rawMemMode = params.get('memMode') as NavEntry['memoryMode'] | null;
  return {
    tab: rawTab && VALID_TABS.has(rawTab) ? rawTab : 'now',
    wsSlug: params.get('ws')?.trim() || null,
    wsMode: rawWsMode && VALID_WS_MODES.has(rawWsMode) ? rawWsMode : 'overview',
    wsStatus: rawWsStatus && VALID_WS_STATUSES.has(rawWsStatus) ? rawWsStatus : 'active',
    viewUri: params.get('view')?.trim() || null,
    memoryMode: rawMemMode && VALID_MEM_MODES.has(rawMemMode) ? rawMemMode : 'map',
    memoryQuery: params.get('q')?.trim() || '',
    skillSlug: params.get('skill')?.trim() || null,
    skillFile: params.get('file')?.trim() || null,
    assetId: params.get('asset')?.trim() || null,
    inspectorKey: params.get('inspect')?.trim() || null,
    dailyDate: params.get('date')?.trim() || null,
  };
}

function readInitialSpace(search: string): string {
  const fromUrl = new URLSearchParams(search).get('space')?.trim();
  if (fromUrl) return fromUrl;
  return localStorage.getItem(STORAGE_KEYS.space)?.trim() || 'default';
}

function readInitialScope(search: string): string {
  return new URLSearchParams(search).get('scope')?.trim() || 'all';
}

function buildRouteUrl(entry: NavEntry, space: string, scope: string): string {
  const params = new URLSearchParams();
  if (space !== 'default') {
    params.set('space', space);
  }
  if (scope !== 'all') {
    params.set('scope', scope);
  }
  if (entry.tab !== 'now') {
    params.set('tab', entry.tab);
  }
  if (entry.tab === 'workstreams') {
    if (entry.wsSlug) params.set('ws', entry.wsSlug);
    if (entry.wsMode !== 'overview') params.set('wsMode', entry.wsMode);
    if (entry.wsStatus !== 'active') params.set('wsStatus', entry.wsStatus);
  }
  if (entry.tab === 'views' && entry.viewUri) {
    params.set('view', entry.viewUri);
  }
  if (entry.tab === 'daily' && entry.dailyDate) {
    params.set('date', entry.dailyDate);
  }
  if (entry.tab === 'memory') {
    if (entry.memoryMode !== 'map') params.set('memMode', entry.memoryMode);
    if (entry.memoryQuery) params.set('q', entry.memoryQuery);
  }
  if (entry.tab === 'skills' && entry.skillSlug) {
    params.set('skill', entry.skillSlug);
    if (entry.skillFile && entry.skillFile !== 'SKILL.md') {
      params.set('file', entry.skillFile);
    }
  }
  if (entry.tab === 'assets' && entry.assetId) {
    params.set('asset', entry.assetId);
  }
  if (entry.inspectorKey) {
    params.set('inspect', entry.inspectorKey);
  }
  const qs = params.toString();
  return window.location.pathname + (qs ? `?${qs}` : '') + window.location.hash;
}

export function App() {
  const [authState, setAuthState] = useState<'booting' | 'ready' | 'locked' | 'offline'>('booting');
  const [tokenInput, setTokenInput] = useState('');
  const [authErr, setAuthErr] = useState<string | null>(null);
  const [connErr, setConnErr] = useState<string | null>(null);

  const [route, setRoute] = useState<NavEntry>(() =>
    parseRouteFromSearch(window.location.search)
  );
  const [navDepth, setNavDepth] = useState<number>(() =>
    typeof window.history.state?.navDepth === 'number' ? window.history.state.navDepth : 0
  );
  const tab = route.tab;

  const [status, setStatus] = useState<StatusResponse | null>(null);
  const [spaces, setSpaces] = useState<SpaceSummary[]>([]);
  const [activeSpace, setActiveSpaceState] = useState<string>(() => {
    const initial = readInitialSpace(window.location.search);
    setActiveSpace(initial);
    return initial;
  });
  const [scopes, setScopes] = useState<ScopeSummary[]>([]);
  const [activeScope, setActiveScope] = useState<string>(() => {
    const initial = readInitialScope(window.location.search);
    setActiveScopeFilter(initial);
    return initial;
  });
  const [sseConnected, setSseConnected] = useState(false);
  const [refreshTick, setRefreshTick] = useState(0);

  const authStateRef = useRef(authState);
  const connErrRef = useRef(connErr);
  const routeRef = useRef(route);
  const depthRef = useRef(navDepth);
  const spaceRef = useRef(activeSpace);
  const scopeRef = useRef(activeScope);
  authStateRef.current = authState;
  connErrRef.current = connErr;
  routeRef.current = route;
  depthRef.current = navDepth;
  spaceRef.current = activeSpace;
  scopeRef.current = activeScope;

  const [dark, setDark] = useState<boolean>(() => {
    const saved = localStorage.getItem(STORAGE_KEYS.theme);
    return saved !== 'light';
  });

  const [systemOpen, setSystemOpen] = useState(false);
  const [globalSearch, setGlobalSearch] = useState('');

  const pushNav = useCallback((patch: Partial<NavEntry>) => {
    const cur = routeRef.current;
    const next: NavEntry = { ...cur, ...patch };
    if (JSON.stringify(cur) === JSON.stringify(next)) {
      return;
    }
    const nextDepth = depthRef.current + 1;
    routeRef.current = next;
    depthRef.current = nextDepth;
    window.history.pushState(
      { navDepth: nextDepth },
      '',
      buildRouteUrl(next, spaceRef.current, scopeRef.current)
    );
    setRoute(next);
    setNavDepth(nextDepth);
  }, []);

  const replaceNav = useCallback((patch: Partial<NavEntry>) => {
    const cur = routeRef.current;
    const next: NavEntry = { ...cur, ...patch };
    if (JSON.stringify(cur) === JSON.stringify(next)) {
      return;
    }
    routeRef.current = next;
    window.history.replaceState(
      { navDepth: depthRef.current },
      '',
      buildRouteUrl(next, spaceRef.current, scopeRef.current)
    );
    setRoute(next);
  }, []);

  useEffect(() => {
    const onPopState = (ev: PopStateEvent) => {
      const search = window.location.search;
      const nextRoute = parseRouteFromSearch(search);
      const nextDepth = typeof ev.state?.navDepth === 'number' ? ev.state.navDepth : 0;
      routeRef.current = nextRoute;
      depthRef.current = nextDepth;
      setRoute(nextRoute);
      setNavDepth(nextDepth);

      const nextSp = readInitialSpace(search);
      const nextSc = readInitialScope(search);
      if (nextSp !== spaceRef.current || nextSc !== scopeRef.current) {
        spaceRef.current = nextSp;
        scopeRef.current = nextSc;
        setActiveSpace(nextSp);
        setActiveSpaceState(nextSp);
        localStorage.setItem(STORAGE_KEYS.space, nextSp);
        setActiveScope(nextSc);
        setActiveScopeFilter(nextSc);
        setRefreshTick((t) => t + 1);
      }
    };
    window.addEventListener('popstate', onPopState);
    return () => window.removeEventListener('popstate', onPopState);
  }, []);

  useEffect(() => {
    document.documentElement.classList.toggle('dark', dark);
    localStorage.setItem(STORAGE_KEYS.theme, dark ? 'dark' : 'light');
  }, [dark]);

  const loadStatus = async (spaceOverride?: string, lockAuthErr?: string | null) => {
    const currentSp = spaceOverride ?? spaceRef.current;
    try {
      const s = await api.status();
      setStatus(s);
      setAuthErr(null);
      setConnErr(null);
      connErrRef.current = null;
      setAuthState('ready');
      authStateRef.current = 'ready';
      try {
        const spRes = await api.listSpaces();
        setSpaces(spRes.spaces);
      } catch {
        // Optional endpoint fallback in older mocks
      }
      try {
        const sc = await api.listScopes();
        setScopes(sc.scopes);
      } catch {
        // Optional endpoint fallback in older mocks
      }
    } catch (e) {
      if (e instanceof ApiError && e.status === 404 && currentSp !== 'default') {
        spaceRef.current = 'default';
        setActiveSpace('default');
        setActiveSpaceState('default');
        localStorage.setItem(STORAGE_KEYS.space, 'default');
        window.history.replaceState(
          { navDepth: depthRef.current },
          '',
          buildRouteUrl(routeRef.current, 'default', scopeRef.current)
        );
        await loadStatus('default');
        return;
      }
      if (e instanceof ApiError && e.status === 401) {
        setConnErr(null);
        connErrRef.current = null;
        setAuthErr(lockAuthErr ?? null);
        setAuthState('locked');
        authStateRef.current = 'locked';
      } else {
        const msg = e instanceof Error ? e.message : 'Cannot reach local daemon';
        if (authStateRef.current === 'ready') {
          setConnErr(msg);
          connErrRef.current = msg;
          setSseConnected(false);
        } else {
          setAuthErr(msg);
          setAuthState('offline');
          authStateRef.current = 'offline';
        }
      }
    }
  };

  useEffect(() => {
    void (async () => {
      const hadPairParam = new URLSearchParams(window.location.search).has('pair');
      const bootstrapped = await bootstrapAuthFromUrl();
      const pairErr =
        hadPairParam && !bootstrapped
          ? `Pairing link expired or already used. Run \`${CLI_BIN} remote pair\` on your host for a fresh QR code.`
          : null;
      window.history.replaceState(
        { navDepth: depthRef.current },
        '',
        buildRouteUrl(routeRef.current, spaceRef.current, scopeRef.current)
      );
      await loadStatus(undefined, pairErr);
    })();
  }, []);

  useEffect(() => {
    if (authState !== 'ready') return;
    let wasDisconnected = false;
    const unsub = subscribeEvents(
      () => {
        setRefreshTick((t) => t + 1);
        void loadStatus();
      },
      (ok) => {
        setSseConnected(ok);
        if (!ok) {
          wasDisconnected = true;
        } else if (wasDisconnected || connErrRef.current) {
          wasDisconnected = false;
          setRefreshTick((t) => t + 1);
          void loadStatus();
        }
      }
    );
    return unsub;
  }, [authState, activeSpace]);

  const handleUnlock = async () => {
    setAuthErr(null);
    const ok = await exchangeToken(tokenInput);
    if (!ok) {
      setAuthErr(`Invalid token. Copy the token from ~/${HOME_DIR_NAME}/run/auth.token or run \`${CLI_BIN} ui\`.`);
      return;
    }
    setTokenInput('');
    await loadStatus();
  };

  const handleSpaceChange = (nextSpace: string) => {
    const nextRoute: NavEntry = { ...INITIAL_NAV, tab: routeRef.current.tab };
    spaceRef.current = nextSpace;
    scopeRef.current = 'all';
    routeRef.current = nextRoute;
    depthRef.current = 0;
    setActiveSpace(nextSpace);
    setActiveSpaceState(nextSpace);
    localStorage.setItem(STORAGE_KEYS.space, nextSpace);
    setActiveScope('all');
    setActiveScopeFilter('all');
    setRoute(nextRoute);
    setNavDepth(0);
    window.history.pushState(
      { navDepth: 0 },
      '',
      buildRouteUrl(nextRoute, nextSpace, 'all')
    );
    setGlobalSearch('');
    setRefreshTick((t) => t + 1);
    void loadStatus(nextSpace);
  };

  const handleScopeChange = (next: string) => {
    scopeRef.current = next;
    setActiveScope(next);
    setActiveScopeFilter(next);
    window.history.replaceState(
      { navDepth: depthRef.current },
      '',
      buildRouteUrl(routeRef.current, spaceRef.current, next)
    );
    setRefreshTick((t) => t + 1);
  };

  const handleGlobalSearchSubmit = () => {
    if (!globalSearch.trim()) return;
    pushNav({
      tab: 'memory',
      memoryMode: 'locate',
      memoryQuery: globalSearch.trim(),
      inspectorKey: null,
    });
  };

  const handleBack = () => {
    window.history.back();
  };

  if (authState === 'booting') {
    return (
      <div className="flex h-full items-center justify-center text-sm text-[var(--ink-muted)]">
        Connecting to local {APP_NAME} daemon…
      </div>
    );
  }

  if (authState === 'offline') {
    return (
      <div className="canvas-dot-grid flex h-full items-center justify-center p-6">
        <div className="w-full max-w-md space-y-4 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-6 shadow-xl">
          <div className="flex items-center gap-2.5">
            <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-amber-500 text-white">
              <WifiOff className="h-5 w-5" />
            </div>
            <div>
              <h1 className="text-base font-bold">{APP_NAME} Daemon Unreachable</h1>
              <p className="text-xs text-[var(--ink-secondary)]">
                Waiting for local daemon or Tailscale tunnel connection
              </p>
            </div>
          </div>
          <p className="text-xs text-rose-600 dark:text-rose-400">{authErr}</p>
          <button
            onClick={() => void loadStatus()}
            className="w-full rounded-xl bg-indigo-600 py-2 text-xs font-semibold text-white hover:bg-indigo-500"
          >
            Retry Connection
          </button>
        </div>
      </div>
    );
  }

  if (authState === 'locked') {
    return (
      <div className="canvas-dot-grid flex h-full items-center justify-center p-6">
        <div className="w-full max-w-md space-y-4 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-6 shadow-xl">
          <div className="flex items-center gap-2.5">
            <ChaosfoldMark className="h-9 w-9 shrink-0 rounded-xl shadow-xs" />
            <div>
              <h1 className="text-base font-bold">Unlock Local {APP_NAME} Workbench</h1>
              <p className="text-xs text-[var(--ink-secondary)]">
                Protected by localhost DNS-rebinding & HttpOnly session cookie
              </p>
            </div>
          </div>

          <p className="text-xs leading-relaxed text-[var(--ink-secondary)]">
            Run <code className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5">{CLI_BIN} ui --open</code> locally, scan a 60s QR code from{' '}
            <code className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5">{CLI_BIN} remote pair</code> on mobile/iPad, or paste the token from{' '}
            <code className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5">~/{HOME_DIR_NAME}/run/auth.token</code> below:
          </p>

          <input
            type="password"
            value={tokenInput}
            onChange={(e) => setTokenInput(e.target.value)}
            onKeyDown={(e) => e.key === 'Enter' && void handleUnlock()}
            placeholder="Paste 64-char local auth token…"
            className="font-mono-code w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-2 text-xs"
          />
          {authErr && <p className="text-xs text-rose-600 dark:text-rose-400">{authErr}</p>}
          <button
            onClick={() => void handleUnlock()}
            className="w-full rounded-xl bg-indigo-600 py-2 text-xs font-semibold text-white hover:bg-indigo-500"
          >
            Unlock Workbench
          </button>
        </div>
      </div>
    );
  }

  const navItems: { id: TabId; label: string; icon: typeof LayoutDashboard }[] = [
    { id: 'now', label: 'Now', icon: LayoutDashboard },
    { id: 'daily', label: 'Daily', icon: CalendarDays },
    { id: 'workstreams', label: 'Workstreams', icon: FolderKanban },
    { id: 'views', label: 'Views', icon: BarChart3 },
    { id: 'memory', label: 'Memory', icon: Brain },
    { id: 'skills', label: 'Skills', icon: Package },
    { id: 'inbox', label: 'Inbox', icon: Inbox },
    { id: 'assets', label: 'Assets', icon: Database },
  ];

  return (
    <div className="flex h-full flex-col overflow-hidden bg-[var(--bg-canvas)] text-[var(--ink-primary)]">
      {/* Top Bar */}
      <header className="z-30 flex shrink-0 flex-wrap items-center justify-between gap-x-2 gap-y-1.5 border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-2 xl:h-13 xl:flex-nowrap xl:gap-3 xl:px-4 xl:py-0">
        <button
          onClick={() => pushNav({ tab: 'now', inspectorKey: null })}
          className="order-1 flex shrink-0 items-center gap-2"
        >
          <ChaosfoldMark className="h-7 w-7 shrink-0 rounded-lg shadow-xs" />
          <div className="text-left">
            <div className="whitespace-nowrap text-sm font-bold leading-none tracking-tight">
              {APP_NAME}
            </div>
            <div className="hidden whitespace-nowrap text-[10px] text-[var(--ink-muted)] sm:block">
              Local Workbench
            </div>
          </div>
        </button>

        <nav className="no-scrollbar order-3 -mx-3 flex w-[calc(100%+1.5rem)] items-center gap-1 overflow-x-auto border-t border-[var(--border-hairline)]/70 px-3 pt-1.5 xl:order-2 xl:mx-0 xl:mr-auto xl:ml-2 xl:w-auto xl:overflow-visible xl:border-t-0 xl:px-0 xl:pt-0">
          {navItems.map((item) => {
            const Icon = item.icon;
            const active = tab === item.id;
            return (
              <button
                key={item.id}
                onClick={() => pushNav({ tab: item.id, inspectorKey: null })}
                className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1.5 text-xs font-medium transition sm:px-3 ${
                  active
                    ? 'bg-indigo-600 text-white shadow-xs'
                    : 'text-[var(--ink-secondary)] hover:bg-[var(--bg-subtle)] hover:text-[var(--ink-primary)]'
                }`}
              >
                <Icon className="h-3.5 w-3.5 shrink-0" />
                <span>{item.label}</span>
              </button>
            );
          })}
        </nav>

        <div className="order-2 flex min-w-0 items-center gap-1.5 sm:gap-2 xl:order-3">
          {/* Isolated Storage Space Switcher */}
          {spaces.length > 1 && (
            <select
              aria-label="Active space"
              value={activeSpace}
              onChange={(e) => handleSpaceChange(e.target.value)}
              className="max-w-[110px] truncate rounded-lg border border-indigo-500/35 bg-indigo-500/5 px-2 py-1 text-xs font-medium text-indigo-700 focus:border-indigo-400 focus:outline-none sm:max-w-[165px] dark:text-indigo-300"
              title="Switch isolated physical storage space"
            >
              {spaces.map((sp) => (
                <option key={sp.id} value={sp.id}>
                  {sp.label} ({sp.id})
                </option>
              ))}
            </select>
          )}

          {/* Project Scope Switcher */}
          {scopes.length > 0 && (
            <select
              aria-label="Active scope"
              value={activeScope}
              onChange={(e) => handleScopeChange(e.target.value)}
              className="max-w-[96px] truncate rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-1 text-xs text-[var(--ink-secondary)] focus:border-indigo-400 focus:outline-none sm:max-w-[190px]"
              title="Filter Workbench views by project scope"
            >
              <option value="all">All scopes ({scopes.length})</option>
              {scopes.map((sc) => (
                <option key={sc.scope_id} value={sc.scope_id}>
                  {sc.scope_id} ({sc.memory_count}m/{sc.workstream_count}w)
                </option>
              ))}
            </select>
          )}

          {/* Quick White-Box Search */}
          <div className="relative hidden lg:block">
            <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
            <input
              value={globalSearch}
              onChange={(e) => setGlobalSearch(e.target.value)}
              onKeyDown={(e) => e.key === 'Enter' && handleGlobalSearchSubmit()}
              placeholder="White-box locate… (Enter)"
              className="w-44 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1 pl-8 pr-2.5 text-xs transition-all focus:w-56 focus:border-indigo-400 focus:outline-none 2xl:w-52 2xl:focus:w-64"
            />
          </div>

          <button
            onClick={() => setSystemOpen(true)}
            className="inline-flex shrink-0 items-center gap-1.5 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-1 text-xs hover:border-indigo-400 sm:px-2.5"
            title="Replica status & Golden Invariant doctor"
          >
            <span
              className={`h-2 w-2 rounded-full ${sseConnected ? 'bg-emerald-500' : 'bg-amber-500'}`}
            />
            <ShieldCheck className="h-3.5 w-3.5 text-[var(--ink-secondary)]" />
            <span className="hidden sm:inline">{sseConnected ? 'Live' : 'Syncing'}</span>
          </button>

          <button
            onClick={() => setDark((d) => !d)}
            className="shrink-0 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-1.5 text-[var(--ink-secondary)] hover:border-indigo-400"
            title={dark ? 'Switch to Paper Light' : 'Switch to Obsidian Dark'}
          >
            {dark ? <Sun className="h-3.5 w-3.5" /> : <Moon className="h-3.5 w-3.5" />}
          </button>
        </div>
      </header>

      {connErr && (
        <div
          role="status"
          className="flex shrink-0 items-center justify-between gap-2 border-b border-amber-500/30 bg-amber-500/10 px-3 py-1.5 text-xs text-amber-800 dark:text-amber-300"
        >
          <span className="truncate">
            Connection interrupted ({connErr}) — keeping session unlocked.
          </span>
          <button
            onClick={() => void loadStatus()}
            className="shrink-0 rounded-md border border-amber-500/40 bg-[var(--bg-surface)] px-2 py-0.5 font-medium hover:border-amber-500"
          >
            Retry
          </button>
        </div>
      )}

      {/* Main Content */}
      <main className="flex-1 overflow-hidden">
        {tab === 'now' && (
          <div className="h-full overflow-y-auto">
            <NowDashboard
              key={activeSpace}
              status={status}
              refreshTick={refreshTick}
              onNavigateTab={(t) =>
                pushNav(
                  t === 'workstreams'
                    ? {
                        tab: 'workstreams',
                        wsSlug: null,
                        wsMode: 'overview',
                        wsStatus: 'all',
                        inspectorKey: null,
                      }
                    : { tab: t as TabId, inspectorKey: null }
                )
              }
              onOpenDailyDate={(date) =>
                pushNav({ tab: 'daily', dailyDate: date, inspectorKey: null })
              }
              onOpenWorkstream={(slug, mode = 'overview') =>
                pushNav({ tab: 'workstreams', wsSlug: slug, wsMode: mode, inspectorKey: null })
              }
              onOpenMemory={(key) => pushNav({ inspectorKey: key })}
            />
          </div>
        )}
        {tab === 'daily' && (
          <DailyView
            key={activeSpace}
            initialDate={route.dailyDate}
            refreshTick={refreshTick}
            onDateChange={(d) => replaceNav({ dailyDate: d })}
            onOpenWorkstream={(slug, mode = 'overview') =>
              pushNav({ tab: 'workstreams', wsSlug: slug, wsMode: mode, inspectorKey: null })
            }
            onOpenMemory={(key) => pushNav({ inspectorKey: key })}
          />
        )}
        {tab === 'workstreams' && (
          <WorkstreamsView
            key={activeSpace}
            initialSlug={route.wsSlug}
            initialMode={route.wsMode}
            initialStatusFilter={route.wsStatus}
            refreshTick={refreshTick}
            onSelectWorkstream={(slug, mode) => replaceNav({ wsSlug: slug, wsMode: mode })}
            onStatusFilterChange={(wsStatus) => replaceNav({ wsStatus })}
            onOpenMemory={(key) => pushNav({ inspectorKey: key })}
            onOpenAsset={(assetId) => pushNav({ tab: 'assets', assetId, inspectorKey: null })}
          />
        )}
        {tab === 'views' && (
          <DynamicView
            key={activeSpace}
            initialViewUri={route.viewUri}
            refreshTick={refreshTick}
            onSelectView={(uri) => replaceNav({ viewUri: uri })}
            onOpenMemory={(key) => pushNav({ inspectorKey: key })}
          />
        )}
        {tab === 'memory' && (
          <MemoryStudioView
            key={activeSpace}
            initialMode={route.memoryMode}
            initialQuery={route.memoryQuery}
            refreshTick={refreshTick}
            onModeChange={(m) => replaceNav({ memoryMode: m })}
            onOpenMemory={(key) => pushNav({ inspectorKey: key })}
            onOpenWorkstream={(slug, mode = 'overview') =>
              pushNav({ tab: 'workstreams', wsSlug: slug, wsMode: mode, inspectorKey: null })
            }
            onOpenInbox={() => pushNav({ tab: 'inbox', inspectorKey: null })}
          />
        )}
        {tab === 'skills' && (
          <SkillsView
            key={activeSpace}
            initialSkill={route.skillSlug}
            initialFile={route.skillFile}
            refreshTick={refreshTick}
            onSelectSkill={(slug, file) => replaceNav({ skillSlug: slug, skillFile: file })}
            onOpenMemory={(key) => pushNav({ inspectorKey: key })}
          />
        )}
        {tab === 'inbox' && (
          <InboxEvalsView
            key={activeSpace}
            refreshTick={refreshTick}
            onOpenMemory={(key) => pushNav({ inspectorKey: key })}
          />
        )}
        {tab === 'assets' && (
          <AssetsSqlView
            key={activeSpace}
            initialAssetId={route.assetId}
            refreshTick={refreshTick}
            onSelectAsset={(assetId) => replaceNav({ assetId })}
            onOpenMemory={(key) => pushNav({ inspectorKey: key })}
          />
        )}
      </main>

      {/* Shared Slide-Over Memory Inspector */}
      <MemoryInspector
        memoryKey={route.inspectorKey}
        canGoBack={navDepth > 0}
        onBack={handleBack}
        onClose={() => pushNav({ inspectorKey: null })}
        onOpenMemory={(k) => pushNav({ inspectorKey: k })}
        onOpenSkill={(slug) =>
          pushNav({ tab: 'skills', skillSlug: slug, skillFile: null, inspectorKey: null })
        }
        onUpdated={() => setRefreshTick((t) => t + 1)}
      />

      {/* System Status & Golden Invariant Doctor Modal */}
      <SystemStatusModal
        open={systemOpen}
        status={status}
        sseConnected={sseConnected}
        spaces={spaces}
        onSelectSpace={handleSpaceChange}
        onClose={() => setSystemOpen(false)}
      />
    </div>
  );
}

export default App;
