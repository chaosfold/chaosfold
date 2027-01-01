import { describe, it, expect, vi, beforeEach, afterAll } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { STORAGE_KEYS } from '../branding';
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
  bootstrapAuthFromUrl,
  exchangeToken,
  setActiveScopeFilter,
  setActiveSpace,
  subscribeEvents,
} from '../lib/api';

describe('Collapsible SideNavRail and TopUtilityBar', () => {
  beforeEach(() => {
    vi.stubGlobal('localStorage', createMemoryStorage());
    window.history.replaceState({}, '', '/');
    vi.mocked(bootstrapAuthFromUrl).mockResolvedValue(false);
    vi.mocked(exchangeToken).mockResolvedValue(true);
    vi.mocked(setActiveSpace).mockClear();
    vi.mocked(setActiveScopeFilter).mockReset();
    vi.mocked(api.status).mockResolvedValue(sampleStatus);
    vi.mocked(api.listSpaces).mockResolvedValue({ active_space: 'default', spaces: [] });
    vi.mocked(api.listScopes).mockResolvedValue({ scopes: [], scope_mode: 'layered' });
    vi.mocked(subscribeEvents).mockImplementation(() => vi.fn());
  });

  afterAll(() => {
    vi.unstubAllGlobals();
  });

  it('defaults to collapsed 84px rail and persists expand/collapse toggle in localStorage', async () => {
    const { unmount } = render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
    });

    const aside = screen.getByRole('complementary');
    expect(aside).toHaveAttribute('data-sidebar-expanded', 'false');
    expect(aside.className).toContain('md:w-[84px]');
    expect(screen.queryByText('Knowledge')).not.toBeInTheDocument();
    expect(screen.queryByText('Data')).not.toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Workstreams' })).toHaveTextContent(/^Workstreams$/);

    const navLabels = Array.from(
      screen.getByRole('navigation', { name: 'Primary navigation' }).querySelectorAll('button')
    ).map((b) => b.textContent?.trim());
    expect(navLabels).toEqual([
      'Now',
      'Daily',
      'Workstreams',
      'Memory',
      'Skills',
      'Inbox',
      'Views',
      'Assets',
    ]);

    const expandBtn = screen.getByRole('button', { name: 'Expand navigation sidebar' });
    fireEvent.click(expandBtn);

    expect(aside).toHaveAttribute('data-sidebar-expanded', 'true');
    expect(screen.getByText('Work')).toBeInTheDocument();
    expect(screen.getByText('Knowledge')).toBeInTheDocument();
    expect(screen.getByText('Data')).toBeInTheDocument();
    expect(localStorage.getItem(STORAGE_KEYS.sidebarExpanded)).toBe('true');

    unmount();

    // Remounting preserves the expanded preference from localStorage
    render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
    });
    expect(screen.getByRole('complementary')).toHaveAttribute('data-sidebar-expanded', 'true');
    fireEvent.click(screen.getByRole('button', { name: 'Collapse navigation sidebar' }));
    expect(screen.getByRole('complementary')).toHaveAttribute('data-sidebar-expanded', 'false');
    expect(localStorage.getItem(STORAGE_KEYS.sidebarExpanded)).toBe('false');
  });

  it('focuses global search on Cmd+K / Ctrl+K, blurs on Escape, and ignores IME composing', async () => {
    render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
    });

    const searchInput = screen.getByPlaceholderText('White-box locate… (Enter)');
    expect(document.activeElement).not.toBe(searchInput);

    // IME composing Cmd+K must be ignored
    const composingEv = new KeyboardEvent('keydown', {
      key: 'k',
      metaKey: true,
      isComposing: true,
      bubbles: true,
      cancelable: true,
    });
    window.dispatchEvent(composingEv);
    expect(document.activeElement).not.toBe(searchInput);

    // Real Cmd+K focuses global search
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    expect(document.activeElement).toBe(searchInput);

    // Escape blurs global search
    fireEvent.keyDown(searchInput, { key: 'Escape' });
    expect(document.activeElement).not.toBe(searchInput);

    // Ctrl+K also focuses global search
    fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    expect(document.activeElement).toBe(searchInput);
  });

  it('blocks Cmd+K when an aria-modal dialog is open and stops Escape propagation from global search', async () => {
    render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
    });

    const searchInput = screen.getByPlaceholderText('White-box locate… (Enter)');
    const modal = document.createElement('div');
    modal.setAttribute('aria-modal', 'true');
    document.body.appendChild(modal);
    try {
      fireEvent.keyDown(window, { key: 'k', metaKey: true });
      expect(document.activeElement).not.toBe(searchInput);
    } finally {
      modal.remove();
    }

    // With modal closed, Cmd+K focuses search and Escape inside input does not bubble to window
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    expect(document.activeElement).toBe(searchInput);
    const windowEsc = vi.fn();
    window.addEventListener('keydown', windowEsc);
    try {
      fireEvent.keyDown(searchInput, { key: 'Escape' });
      expect(document.activeElement).not.toBe(searchInput);
      expect(windowEsc).not.toHaveBeenCalled();
    } finally {
      window.removeEventListener('keydown', windowEsc);
    }
  });

  it('survives throwing localStorage getItem/setItem without crashing startup or sidebar toggle', async () => {
    vi.stubGlobal('localStorage', {
      getItem: () => {
        throw new Error('SecurityError');
      },
      setItem: () => {
        throw new Error('QuotaExceededError');
      },
      removeItem: vi.fn(),
      clear: vi.fn(),
      key: vi.fn(),
      length: 0,
    });

    render(<App />);
    await waitFor(() => {
      expect(screen.getByTestId('now-dashboard')).toBeInTheDocument();
    });

    const aside = screen.getByRole('complementary');
    expect(aside).toHaveAttribute('data-sidebar-expanded', 'false');
    fireEvent.click(screen.getByRole('button', { name: 'Expand navigation sidebar' }));
    expect(aside).toHaveAttribute('data-sidebar-expanded', 'true');
  });
});
