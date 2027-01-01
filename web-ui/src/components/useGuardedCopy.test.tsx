import { useLayoutEffect } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { setActiveSpace } from '../lib/api';
import * as clipboard from '../lib/clipboard';
import { useGuardedCopy } from './useGuardedCopy';

function CopyHarness({
  scopeGen,
  onLayoutSnapshot,
}: {
  scopeGen: number;
  onLayoutSnapshot?: (snap: {
    scopeGen: number;
    copying: boolean;
    copiedId: string | null;
    copyError: string | null;
  }) => void;
}) {
  const copy = useGuardedCopy(scopeGen);

  useLayoutEffect(() => {
    onLayoutSnapshot?.({
      scopeGen,
      copying: copy.copying,
      copiedId: copy.copiedId,
      copyError: copy.copyError,
    });
  });

  return (
    <div>
      <button
        type="button"
        disabled={copy.copying}
        onClick={() => void copy.runCopy('item-1', 'hello world', 'prompt')}
      >
        {copy.copying ? 'Copying…' : copy.copiedId === 'item-1' ? 'Copied' : 'Copy'}
      </button>
      {copy.copyError && (
        <div role="alert">
          <span>{copy.copyError}</span>
          <button type="button" onClick={copy.dismissCopyError}>
            Dismiss
          </button>
        </div>
      )}
    </div>
  );
}

describe('useGuardedCopy', () => {
  afterEach(() => {
    setActiveSpace('default');
    vi.restoreAllMocks();
  });

  it('masks stale copied/error state synchronously on Frame 1 of scopeGen change and ignores stale in-flight settlement', async () => {
    let resolvePending!: (ok: boolean) => void;
    const copySpy = vi
      .spyOn(clipboard, 'copyTextWithFallback')
      .mockResolvedValueOnce(true)
      .mockImplementationOnce(
        () =>
          new Promise<boolean>((res) => {
            resolvePending = res;
          })
      );

    const layoutSnapshots: Array<{
      scopeGen: number;
      copying: boolean;
      copiedId: string | null;
      copyError: string | null;
    }> = [];

    const { rerender } = render(
      <CopyHarness scopeGen={0} onLayoutSnapshot={(s) => layoutSnapshots.push(s)} />
    );

    fireEvent.click(screen.getByRole('button', { name: 'Copy' }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Copied' })).toBeInTheDocument();
    });

    layoutSnapshots.length = 0;
    rerender(<CopyHarness scopeGen={1} onLayoutSnapshot={(s) => layoutSnapshots.push(s)} />);
    // Frame 1 (useLayoutEffect, before useEffect flush) MUST already mask stale copiedId
    expect(layoutSnapshots[0]).toEqual({
      scopeGen: 1,
      copying: false,
      copiedId: null,
      copyError: null,
    });
    expect(screen.getByRole('button', { name: 'Copy' })).toBeInTheDocument();

    // Start an in-flight copy in scopeGen=1, then bump to scopeGen=2 before it settles
    fireEvent.click(screen.getByRole('button', { name: 'Copy' }));
    expect(screen.getByRole('button', { name: 'Copying…' })).toBeDisabled();
    rerender(<CopyHarness scopeGen={2} onLayoutSnapshot={(s) => layoutSnapshots.push(s)} />);
    expect(screen.getByRole('button', { name: 'Copy' })).not.toBeDisabled();

    await act(async () => {
      resolvePending(true);
      await Promise.resolve();
    });
    expect(copySpy).toHaveBeenCalledTimes(2);
    expect(screen.getByRole('button', { name: 'Copy' })).toBeInTheDocument();
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
  });

  it('prevents duplicate concurrent copies and drops cross-space completion without leaving button stuck', async () => {
    let resolveFirst!: (ok: boolean) => void;
    const copySpy = vi
      .spyOn(clipboard, 'copyTextWithFallback')
      .mockImplementationOnce(
        () =>
          new Promise<boolean>((res) => {
            resolveFirst = res;
          })
      )
      .mockResolvedValueOnce(true);

    render(<CopyHarness scopeGen={0} />);

    const btn = screen.getByRole('button', { name: 'Copy' });
    fireEvent.click(btn);
    fireEvent.click(btn);
    expect(copySpy).toHaveBeenCalledTimes(1);
    expect(screen.getByRole('button', { name: 'Copying…' })).toBeDisabled();

    setActiveSpace('other-space');
    await act(async () => {
      resolveFirst(true);
      await Promise.resolve();
    });

    // Cross-space completion MUST NOT mark Copied in the new space, and MUST release copying lock
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Copy' })).not.toBeDisabled();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Copy' }));
    await waitFor(() => {
      expect(copySpy).toHaveBeenCalledTimes(2);
      expect(screen.getByRole('button', { name: 'Copied' })).toBeInTheDocument();
    });

    // Reactive space switch MUST immediately clear settled Copied state without unmounting or scopeGen change
    act(() => {
      setActiveSpace('third-space');
    });
    expect(screen.getByRole('button', { name: 'Copy' })).toBeInTheDocument();

    // Rapid A -> B -> A space bounce while copy is in flight MUST drop stale spaceSeq completion
    let resolveBounce!: (ok: boolean) => void;
    copySpy.mockImplementationOnce(
      () =>
        new Promise<boolean>((res) => {
          resolveBounce = res;
        })
    );
    fireEvent.click(screen.getByRole('button', { name: 'Copy' }));
    expect(screen.getByRole('button', { name: 'Copying…' })).toBeDisabled();
    act(() => {
      setActiveSpace('other-space');
      setActiveSpace('third-space');
    });
    expect(screen.getByRole('button', { name: 'Copy' })).not.toBeDisabled();
    await act(async () => {
      resolveBounce(true);
      await Promise.resolve();
    });
    expect(screen.getByRole('button', { name: 'Copy' })).toBeInTheDocument();
  });

  it('surfaces accessible errors on false return or thrown error and supports dismissal', async () => {
    vi.spyOn(clipboard, 'copyTextWithFallback')
      .mockResolvedValueOnce(false)
      .mockRejectedValueOnce(new Error('permission denied'));

    render(<CopyHarness scopeGen={0} />);

    fireEvent.click(screen.getByRole('button', { name: 'Copy' }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('Could not copy prompt to clipboard.');
    });

    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Copy' }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('Could not copy prompt to clipboard.');
    });
  });

  it('preserves a Frame-1 copy click triggered before passive useEffect flushes on scopeGen change', async () => {
    vi.spyOn(clipboard, 'copyTextWithFallback').mockResolvedValue(true);
    let firedOnFrame1 = false;

    function Frame1ClickHarness({ scopeGen }: { scopeGen: number }) {
      const copy = useGuardedCopy(scopeGen);
      useLayoutEffect(() => {
        if (scopeGen === 1 && !firedOnFrame1) {
          firedOnFrame1 = true;
          void copy.runCopy('item-1', 'hello', 'prompt');
        }
      });
      return (
        <button type="button" disabled={copy.copying}>
          {copy.copiedId === 'item-1' ? 'Copied' : copy.copying ? 'Copying…' : 'Copy'}
        </button>
      );
    }

    const { rerender } = render(<Frame1ClickHarness scopeGen={0} />);
    rerender(<Frame1ClickHarness scopeGen={1} />);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Copied' })).toBeInTheDocument();
    });
  });
});
