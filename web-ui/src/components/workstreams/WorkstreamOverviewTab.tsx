import type { TodoSortMode } from '../../lib/todoSort';
import type { TodoHandlerWorkstream } from '../../lib/workstreamDag';
import type {
  GraphOverviewNode,
  Todo,
  Workstream,
  WorkstreamRefMeta,
} from '../../types';
import { MarkdownView } from '../MarkdownView';
import { WorkstreamDagPanel } from '../WorkstreamDagPanel';
import type { ActiveArtifactState } from './useWorkstreamUiState';
import { WorkstreamArtifactsSection } from './WorkstreamArtifactsSection';
import { WorkstreamCautionsBar } from './WorkstreamCautionsBar';
import { WorkstreamGoalCard } from './WorkstreamGoalCard';
import type { TimelineFilter, UnifiedTimelineEntry, WorkstreamDetailBundle } from './workstreamModel';
import { WorkstreamStatusStrip } from './WorkstreamStatusStrip';
import { WorkstreamTimelineSection } from './WorkstreamTimelineSection';
import { WorkstreamTodosCard } from './WorkstreamTodosCard';

function FullStateDocSection({
  workstreamSlug,
  currentState,
  touchedFiles,
  highlightQuery,
  onClearHighlight,
  onCollapse,
}: {
  workstreamSlug: string;
  currentState: string;
  touchedFiles: string[];
  highlightQuery?: string | null;
  onClearHighlight?: () => void;
  onCollapse: () => void;
}) {
  return (
    <section className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5">
      <div className="mb-3 flex items-center justify-between border-b border-[var(--border-hairline)] pb-2.5">
        <span className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
          Full Living State Document
        </span>
        <button
          onClick={onCollapse}
          className="text-xs text-[var(--ink-muted)] hover:text-[var(--ink-primary)]"
        >
          Collapse
        </button>
      </div>
      <div className="max-h-[420px] overflow-y-auto pr-1">
        <MarkdownView
          content={currentState}
          highlightQuery={highlightQuery}
          highlightDocId={`ws-doc:${workstreamSlug}`}
          onClearHighlight={onClearHighlight}
        />
      </div>
      {touchedFiles.length > 0 && (
        <div className="mt-4 border-t border-[var(--border-hairline)] pt-3">
          <div className="text-[10px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
            Touched Files ({touchedFiles.length})
          </div>
          <div className="mt-1.5 flex flex-wrap gap-1.5">
            {touchedFiles.map((f, i) => (
              <span
                key={i}
                className="font-mono-code rounded border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[10px]"
              >
                {f}
              </span>
            ))}
          </div>
        </div>
      )}
    </section>
  );
}

export interface WorkstreamOverviewTabProps {
  detail: Workstream;
  bundle: WorkstreamDetailBundle;
  scopeGen?: number;
  goalRefs: WorkstreamRefMeta[];
  linkedMemories: GraphOverviewNode[];
  highlightQuery?: string | null;
  onClearHighlight?: () => void;
  visibleTodos: Todo[];
  doneCount: number;
  openCount: number;
  inProgressTodos: Todo[];
  openClaimedCount: number;
  hasSubWorkstreams: boolean;
  todoHandlersById: Map<string, TodoHandlerWorkstream[]>;
  visibleTimeline: UnifiedTimelineEntry[];
  cautionsOpen: boolean;
  newCaution: string;
  addingCaution?: boolean;
  showFullDoc: boolean;
  expandedIds: Record<string, boolean>;
  tlFilter: TimelineFilter;
  tlSort: 'desc' | 'asc';
  artifactState: ActiveArtifactState;
  wsTodoFilter: 'open' | 'blocked' | 'done' | 'all';
  wsTodoSort: TodoSortMode;
  wsTodoSearch: string;
  onToggleCautions: () => void;
  onNewCautionChange: (v: string) => void;
  onAddCaution: () => void;
  onRemoveCaution: (c: string, index: number) => void;
  onOpenSubWorkstream: (slug: string) => void;
  onExpandFullDag: () => void;
  onOpenRef: (refId: string) => void;
  onOpenMemory: (key: string) => void;
  onTodoFilterChange: (f: 'open' | 'blocked' | 'done' | 'all') => void;
  onTodoSortChange: (s: TodoSortMode) => void;
  onTodoSearchChange: (q: string) => void;
  onClearBlockers: () => void;
  onToggleTodoStatus: (t: Todo) => void;
  onToggleExpand: (id: string) => void;
  onViewTodo: (t: Todo) => void;
  onEditTodo: (t: Todo) => void;
  onDeleteTodo: (t: Todo) => void;
  onOpenHandlerWorkstream: (slug: string) => void;
  onToggleFullDoc: () => void;
  onToggleArtifactPreview: (uri: string, version: string) => void;
  onTimelineFilterChange: (f: TimelineFilter) => void;
  onToggleTimelineSort: () => void;
}

