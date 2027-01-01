import type { StatusResponse } from '../../types';

export function createMemoryStorage(): Storage {
  const store = new Map<string, string>();
  return {
    get length() {
      return store.size;
    },
    clear() {
      store.clear();
    },
    getItem(key: string) {
      return store.has(key) ? store.get(key)! : null;
    },
    key(index: number) {
      return Array.from(store.keys())[index] ?? null;
    },
    removeItem(key: string) {
      store.delete(key);
    },
    setItem(key: string, value: string) {
      store.set(key, String(value));
    },
  };
}

export const sampleStatus: StatusResponse = {
  app: 'Chaosfold',
  home: '/Users/dev/.chaosfold',
  http_port: 23653,
  replica: {
    replica_id: 'rep_abcdef1234567890',
    device_label: 'workstation-1',
    hw_fingerprint_sha256: 'deadbeef',
    created_at: '2026-01-16T00:00:00Z',
    schema_v: 1,
  },
  counts: {
    workstreams: 4,
    workstream_refs: 12,
    todos: 7,
    memories: 23,
    memory_edges: 31,
    learnings: 9,
    timeline_events: 18,
    assets: 5,
    recipes: 3,
    eval_cases: 11,
  },
  init_memory_count: 3,
  active_sessions: [],
};

export function StubNowDashboard({
  status,
  refreshTick,
  onNavigateTab,
  onOpenDailyDate,
  onOpenWorkstream,
  onOpenMemory,
}: {
  status: StatusResponse | null;
  refreshTick: number;
  onNavigateTab: (tab: string) => void;
  onOpenDailyDate?: (date: string) => void;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
  onOpenMemory: (key: string) => void;
}) {
  return (
    <div data-testid="now-dashboard">
      <span data-testid="now-tick">{refreshTick}</span>
      <span data-testid="now-home">{status?.home ?? 'no-status'}</span>
      <button onClick={() => onNavigateTab('inbox')}>now-go-inbox</button>
      <button onClick={() => onNavigateTab('memory')}>now-go-memory</button>
      <button onClick={() => onNavigateTab('workstreams')}>now-view-all-ws</button>
      <button onClick={() => onOpenDailyDate?.('2026-01-29')}>now-open-daily-date</button>
      <button onClick={() => onOpenWorkstream('ws-default')}>now-open-ws-default</button>
      <button onClick={() => onOpenWorkstream('ws-canvas', 'canvas')}>now-open-ws-canvas</button>
      <button onClick={() => onOpenMemory('mem.from.now')}>now-open-mem</button>
    </div>
  );
}

export function StubDailyView({
  initialDate,
  refreshTick,
  onDateChange,
  onOpenWorkstream,
  onOpenMemory,
}: {
  initialDate?: string | null;
  refreshTick: number;
  onDateChange?: (d: string) => void;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
  onOpenMemory: (key: string) => void;
}) {
  return (
    <div data-testid="daily-view">
      <span data-testid="daily-tick">{refreshTick}</span>
      <span data-testid="daily-init-date">{initialDate ?? 'today'}</span>
      <button onClick={() => onDateChange?.('2026-01-14')}>daily-set-date</button>
      <button onClick={() => onOpenWorkstream('ws-from-daily')}>daily-open-ws-default</button>
      <button onClick={() => onOpenWorkstream('ws-from-daily', 'refs')}>daily-open-ws-refs</button>
      <button onClick={() => onOpenMemory('mem.from.daily')}>daily-open-mem</button>
    </div>
  );
}

export function StubWorkstreamsView({
  initialSlug,
  initialMode,
  initialStatusFilter = 'active',
  refreshTick,
  onSelectWorkstream,
  onStatusFilterChange,
  onOpenMemory,
  onOpenAsset,
}: {
  initialSlug: string | null;
  initialMode: 'overview' | 'dag' | 'canvas' | 'refs' | 'assets' | 'views';
  initialStatusFilter?: 'active' | 'done' | 'all';
  refreshTick: number;
  onSelectWorkstream?: (
    slug: string,
    mode: 'overview' | 'dag' | 'canvas' | 'refs' | 'assets' | 'views'
  ) => void;
  onStatusFilterChange?: (status: 'active' | 'done' | 'all') => void;
  onOpenMemory: (key: string) => void;
  onOpenAsset?: (assetId: string) => void;
}) {
  return (
    <div data-testid="workstreams-view">
      <span data-testid="ws-slug">{initialSlug ?? 'none'}</span>
      <span data-testid="ws-mode">{initialMode}</span>
      <span data-testid="ws-status">{initialStatusFilter}</span>
      <span data-testid="ws-tick">{refreshTick}</span>
      <button onClick={() => onSelectWorkstream?.('ws-picked', 'canvas')}>ws-select-picked</button>
      <button onClick={() => onStatusFilterChange?.('done')}>ws-status-done</button>
      <button onClick={() => onStatusFilterChange?.('active')}>ws-status-active</button>
      <button onClick={() => onOpenMemory('mem.from.ws')}>ws-open-mem</button>
      <button onClick={() => onOpenAsset?.('ast_from_ws')}>ws-open-asset</button>
    </div>
  );
}

