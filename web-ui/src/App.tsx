import { useCallback, useEffect, useRef, useState } from 'react';
import { STORAGE_KEYS } from './branding';
import { MemoryInspector } from './components/MemoryInspector';
import { SystemStatusModal } from './components/SystemStatusModal';
import { BootingScreen, LockedScreen, OfflineScreen } from './app/AuthScreens';
import { DemoModeBanner } from './app/DemoModeBanner';
import { MainTabContent } from './app/MainTabContent';
import { TopNavBar } from './app/TopNavBar';
import { useDaemonSession } from './app/useDaemonSession';
import { useNavigationHistory } from './app/useNavigationHistory';

export function App() {
  const [refreshTick, setRefreshTick] = useState(0);
  const [systemOpen, setSystemOpen] = useState(false);
  const [demoBannerDismissed, setDemoBannerDismissed] = useState(false);
  const [globalSearch, setGlobalSearch] = useState('');
  const [dark, setDark] = useState<boolean>(() => {
    const saved = localStorage.getItem(STORAGE_KEYS.theme);
    return saved !== 'light';
  });

  const bumpRefresh = useCallback(() => setRefreshTick((t) => t + 1), []);
  const onSpacePoppedRef = useRef<(sp: string) => void>(() => {});
  const nav = useNavigationHistory(bumpRefresh, (sp) => onSpacePoppedRef.current(sp));
  const session = useDaemonSession({
    activeSpace: nav.activeSpace,
    spaceRef: nav.spaceRef,
    syncCurrentHistoryUrl: nav.syncCurrentHistoryUrl,
    resetToDefaultSpace: nav.resetToDefaultSpace,
    bumpRefresh,
  });
  onSpacePoppedRef.current = (sp) => void session.loadStatus(sp);

  useEffect(() => {
    document.documentElement.classList.toggle('dark', dark);
    localStorage.setItem(STORAGE_KEYS.theme, dark ? 'dark' : 'light');
  }, [dark]);

  const handleSpaceChange = (nextSpace: string) => {
    nav.applySpaceSwitch(nextSpace);
    setGlobalSearch('');
    bumpRefresh();
    void session.loadStatus(nextSpace);
  };

  const handleScopeChange = (nextScope: string) => {
    nav.applyScopeSwitch(nextScope);
    bumpRefresh();
  };

  const handleGlobalSearchSubmit = () => {
    if (!globalSearch.trim()) return;
    nav.pushNav({
      tab: 'memory',
      memoryMode: 'locate',
      memoryQuery: globalSearch.trim(),
      inspectorKey: null,
    });
  };

  if (session.authState === 'booting') return <BootingScreen />;
  if (session.authState === 'offline') {
    return <OfflineScreen authErr={session.authErr} onRetry={() => void session.loadStatus()} />;
  }
  if (session.authState === 'locked') {
    return (
      <LockedScreen
        tokenInput={session.tokenInput}
        authErr={session.authErr}
        onTokenChange={session.setTokenInput}
        onUnlock={() => void session.handleUnlock()}
      />
    );
  }

  return (
    <div className="flex h-full flex-col overflow-hidden bg-[var(--bg-canvas)] text-[var(--ink-primary)]">
      <TopNavBar
        tab={nav.route.tab}
        spaces={session.spaces}
        activeSpace={nav.activeSpace}
        scopes={session.scopes}
        activeScope={nav.activeScope}
        globalSearch={globalSearch}
        sseConnected={session.sseConnected}
        dark={dark}
        onSelectTab={(nextTab) => nav.pushNav({ tab: nextTab, inspectorKey: null })}
        onSpaceChange={handleSpaceChange}
        onScopeChange={handleScopeChange}
        onGlobalSearchChange={setGlobalSearch}
        onGlobalSearchSubmit={handleGlobalSearchSubmit}
        onOpenSystem={() => setSystemOpen(true)}
        onToggleDark={() => setDark((d) => !d)}
      />

      {session.status?.demo_mode && !demoBannerDismissed && (
        <DemoModeBanner onDismiss={() => setDemoBannerDismissed(true)} />
      )}

      {session.connErr && (
        <div
          role="status"
          className="flex shrink-0 items-center justify-between gap-2 border-b border-amber-500/30 bg-amber-500/10 px-3 py-1.5 text-xs text-amber-800 dark:text-amber-300"
        >
          <span className="truncate">
            Connection interrupted ({session.connErr}) — keeping session unlocked.
          </span>
          <button
            onClick={() => void session.loadStatus()}
            className="shrink-0 rounded-md border border-amber-500/40 bg-[var(--bg-surface)] px-2 py-0.5 font-medium hover:border-amber-500"
          >
            Retry
          </button>
        </div>
      )}

      <MainTabContent
        route={nav.route}
        activeSpace={nav.activeSpace}
        status={session.status}
        refreshTick={refreshTick}
        pushNav={nav.pushNav}
        replaceNav={nav.replaceNav}
      />

      <MemoryInspector
        key={`inspector:${nav.activeSpace}`}
        memoryKey={nav.route.inspectorKey}
        canGoBack={nav.navDepth > 0}
        onBack={() => window.history.back()}
        onClose={() => nav.pushNav({ inspectorKey: null })}
        onOpenMemory={(k) => nav.pushNav({ inspectorKey: k })}
        onOpenSkill={(slug) =>
          nav.pushNav({ tab: 'skills', skillSlug: slug, skillFile: null, inspectorKey: null })
        }
        onUpdated={bumpRefresh}
      />

      <SystemStatusModal
        key={`system-modal:${nav.activeSpace}`}
        open={systemOpen}
        activeSpace={nav.activeSpace}
        status={session.status}
        sseConnected={session.sseConnected}
        spaces={session.spaces}
        onSelectSpace={handleSpaceChange}
        onClose={() => setSystemOpen(false)}
      />
    </div>
  );
}

export default App;