export function WorkstreamOverviewTab(p: WorkstreamOverviewTabProps) {
  const touchedFiles = p.detail.touched_files ?? [];
  return (
    <div className="flex-1 overflow-y-auto p-3.5 sm:p-6">
      <div className="mx-auto max-w-6xl space-y-5">
        <WorkstreamCautionsBar
          cautions={p.detail.cautions ?? []}
          inheritedCautions={p.bundle.inheritedCautions}
          parentWorkstream={p.bundle.parentWorkstream}
          pendingCorrections={p.bundle.pendingCorrections}
          cautionsOpen={p.cautionsOpen}
          newCaution={p.newCaution}
          addingCaution={p.addingCaution}
          onToggleOpen={p.onToggleCautions}
          onNewCautionChange={p.onNewCautionChange}
          onAddCaution={p.onAddCaution}
          onRemoveCaution={p.onRemoveCaution}
        />

        {p.bundle.subDag && p.bundle.subDag.nodes.length > 0 && (
          <WorkstreamDagPanel
            dag={p.bundle.subDag}
            compact
            onOpenWorkstream={p.onOpenSubWorkstream}
            onExpandFull={p.onExpandFullDag}
          />
        )}

        <div className="grid gap-4 lg:grid-cols-12">
          <WorkstreamGoalCard
            detail={p.detail}
            goalRefs={p.goalRefs}
            linkedMemories={p.linkedMemories}
            highlightQuery={p.highlightQuery}
            onOpenRef={p.onOpenRef}
            onOpenMemory={p.onOpenMemory}
          />
          <WorkstreamTodosCard
            detail={p.detail}
            todos={p.bundle.todos}
            visibleTodos={p.visibleTodos}
            doneCount={p.doneCount}
            openCount={p.openCount}
            openClaimedCount={p.openClaimedCount}
            hasSubWorkstreams={p.hasSubWorkstreams}
            todoHandlersById={p.todoHandlersById}
            expandedIds={p.expandedIds}
            wsTodoFilter={p.wsTodoFilter}
            wsTodoSort={p.wsTodoSort}
            wsTodoSearch={p.wsTodoSearch}
            onFilterChange={p.onTodoFilterChange}
            onSortChange={p.onTodoSortChange}
            onSearchChange={p.onTodoSearchChange}
            onClearBlockers={p.onClearBlockers}
            onToggleTodoStatus={p.onToggleTodoStatus}
            onToggleExpand={p.onToggleExpand}
            onViewTodo={p.onViewTodo}
            onEditTodo={p.onEditTodo}
            onDeleteTodo={p.onDeleteTodo}
            onOpenWorkstream={p.onOpenHandlerWorkstream}
          />
        </div>

        <WorkstreamStatusStrip
          detail={p.detail}
          doneCount={p.doneCount}
          openCount={p.openCount}
          inProgressTodos={p.inProgressTodos}
          showFullDoc={p.showFullDoc}
          onToggleFullDoc={p.onToggleFullDoc}
        />

        <WorkstreamArtifactsSection
          workstreamId={p.detail.id}
          structuredArtifacts={p.bundle.structuredArtifacts}
          artifactState={p.artifactState}
          onTogglePreview={p.onToggleArtifactPreview}
        />

        {p.showFullDoc && (
          <FullStateDocSection
            workstreamSlug={p.detail.slug}
            currentState={p.detail.current_state}
            touchedFiles={touchedFiles}
            highlightQuery={p.highlightQuery}
            onClearHighlight={p.onClearHighlight}
            onCollapse={p.onToggleFullDoc}
          />
        )}

        <WorkstreamTimelineSection
          workstreamId={p.detail.id}
          workstreamSlug={p.detail.slug}
          scopeGen={p.scopeGen}
          visibleTimeline={p.visibleTimeline}
          activitySummary={p.bundle.activitySummary}
          tlFilter={p.tlFilter}
          tlSort={p.tlSort}
          expandedIds={p.expandedIds}
          onFilterChange={p.onTimelineFilterChange}
          onToggleSort={p.onToggleTimelineSort}
          onToggleExpand={p.onToggleExpand}
          onOpenRef={p.onOpenRef}
          onOpenMemory={p.onOpenMemory}
        />
      </div>
    </div>
  );
}
