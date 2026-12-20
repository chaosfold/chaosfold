import { describe, it, expect, vi, beforeEach, afterAll } from 'vitest';
import { render, screen, fireEvent, waitFor, act } from '@testing-library/react';
import type { ServerEvent, StatusResponse } from './types';

function createMemoryStorage(): Storage {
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

vi.mock('./lib/api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('./lib/api')>();
  return {
    ...actual,
    bootstrapAuthFromUrl: vi.fn(),
    exchangeToken: vi.fn(),
    setActiveScopeFilter: vi.fn(),
    setActiveSpace: vi.fn(),
    subscribeEvents: vi.fn(),
    api: {
      ...actual.api,
      status: vi.fn(),
      listSpaces: vi.fn(),
      listScopes: vi.fn(),
    },
  };
});

vi.mock('./components/NowDashboard', () => ({
  NowDashboard: ({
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
  }) => (
    <div data-testid="now-dashboard">
      <span data-testid="now-tick">{refreshTick}</span>
      <span data-testid="now-home">{status?.home ?? 'no-status'}</span>
      <button onClick={() => onNavigateTab('inbox')}>now-go-inbox</button>
      <button onClick={() => onNavigateTab('workstreams')}>now-view-all-ws</button>
      <button onClick={() => onOpenDailyDate?.('2026-01-29')}>now-open-daily-date</button>
      <button onClick={() => onOpenWorkstream('ws-default')}>now-open-ws-default</button>
      <button onClick={() => onOpenWorkstream('ws-canvas', 'canvas')}>now-open-ws-canvas</button>
      <button onClick={() => onOpenMemory('mem.from.now')}>now-open-mem</button>
    </div>
  ),
}));

vi.mock('./components/DailyView', () => ({
  DailyView: ({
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
  }) => (
    <div data-testid="daily-view">
      <span data-testid="daily-tick">{refreshTick}</span>
      <span data-testid="daily-init-date">{initialDate ?? 'today'}</span>
      <button onClick={() => onDateChange?.('2026-01-14')}>daily-set-date</button>
      <button onClick={() => onOpenWorkstream('ws-from-daily')}>daily-open-ws-default</button>
      <button onClick={() => onOpenWorkstream('ws-from-daily', 'refs')}>daily-open-ws-refs</button>
      <button onClick={() => onOpenMemory('mem.from.daily')}>daily-open-mem</button>
    </div>
  ),
}));

vi.mock('./components/WorkstreamsView', () => ({
  WorkstreamsView: ({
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
  }) => (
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
  ),
}));

vi.mock('./components/DynamicView', () => ({
  DynamicView: ({
    initialViewUri,
    refreshTick,
    onSelectView,
    onOpenMemory,
  }: {
    initialViewUri?: string | null;
    refreshTick: number;
    onSelectView?: (uri: string) => void;
    onOpenMemory: (key: string) => void;
  }) => (
    <div data-testid="dynamic-view">
      <span data-testid="view-uri">{initialViewUri ?? 'none'}</span>
      <span data-testid="view-tick">{refreshTick}</span>
      <button onClick={() => onSelectView?.('view://shared/ops/slo_monitor')}>
        view-select-monitor
      </button>
      <button onClick={() => onOpenMemory('mem.from.view')}>view-open-mem</button>
    </div>
  ),
}));

vi.mock('./components/MemoryStudioView', () => ({
  MemoryStudioView: ({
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
  }) => (
    <div data-testid="memory-studio-view">
      <span data-testid="mem-mode">{initialMode}</span>
      <span data-testid="mem-query">{initialQuery}</span>
      <span data-testid="mem-tick">{refreshTick}</span>
      <button onClick={() => onModeChange?.('recent')}>studio-mode-recent</button>
      <button onClick={() => onOpenMemory('mem.from.studio')}>studio-open-mem</button>
      <button onClick={() => onOpenWorkstream('ws-from-mem-default')}>studio-open-ws-default</button>
      <button onClick={() => onOpenWorkstream('ws-from-mem-refs', 'refs')}>studio-open-ws-refs</button>
      <button onClick={() => onOpenInbox?.()}>studio-open-inbox</button>
    </div>
  ),
}));

vi.mock('./components/SkillsView', () => ({
  SkillsView: ({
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
  }) => (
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
  ),
}));

vi.mock('./components/InboxEvalsView', () => ({
  InboxEvalsView: ({
    refreshTick,
    onOpenMemory,
  }: {
    refreshTick: number;
    onOpenMemory: (key: string) => void;
  }) => (
    <div data-testid="inbox-evals-view">
      <span data-testid="inbox-tick">{refreshTick}</span>
      <button onClick={() => onOpenMemory('mem.from.inbox')}>inbox-open-mem</button>
    </div>
  ),
}));

