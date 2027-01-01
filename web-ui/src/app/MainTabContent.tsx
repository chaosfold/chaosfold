import type { StatusResponse } from '../types';
import { NowDashboard } from '../components/NowDashboard';
import { DailyView } from '../components/DailyView';
import { WorkstreamsView } from '../components/WorkstreamsView';
import { DynamicView } from '../components/DynamicView';
import { MemoryStudioView } from '../components/MemoryStudioView';
import { SkillsView } from '../components/SkillsView';
import { InboxEvalsView } from '../components/InboxEvalsView';
import { AssetsSqlView } from '../components/AssetsSqlView';
import { CLEARED_TRANSIENT_NAV, type NavEntry, type TabId } from './routing';

interface MainTabContentProps {
  route: NavEntry;
  activeSpace: string;
  activeScope?: string;
  status: StatusResponse | null;
  refreshTick: number;
  scopeGen?: number;
  navVisitGen?: number;
  searchNonce?: number;
  pushNav: (patch: Partial<NavEntry>) => void;
  replaceNav: (patch: Partial<NavEntry>) => void;
  onClearGlobalSearch?: () => void;
}

function renderWorkTabs(p: Required<MainTabContentProps>) {
  const {
    route,
    activeSpace,
    activeScope,
    status,
    refreshTick,
    scopeGen,
    navVisitGen,
    pushNav,
    replaceNav,
  } = p;
  if (route.tab === 'now') {
    return (
      <div className="h-full overflow-y-auto">
        <NowDashboard
          key={activeSpace}
          status={status}
          refreshTick={refreshTick}
          scopeGen={scopeGen}
          navVisitGen={navVisitGen}
          activeScope={activeScope}
          initialTodoId={route.nowTodoId}
          highlightQuery={route.highlight}
          onClearTodo={() => replaceNav({ nowTodoId: null, highlight: '' })}
          onClearHighlight={() => replaceNav({ highlight: '' })}
          onNavigateTab={(t) => {
            if (t === 'workstreams') {
              pushNav({
                ...CLEARED_TRANSIENT_NAV,
                tab: 'workstreams',
                wsSlug: null,
                wsMode: 'overview',
                wsStatus: 'all',
                inspectorKey: null,
              });
            } else if (t === 'memory') {
              p.onClearGlobalSearch();
              pushNav({
                ...CLEARED_TRANSIENT_NAV,
                tab: 'memory',
                memoryMode: 'map',
                memoryQuery: '',
                memoryScope: 'all',
                inspectorKey: null,
              });
            } else {
              pushNav({ ...CLEARED_TRANSIENT_NAV, tab: t as TabId, inspectorKey: null });
            }
          }}
          onOpenDailyDate={(date) =>
            pushNav({ ...CLEARED_TRANSIENT_NAV, tab: 'daily', dailyDate: date, inspectorKey: null })
          }
          onOpenWorkstream={(slug, mode = 'overview') =>
            pushNav({
              ...CLEARED_TRANSIENT_NAV,
              tab: 'workstreams',
              wsSlug: slug,
              wsMode: mode,
              inspectorKey: null,
            })
          }
          onOpenMemory={(key) => pushNav({ inspectorKey: key, highlight: '' })}
        />
      </div>
    );
  }
  if (route.tab === 'daily') {
    return (
      <DailyView
        key={activeSpace}
        initialDate={route.dailyDate}
        demoMode={Boolean(status?.demo_mode)}
        statusPending={status == null}
        refreshTick={refreshTick}
        scopeGen={scopeGen}
        onDateChange={(d) => replaceNav({ dailyDate: d })}
        onOpenWorkstream={(slug, mode = 'overview') =>
          pushNav({
            ...CLEARED_TRANSIENT_NAV,
            tab: 'workstreams',
            wsSlug: slug,
            wsMode: mode,
            inspectorKey: null,
          })
        }
        onOpenMemory={(key) => pushNav({ inspectorKey: key, highlight: '' })}
      />
    );
  }
  if (route.tab === 'workstreams') {
    return (
      <WorkstreamsView
        key={activeSpace}
        initialSlug={route.wsSlug}
        initialMode={route.wsMode}
        initialStatusFilter={route.wsStatus}
        initialRefId={route.wsRefId}
        initialTodoId={route.wsTodoId}
        highlightQuery={route.highlight}
        showInstallHint={status != null && (status.active_sessions?.length ?? 0) === 0}
        refreshTick={refreshTick}
        scopeGen={scopeGen}
        navVisitGen={navVisitGen}
        onSelectWorkstream={(slug, mode) =>
          replaceNav(
            slug !== route.wsSlug
              ? { wsSlug: slug, wsMode: mode, wsRefId: null, wsTodoId: null, highlight: '' }
              : mode !== 'refs'
                ? { wsSlug: slug, wsMode: mode, wsRefId: null }
                : { wsSlug: slug, wsMode: mode }
          )
        }
        onSelectRef={(wsSlug, wsRefId) => replaceNav({ wsSlug, wsRefId })}
        onSelectTodo={(wsTodoId) =>
          replaceNav(wsTodoId === null ? { wsTodoId: null, highlight: '' } : { wsTodoId })
        }
        onClearHighlight={() => replaceNav({ highlight: '' })}
        onStatusFilterChange={(wsStatus) => replaceNav({ wsStatus })}
        onOpenMemory={(key) => pushNav({ inspectorKey: key, highlight: '' })}
        onOpenAsset={(assetId) =>
          pushNav({ ...CLEARED_TRANSIENT_NAV, tab: 'assets', assetId, inspectorKey: null })
        }
      />
    );
  }
  return null;
}

