import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { UpgradeRequiredBanner } from './UpgradeRequiredBanner';
import type { UpgradeRequiredInfo } from '../types';

vi.mock('../lib/clipboard', () => ({
  copyTextWithFallback: vi.fn(),
}));

import { copyTextWithFallback } from '../lib/clipboard';

describe('UpgradeRequiredBanner', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('renders nothing when items is empty', () => {
    const { container } = render(<UpgradeRequiredBanner items={[]} />);
    expect(container.firstChild).toBeNull();
  });

  it('renders remote incompatibility with offline reassurance and copyable CLI command', async () => {
    vi.mocked(copyTextWithFallback).mockResolvedValueOnce(true);
    const items: UpgradeRequiredInfo[] = [
      {
        layer: 'snapshot',
        source: 'remote',
        observed_v: 5,
        supported_versions: [4],
        min_cli_version: '0.3.0',
        space_id: 'team',
      },
    ];
    render(<UpgradeRequiredBanner items={items} />);
    const alert = screen.getByRole('alert', { name: 'Upgrade required notice' });
    expect(alert.textContent).toContain('Space team');
    expect(alert.textContent).toContain('snapshot format v5');
    expect(alert.textContent).toContain('requires >= 0.3.0');
    expect(alert.textContent).toContain(
      'Local offline reads/writes continue working while remote sync is paused.'
    );

    fireEvent.click(screen.getByRole('button', { name: /Copy `chaosfold update`/i }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Copied/i })).toBeInTheDocument();
    });
    expect(copyTextWithFallback).toHaveBeenCalledWith('chaosfold update');
  });

  it('never claims offline continuity when local storage is incompatible and supports multi-space + copy failure', async () => {
    vi.useFakeTimers();
    vi.mocked(copyTextWithFallback).mockResolvedValueOnce(false);
    const items: UpgradeRequiredInfo[] = [
      {
        layer: 'sqlite_projection',
        source: 'local',
        observed_v: 32,
        supported_versions: [31],
        space_id: 'alpha',
      },
      {
        layer: 'sync_protocol',
        source: 'remote',
        observed_v: 6,
        supported_versions: [5],
        space_id: 'beta',
      },
    ];
    render(<UpgradeRequiredBanner items={items} />);
    const alert = screen.getByRole('alert', { name: 'Upgrade required notice' });
    expect(alert.textContent).toContain('Spaces alpha, beta');
    expect(alert.textContent).toContain('local cache schema v32');
    expect(alert.textContent).toContain(
      'Newer local storage cannot be opened safely by this version.'
    );
    expect(alert.textContent).not.toContain('Local offline reads/writes continue working');

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: /Copy `chaosfold update`/i }));
    });
    expect(screen.getByRole('button', { name: /Copy failed/i })).toBeInTheDocument();
    act(() => {
      vi.advanceTimersByTime(2000);
    });
    expect(screen.getByRole('button', { name: /Copy `chaosfold update`/i })).toBeInTheDocument();
  });

  it('renders labels for oplog and wal_batch layers cleanly', () => {
    const { rerender } = render(
      <UpgradeRequiredBanner
        items={[
          {
            layer: 'oplog',
            source: 'remote',
            observed_v: 3,
            supported_versions: [2],
          },
        ]}
      />
    );
    expect(screen.getByRole('alert').textContent).toContain('oplog schema v3');

    rerender(
      <UpgradeRequiredBanner
        items={[
          {
            layer: 'wal_batch',
            source: 'local',
            observed_v: 2,
            supported_versions: [1],
          },
        ]}
      />
    );
    expect(screen.getByRole('alert').textContent).toContain('WAL batch format v2');

    rerender(
      <UpgradeRequiredBanner
        items={[
          {
            layer: 'sync_protocol',
            source: 'remote',
            observed_v: 6,
            supported_versions: [5],
          },
        ]}
      />
    );
    expect(screen.getByRole('alert').textContent).toContain('sync protocol v6');
  });
});