vi.mock('./components/AssetsSqlView', () => ({
  AssetsSqlView: ({
    initialAssetId,
    refreshTick,
    onSelectAsset,
    onOpenMemory,
  }: {
    initialAssetId?: string | null;
    refreshTick: number;
    onSelectAsset?: (assetId: string) => void;
    onOpenMemory: (key: string) => void;
  }) => (
    <div data-testid="assets-sql-view">
      <span data-testid="assets-init-id">{initialAssetId ?? 'none'}</span>
      <button onClick={() => onSelectAsset?.('ast_picked')}>assets-select-picked</button>
      <span data-testid="assets-tick">{refreshTick}</span>
      <button onClick={() => onOpenMemory('mem.from.assets')}>assets-open-mem</button>
    </div>
  ),
}));

vi.mock('./components/MemoryInspector', () => ({
  MemoryInspector: ({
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
  }) => (
    <div data-testid="memory-inspector">
      <span data-testid="inspector-key">{memoryKey ?? 'closed'}</span>
      <span data-testid="inspector-can-back">{String(Boolean(canGoBack))}</span>
      <button onClick={() => onBack?.()}>inspector-back</button>
      <button onClick={onClose}>inspector-close</button>
      <button onClick={() => onOpenMemory('mem.linked')}>inspector-open-linked</button>
      <button onClick={() => onOpenSkill?.('quality-audit')}>inspector-open-skill</button>
      <button onClick={onUpdated}>inspector-updated</button>
    </div>
  ),
}));

vi.mock('./components/SystemStatusModal', () => ({
  SystemStatusModal: ({
    open,
    status,
    sseConnected,
    onClose,
  }: {
    open: boolean;
    status: StatusResponse | null;
    sseConnected: boolean;
    onClose: () => void;
  }) => (
    <div data-testid="system-status-modal">
      <span data-testid="system-open">{String(open)}</span>
      <span data-testid="system-sse">{String(sseConnected)}</span>
      <span data-testid="system-app">{status?.app ?? 'none'}</span>
      <button onClick={onClose}>system-close</button>
    </div>
  ),
}));

import App, { App as NamedApp } from './App';
import {
  api,
  ApiError,
  bootstrapAuthFromUrl,
  exchangeToken,
  setActiveScopeFilter,
  setActiveSpace,
  subscribeEvents,
} from './lib/api';