export function StubDynamicView({
  initialViewUri,
  refreshTick,
  onSelectView,
  onOpenMemory,
}: {
  initialViewUri?: string | null;
  refreshTick: number;
  onSelectView?: (uri: string) => void;
  onOpenMemory: (key: string) => void;
}) {
  return (
    <div data-testid="dynamic-view">
      <span data-testid="view-uri">{initialViewUri ?? 'none'}</span>
      <span data-testid="view-tick">{refreshTick}</span>
      <button onClick={() => onSelectView?.('view://shared/ops/slo_monitor')}>
        view-select-monitor
      </button>
      <button onClick={() => onOpenMemory('mem.from.view')}>view-open-mem</button>
    </div>
  );
}

export function StubMemoryStudioView({
  initialMode,
  initialQuery,
  refreshTick,
  onModeChange,
  onOpenMemory,
  onOpenWorkstream,
  onOpenInbox,
}: {
  initialMode: 'navigate' | 'map' | 'recent' | 'locate';
  initialQuery: string;
  refreshTick: number;
  onModeChange?: (mode: 'navigate' | 'map' | 'recent' | 'locate') => void;
  onOpenMemory: (key: string) => void;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
  onOpenInbox?: () => void;
}) {
  return (
    <div data-testid="memory-studio-view">
      <span data-testid="mem-mode">{initialMode}</span>
      <span data-testid="mem-query">{initialQuery}</span>
      <span data-testid="mem-tick">{refreshTick}</span>
      <button onClick={() => onModeChange?.('recent')}>studio-mode-recent</button>
      <button onClick={() => onOpenMemory('mem.from.studio')}>studio-open-mem</button>
      <button onClick={() => onOpenWorkstream('ws-from-mem-default')}>
        studio-open-ws-default
      </button>
      <button onClick={() => onOpenWorkstream('ws-from-mem-refs', 'refs')}>
        studio-open-ws-refs
      </button>
      <button onClick={() => onOpenInbox?.()}>studio-open-inbox</button>
    </div>
  );
}

export function StubSkillsView({
  initialSkill,
  initialFile,
  refreshTick,
  onSelectSkill,
  onOpenMemory,
}: {
  initialSkill?: string | null;
  initialFile?: string | null;
  refreshTick: number;
  onSelectSkill?: (slug: string, file: string) => void;
  onOpenMemory: (key: string) => void;
}) {
  return (
    <div data-testid="skills-view">
      <span data-testid="skill-slug">{initialSkill ?? 'none'}</span>
      <span data-testid="skill-file">{initialFile ?? 'default'}</span>
      <span data-testid="skill-tick">{refreshTick}</span>
      <button onClick={() => onSelectSkill?.('quality-audit', 'SKILL.md')}>
        skill-select-root
      </button>
      <button onClick={() => onSelectSkill?.('quality-audit', 'scripts/audit.sh')}>
        skill-select-script
      </button>
      <button onClick={() => onOpenMemory('mem.from.skills')}>skills-open-mem</button>
    </div>
  );
}

export function StubInboxEvalsView({
  refreshTick,
  onOpenMemory,
}: {
  refreshTick: number;
  onOpenMemory: (key: string) => void;
}) {
  return (
    <div data-testid="inbox-evals-view">
      <span data-testid="inbox-tick">{refreshTick}</span>
      <button onClick={() => onOpenMemory('mem.from.inbox')}>inbox-open-mem</button>
    </div>
  );
}

export function StubAssetsSqlView({
  initialAssetId,
  refreshTick,
  onSelectAsset,
  onOpenMemory,
}: {
  initialAssetId?: string | null;
  refreshTick: number;
  onSelectAsset?: (assetId: string) => void;
  onOpenMemory: (key: string) => void;
}) {
  return (
    <div data-testid="assets-sql-view">
      <span data-testid="assets-init-id">{initialAssetId ?? 'none'}</span>
      <button onClick={() => onSelectAsset?.('ast_picked')}>assets-select-picked</button>
      <span data-testid="assets-tick">{refreshTick}</span>
      <button onClick={() => onOpenMemory('mem.from.assets')}>assets-open-mem</button>
    </div>
  );
}

export function StubMemoryInspector({
  memoryKey,
  canGoBack,
  onBack,
  onClose,
  onOpenMemory,
  onOpenSkill,
  onUpdated,
}: {
  memoryKey: string | null;
  canGoBack?: boolean;
  onBack?: () => void;
  onClose: () => void;
  onOpenMemory: (key: string) => void;
  onOpenSkill?: (slug: string) => void;
  onUpdated: () => void;
}) {
  return (
    <div data-testid="memory-inspector">
      <span data-testid="inspector-key">{memoryKey ?? 'closed'}</span>
      <span data-testid="inspector-can-back">{String(Boolean(canGoBack))}</span>
      <button onClick={() => onBack?.()}>inspector-back</button>
      <button onClick={onClose}>inspector-close</button>
      <button onClick={() => onOpenMemory('mem.linked')}>inspector-open-linked</button>
      <button onClick={() => onOpenSkill?.('quality-audit')}>inspector-open-skill</button>
      <button onClick={onUpdated}>inspector-updated</button>
    </div>
  );
}

export function StubSystemStatusModal({
  open,
  status,
  sseConnected,
  onClose,
}: {
  open: boolean;
  status: StatusResponse | null;
  sseConnected: boolean;
  onClose: () => void;
}) {
  return (
    <div data-testid="system-status-modal">
      <span data-testid="system-open">{String(open)}</span>
      <span data-testid="system-sse">{String(sseConnected)}</span>
      <span data-testid="system-app">{status?.app ?? 'none'}</span>
      <button onClick={onClose}>system-close</button>
    </div>
  );
}
