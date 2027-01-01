import { useCallback, useEffect, useRef, useState } from 'react';
import { STORAGE_KEYS } from './branding';
import { readStorageItem, writeStorageItem } from './lib/safeStorage';
import { MemoryInspector } from './components/MemoryInspector';
import { SystemStatusModal } from './components/SystemStatusModal';
import { BootingScreen, LockedScreen, OfflineScreen } from './app/AuthScreens';
import { DemoModeBanner } from './app/DemoModeBanner';
import { MainTabContent } from './app/MainTabContent';
import { CLEARED_TRANSIENT_NAV } from './app/routing';
import { SideNavRail } from './app/SideNavRail';
import { TopUtilityBar } from './app/TopUtilityBar';
import { UpgradeRequiredBanner } from './app/UpgradeRequiredBanner';
import { useDaemonSession } from './app/useDaemonSession';
import { useNavigationHistory } from './app/useNavigationHistory';
import type { UpgradeRequiredInfo } from './types';

function collectBannerUpgradeItems(
  status: ReturnType<typeof useDaemonSession>['status'],
  localUpgrade: UpgradeRequiredInfo | null
): UpgradeRequiredInfo[] {
  const raw: UpgradeRequiredInfo[] = [];
  if (localUpgrade) raw.push(localUpgrade);
  if (status?.upgrade_required_spaces) {
    raw.push(...status.upgrade_required_spaces);
  } else if (status?.upgrade_required) {
    raw.push(status.upgrade_required);
  }
  const seen = new Set<string>();
  return raw.filter((item) => {
    const key = `${item.space_id ?? 'default'}:${item.source}:${item.layer}:${item.observed_v}`;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

function ConnectionInterruptedBanner({
  message,
  onRetry,
}: {
  message: string;
  onRetry: () => void;
}) {
  return (
    <div
      role="status"
      className="flex shrink-0 items-center justify-between gap-2 border-b border-amber-500/30 bg-amber-500/10 px-3 py-1.5 text-xs text-amber-800 dark:text-amber-300"
    >
      <span className="truncate">
        Connection interrupted ({message}) — keeping session unlocked.
      </span>
      <button
        onClick={onRetry}
        className="shrink-0 rounded-md border border-amber-500/40 bg-[var(--bg-surface)] px-2 py-0.5 font-medium hover:border-amber-500"
      >
        Retry
      </button>
    </div>
  );
}

function useAppShellPrefs() {
  const [dark, setDark] = useState<boolean>(() => readStorageItem(STORAGE_KEYS.theme) !== 'light');
  const [sidebarExpanded, setSidebarExpanded] = useState<boolean>(
    () => readStorageItem(STORAGE_KEYS.sidebarExpanded) === 'true'
  );
  useEffect(() => {
    document.documentElement.classList.toggle('dark', dark);
    writeStorageItem(STORAGE_KEYS.theme, dark ? 'dark' : 'light');
  }, [dark]);
  useEffect(() => {
    writeStorageItem(STORAGE_KEYS.sidebarExpanded, sidebarExpanded ? 'true' : 'false');
  }, [sidebarExpanded]);
  return {
    dark,
    toggleDark: () => setDark((d) => !d),
    sidebarExpanded,
    toggleSidebarExpanded: () => setSidebarExpanded((v) => !v),
  };
}

function AppShellOverlays({
  nav,
  session,
  scopeGen,
  systemOpen,
  onSpaceChange,
  onCloseSystem,
  onBumpRefresh,
}: {
  nav: ReturnType<typeof useNavigationHistory>;
  session: ReturnType<typeof useDaemonSession>;
  scopeGen: number;
  systemOpen: boolean;
  onSpaceChange: (nextSpace: string) => void;
  onCloseSystem: () => void;
  onBumpRefresh: () => void;
}) {
  return (
    <>
      <MemoryInspector
        key={`inspector:${nav.activeSpace}:${scopeGen}`}
        memoryKey={nav.route.inspectorKey}
        highlightQuery={nav.route.inspectorKey ? nav.route.highlight : ''}
        scopeGen={scopeGen}
        canGoBack={nav.navDepth > 0}
        onBack={() => window.history.back()}
        onClose={() =>
          nav.pushNav(
            nav.route.tab === 'memory'
              ? { inspectorKey: null, highlight: '' }
              : { inspectorKey: null }
          )
        }
        onClearHighlight={() => nav.replaceNav({ highlight: '' })}
        onOpenMemory={(k) => nav.pushNav({ inspectorKey: k, highlight: '' })}
        onOpenSkill={(slug) =>
          nav.pushNav({
            tab: 'skills',
            skillSlug: slug,
            skillFile: null,
            inspectorKey: null,
            highlight: '',
          })
        }
        onUpdated={onBumpRefresh}
      />

      <SystemStatusModal
        key={`system-modal:${nav.activeSpace}`}
        open={systemOpen}
        activeSpace={nav.activeSpace}
        status={session.status}
        sseConnected={session.sseConnected}
        spaces={session.spaces}
        onSelectSpace={onSpaceChange}
        onClose={onCloseSystem}
      />
    </>
  );
}

function AppAuthGate({
  session,
}: {
  session: ReturnType<typeof useDaemonSession>;
}) {
  if (session.authState === 'booting') return <BootingScreen />;
  if (session.authState === 'offline') {
    return (
      <OfflineScreen authErr={session.authErr} onRetry={() => void session.retryConnection()} />
    );
  }
  return (
    <LockedScreen
      tokenInput={session.tokenInput}
      unlocking={session.unlocking}
      authErr={session.authErr}
      onTokenChange={session.setTokenInput}
      onUnlock={() => void session.handleUnlock()}
    />
  );
}

export function App() {
  const [refreshTick, setRefreshTick] = useState(0);
  const [scopeGen, setScopeGen] = useState(0);
  const [searchNonce, setSearchNonce] = useState(0);
  const [systemOpen, setSystemOpen] = useState(false);
  const [demoBannerDismissed, setDemoBannerDismissed] = useState(false);
  const [globalSearch, setGlobalSearch] = useState('');
  const { dark, toggleDark, sidebarExpanded, toggleSidebarExpanded } = useAppShellPrefs();

  const bumpRefresh = useCallback(() => setRefreshTick((t) => t + 1), []);
  const bumpScopeGen = useCallback(() => { setGlobalSearch(''); setScopeGen((g) => g + 1); }, []);
  const onSpacePoppedRef = useRef<(sp: string) => void>(() => {});
  const nav = useNavigationHistory(
    bumpRefresh,
    (sp) => onSpacePoppedRef.current(sp),
    bumpScopeGen
  );
  const handleResetDefaultSpace = () => {
    nav.resetToDefaultSpace();
    setGlobalSearch('');
    bumpScopeGen();
    bumpRefresh();
  };
  const session = useDaemonSession({
    activeSpace: nav.activeSpace, spaceRef: nav.spaceRef,
    syncCurrentHistoryUrl: nav.syncCurrentHistoryUrl,
    resetToDefaultSpace: handleResetDefaultSpace, bumpRefresh,
  });
  onSpacePoppedRef.current = (sp) => { setGlobalSearch(''); session.prepareSpaceSwitch(); void session.loadStatus(sp); };

  const handleSpaceChange = (nextSpace: string) => {
    nav.applySpaceSwitch(nextSpace);
    setGlobalSearch('');
    session.prepareSpaceSwitch();
    bumpScopeGen();
    bumpRefresh();
    void session.loadStatus(nextSpace);
  };

  const handleScopeChange = (nextScope: string) => {
    nav.applyScopeSwitch(nextScope);
    bumpScopeGen();
    bumpRefresh();
  };

  const handleGlobalSearchSubmit = () => {
    const trimmed = globalSearch.trim();
    if (!trimmed) return;
    setSearchNonce((n) => n + 1);
    nav.pushNav({
      ...CLEARED_TRANSIENT_NAV,
      tab: 'memory',
      memoryMode: 'locate',
      memoryQuery: trimmed,
      memoryScope: 'all',
      inspectorKey: null,
    });
  };

  if (session.authState !== 'ready') {
    return <AppAuthGate session={session} />;
  }

  return (
    <div className="flex h-full flex-col overflow-hidden bg-[var(--bg-chrome)] text-[var(--ink-primary)] md:flex-row">
      <SideNavRail
        tab={nav.route.tab}
        expanded={sidebarExpanded}
        onSelectTab={(nextTab) => {
          if (nextTab === 'memory') {
            setGlobalSearch('');
            nav.pushNav({
              ...CLEARED_TRANSIENT_NAV,
              tab: 'memory',
              memoryMode: 'map',
              memoryQuery: '',
              memoryScope: 'all',
              inspectorKey: null,
            });
          } else {
            nav.pushNav({ ...CLEARED_TRANSIENT_NAV, tab: nextTab, inspectorKey: null });
          }
        }}
        onToggleExpanded={toggleSidebarExpanded}
      />

      <div className="flex min-w-0 flex-1 flex-col overflow-hidden">
        <TopUtilityBar
          spaces={session.spaces}
          activeSpace={nav.activeSpace}
          scopes={session.scopes}
          activeScope={nav.activeScope}
          globalSearch={globalSearch}
          sseConnected={session.sseConnected}
          dark={dark}
          shortcutBlocked={systemOpen || Boolean(nav.route.inspectorKey)}
          onSpaceChange={handleSpaceChange}
          onScopeChange={handleScopeChange}
          onGlobalSearchChange={setGlobalSearch}
          onGlobalSearchSubmit={handleGlobalSearchSubmit}
          onOpenSystem={() => setSystemOpen(true)}
          onToggleDark={toggleDark}
        />

        <div className="flex min-h-0 flex-1 flex-col overflow-hidden bg-[var(--bg-canvas)] md:rounded-tl-2xl md:border-l md:border-t md:border-[var(--border-hairline)] dark:md:shadow-[inset_1px_1px_0_rgba(255,255,255,0.03)]">
          {session.status?.demo_mode && !demoBannerDismissed && (
            <DemoModeBanner onDismiss={() => setDemoBannerDismissed(true)} />
          )}

          <UpgradeRequiredBanner
            items={collectBannerUpgradeItems(session.status, session.localUpgradeRequired)}
          />

          {session.connErr && (
            <ConnectionInterruptedBanner
              message={session.connErr}
              onRetry={() => void session.retryLiveConnection()}
            />
          )}

          <MainTabContent
            route={nav.route}
            activeSpace={nav.activeSpace}
            activeScope={nav.activeScope}
            status={session.status}
            refreshTick={refreshTick}
            scopeGen={scopeGen}
            navVisitGen={nav.navVisitGen}
            searchNonce={searchNonce}
            pushNav={nav.pushNav}
            replaceNav={nav.replaceNav}
            onClearGlobalSearch={() => setGlobalSearch('')}
          />
        </div>
      </div>

      <AppShellOverlays
        nav={nav}
        session={session}
        scopeGen={scopeGen}
        systemOpen={systemOpen}
        onSpaceChange={handleSpaceChange}
        onCloseSystem={() => setSystemOpen(false)}
        onBumpRefresh={bumpRefresh}
      />
    </div>
  );
}

export default App;
