import { describe, it, expect, vi, beforeEach, afterAll } from 'vitest';
import { render, screen, fireEvent, waitFor, act } from '@testing-library/react';
import { STORAGE_KEYS } from './branding';
import type { ServerEvent, StatusResponse } from './types';
import { createMemoryStorage, sampleStatus } from './test/appMemory/appTestStubs';

vi.mock('./lib/api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('./lib/api')>();
  return {
    ...actual,
    bootstrapAuthFromUrl: vi.fn(),
    exchangeToken: vi.fn(),
    setActiveScopeFilter: vi.fn(),
    setActiveSpace: vi.fn(),
    subscribeEvents: vi.fn(),
    api: { ...actual.api, status: vi.fn(), listSpaces: vi.fn(), listScopes: vi.fn() },
  };
});

vi.mock('./components/NowDashboard', async () => ({
  NowDashboard: (await import('./test/appMemory/appTestStubs')).StubNowDashboard,
}));
vi.mock('./components/DailyView', async () => ({
  DailyView: (await import('./test/appMemory/appTestStubs')).StubDailyView,
}));
vi.mock('./components/WorkstreamsView', async () => ({
  WorkstreamsView: (await import('./test/appMemory/appTestStubs')).StubWorkstreamsView,
}));
vi.mock('./components/DynamicView', async () => ({
  DynamicView: (await import('./test/appMemory/appTestStubs')).StubDynamicView,
}));
vi.mock('./components/MemoryStudioView', async () => ({
  MemoryStudioView: (await import('./test/appMemory/appTestStubs')).StubMemoryStudioView,
}));
vi.mock('./components/SkillsView', async () => ({
  SkillsView: (await import('./test/appMemory/appTestStubs')).StubSkillsView,
}));
vi.mock('./components/InboxEvalsView', async () => ({
  InboxEvalsView: (await import('./test/appMemory/appTestStubs')).StubInboxEvalsView,
}));
vi.mock('./components/AssetsSqlView', async () => ({
  AssetsSqlView: (await import('./test/appMemory/appTestStubs')).StubAssetsSqlView,
}));
vi.mock('./components/MemoryInspector', async () => ({
  MemoryInspector: (await import('./test/appMemory/appTestStubs')).StubMemoryInspector,
}));
vi.mock('./components/SystemStatusModal', async () => ({
  SystemStatusModal: (await import('./test/appMemory/appTestStubs')).StubSystemStatusModal,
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
    vi.mocked(api.listSpaces).mockResolvedValue({ active_space: 'default', spaces: [] });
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

    fireEvent.keyDown(tokenInput, { key: 'Escape' });
    expect(exchangeToken).not.toHaveBeenCalled();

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

    act(() => {
      sseOnStatus?.(true);
    });
    expect(screen.getByText('Live')).toBeInTheDocument();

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

    vi.mocked(api.status).mockResolvedValueOnce(sampleStatus);
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await waitFor(() => {
      expect(screen.queryByRole('status')).not.toBeInTheDocument();
    });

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

    fireEvent.click(screen.getByTitle('Switch to Paper Light'));
    expect(document.documentElement.classList.contains('dark')).toBe(false);
    expect(localStorage.getItem('wb_theme')).toBe('light');

    fireEvent.click(screen.getByTitle('Switch to Obsidian Dark'));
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

  it('wires SSE live status, refresh events, cleanup, MemoryInspector, and SystemStatusModal', async () => {
    const { unmount } = render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
      expect(subscribeEvents).toHaveBeenCalledTimes(1);
    });

    expect(screen.getByText('Syncing')).toBeInTheDocument();
    expect(screen.getByTestId('system-sse')).toHaveTextContent('false');
    expect(screen.getByTestId('now-tick')).toHaveTextContent('0');

    act(() => {
      sseOnStatus?.(true);
    });
    expect(screen.getByText('Live')).toBeInTheDocument();
    expect(screen.getByTestId('system-sse')).toHaveTextContent('true');

    act(() => {
      sseOnStatus?.(false);
    });
    expect(screen.getByText('Syncing')).toBeInTheDocument();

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

    fireEvent.click(screen.getByText('inspector-open-linked'));
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('mem.linked');

    fireEvent.click(screen.getByText('inspector-updated'));
    expect(screen.getByTestId('now-tick')).toHaveTextContent('2');

    fireEvent.click(screen.getByText('inspector-close'));
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('closed');

    expect(screen.getByTestId('system-open')).toHaveTextContent('false');
    fireEvent.click(screen.getByTitle('Replica status & Golden Invariant doctor'));
    expect(screen.getByTestId('system-open')).toHaveTextContent('true');
    fireEvent.click(screen.getByText('system-close'));
    expect(screen.getByTestId('system-open')).toHaveTextContent('false');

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

  it('ignores stale in-flight status and scopes responses across rapid space switches (P2-12)', async () => {
    const spacesList = [
      {
        id: 'default',
        label: 'Default',
        memory_dir: '/Users/dev/demo-spaces/default',
        data_dir: '/Users/dev/demo-spaces/default',
        git_remotes: [],
        paths: [],
        sync_enabled: false,
        data_plane_mode: 'none',
        loaded: true,
      },
      {
        id: 'work',
        label: 'Work',
        memory_dir: '/Users/dev/demo-spaces/work',
        data_dir: '/Users/dev/demo-spaces/work',
        git_remotes: [],
        paths: [],
        sync_enabled: false,
        data_plane_mode: 'none',
        loaded: true,
      },
      {
        id: 'personal',
        label: 'Personal',
        memory_dir: '/Users/dev/demo-spaces/personal',
        data_dir: '/Users/dev/demo-spaces/personal',
        git_remotes: [],
        paths: [],
        sync_enabled: false,
        data_plane_mode: 'none',
        loaded: true,
      },
    ];
    vi.mocked(api.listSpaces).mockResolvedValue({ active_space: 'default', spaces: spacesList });
    vi.mocked(api.status).mockResolvedValueOnce({ ...sampleStatus, home: '/Users/dev/demo-spaces/default' });

    render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-home')).toHaveTextContent('/Users/dev/demo-spaces/default');
    });

    let resolveWorkStatus!: (s: StatusResponse) => void;
    let resolvePersonalStatus!: (s: StatusResponse) => void;
    vi.mocked(api.status)
      .mockImplementationOnce(
        () =>
          new Promise<StatusResponse>((res) => {
            resolveWorkStatus = res;
          })
      )
      .mockImplementationOnce(
        () =>
          new Promise<StatusResponse>((res) => {
            resolvePersonalStatus = res;
          })
      );

    const spaceSelect = screen.getByLabelText('Active space');
    fireEvent.change(spaceSelect, { target: { value: 'work' } });
    fireEvent.change(spaceSelect, { target: { value: 'personal' } });

    await act(async () => {
      resolvePersonalStatus({ ...sampleStatus, home: '/Users/dev/demo-spaces/personal' });
    });
    await waitFor(() => {
      expect(screen.getByTestId('now-home')).toHaveTextContent('/Users/dev/demo-spaces/personal');
    });

    // Late resolution from the older `work` request MUST be ignored and NEVER overwrite `personal`
    await act(async () => {
      resolveWorkStatus({ ...sampleStatus, home: '/Users/dev/demo-spaces/work-stale' });
    });
    expect(screen.getByTestId('now-home')).toHaveTextContent('/Users/dev/demo-spaces/personal');

    // Also verify a stale rejection does not clobber the active space with an error banner
    let rejectStaleWork!: (err: Error) => void;
    vi.mocked(api.status)
      .mockImplementationOnce(
        () =>
          new Promise<StatusResponse>((_res, rej) => {
            rejectStaleWork = rej;
          })
      )
      .mockResolvedValueOnce({ ...sampleStatus, home: '/Users/dev/demo-spaces/default-fresh' });

    fireEvent.change(spaceSelect, { target: { value: 'work' } });
    fireEvent.change(spaceSelect, { target: { value: 'default' } });
    await waitFor(() => {
      expect(screen.getByTestId('now-home')).toHaveTextContent('/Users/dev/demo-spaces/default-fresh');
    });
    await act(async () => {
      rejectStaleWork(new Error('Stale space network error'));
    });
    expect(screen.queryByRole('status')).not.toBeInTheDocument();
    expect(screen.getByTestId('now-home')).toHaveTextContent('/Users/dev/demo-spaces/default-fresh');
  });

  it('restores default space on browser Back instead of staying stuck on localStorage space (P2-07)', async () => {
    const spacesList = [
      {
        id: 'default',
        label: 'Default',
        memory_dir: '/Users/dev/demo-spaces/default',
        data_dir: '/Users/dev/demo-spaces/default',
        git_remotes: [],
        paths: [],
        sync_enabled: false,
        data_plane_mode: 'none',
        loaded: true,
      },
      {
        id: 'team-alpha',
        label: 'Team Alpha',
        memory_dir: '/Users/dev/demo-spaces/team-alpha',
        data_dir: '/Users/dev/demo-spaces/team-alpha',
        git_remotes: [],
        paths: [],
        sync_enabled: false,
        data_plane_mode: 'none',
        loaded: true,
      },
    ];
    vi.mocked(api.listSpaces).mockResolvedValue({ active_space: 'default', spaces: spacesList });
    vi.mocked(api.status)
      .mockResolvedValueOnce({ ...sampleStatus, home: '/Users/dev/demo-spaces/default' })
      .mockResolvedValueOnce({ ...sampleStatus, home: '/Users/dev/demo-spaces/team-alpha' })
      .mockResolvedValueOnce({ ...sampleStatus, home: '/Users/dev/demo-spaces/default-back' });

    render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-home')).toHaveTextContent('/Users/dev/demo-spaces/default');
    });

    // Switch to non-default space (updates localStorage to 'team-alpha' and pushes ?space=team-alpha)
    fireEvent.change(screen.getByLabelText('Active space'), { target: { value: 'team-alpha' } });
    await waitFor(() => {
      expect(screen.getByTestId('now-home')).toHaveTextContent('/Users/dev/demo-spaces/team-alpha');
    });
    expect(window.location.search).toContain('space=team-alpha');
    expect(localStorage.getItem(STORAGE_KEYS.space)).toBe('team-alpha');

    // Simulate browser Back to default entry ('/' without ?space= query param)
    window.history.replaceState({ navDepth: 0, space: 'default' }, '', '/');
    await act(async () => {
      window.dispatchEvent(
        new PopStateEvent('popstate', { state: { navDepth: 0, space: 'default' } })
      );
    });

    await waitFor(() => {
      expect(screen.getByLabelText('Active space')).toHaveValue('default');
      expect(screen.getByTestId('now-home')).toHaveTextContent('/Users/dev/demo-spaces/default-back');
    });
    expect(localStorage.getItem(STORAGE_KEYS.space)).toBe('default');
  });

  it('shows dismissible Sandbox Demo banner with install copy action only when status.demo_mode is true', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    const prevClipboard = navigator.clipboard;
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText },
      configurable: true,
    });
    try {
      // Non-demo status hides the banner
      const first = render(<App />);
      await waitFor(() => {
        expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
      });
      expect(screen.queryByRole('region', { name: 'Sandbox demo notice' })).not.toBeInTheDocument();
      first.unmount();

      // Demo status renders the onboarding banner, copies install command, and stays dismissed across SSE refresh
      vi.mocked(api.status).mockResolvedValue({ ...sampleStatus, demo_mode: true });
      const { unmount } = render(<App />);
      await waitFor(() => {
        expect(screen.getByRole('region', { name: 'Sandbox demo notice' })).toBeInTheDocument();
      });
      expect(screen.getByText('Sandbox Demo')).toBeInTheDocument();
      expect(screen.getByText('Ctrl-C')).toBeInTheDocument();
      expect(screen.getByText('chaosfold ui --open')).toBeInTheDocument();

      fireEvent.click(screen.getByRole('button', { name: 'Copy install' }));
      expect(writeText).toHaveBeenCalledWith(
        'chaosfold install --claude --codex --cursor --antigravity'
      );
      await waitFor(() => {
        expect(screen.getByRole('button', { name: 'Copied' })).toBeInTheDocument();
      });

      // Clicking copy again resets existing feedback timer cleanly, and timer expiry restores button text
      let capturedResetCb: (() => void) | null = null;
      const setTimeoutSpy = vi.spyOn(window, 'setTimeout').mockImplementation(((cb: TimerHandler) => {
        if (typeof cb === 'function') capturedResetCb = cb as () => void;
        return 777 as unknown as number;
      }) as typeof window.setTimeout);
      try {
        fireEvent.click(screen.getByRole('button', { name: 'Copied' }));
        expect(writeText).toHaveBeenCalledTimes(2);
        await act(async () => {
          await Promise.resolve();
          await Promise.resolve();
        });
        expect(capturedResetCb).not.toBeNull();
        act(() => {
          capturedResetCb?.();
        });
        expect(screen.getByRole('button', { name: 'Copy install' })).toBeInTheDocument();
      } finally {
        setTimeoutSpy.mockRestore();
      }

      // Rejected clipboard permission surfaces explicit failure feedback (no false "Copied")
      writeText.mockRejectedValueOnce(new Error('Clipboard permission denied'));
      fireEvent.click(screen.getByRole('button', { name: 'Copy install' }));
      await waitFor(() => {
        expect(screen.getByRole('button', { name: 'Copy failed' })).toBeInTheDocument();
      });

      // Dismiss while an active feedback timer is pending exercises unmount timer cleanup
      fireEvent.click(screen.getByRole('button', { name: 'Dismiss sandbox demo banner' }));
      expect(screen.queryByRole('region', { name: 'Sandbox demo notice' })).not.toBeInTheDocument();

      await act(async () => {
        sseOnEvent?.({ event_type: 'todo_updated', entity_id: 'tod_demo_1' } as ServerEvent);
      });
      await waitFor(() => {
        expect(api.status).toHaveBeenCalledTimes(3);
      });
      expect(screen.queryByRole('region', { name: 'Sandbox demo notice' })).not.toBeInTheDocument();
      unmount();

      // Overlapping clipboard attempts ignore stale out-of-order settlement
      let resolveFirstCopy!: () => void;
      let rejectSecondCopy!: (err: Error) => void;
      writeText
        .mockImplementationOnce(
          () =>
            new Promise<void>((resolve) => {
              resolveFirstCopy = resolve;
            })
        )
        .mockImplementationOnce(
          () =>
            new Promise<void>((_, reject) => {
              rejectSecondCopy = reject;
            })
        );
      const overlapDemo = render(<App />);
      await waitFor(() => {
        expect(screen.getByRole('button', { name: 'Copy install' })).toBeInTheDocument();
      });
      fireEvent.click(screen.getByRole('button', { name: 'Copy install' }));
      fireEvent.click(screen.getByRole('button', { name: 'Copy install' }));
      await act(async () => {
        rejectSecondCopy(new Error('Second copy failed'));
      });
      await waitFor(() => {
        expect(screen.getByRole('button', { name: 'Copy failed' })).toBeInTheDocument();
      });
      await act(async () => {
        resolveFirstCopy();
        await Promise.resolve();
      });
      expect(screen.getByRole('button', { name: 'Copy failed' })).toBeInTheDocument();
      overlapDemo.unmount();

      // Unmount while clipboard promise is still pending schedules no feedback timer
      let resolvePendingCopy!: () => void;
      writeText.mockImplementationOnce(
        () =>
          new Promise<void>((resolve) => {
            resolvePendingCopy = resolve;
          })
      );
      const pendingDemo = render(<App />);
      await waitFor(() => {
        expect(screen.getByRole('button', { name: 'Copy install' })).toBeInTheDocument();
      });
      fireEvent.click(screen.getByRole('button', { name: 'Copy install' }));
      pendingDemo.unmount();
      const postUnmountTimeoutSpy = vi.spyOn(window, 'setTimeout');
      try {
        await act(async () => {
          resolvePendingCopy();
          await Promise.resolve();
        });
        expect(postUnmountTimeoutSpy).not.toHaveBeenCalled();
      } finally {
        postUnmountTimeoutSpy.mockRestore();
      }
    } finally {
      Object.defineProperty(navigator, 'clipboard', {
        value: prevClipboard,
        configurable: true,
      });
    }
  });
});
