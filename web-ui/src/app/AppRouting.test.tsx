import { describe, it, expect, vi, beforeEach, afterAll } from 'vitest';
import { render, screen, fireEvent, waitFor, act } from '@testing-library/react';
import { createMemoryStorage, sampleStatus } from '../test/appMemory/appTestStubs';

vi.mock('../lib/api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/api')>();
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

vi.mock('../components/NowDashboard', async () => ({
  NowDashboard: (await import('../test/appMemory/appTestStubs')).StubNowDashboard,
}));
vi.mock('../components/DailyView', async () => ({
  DailyView: (await import('../test/appMemory/appTestStubs')).StubDailyView,
}));
vi.mock('../components/WorkstreamsView', async () => ({
  WorkstreamsView: (await import('../test/appMemory/appTestStubs')).StubWorkstreamsView,
}));
vi.mock('../components/DynamicView', async () => ({
  DynamicView: (await import('../test/appMemory/appTestStubs')).StubDynamicView,
}));
vi.mock('../components/MemoryStudioView', async () => ({
  MemoryStudioView: (await import('../test/appMemory/appTestStubs')).StubMemoryStudioView,
}));
vi.mock('../components/SkillsView', async () => ({
  SkillsView: (await import('../test/appMemory/appTestStubs')).StubSkillsView,
}));
vi.mock('../components/InboxEvalsView', async () => ({
  InboxEvalsView: (await import('../test/appMemory/appTestStubs')).StubInboxEvalsView,
}));
vi.mock('../components/AssetsSqlView', async () => ({
  AssetsSqlView: (await import('../test/appMemory/appTestStubs')).StubAssetsSqlView,
}));
vi.mock('../components/MemoryInspector', async () => ({
  MemoryInspector: (await import('../test/appMemory/appTestStubs')).StubMemoryInspector,
}));
vi.mock('../components/SystemStatusModal', async () => ({
  SystemStatusModal: (await import('../test/appMemory/appTestStubs')).StubSystemStatusModal,
}));

import App from '../App';
import {
  api,
  ApiError,
  bootstrapAuthFromUrl,
  exchangeToken,
  setActiveScopeFilter,
  setActiveSpace,
  subscribeEvents,
} from '../lib/api';

