import { useMemoryStudio, type MemoryStudioMode } from './memory/useMemoryStudio';
import { MemoryStudioHeader } from './memory/MemoryStudioHeader';
import { GraphWalkPanel } from './memory/GraphWalkPanel';
import { ConstellationMapPanel } from './memory/ConstellationMapPanel';
import { RecentUpdatesPanel } from './memory/RecentUpdatesPanel';
import { WhiteBoxSearchPanel } from './memory/WhiteBoxSearchPanel';

export type { MemoryStudioMode };

interface MemoryStudioViewProps {
  initialMode?: MemoryStudioMode;
  initialQuery?: string;
  refreshTick: number;
  onModeChange?: (mode: MemoryStudioMode) => void;
  onOpenMemory: (key: string) => void;
  onOpenWorkstream?: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
  onOpenInbox?: () => void;
}

export function MemoryStudioView({
  initialMode = 'map',
  initialQuery = '',
  refreshTick,
  onModeChange,
  onOpenMemory,
  onOpenWorkstream,
  onOpenInbox,
}: MemoryStudioViewProps) {
  const studio = useMemoryStudio(initialMode, initialQuery, refreshTick, onModeChange);
  const { walk, locate, constellation, recent } = studio;

  return (
    <div className="flex h-full flex-col overflow-hidden">
      <MemoryStudioHeader
        mode={studio.mode}
        overview={studio.overview}
        pendingInboxCount={studio.pendingInboxCount}
        onChangeMode={studio.changeMode}
        onShowIslands={() => {
          studio.changeMode('map');
          constellation.setDomainFilter('__islands__');
        }}
        onOpenInbox={onOpenInbox}
      />

      {studio.mode === 'navigate' && (
        <GraphWalkPanel
          traceId={walk.traceId}
          navHistory={walk.navHistory}
          navNodes={walk.navNodes}
          navWarnings={walk.navWarnings}
          navHint={walk.navHint}
          navLoading={walk.navLoading}
          feedbackToast={walk.feedbackToast}
          onReset={() => void walk.runNavigate([], 'init_set (roots)', true)}
          onJumpBreadcrumb={walk.jumpToBreadcrumb}
          onSendFeedback={(o) => void walk.sendFeedback(o)}
          onWalkParent={walk.walkToParent}
          onDrillDown={(key) => void walk.runNavigate([key], key)}
          onOpenMemory={onOpenMemory}
        />
      )}

      {studio.mode === 'map' && (
        <ConstellationMapPanel
          overview={studio.overview}
          domainFilter={constellation.domainFilter}
          edgeFilter={constellation.edgeFilter}
          mapSearch={constellation.mapSearch}
          spotlightKey={constellation.spotlightKey}
          spotlightNeighbors={constellation.spotlightNeighbors}
          mapPan={constellation.mapPan}
          mapZoom={constellation.mapZoom}
          mapDragRef={constellation.mapDragRef}
          layout={constellation.layout}
          visibleNodes={constellation.visibleNodes}
          visibleEdges={constellation.visibleEdges}
          onDomainFilterChange={constellation.setDomainFilter}
          onEdgeFilterChange={constellation.setEdgeFilter}
          onMapSearchChange={constellation.setMapSearch}
          onSpotlightChange={constellation.setSpotlightKey}
          onPanChange={constellation.setMapPan}
          onZoomChange={constellation.setMapZoom}
          onResetView={constellation.resetView}
          onWalkNode={studio.walkNode}
          onOpenMemory={onOpenMemory}
        />
      )}

      {studio.mode === 'recent' && (
        <RecentUpdatesPanel
          overview={studio.overview}
          recentSort={recent.recentSort}
          recentDomain={recent.recentDomain}
          recentLayer={recent.recentLayer}
          recentStatus={recent.recentStatus}
          recentSearch={recent.recentSearch}
          recentShowAll={recent.recentShowAll}
          recentFiltered={recent.recentFiltered}
          recentBuckets={recent.recentBuckets}
          onSortChange={recent.setRecentSort}
          onDomainChange={recent.setRecentDomain}
          onLayerChange={recent.setRecentLayer}
          onStatusChange={recent.setRecentStatus}
          onSearchChange={recent.setRecentSearch}
          onShowAll={() => recent.setRecentShowAll(true)}
          onWalkNode={studio.walkNode}
          onOpenMemory={onOpenMemory}
        />
      )}

      {studio.mode === 'locate' && (
        <WhiteBoxSearchPanel
          locateQuery={locate.locateQuery}
          locateScope={locate.locateScope}
          locateFile={locate.locateFile}
          locateSymbol={locate.locateSymbol}
          locatePattern={locate.locatePattern}
          locateRes={locate.locateRes}
          locateLoading={locate.locateLoading}
          copiedEvidenceId={locate.copiedEvidenceId}
          suggestedQueries={studio.suggestedQueries}
          initRootCount={studio.overview?.init_keys.length ?? 0}
          onQueryChange={locate.setLocateQuery}
          onScopeSelect={(sc) => {
            locate.setLocateScope(sc);
            void locate.runLocate(undefined, sc);
          }}
          onFileChange={locate.setLocateFile}
          onSymbolChange={locate.setLocateSymbol}
          onPatternChange={locate.setLocatePattern}
          onRunLocate={() => void locate.runLocate()}
          onRunSuggestion={(q) => {
            locate.setLocateQuery(q);
            void locate.runLocate(q);
          }}
          onCopyEvidenceId={locate.setCopiedEvidenceId}
          onWalkNode={studio.walkNode}
          onOpenMemory={onOpenMemory}
          onOpenWorkstream={onOpenWorkstream}
        />
      )}
    </div>
  );
}