function renderKnowledgeOpsTabs(p: Required<MainTabContentProps>) {
  const {
    route,
    activeSpace,
    refreshTick,
    scopeGen,
    navVisitGen,
    searchNonce,
    pushNav,
    replaceNav,
  } = p;
  if (route.tab === 'views') {
    return (
      <DynamicView
        key={activeSpace}
        initialViewUri={route.viewUri}
        refreshTick={refreshTick}
        scopeGen={scopeGen}
        onSelectView={(uri) => replaceNav({ viewUri: uri })}
        onOpenMemory={(key) => pushNav({ inspectorKey: key, highlight: '' })}
      />
    );
  }
  if (route.tab === 'memory') {
    return (
      <MemoryStudioView
        key={`memory:${activeSpace}:${scopeGen}`}
        initialMode={route.memoryMode}
        initialQuery={route.memoryQuery}
        initialLocateScope={route.memoryScope}
        searchNonce={searchNonce}
        scopeGen={scopeGen}
        refreshTick={refreshTick}
        onModeChange={(m) =>
          replaceNav(
            m === 'locate'
              ? { memoryMode: m }
              : { memoryMode: m, memoryQuery: '', memoryScope: 'all' }
          )
        }
        onQueryChange={(q, scope) =>
          replaceNav(scope ? { memoryQuery: q, memoryScope: scope } : { memoryQuery: q })
        }
        onOpenMemory={(key) => pushNav({ inspectorKey: key, highlight: '' })}
        onOpenWorkstream={(slug, mode = 'overview') =>
          pushNav({
            ...CLEARED_TRANSIENT_NAV,
            tab: 'workstreams',
            wsSlug: slug,
            wsMode: mode,
            inspectorKey: null,
          })
        }
        onNavigateResult={(patch) => pushNav(patch)}
        onOpenInbox={() =>
          pushNav({
            ...CLEARED_TRANSIENT_NAV,
            tab: 'inbox',
            inboxTab: 'learnings',
            inspectorKey: null,
          })
        }
      />
    );
  }
  if (route.tab === 'skills') {
    return (
      <SkillsView
        key={activeSpace}
        initialSkill={route.skillSlug}
        initialFile={route.skillFile}
        refreshTick={refreshTick}
        scopeGen={scopeGen}
        onSelectSkill={(slug, file) => replaceNav({ skillSlug: slug, skillFile: file })}
        onOpenMemory={(key) => pushNav({ inspectorKey: key, highlight: '' })}
      />
    );
  }
  if (route.tab === 'inbox') {
    return (
      <InboxEvalsView
        key={`inbox:${activeSpace}:${scopeGen}`}
        initialSubTab={route.inboxTab}
        initialFilter={route.inboxFilter}
        initialTargetId={route.inboxTargetId}
        initialTurnRef={route.transcriptRef}
        highlightQuery={route.highlight}
        refreshTick={refreshTick}
        scopeGen={scopeGen}
        navVisitGen={navVisitGen}
        onSubTabChange={(inboxTab) => replaceNav({ ...CLEARED_TRANSIENT_NAV, inboxTab })}
        onSelectTurnRef={(transcriptRef, highlight) =>
          replaceNav({
            ...CLEARED_TRANSIENT_NAV,
            inboxTab: 'conversations',
            transcriptRef,
            highlight: highlight ?? '',
          })
        }
        onClearInboxIntent={() =>
          replaceNav({ inboxFilter: '', inboxTargetId: null, highlight: '' })
        }
        onClearHighlight={() => replaceNav({ highlight: '' })}
        onOpenMemory={(key) => pushNav({ inspectorKey: key, highlight: '' })}
      />
    );
  }
  if (route.tab === 'assets') {
    return (
      <AssetsSqlView
        key={activeSpace}
        initialAssetId={route.assetId}
        refreshTick={refreshTick}
        scopeGen={scopeGen}
        onSelectAsset={(assetId) => replaceNav({ assetId })}
        onOpenMemory={(key) => pushNav({ inspectorKey: key, highlight: '' })}
      />
    );
  }
  return null;
}

export function MainTabContent({
  route,
  activeSpace,
  activeScope = 'all',
  status,
  refreshTick,
  scopeGen = 0,
  navVisitGen = 0,
  searchNonce = 0,
  pushNav,
  replaceNav,
  onClearGlobalSearch,
}: MainTabContentProps) {
  const fullProps: Required<MainTabContentProps> = {
    route,
    activeSpace,
    activeScope,
    status,
    refreshTick,
    scopeGen,
    navVisitGen,
    searchNonce,
    pushNav,
    replaceNav,
    onClearGlobalSearch: onClearGlobalSearch ?? (() => {}),
  };
  return (
    <main className="flex-1 overflow-hidden">
      {renderWorkTabs(fullProps) ?? renderKnowledgeOpsTabs(fullProps)}
    </main>
  );
}