const sampleStatus: StatusResponse = {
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

describe('App', () => {
  let mockUnsub: ReturnType<typeof vi.fn>;
  let sseOnEvent: ((ev: ServerEvent) => void) | null;
  let sseOnStatus: ((connected: boolean) => void) | null;

  beforeEach(() => {
    vi.stubGlobal('localStorage', createMemoryStorage());
    window.history.replaceState({}, '', '/');
    document.documentElement.classList.remove('dark');
    mockUnsub = vi.fn();
    sseOnEvent = null;
    sseOnStatus = null;

    vi.mocked(bootstrapAuthFromUrl).mockResolvedValue(false);
    vi.mocked(exchangeToken).mockResolvedValue(true);
    vi.mocked(setActiveSpace).mockClear();
    vi.mocked(api.listSpaces).mockResolvedValue({
      active_space: 'default',
      spaces: [],
    });
    vi.mocked(setActiveScopeFilter).mockReset();
    vi.mocked(api.status).mockResolvedValue(sampleStatus);
    vi.mocked(api.listScopes).mockResolvedValue({ scopes: [], scope_mode: 'layered' });
    vi.mocked(subscribeEvents).mockImplementation((onEvent, onStatus) => {
      sseOnEvent = onEvent;
      sseOnStatus = onStatus ?? null;
      return mockUnsub;
    });
  });

  afterAll(() => {
    vi.unstubAllGlobals();
  });

  it('exports App as both named and default export', () => {
    expect(App).toBe(NamedApp);
  });

  it('shows booting indicator while authenticating and does not subscribe to SSE yet', async () => {
    let resolveBootstrap!: (val: boolean) => void;
    vi.mocked(bootstrapAuthFromUrl).mockImplementationOnce(
      () =>
        new Promise<boolean>((resolve) => {
          resolveBootstrap = resolve;
        })
    );

    render(<App />);
    expect(screen.getByText('Connecting to local Chaosfold daemon…')).toBeInTheDocument();
    expect(subscribeEvents).not.toHaveBeenCalled();

    await act(async () => {
      resolveBootstrap(false);
    });

    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
      expect(subscribeEvents).toHaveBeenCalledTimes(1);
    });
    expect(subscribeEvents).toHaveBeenCalledTimes(1);
  });

  it('handles 401 locked state, invalid token error, non-Enter key, and Enter/click unlock flows', async () => {
    vi.mocked(api.status).mockRejectedValueOnce(new ApiError(401, 'Unauthorized'));

    render(<App />);

    await waitFor(() => {
      expect(screen.getByText('Unlock Local Chaosfold Workbench')).toBeInTheDocument();
    });
    expect(screen.getByTestId('chaosfold-brand-mark')).toBeInTheDocument();
    expect(screen.queryByText('Unauthorized')).not.toBeInTheDocument();

    const tokenInput = screen.getByPlaceholderText('Paste 64-char local auth token…');

    // Non-Enter keydown should not submit
    fireEvent.keyDown(tokenInput, { key: 'Escape' });
    expect(exchangeToken).not.toHaveBeenCalled();

    // Failed token exchange via button click
    vi.mocked(exchangeToken).mockResolvedValueOnce(false);
    fireEvent.change(tokenInput, { target: { value: 'bad-token' } });
    fireEvent.click(screen.getByRole('button', { name: 'Unlock Workbench' }));

    await waitFor(() => {
      expect(
        screen.getByText(
          'Invalid token. Copy the token from ~/.chaosfold/run/auth.token or run `chaosfold ui`.'
        )
      ).toBeInTheDocument();
    });
    expect(exchangeToken).toHaveBeenCalledWith('bad-token');

    // Successful token exchange via Enter key
    vi.mocked(exchangeToken).mockResolvedValueOnce(true);
    vi.mocked(api.status).mockResolvedValueOnce(sampleStatus);
    fireEvent.change(tokenInput, { target: { value: 'good-token-64' } });
    fireEvent.keyDown(tokenInput, { key: 'Enter' });

    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
      expect(subscribeEvents).toHaveBeenCalledTimes(1);
    });
    expect(screen.getByTestId('chaosfold-brand-mark')).toBeInTheDocument();
    expect(exchangeToken).toHaveBeenCalledWith('good-token-64');
  });

  it('shows expired pairing code message on lock screen when ?pair= bootstrap fails', async () => {
    window.history.replaceState({}, '', '/?pair=pair_expired_demo');
    vi.mocked(bootstrapAuthFromUrl).mockResolvedValueOnce(false);
    vi.mocked(api.status).mockRejectedValueOnce(new ApiError(401, 'Unauthorized'));
    render(<App />);
    await waitFor(() => {
      expect(screen.getByText('Unlock Local Chaosfold Workbench')).toBeInTheDocument();
      expect(screen.getByText(/Pairing link expired or already used/)).toBeInTheDocument();
    });
  });

  it('displays offline retry card (not token prompt) for non-401 boot errors and recovers on Retry Connection', async () => {
    vi.mocked(api.status).mockRejectedValueOnce(new ApiError(500, 'Daemon HTTP 500'));
    const first = render(<App />);
    await waitFor(() => {
      expect(screen.getByText('Chaosfold Daemon Unreachable')).toBeInTheDocument();
      expect(screen.getByText('Daemon HTTP 500')).toBeInTheDocument();
    });
    expect(screen.queryByText('Unlock Local Chaosfold Workbench')).not.toBeInTheDocument();
    first.unmount();

    vi.mocked(api.status).mockRejectedValueOnce(new Error('Network timeout'));
    const second = render(<App />);
    await waitFor(() => {
      expect(screen.getByText('Network timeout')).toBeInTheDocument();
    });
    second.unmount();

    vi.mocked(api.status).mockRejectedValueOnce('string-failure');
    render(<App />);
    await waitFor(() => {
      expect(screen.getByText('Cannot reach local daemon')).toBeInTheDocument();
    });

    vi.mocked(api.status).mockResolvedValueOnce(sampleStatus);
    fireEvent.click(screen.getByRole('button', { name: 'Retry Connection' }));
    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
    });
  });

  it('preserves unlocked ready session across transient non-401 errors, supports Retry & SSE recovery, and locks only on 401', async () => {
    render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
      expect(subscribeEvents).toHaveBeenCalledTimes(1);
    });

    // SSE status true when no connErr is active does not trigger extra status reload
    act(() => {
      sseOnStatus?.(true);
    });
    expect(screen.getByText('Live')).toBeInTheDocument();

    // 1) Transient Error during mid-session SSE event keeps dashboard mounted and shows banner
    vi.mocked(api.status).mockRejectedValueOnce(new Error('Tailscale tunnel blip'));
    await act(async () => {
      sseOnEvent?.({ event_type: 'todo_updated', entity_id: 'tod_1' } as ServerEvent);
    });
    await waitFor(() => {
      expect(
        screen.getByText(/Connection interrupted \(Tailscale tunnel blip\)/)
      ).toBeInTheDocument();
    });
    expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
    expect(screen.queryByText('Unlock Local Chaosfold Workbench')).not.toBeInTheDocument();
    expect(screen.getByText('Syncing')).toBeInTheDocument();

    // Manual Retry clears banner and keeps session ready
    vi.mocked(api.status).mockResolvedValueOnce(sampleStatus);
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await waitFor(() => {
      expect(screen.queryByRole('status')).not.toBeInTheDocument();
    });

    // 2) Non-Error rejection sets fallback message, and SSE onopen (`onStatus(true)`) auto-recovers
    vi.mocked(api.status).mockRejectedValueOnce('socket-reset');
    await act(async () => {
      sseOnEvent?.({ event_type: 'todo_updated', entity_id: 'tod_2' } as ServerEvent);
    });
    await waitFor(() => {
      expect(
        screen.getByText(/Connection interrupted \(Cannot reach local daemon\)/)
      ).toBeInTheDocument();
    });

    act(() => {
      sseOnStatus?.(false);
    });
    vi.mocked(api.status).mockResolvedValueOnce(sampleStatus);
    await act(async () => {
      sseOnStatus?.(true);
    });
    await waitFor(() => {
      expect(screen.queryByRole('status')).not.toBeInTheDocument();
    });

    // 3) Genuine HTTP 401 transitions to locked screen and clears any active connErr
    vi.mocked(api.status).mockRejectedValueOnce(new Error('Brief drop'));
    await act(async () => {
      sseOnEvent?.({ event_type: 'todo_updated', entity_id: 'tod_3' } as ServerEvent);
    });
    await waitFor(() => {
      expect(screen.getByRole('status')).toBeInTheDocument();
    });

    vi.mocked(api.status).mockRejectedValueOnce(new ApiError(401, 'Session expired'));
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await waitFor(() => {
      expect(screen.getByText('Unlock Local Chaosfold Workbench')).toBeInTheDocument();
    });
    expect(screen.queryByRole('status')).not.toBeInTheDocument();
  });

  it('defaults to dark mode and toggles cleanly between dark and light modes', async () => {
    render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
      expect(subscribeEvents).toHaveBeenCalledTimes(1);
    });

    expect(document.documentElement.classList.contains('dark')).toBe(true);
    expect(localStorage.getItem('wb_theme')).toBe('dark');

    const toLightBtn = screen.getByTitle('Switch to Paper Light');
    fireEvent.click(toLightBtn);

    expect(document.documentElement.classList.contains('dark')).toBe(false);
    expect(localStorage.getItem('wb_theme')).toBe('light');

    const toDarkBtn = screen.getByTitle('Switch to Obsidian Dark');
    fireEvent.click(toDarkBtn);

    expect(document.documentElement.classList.contains('dark')).toBe(true);
    expect(localStorage.getItem('wb_theme')).toBe('dark');
  });

  it('starts in light mode when wb_theme is saved as light', async () => {
    localStorage.setItem('wb_theme', 'light');
    render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
      expect(subscribeEvents).toHaveBeenCalledTimes(1);
    });

    expect(document.documentElement.classList.contains('dark')).toBe(false);
    expect(screen.getByTitle('Switch to Obsidian Dark')).toBeInTheDocument();
  });

  it('navigates across all tabs without count badges and wires all child view callbacks', async () => {
    render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
      expect(subscribeEvents).toHaveBeenCalledTimes(1);
    });

    // Top-bar nav tabs render streamlined single-word labels without numeric count badges
    expect(screen.getByRole('button', { name: 'Workstreams' })).toHaveTextContent(/^Workstreams$/);
    expect(screen.getByRole('button', { name: 'Memory' })).toHaveTextContent(/^Memory$/);
    expect(screen.getByRole('button', { name: 'Skills' })).toHaveTextContent(/^Skills$/);
    expect(screen.getByRole('button', { name: 'Inbox' })).toHaveTextContent(/^Inbox$/);
    expect(screen.getByRole('button', { name: 'Assets' })).toHaveTextContent(/^Assets$/);

    // NowDashboard callbacks: onOpenMemory, onOpenWorkstream (default mode & explicit mode), onNavigateTab
    fireEvent.click(screen.getByText('now-open-mem'));
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('mem.from.now');

    fireEvent.click(screen.getByText('now-open-ws-default'));
    expect(screen.getByTestId('workstreams-view')).toBeInTheDocument();
    expect(screen.getByTestId('ws-slug')).toHaveTextContent('ws-default');
    expect(screen.getByTestId('ws-mode')).toHaveTextContent('overview');

    // WorkstreamsView callbacks: onOpenMemory & onOpenAsset (deep-links to ?tab=assets&asset=ast_from_ws)
    fireEvent.click(screen.getByText('ws-open-mem'));
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('mem.from.ws');
    fireEvent.click(screen.getByText('ws-open-asset'));
    expect(screen.getByTestId('assets-sql-view')).toBeInTheDocument();
    expect(screen.getByTestId('assets-init-id')).toHaveTextContent('ast_from_ws');
    expect(window.location.search).toBe('?tab=assets&asset=ast_from_ws');
    fireEvent.click(screen.getByText('assets-select-picked'));
    expect(window.location.search).toBe('?tab=assets&asset=ast_picked');

    // Brand button navigates back to Now
    fireEvent.click(screen.getByRole('button', { name: /Chaosfold/i }));
    expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();

    // Explicit mode from NowDashboard
    fireEvent.click(screen.getByText('now-open-ws-canvas'));
    expect(screen.getByTestId('ws-slug')).toHaveTextContent('ws-canvas');
    expect(screen.getByTestId('ws-mode')).toHaveTextContent('canvas');

    // Navigate back to Now via nav tab, test onOpenDailyDate, then trigger onNavigateTab('inbox')
    fireEvent.click(screen.getByRole('button', { name: 'Now' }));
    fireEvent.click(screen.getByText('now-open-daily-date'));
    expect(screen.getByTestId('daily-view')).toBeInTheDocument();
    expect(screen.getByTestId('daily-init-date')).toHaveTextContent('2026-01-29');
    fireEvent.click(screen.getByRole('button', { name: 'Now' }));
    fireEvent.click(screen.getByText('now-view-all-ws'));
    expect(screen.getByTestId('workstreams-view')).toBeInTheDocument();
    expect(screen.getByTestId('ws-status')).toHaveTextContent('all');
    expect(window.location.search).toBe('?tab=workstreams&wsStatus=all');
    fireEvent.click(screen.getByText('ws-status-done'));
    expect(screen.getByTestId('ws-status')).toHaveTextContent('done');
    expect(window.location.search).toBe('?tab=workstreams&wsStatus=done');
    fireEvent.click(screen.getByText('ws-status-active'));
    expect(screen.getByTestId('ws-status')).toHaveTextContent('active');
    expect(window.location.search).toBe('?tab=workstreams');
    fireEvent.click(screen.getByRole('button', { name: 'Now' }));
    fireEvent.click(screen.getByText('now-go-inbox'));
    expect(screen.getByTestId('inbox-evals-view')).toBeInTheDocument();

    // InboxEvalsView callback: onOpenMemory
    fireEvent.click(screen.getByText('inbox-open-mem'));
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('mem.from.inbox');

    // Memory nav tab + callbacks (onModeChange, onOpenMemory, onOpenWorkstream default & explicit)
    fireEvent.click(screen.getByRole('button', { name: 'Memory' }));
    expect(screen.getByTestId('memory-studio-view')).toBeInTheDocument();
    expect(screen.getByTestId('mem-mode')).toHaveTextContent('map');
    fireEvent.click(screen.getByText('studio-mode-recent'));
    expect(screen.getByTestId('mem-mode')).toHaveTextContent('recent');
    expect(window.location.search).toBe('?tab=memory&memMode=recent');

    fireEvent.click(screen.getByText('studio-open-mem'));
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('mem.from.studio');

    fireEvent.click(screen.getByText('studio-open-ws-default'));
    expect(screen.getByTestId('workstreams-view')).toBeInTheDocument();
    expect(screen.getByTestId('ws-slug')).toHaveTextContent('ws-from-mem-default');
    expect(screen.getByTestId('ws-mode')).toHaveTextContent('overview');

    fireEvent.click(screen.getByRole('button', { name: 'Memory' }));
    fireEvent.click(screen.getByText('studio-open-inbox'));
    expect(screen.getByTestId('inbox-evals-view')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Memory' }));
    fireEvent.click(screen.getByText('studio-open-ws-refs'));
    expect(screen.getByTestId('workstreams-view')).toBeInTheDocument();
    expect(screen.getByTestId('ws-slug')).toHaveTextContent('ws-from-mem-refs');
    expect(screen.getByTestId('ws-mode')).toHaveTextContent('refs');

    // Skills nav tab + URL sync (SKILL.md omitted vs non-root file included) + MemoryInspector onOpenSkill deep-link
    fireEvent.click(screen.getByRole('button', { name: 'Skills' }));
    expect(screen.getByTestId('skills-view')).toBeInTheDocument();
    fireEvent.click(screen.getByText('skill-select-root'));
    expect(window.location.search).toBe('?tab=skills&skill=quality-audit');
    fireEvent.click(screen.getByText('skill-select-script'));
    expect(window.location.search).toBe('?tab=skills&skill=quality-audit&file=scripts%2Faudit.sh');
    fireEvent.click(screen.getByText('skills-open-mem'));
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('mem.from.skills');

    // Navigate away to Assets, then jump back to Skills via MemoryInspector's onOpenSkill
    fireEvent.click(screen.getByRole('button', { name: 'Assets' }));
    expect(screen.getByTestId('assets-sql-view')).toBeInTheDocument();
    fireEvent.click(screen.getByText('assets-open-mem'));
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('mem.from.assets');
    fireEvent.click(screen.getByText('inspector-open-skill'));
    expect(screen.getByTestId('skills-view')).toBeInTheDocument();
    expect(screen.getByTestId('skill-slug')).toHaveTextContent('quality-audit');
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('closed');
  });

  it('handles global white-box search submission and ignores non-Enter or blank input', async () => {
    render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
      expect(subscribeEvents).toHaveBeenCalledTimes(1);
    });

    const searchInput = screen.getByPlaceholderText('White-box locate… (Enter)');

    // Blank query on Enter should do nothing
    fireEvent.change(searchInput, { target: { value: '   ' } });
    fireEvent.keyDown(searchInput, { key: 'Enter' });
    expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();

    // Non-Enter key with query should do nothing
    fireEvent.change(searchInput, { target: { value: '  raft consensus  ' } });
    fireEvent.keyDown(searchInput, { key: 'a' });
    expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();

    // Enter with non-empty query navigates to Memory Studio in locate mode with trimmed query
    fireEvent.keyDown(searchInput, { key: 'Enter' });
    expect(screen.getByTestId('memory-studio-view')).toBeInTheDocument();
    expect(screen.getByTestId('mem-mode')).toHaveTextContent('locate');
    expect(screen.getByTestId('mem-query')).toHaveTextContent('raft consensus');
  });

  it('wires SSE live status, refresh events, cleanup, MemoryInspector, and SystemStatusModal', async () => {
    const { unmount } = render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
      expect(subscribeEvents).toHaveBeenCalledTimes(1);
    });

    // Initially SSE is not connected -> Syncing
    expect(screen.getByText('Syncing')).toBeInTheDocument();
    expect(screen.getByTestId('system-sse')).toHaveTextContent('false');
    expect(screen.getByTestId('now-tick')).toHaveTextContent('0');

    // SSE connects
    act(() => {
      sseOnStatus?.(true);
    });
    expect(screen.getByText('Live')).toBeInTheDocument();
    expect(screen.getByTestId('system-sse')).toHaveTextContent('true');

    // SSE disconnects
    act(() => {
      sseOnStatus?.(false);
    });
    expect(screen.getByText('Syncing')).toBeInTheDocument();

    // SSE server event increments refreshTick and reloads status
    expect(api.status).toHaveBeenCalledTimes(1);
    await act(async () => {
      sseOnEvent?.({
        event_type: 'todo_updated',
        entity_id: 't-1',
        timestamp: '2026-01-17T00:00:00Z',
      });
    });
    await waitFor(() => {
      expect(screen.getByTestId('now-tick')).toHaveTextContent('1');
      expect(api.status).toHaveBeenCalledTimes(2);
    });

    // MemoryInspector callbacks: onOpenMemory, onUpdated, onClose
    fireEvent.click(screen.getByText('inspector-open-linked'));
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('mem.linked');

    fireEvent.click(screen.getByText('inspector-updated'));
    expect(screen.getByTestId('now-tick')).toHaveTextContent('2');

    fireEvent.click(screen.getByText('inspector-close'));
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('closed');

    // SystemStatusModal open & close
    expect(screen.getByTestId('system-open')).toHaveTextContent('false');
    fireEvent.click(screen.getByTitle('Replica status & Golden Invariant doctor'));
    expect(screen.getByTestId('system-open')).toHaveTextContent('true');
    fireEvent.click(screen.getByText('system-close'));
    expect(screen.getByTestId('system-open')).toHaveTextContent('false');

    // Unmount cleans up SSE subscription
    unmount();
    expect(mockUnsub).toHaveBeenCalledTimes(1);
  });

  it('handles null status safely when rendering nav badges', async () => {
    vi.mocked(api.status).mockResolvedValueOnce(null as unknown as StatusResponse);

    render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
      expect(subscribeEvents).toHaveBeenCalledTimes(1);
    });

    expect(screen.getByTestId('now-home')).toHaveTextContent('no-status');
    expect(screen.getByRole('button', { name: 'Daily' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Workstreams' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Memory' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Skills' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Inbox' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Assets' })).toBeInTheDocument();

    // Navigate to Daily tab & trigger its workstream/memory callbacks
    fireEvent.click(screen.getByRole('button', { name: 'Daily' }));
    expect(screen.getByTestId('daily-view')).toBeInTheDocument();
    fireEvent.click(screen.getByText('daily-open-mem'));
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('mem.from.daily');
    fireEvent.click(screen.getByText('daily-open-ws-default'));
    expect(screen.getByTestId('ws-slug')).toHaveTextContent('ws-from-daily');
    expect(screen.getByTestId('ws-mode')).toHaveTextContent('overview');
    fireEvent.click(screen.getByRole('button', { name: 'Daily' }));
    fireEvent.click(screen.getByText('daily-open-ws-refs'));
    expect(screen.getByTestId('ws-mode')).toHaveTextContent('refs');
  });

  it('renders project Scope Switcher, updates active scope filter, and ignores listScopes failure', async () => {
    vi.mocked(api.listScopes).mockResolvedValueOnce({
      scopes: [
        {
          scope_id: 'project:alpha/repo',
          memory_count: 10,
          workstream_count: 2,
          todo_count: 3,
          learning_count: 4,
          eval_count: 1,
        },
        {
          scope_id: 'personal',
          memory_count: 5,
          workstream_count: 1,
          todo_count: 0,
          learning_count: 2,
          eval_count: 0,
        },
      ],
      scope_mode: 'layered',
    });

    const first = render(<App />);
    const switcher = await screen.findByLabelText('Active scope');
    expect(switcher).toHaveValue('all');
    expect(screen.getByText('All scopes (2)')).toBeInTheDocument();
    expect(screen.getByText('project:alpha/repo (10m/2w)')).toBeInTheDocument();

    fireEvent.change(switcher, { target: { value: 'project:alpha/repo' } });
    expect(switcher).toHaveValue('project:alpha/repo');
    expect(setActiveScopeFilter).toHaveBeenCalledWith('project:alpha/repo');
    expect(screen.getByTestId('now-tick')).toHaveTextContent('1');
    first.unmount();

    // listScopes & listSpaces rejections degrade gracefully without locking UI
    vi.mocked(api.listSpaces).mockRejectedValueOnce(new Error('older daemon'));
    vi.mocked(api.listScopes).mockRejectedValueOnce(new Error('older daemon'));
    render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
      expect(subscribeEvents).toHaveBeenCalledTimes(1);
    });
    expect(screen.queryByLabelText('Active scope')).not.toBeInTheDocument();
    expect(screen.queryByLabelText('Active space')).not.toBeInTheDocument();
  });

  it('switches isolated spaces, updates URL/localStorage, resets entity state, and recovers from 404 stale space', async () => {
    const spList = [
      {
        id: 'default',
        label: 'Default',
        memory_dir: '/Users/dev/.chaosfold',
        data_dir: '/Users/dev/.chaosfold',
        git_remotes: [],
        paths: [],
        sync_enabled: true,
        data_plane_mode: 'opendal',
        loaded: true,
      },
      {
        id: 'corp',
        label: 'Corp Work',
        memory_dir: '/Users/dev/work/mem',
        data_dir: '/Users/dev/work/data',
        git_remotes: ['git.example.com'],
        paths: ['/Users/dev/work'],
        sync_enabled: false,
        data_plane_mode: 'local',
        loaded: true,
      },
    ];
    vi.mocked(api.listSpaces).mockResolvedValue({
      active_space: 'default',
      spaces: spList,
    });

    // Boot with URL ?space=corp -> initializes directly to corp
    window.history.replaceState({}, '', '/?space=corp');
    const first = render(<App />);
    const spSelect = await screen.findByLabelText('Active space');
    expect(spSelect).toHaveValue('corp');
    expect(setActiveSpace).toHaveBeenCalledWith('corp');

    // Open inspector, then switch back to default -> resets inspector, scope, URL & reconnects SSE
    fireEvent.click(screen.getByText('now-open-mem'));
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('mem.from.now');

    fireEvent.change(spSelect, { target: { value: 'default' } });
    await waitFor(() => {
      expect(spSelect).toHaveValue('default');
    });
    expect(window.location.search).toBe('');
    expect(localStorage.getItem('wb_space')).toBe('default');
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('closed');
    expect(setActiveScopeFilter).toHaveBeenCalledWith('all');

    // Switch to corp again -> updates ?space=corp in URL
    fireEvent.change(spSelect, { target: { value: 'corp' } });
    await waitFor(() => {
      expect(spSelect).toHaveValue('corp');
    });
    expect(window.location.search).toBe('?space=corp');
    first.unmount();

    // Boot from stale localStorage space that returns 404 -> auto-recovers to default
    window.history.replaceState({}, '', '/');
    localStorage.setItem('wb_space', 'deleted-sp');
    vi.mocked(api.status)
      .mockRejectedValueOnce(new ApiError(404, 'unknown space'))
      .mockResolvedValueOnce(sampleStatus);
    render(<App />);
    await waitFor(() => {
      expect(setActiveSpace).toHaveBeenCalledWith('default');
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
    });
    expect(localStorage.getItem('wb_space')).toBe('default');
  });

  it('syncs navigation state to URL query params (reload preservation), removes custom top-bar Back/Forward buttons, and handles browser popstate', async () => {
    render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
    });

    // Top-bar custom Back/Forward buttons must NOT exist (browser native Back/Forward is used)
    expect(screen.queryByRole('button', { name: 'Go back' })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Go forward' })).not.toBeInTheDocument();

    // Clicking already-active Now tab is a no-op
    fireEvent.click(screen.getByRole('button', { name: 'Now' }));
    expect(window.location.search).toBe('');

    // Go to Daily -> URL updates to ?tab=daily; selecting date via replaceNav updates ?tab=daily&date=2026-01-14 (idempotent on repeat)
    fireEvent.click(screen.getByRole('button', { name: 'Daily' }));
    expect(screen.getByTestId('daily-view')).toBeInTheDocument();
    expect(window.location.search).toBe('?tab=daily');
    fireEvent.click(screen.getByText('daily-set-date'));
    fireEvent.click(screen.getByText('daily-set-date'));
    expect(window.location.search).toBe('?tab=daily&date=2026-01-14');

    // Deep-link from Daily to Workstreams refs -> URL updates, then replaceNav updates ?tab=workstreams&ws=ws-picked&wsMode=canvas
    fireEvent.click(screen.getByText('daily-open-ws-refs'));
    expect(screen.getByTestId('workstreams-view')).toBeInTheDocument();
    expect(window.location.search).toBe('?tab=workstreams&ws=ws-from-daily&wsMode=refs');
    fireEvent.click(screen.getByText('ws-select-picked'));
    expect(window.location.search).toBe('?tab=workstreams&ws=ws-picked&wsMode=canvas');

    // Open Memory A -> walk edge to Memory B -> click inspector Back (window.history.back) -> returns to Memory A
    fireEvent.click(screen.getByText('ws-open-mem'));
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('mem.from.ws');
    expect(screen.getByTestId('inspector-can-back')).toHaveTextContent('true');
    expect(window.location.search).toBe(
      '?tab=workstreams&ws=ws-picked&wsMode=canvas&inspect=mem.from.ws'
    );
    fireEvent.click(screen.getByText('inspector-open-linked'));
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('mem.linked');
    expect(window.location.search).toBe(
      '?tab=workstreams&ws=ws-picked&wsMode=canvas&inspect=mem.linked'
    );

    fireEvent.click(screen.getByText('inspector-back'));
    await waitFor(() => {
      expect(screen.getByTestId('inspector-key')).toHaveTextContent('mem.from.ws');
    });

    // Global search updates ?tab=memory&memMode=locate&q=...
    const searchInput = screen.getByPlaceholderText('White-box locate… (Enter)');
    fireEvent.change(searchInput, { target: { value: 'DataFusion' } });
    fireEvent.keyDown(searchInput, { key: 'Enter' });
    expect(window.location.search).toBe('?tab=memory&memMode=locate&q=DataFusion');

    // Browser popstate restores route AND updates space/scope when URL params differ
    act(() => {
      window.history.pushState(
        { navDepth: 2 },
        '',
        '/?space=corp&scope=personal&tab=daily&date=2026-01-16'
      );
      window.dispatchEvent(new PopStateEvent('popstate', { state: { navDepth: 2 } }));
    });
    expect(screen.getByTestId('daily-view')).toBeInTheDocument();
    expect(screen.getByTestId('daily-init-date')).toHaveTextContent('2026-01-16');
    expect(setActiveSpace).toHaveBeenCalledWith('corp');
    expect(setActiveScopeFilter).toHaveBeenCalledWith('personal');

    // Popstate with null state resets depth to 0 while keeping same space/scope
    act(() => {
      window.history.pushState(null, '', '/?space=corp&scope=personal');
      window.dispatchEvent(new PopStateEvent('popstate', { state: null }));
    });
    expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
  });

  it('hydrates active tab, workstream/mode, memory locate query, daily date, scope, and depth across page reloads (with safe invalid-param fallbacks)', async () => {
    // 1. Reload on Workstreams refs + inspector + scope + pre-existing history depth
    window.history.replaceState(
      { navDepth: 3 },
      '',
      '/?tab=workstreams&ws=ws-reloaded&wsMode=refs&wsStatus=all&scope=personal&inspect=mem.reload'
    );
    const r1 = render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('workstreams-view')).toBeInTheDocument();
    });
    expect(screen.getByTestId('ws-status')).toHaveTextContent('all');
    expect(screen.getByTestId('ws-slug')).toHaveTextContent('ws-reloaded');
    expect(screen.getByTestId('ws-mode')).toHaveTextContent('refs');
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('mem.reload');
    expect(screen.getByTestId('inspector-can-back')).toHaveTextContent('true');
    expect(setActiveScopeFilter).toHaveBeenCalledWith('personal');
    r1.unmount();

    // 2. Reload on Memory Studio locate mode with query & recent mode
    window.history.replaceState({}, '', '/?tab=memory&memMode=locate&q=Parquet');
    const r2 = render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('memory-studio-view')).toBeInTheDocument();
    });
    expect(screen.getByTestId('mem-mode')).toHaveTextContent('locate');
    expect(screen.getByTestId('mem-query')).toHaveTextContent('Parquet');
    r2.unmount();

    window.history.replaceState({}, '', '/?tab=memory&memMode=recent');
    const rRecent = render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('memory-studio-view')).toBeInTheDocument();
    });
    expect(screen.getByTestId('mem-mode')).toHaveTextContent('recent');
    rRecent.unmount();

    // 3. Reload on Skills Studio deep-link with skill + nested file
    window.history.replaceState({}, '', '/?tab=skills&skill=docs-helper&file=references/api.md');
    const rSkills = render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('skills-view')).toBeInTheDocument();
    });
    expect(screen.getByTestId('skill-slug')).toHaveTextContent('docs-helper');
    expect(screen.getByTestId('skill-file')).toHaveTextContent('references/api.md');
    rSkills.unmount();

    // 3b. Reload on Assets deep-link with asset id
    window.history.replaceState({}, '', '/?tab=assets&asset=ast_reloaded');
    const rAssets = render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('assets-sql-view')).toBeInTheDocument();
    });
    expect(screen.getByTestId('assets-init-id')).toHaveTextContent('ast_reloaded');
    rAssets.unmount();

    // 4. Reload with unknown tab/wsMode/wsStatus/memMode falls back safely to defaults
    window.history.replaceState({}, '', '/?tab=invalid&wsMode=invalid&wsStatus=invalid&memMode=invalid');
    const r3 = render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
    });
    r3.unmount();

    // 5. Reload and navigate on Views tab with view URI + memory inspector bridge
    window.history.replaceState(
      {},
      '',
      '/?tab=views&view=view%3A%2F%2Fshared%2Fops%2Finitial'
    );
    const rViews = render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('dynamic-view')).toBeInTheDocument();
    });
    expect(screen.getByTestId('view-uri')).toHaveTextContent('view://shared/ops/initial');
    fireEvent.click(screen.getByText('view-select-monitor'));
    expect(window.location.search).toContain('view=view%3A%2F%2Fshared%2Fops%2Fslo_monitor');
    fireEvent.click(screen.getByText('view-open-mem'));
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('mem.from.view');
    rViews.unmount();
  });
});
