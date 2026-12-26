import type { StatusResponse } from '../types';
import { NowDashboard } from '../components/NowDashboard';
import { DailyView } from '../components/DailyView';
import { WorkstreamsView } from '../components/WorkstreamsView';
import { DynamicView } from '../components/DynamicView';
import { MemoryStudioView } from '../components/MemoryStudioView';
import { SkillsView } from '../components/SkillsView';
import { InboxEvalsView } from '../components/InboxEvalsView';
import { AssetsSqlView } from '../components/AssetsSqlView';
import type { NavEntry, TabId } from './routing';

interface MainTabContentProps {
  route: NavEntry;
  activeSpace: string;
  status: StatusResponse | null;
  refreshTick: number;
  pushNav: (patch: Partial<NavEntry>) => void;
  replaceNav: (patch: Partial<NavEntry>) => void;
}

export function MainTabContent({
  route,
  activeSpace,
  status,
  refreshTick,
  pushNav,
  replaceNav,
}: MainTabContentProps) {
  const { tab } = route;

  return (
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
          demoMode={Boolean(status?.demo_mode)}
          statusPending={status == null}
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
  );
}
