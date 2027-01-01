import type { NavEntry } from '../app/routing';
import { useMemoryStudio, type LocateScope, type MemoryStudioMode } from './memory/useMemoryStudio';
import { MemoryStudioHeader } from './memory/MemoryStudioHeader';
import { GraphWalkPanel } from './memory/GraphWalkPanel';
import { ConstellationMapPanel } from './memory/ConstellationMapPanel';
import { RecentUpdatesPanel } from './memory/RecentUpdatesPanel';
import { WhiteBoxSearchPanel } from './memory/WhiteBoxSearchPanel';

export type { MemoryStudioMode };

interface MemoryStudioViewProps {
  initialMode?: MemoryStudioMode;
  initialQuery?: string;
  initialLocateScope?: LocateScope;
  searchNonce?: number;
  scopeGen?: number;
  refreshTick: number;
  onModeChange?: (mode: MemoryStudioMode) => void;
  onQueryChange?: (query: string, scope?: LocateScope) => void;
  onOpenMemory: (key: string) => void;
  onOpenWorkstream?: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
  onNavigateResult?: (patch: Partial<NavEntry>) => void;
  onOpenInbox?: () => void;
}

export function MemoryStudioView({
  initialMode, initialQuery = '', initialLocateScope = 'all', searchNonce = 0, scopeGen = 0,
  refreshTick, onModeChange, onQueryChange, onOpenMemory, onOpenWorkstream, onNavigateResult, onOpenInbox,
}: MemoryStudioViewProps) {
  const effectiveInitialMode: MemoryStudioMode = initialMode ?? (initialQuery ? 'locate' : 'map');
  const studio = useMemoryStudio(
    effectiveInitialMode, initialQuery, refreshTick, onModeChange,
    onQueryChange, searchNonce, scopeGen, initialLocateScope
  );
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
          foldedColdCount={walk.foldedColdCount}
          navLoading={walk.navLoading}
          navError={walk.navError}
          feedbackToast={walk.feedbackToast}
          feedbackError={walk.feedbackError}
          feedbackBusy={walk.feedbackBusy}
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
          scopeGen={scopeGen}
          overview={studio.overview}
          overviewError={studio.overviewError}
          onRetryOverview={studio.retryOverview}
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
          overviewError={studio.overviewError}
          onRetryOverview={studio.retryOverview}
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
          committedQuery={locate.committedQuery}
          locateScope={locate.locateScope}
          locateFile={locate.locateFile}
          locateSymbol={locate.locateSymbol}
          locatePattern={locate.locatePattern}
          locateRes={locate.locateRes}
          locateLoading={locate.locateLoading}
          locateError={locate.locateError}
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
          onNavigateResult={onNavigateResult}
        />
      )}
    </div>
  );
}