describe('App routing, scopes, spaces, and URL history', () => {
  beforeEach(() => {
    vi.stubGlobal('localStorage', createMemoryStorage());
    window.history.replaceState({}, '', '/');
    document.documentElement.classList.remove('dark');

    vi.mocked(bootstrapAuthFromUrl).mockResolvedValue(false);
    vi.mocked(exchangeToken).mockResolvedValue(true);
    vi.mocked(setActiveSpace).mockClear();
    vi.mocked(api.listSpaces).mockResolvedValue({ active_space: 'default', spaces: [] });
    vi.mocked(setActiveScopeFilter).mockReset();
    vi.mocked(api.status).mockResolvedValue(sampleStatus);
    vi.mocked(api.listScopes).mockResolvedValue({ scopes: [], scope_mode: 'layered' });
    vi.mocked(subscribeEvents).mockImplementation(() => vi.fn());
  });

  afterAll(() => {
    vi.unstubAllGlobals();
  });

  it('navigates across all tabs without count badges and wires all child view callbacks', async () => {
    render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
      expect(subscribeEvents).toHaveBeenCalledTimes(1);
    });

    expect(screen.getByRole('button', { name: 'Workstreams' })).toHaveTextContent(/^Workstreams$/);
    expect(screen.getByRole('button', { name: 'Memory' })).toHaveTextContent(/^Memory$/);
    expect(screen.getByRole('button', { name: 'Skills' })).toHaveTextContent(/^Skills$/);
    expect(screen.getByRole('button', { name: 'Inbox' })).toHaveTextContent(/^Inbox$/);
    expect(screen.getByRole('button', { name: 'Assets' })).toHaveTextContent(/^Assets$/);

    fireEvent.click(screen.getByText('now-open-mem'));
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('mem.from.now');

    fireEvent.click(screen.getByText('now-open-ws-default'));
    expect(screen.getByTestId('workstreams-view')).toBeInTheDocument();
    expect(screen.getByTestId('ws-slug')).toHaveTextContent('ws-default');
    expect(screen.getByTestId('ws-mode')).toHaveTextContent('overview');

    fireEvent.click(screen.getByText('ws-open-mem'));
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('mem.from.ws');
    fireEvent.click(screen.getByText('ws-open-asset'));
    expect(screen.getByTestId('assets-sql-view')).toBeInTheDocument();
    expect(screen.getByTestId('assets-init-id')).toHaveTextContent('ast_from_ws');
    expect(window.location.search).toBe('?tab=assets&asset=ast_from_ws');
    fireEvent.click(screen.getByText('assets-select-picked'));
    expect(window.location.search).toBe('?tab=assets&asset=ast_picked');

    fireEvent.click(screen.getByRole('button', { name: /Chaosfold/i }));
    expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();

    fireEvent.click(screen.getByText('now-open-ws-canvas'));
    expect(screen.getByTestId('ws-slug')).toHaveTextContent('ws-canvas');
    expect(screen.getByTestId('ws-mode')).toHaveTextContent('canvas');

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

    fireEvent.click(screen.getByText('inbox-open-mem'));
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('mem.from.inbox');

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

    fireEvent.click(screen.getByRole('button', { name: 'Skills' }));
    expect(screen.getByTestId('skills-view')).toBeInTheDocument();
    fireEvent.click(screen.getByText('skill-select-root'));
    expect(window.location.search).toBe('?tab=skills&skill=quality-audit');
    fireEvent.click(screen.getByText('skill-select-script'));
    expect(window.location.search).toBe('?tab=skills&skill=quality-audit&file=scripts%2Faudit.sh');
    fireEvent.click(screen.getByText('skills-open-mem'));
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('mem.from.skills');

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

    fireEvent.change(searchInput, { target: { value: '   ' } });
    fireEvent.keyDown(searchInput, { key: 'Enter' });
    expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();

    fireEvent.change(searchInput, { target: { value: '  raft consensus  ' } });
    fireEvent.keyDown(searchInput, { key: 'a' });
    expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();

    fireEvent.keyDown(searchInput, { key: 'Enter' });
    expect(screen.getByTestId('memory-studio-view')).toBeInTheDocument();
    expect(screen.getByTestId('mem-mode')).toHaveTextContent('locate');
    expect(screen.getByTestId('mem-query')).toHaveTextContent('raft consensus');
    expect(window.location.search).toBe('?tab=memory&memMode=locate&q=raft+consensus');

    // Navigate away then click top-nav Memory -> resets to Full Constellation (map) with cleared search
    fireEvent.click(screen.getByRole('button', { name: 'Daily' }));
    expect(screen.getByTestId('daily-view')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Memory' }));
    expect(screen.getByTestId('memory-studio-view')).toBeInTheDocument();
    expect(screen.getByTestId('mem-mode')).toHaveTextContent('map');
    expect(screen.getByTestId('mem-query')).toHaveTextContent('');
    expect(searchInput).toHaveValue('');
    expect(window.location.search).toBe('?tab=memory');

    // Browser Back via popstate still restores ?tab=memory&memMode=locate&q=raft+consensus
    act(() => {
      window.history.pushState({ navDepth: 1 }, '', '/?tab=memory&memMode=locate&q=raft+consensus');
      window.dispatchEvent(new PopStateEvent('popstate', { state: { navDepth: 1 } }));
    });
    expect(screen.getByTestId('memory-studio-view')).toBeInTheDocument();
    expect(screen.getByTestId('mem-mode')).toHaveTextContent('locate');
    expect(screen.getByTestId('mem-query')).toHaveTextContent('raft consensus');

    // Clicking top-nav Memory while already in locate mode ALSO resets back to map & clears search
    fireEvent.click(screen.getByRole('button', { name: 'Memory' }));
    expect(screen.getByTestId('mem-mode')).toHaveTextContent('map');
    expect(screen.getByTestId('mem-query')).toHaveTextContent('');
    expect(searchInput).toHaveValue('');
    expect(window.location.search).toBe('?tab=memory');

    // Navigating via NowDashboard footer (`onNavigateTab('memory')`) also resets sticky locate query
    fireEvent.change(searchInput, { target: { value: 'wal checkpoint' } });
    fireEvent.keyDown(searchInput, { key: 'Enter' });
    expect(window.location.search).toBe('?tab=memory&memMode=locate&q=wal+checkpoint');
    fireEvent.click(screen.getByRole('button', { name: 'Now' }));
    fireEvent.click(screen.getByText('now-go-memory'));
    expect(screen.getByTestId('memory-studio-view')).toBeInTheDocument();
    expect(screen.getByTestId('mem-mode')).toHaveTextContent('map');
    expect(screen.getByTestId('mem-query')).toHaveTextContent('');
    expect(searchInput).toHaveValue('');
    expect(window.location.search).toBe('?tab=memory');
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

    // With ?scope=project:alpha/repo still active when listScopes fails, keep a synthetic option visible so the user can clear it.
    vi.mocked(api.listSpaces).mockRejectedValueOnce(new Error('older daemon'));
    vi.mocked(api.listScopes).mockRejectedValueOnce(new Error('older daemon'));
    const scopedFallback = render(<App />);
    const syntheticSwitcher = await screen.findByLabelText('Active scope');
    expect(syntheticSwitcher).toHaveValue('project:alpha/repo');
    scopedFallback.unmount();

    // On default all-scopes URL when listScopes fails, hide the Scope Switcher cleanly.
    window.history.replaceState({}, '', '/');
    vi.mocked(subscribeEvents).mockClear();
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
    vi.mocked(api.listSpaces).mockResolvedValue({ active_space: 'default', spaces: spList });

    window.history.replaceState({}, '', '/?space=corp');
    const first = render(<App />);
    const spSelect = await screen.findByLabelText('Active space');
    expect(spSelect).toHaveValue('corp');
    expect(setActiveSpace).toHaveBeenCalledWith('corp');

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

    fireEvent.change(spSelect, { target: { value: 'corp' } });
    await waitFor(() => {
      expect(spSelect).toHaveValue('corp');
    });
    expect(window.location.search).toBe('?space=corp');
    first.unmount();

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

    expect(screen.queryByRole('button', { name: 'Go back' })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Go forward' })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Now' }));
    expect(window.location.search).toBe('');

    fireEvent.click(screen.getByRole('button', { name: 'Daily' }));
    expect(screen.getByTestId('daily-view')).toBeInTheDocument();
    expect(window.location.search).toBe('?tab=daily');
    fireEvent.click(screen.getByText('daily-set-date'));
    fireEvent.click(screen.getByText('daily-set-date'));
    expect(window.location.search).toBe('?tab=daily&date=2026-01-14');

    fireEvent.click(screen.getByText('daily-open-ws-refs'));
    expect(screen.getByTestId('workstreams-view')).toBeInTheDocument();
    expect(window.location.search).toBe('?tab=workstreams&ws=ws-from-daily&wsMode=refs');
    fireEvent.click(screen.getByText('ws-select-picked'));
    expect(window.location.search).toBe('?tab=workstreams&ws=ws-picked&wsMode=canvas');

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

    const searchInput = screen.getByPlaceholderText('White-box locate… (Enter)');
    fireEvent.change(searchInput, { target: { value: 'DataFusion' } });
    fireEvent.keyDown(searchInput, { key: 'Enter' });
    expect(window.location.search).toBe('?tab=memory&memMode=locate&q=DataFusion');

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

    act(() => {
      window.history.pushState(null, '', '/?space=corp&scope=personal');
      window.dispatchEvent(new PopStateEvent('popstate', { state: null }));
    });
    expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
  });

  it('hydrates active tab, workstream/mode, memory locate query, daily date, scope, and depth across page reloads (with safe invalid-param fallbacks)', async () => {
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

    window.history.replaceState({}, '', '/?tab=skills&skill=docs-helper&file=references/api.md');
    const rSkills = render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('skills-view')).toBeInTheDocument();
    });
    expect(screen.getByTestId('skill-slug')).toHaveTextContent('docs-helper');
    expect(screen.getByTestId('skill-file')).toHaveTextContent('references/api.md');
    rSkills.unmount();

    window.history.replaceState({}, '', '/?tab=assets&asset=ast_reloaded');
    const rAssets = render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('assets-sql-view')).toBeInTheDocument();
    });
    expect(screen.getByTestId('assets-init-id')).toHaveTextContent('ast_reloaded');
    rAssets.unmount();

    window.history.replaceState({}, '', '/?tab=invalid&wsMode=invalid&wsStatus=invalid&memMode=invalid');
    const r3 = render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
    });
    r3.unmount();

    window.history.replaceState({}, '', '/?tab=views&view=view%3A%2F%2Fshared%2Fops%2Finitial');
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

  it('clears retained workstream/asset/view/skill selections when switching scope from another tab', async () => {
    vi.mocked(api.listScopes).mockResolvedValue({
      scope_mode: 'layered',
      scopes: [
        { scope_id: 'project:alpha/repo', memory_count: 2, workstream_count: 1, todo_count: 0, learning_count: 0, eval_count: 0 },
        { scope_id: 'project:beta/repo', memory_count: 1, workstream_count: 1, todo_count: 0, learning_count: 0, eval_count: 0 },
      ],
    });
    window.history.replaceState(
      {},
      '',
      '/?tab=now&scope=project%3Aalpha%2Frepo&ws=ws-alpha&wsStatus=done&asset=ast_alpha&view=view%3A%2F%2Fshared%2Fops%2Falpha&skill=alpha-skill&file=SKILL.md&inspect=alpha.mem'
    );
    render(<App />);
    const switcher = await screen.findByLabelText('Active scope');
    expect(switcher).toHaveValue('project:alpha/repo');
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('alpha.mem');

    // Switch scope while on Now -> must clear all retained scope-bound entity selections and wsStatus
    fireEvent.change(switcher, { target: { value: 'project:beta/repo' } });
    expect(switcher).toHaveValue('project:beta/repo');
    expect(screen.getByTestId('inspector-key')).toHaveTextContent('closed');
    expect(window.location.search).not.toContain('ws=');
    expect(window.location.search).not.toContain('wsStatus=');
    expect(window.location.search).not.toContain('asset=');
    expect(window.location.search).not.toContain('view=');
    expect(window.location.search).not.toContain('skill=');

    // Reopening Workstreams, Assets, Views & Skills in project:beta/repo must NOT carry over alpha's retained IDs or wsStatus
    fireEvent.click(screen.getByRole('button', { name: 'Workstreams' }));
    expect(screen.getByTestId('ws-slug')).toHaveTextContent('none');
    expect(screen.getByTestId('ws-status')).toHaveTextContent('active');
    fireEvent.click(screen.getByRole('button', { name: 'Assets' }));
    expect(screen.getByTestId('assets-init-id')).toHaveTextContent('none');
    fireEvent.click(screen.getByRole('button', { name: 'Views' }));
    expect(screen.getByTestId('view-uri')).toHaveTextContent('none');
    fireEvent.click(screen.getByRole('button', { name: 'Skills' }));
    expect(screen.getByTestId('skill-slug')).toHaveTextContent('none');

    // Switching scope directly while on Workstreams tab with wsStatus=done resets route wsStatus to active immediately
    fireEvent.click(screen.getByRole('button', { name: 'Workstreams' }));
    fireEvent.click(screen.getByText('ws-status-done'));
    expect(screen.getByTestId('ws-status')).toHaveTextContent('done');
    expect(window.location.search).toContain('wsStatus=done');
    fireEvent.change(switcher, { target: { value: 'project:alpha/repo' } });
    expect(screen.getByTestId('ws-status')).toHaveTextContent('active');
    expect(window.location.search).not.toContain('wsStatus=');
  });
});
