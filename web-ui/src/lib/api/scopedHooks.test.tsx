import { StrictMode, useEffect, useLayoutEffect, useRef } from 'react';
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { act, render, renderHook, waitFor } from '@testing-library/react';
import {
  setActiveScopeFilter,
  setActiveSpace,
  useScopedErrorChannel,
  useScopedKeyedMutation,
  useScopedMutation,
  useScopedQuery,
} from '../api';

function deferred<T>() {
  let resolve!: (v: T) => void;
  let reject!: (e: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe('scopedHooks (L1 reactive monotonic context primitives)', () => {
  beforeEach(() => {
    setActiveSpace('default');
    setActiveScopeFilter('all');
  });

  it('useScopedQuery masks Frame-1 data, auto-refetches on space-only transitions, keeps retry unblocked, cancels on deactivation, and masks stale filter rows on error', async () => {
    const req1 = deferred<string[]>();
    const req2 = deferred<string[]>();
    const req3 = deferred<string[]>();
    const req4 = deferred<string[]>();
    const req5 = deferred<string[]>();
    const load = vi
      .fn<() => Promise<string[]>>()
      .mockReturnValueOnce(req1.promise)
      .mockReturnValueOnce(req2.promise)
      .mockReturnValueOnce(req3.promise)
      .mockReturnValueOnce(req4.promise)
      .mockReturnValueOnce(req5.promise);

    const frame1Observed: Array<{ scopeGen: number; items: string[]; loaded: boolean; error: string | null }> = [];
    let latestRetry!: () => void;
    let latestReload!: () => Promise<void>;
    function Probe({
      active,
      scopeGen,
      refreshTick,
      queryKey = 'applied',
    }: {
      active: boolean;
      scopeGen: number;
      refreshTick: number;
      queryKey?: string;
    }) {
      const q = useScopedQuery<string[]>({
        active,
        scopeGen,
        refreshTick,
        queryKey,
        initialData: [],
        errorFallback: 'Load failed',
        clearOnError: false,
        load,
      });
      latestRetry = q.retry;
      latestReload = q.reload;
      useLayoutEffect(() => {
        frame1Observed.push({ scopeGen, items: q.data, loaded: q.loaded, error: q.error });
      }, [scopeGen, q.data, q.loaded, q.error]);
      return <div data-testid="probe">{q.loaded ? q.data.join(',') : q.error ?? 'loading'}</div>;
    }

    // Calling retry() or reload() while inactive MUST NOT dispatch or wedge future retries!
    const { rerender, getByTestId } = render(<Probe active={false} scopeGen={0} refreshTick={0} />);
    await act(async () => {
      latestRetry();
      await latestReload();
    });
    expect(load).toHaveBeenCalledTimes(0);

    rerender(<Probe active={true} scopeGen={0} refreshTick={0} />);
    await act(async () => {
      req1.resolve(['alpha']);
      await req1.promise;
    });
    expect(getByTestId('probe').textContent).toBe('alpha');

    // Switch queryKey applied -> pending: old applied rows MUST NOT remain visible when pending fails!
    rerender(<Probe active={true} scopeGen={0} refreshTick={0} queryKey="pending" />);
    expect(getByTestId('probe').textContent).toBe('loading');
    await act(async () => {
      req2.reject(new Error('pending failed'));
      try {
        await req2.promise;
      } catch {
        // expected
      }
    });
    await waitFor(() => {
      expect(getByTestId('probe').textContent).toContain('pending failed');
    });

    // Switch scopeGen 0 -> 1: Frame-1 useLayoutEffect MUST observe [] / loaded=false / error=null before paint!
    rerender(<Probe active={true} scopeGen={1} refreshTick={0} queryKey="pending" />);
    const firstFrameScope1 = frame1Observed.find((e) => e.scopeGen === 1);
    expect(firstFrameScope1).toEqual({ scopeGen: 1, items: [], loaded: false, error: null });

    // Space-only transition (WITHOUT changing scopeGen or refreshTick!) MUST automatically
    // invalidate req3, schedule req4 reactively, and ignore stale req3 completion!
    act(() => {
      setActiveSpace('team-alpha');
    });
    expect(load).toHaveBeenCalledTimes(4);
    await act(async () => {
      req3.resolve(['leaked-from-old-space']);
      await req3.promise;
    });
    expect(getByTestId('probe').textContent).toBe('loading');

    // Reject req4 then recover cleanly via retry() -> req5!
    await act(async () => {
      req4.reject(new Error('team-alpha offline'));
      try {
        await req4.promise;
      } catch {
        // expected
      }
    });
    await waitFor(() => {
      expect(getByTestId('probe').textContent).toContain('team-alpha offline');
    });
    act(() => {
      latestRetry();
    });
    await act(async () => {
      req5.resolve(['team-alpha-fresh']);
      await req5.promise;
    });
    await waitFor(() => {
      expect(getByTestId('probe').textContent).toBe('team-alpha-fresh');
    });
  });

  it('useScopedMutation & useScopedKeyedMutation handle sync+async beforeRun, keyed concurrency/dedup, and scope/space A->B->A revocation', async () => {
    const { result, rerender } = renderHook(
      ({ scopeGen }: { scopeGen: number }) => {
        const errorChannel = useScopedErrorChannel(scopeGen);
        return {
          errorChannel,
          single: useScopedMutation(scopeGen, errorChannel),
          keyed: useScopedKeyedMutation(scopeGen, errorChannel),
        };
      },
      { initialProps: { scopeGen: 0 } }
    );

    // 1. Sync AND async throwing beforeRun release token/busy cleanly with 0 unhandled rejections
    await act(async () => {
      await result.current.single.run(() => Promise.resolve('never'), {
        errorFallback: 'Prep failed',
        beforeRun: () => {
          throw new Error('sync prep boom');
        },
      });
    });
    expect(result.current.single.busy).toBe(false);
    expect(result.current.errorChannel.error).toContain('sync prep boom');

    const opAfterAsyncBefore = vi.fn(() => Promise.resolve('never'));
    await act(async () => {
      const ok = await result.current.single.run(opAfterAsyncBefore, {
        errorFallback: 'Async prep failed',
        beforeRun: async () => {
          throw new Error('async prep boom');
        },
      });
      expect(ok).toBe(false);
    });
    expect(opAfterAsyncBefore).not.toHaveBeenCalled();
    expect(result.current.single.busy).toBe(false);
    expect(result.current.errorChannel.error).toContain('async prep boom');

    // 2. Keyed duplicate rejection, independent concurrent keys, and keyed error reporting
    const kd1 = deferred<string>();
    const kd2 = deferred<string>();
    let kp1!: Promise<boolean>;
    let kpDup!: Promise<boolean>;
    let kp2!: Promise<boolean>;
    act(() => {
      kp1 = result.current.keyed.run('item_1', () => kd1.promise, { errorFallback: 'Key1 failed' });
      kpDup = result.current.keyed.run('item_1', () => Promise.resolve('dup'), { errorFallback: 'Key1 dup' });
      kp2 = result.current.keyed.run('item_2', () => kd2.promise, { errorFallback: 'Key2 failed' });
    });
    expect(await kpDup).toBe(false);
    expect(result.current.keyed.busyIds.has('item_1')).toBe(true);
    expect(result.current.keyed.busyIds.has('item_2')).toBe(true);
    await act(async () => {
      kd2.reject(new Error('key2 boom'));
      expect(await kp2).toBe(false);
    });
    expect(result.current.errorChannel.error).toContain('key2 boom');
    expect(result.current.keyed.busyIds.has('item_2')).toBe(false);
    expect(result.current.keyed.busyIds.has('item_1')).toBe(true);
    await act(async () => {
      kd1.resolve('ok1');
      expect(await kp1).toBe(true);
    });
    expect(result.current.keyed.busyIds.size).toBe(0);

    // 3. Scope A -> B -> A (0 -> 1 -> 0) and Space A -> B -> A (default -> team-alpha -> default): revoked tokens drop
    const d1 = deferred<string>();
    const onSuccess1 = vi.fn();
    let p1!: Promise<boolean>;
    act(() => {
      p1 = result.current.single.run(() => d1.promise, { errorFallback: 'Single failed', onSuccess: onSuccess1 });
    });
    rerender({ scopeGen: 1 });
    expect(result.current.single.busy).toBe(false);
    rerender({ scopeGen: 0 });
    await act(async () => {
      d1.resolve('stale-scope-a');
      expect(await p1).toBe(false);
    });
    expect(onSuccess1).not.toHaveBeenCalled();

    const spSingle = deferred<string>();
    const spKeyed = deferred<string>();
    const onSpaceSingle = vi.fn();
    const onSpaceKeyed = vi.fn();
    let pSpS!: Promise<boolean>;
    let pSpK!: Promise<boolean>;
    act(() => {
      pSpS = result.current.single.run(() => spSingle.promise, { errorFallback: 'Space single', onSuccess: onSpaceSingle });
      pSpK = result.current.keyed.run('id_sp', () => spKeyed.promise, { errorFallback: 'Space keyed', onSuccess: onSpaceKeyed });
    });
    act(() => setActiveSpace('team-alpha'));
    expect(result.current.single.busy).toBe(false);
    expect(result.current.keyed.busyIds.size).toBe(0);
    act(() => setActiveSpace('default'));
    await act(async () => {
      spSingle.resolve('stale-space-a');
      spKeyed.resolve('stale-keyed-a');
      await Promise.all([pSpS, pSpK]);
    });
    expect(onSpaceSingle).not.toHaveBeenCalled();
    expect(onSpaceKeyed).not.toHaveBeenCalled();
  });

  it('preserves same-tick setActiveSpace + mutation.run, child-before-parent useLayoutEffect mutations/errors, and StrictMode mount cleanup', async () => {
    // 1. Same-tick setActiveSpace('team-alpha') + mutation.run() MUST survive parent layoutEffect!
    const { result } = renderHook(() => {
      const errorChannel = useScopedErrorChannel(0);
      return {
        errorChannel,
        single: useScopedMutation(0, errorChannel),
        keyed: useScopedKeyedMutation(0, errorChannel),
      };
    });
    const dSpace = deferred<string>();
    const onSameTickSuccess = vi.fn();
    let pSameTick!: Promise<boolean>;
    act(() => {
      setActiveSpace('team-alpha');
      pSameTick = result.current.single.run(() => dSpace.promise, {
        errorFallback: 'Same-tick failed',
        onSuccess: onSameTickSuccess,
      });
    });
    expect(result.current.single.busy).toBe(true);
    await act(async () => {
      dSpace.resolve('team-alpha-ok');
      expect(await pSameTick).toBe(true);
    });
    expect(onSameTickSuccess).toHaveBeenCalledWith('team-alpha-ok');
    expect(result.current.single.busy).toBe(false);

    // 2. Child useLayoutEffect invoking parent's mutation.run() & errorChannel.bindOrigin() on scopeGen 0 -> 1
    //    (child layoutEffect executes BEFORE parent layoutEffect!) MUST survive & report!
    const childOp = deferred<string>();
    const childOnSuccess = vi.fn();
    function ChildTrigger({
      scopeGen,
      onRun,
      bindOrigin,
    }: {
      scopeGen: number;
      onRun: () => void;
      bindOrigin: () => (msg: string | null) => void;
    }) {
      const firedGenRef = useRef(-1);
      useLayoutEffect(() => {
        if (firedGenRef.current === scopeGen) return;
        firedGenRef.current = scopeGen;
        if (scopeGen === 1) {
          onRun();
        } else if (scopeGen === 2) {
          bindOrigin()('child-frame1-err');
        }
      }, [scopeGen, onRun, bindOrigin]);
      return null;
    }
    function ParentHost({ scopeGen }: { scopeGen: number }) {
      const errChan = useScopedErrorChannel(scopeGen);
      const mut = useScopedMutation(scopeGen, errChan);
      const trigger = () => {
        void mut.run(() => childOp.promise, { errorFallback: 'Child mut failed', onSuccess: childOnSuccess });
      };
      return (
        <div>
          <ChildTrigger scopeGen={scopeGen} onRun={trigger} bindOrigin={errChan.bindOrigin} />
          <div data-testid="child-busy">{String(mut.busy)}</div>
          <div data-testid="child-err">{errChan.error ?? 'none'}</div>
        </div>
      );
    }
    const { rerender, getByTestId } = render(<ParentHost scopeGen={0} />);
    rerender(<ParentHost scopeGen={1} />);
    expect(getByTestId('child-busy').textContent).toBe('true');
    await act(async () => {
      childOp.resolve('child-ok');
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(childOnSuccess).toHaveBeenCalledWith('child-ok');
      expect(getByTestId('child-busy').textContent).toBe('false');
    });
    rerender(<ParentHost scopeGen={2} />);
    await waitFor(() => {
      expect(getByTestId('child-err').textContent).toBe('child-frame1-err');
    });

    // 3. React.StrictMode mount effect with run-once ref MUST NOT orphan visible busy state!
    const strictOp = deferred<string>();
    function StrictProbe() {
      const errChan = useScopedErrorChannel(0);
      const mut = useScopedMutation(0, errChan);
      const startedRef = useRef(false);
      useEffect(() => {
        if (!startedRef.current) {
          startedRef.current = true;
          void mut.run(() => strictOp.promise, { errorFallback: 'Strict failed' });
        }
      }, [mut.run]);
      return <div data-testid="strict-busy">{String(mut.busy)}</div>;
    }
    const strictView = render(
      <StrictMode>
        <StrictProbe />
      </StrictMode>
    );
    await act(async () => {
      strictOp.resolve('orphan-check');
      await Promise.resolve();
    });
    expect(strictView.getByTestId('strict-busy').textContent).toBe('false');

    // 4. Async beforeRun crossing setActiveScopeFilter() BEFORE React commits scopeGen
    //    AND sync beforeRun changing activeSpace MUST abort before dispatching op()!
    const prepDeferred = deferred<void>();
    const opAfterScopeShift = vi.fn(() => Promise.resolve('must-not-run'));
    let asyncScopePromise!: Promise<boolean>;
    act(() => {
      asyncScopePromise = result.current.single.run(opAfterScopeShift, {
        errorFallback: 'Scope shift failed',
        beforeRun: () => prepDeferred.promise,
      });
    });
    await act(async () => {
      setActiveScopeFilter('project:other-scope');
      prepDeferred.resolve();
      expect(await asyncScopePromise).toBe(false);
    });
    expect(opAfterScopeShift).not.toHaveBeenCalled();
    expect(result.current.single.busy).toBe(false);

    const opAfterSyncSpaceShift = vi.fn(() => Promise.resolve('must-not-run'));
    await act(async () => {
      const ok = await result.current.single.run(opAfterSyncSpaceShift, {
        errorFallback: 'Sync space shift failed',
        beforeRun: () => {
          setActiveSpace('corp');
        },
      });
      expect(ok).toBe(false);
    });
    expect(opAfterSyncSpaceShift).not.toHaveBeenCalled();
    expect(result.current.single.busy).toBe(false);

    // 5. Captured run() / runKey() / bindOrigin() / dismiss() callbacks invoked AFTER a committed
    //    activeSpace switch MUST NOT dispatch into or mutate the newly active space.
    const capturedSingleRun = result.current.single.run;
    const capturedKeyedRun = result.current.keyed.run;
    const capturedBindOrigin = result.current.errorChannel.bindOrigin;
    const capturedDismiss = result.current.errorChannel.dismiss;
    act(() => {
      setActiveSpace('staging');
    });
    const opFromStaleSingle = vi.fn(() => Promise.resolve('stale-space-single'));
    const opFromStaleKeyed = vi.fn(() => Promise.resolve('stale-space-keyed'));
    await act(async () => {
      expect(await capturedSingleRun(opFromStaleSingle, { errorFallback: 'Stale single' })).toBe(
        false
      );
      expect(
        await capturedKeyedRun('item-1', opFromStaleKeyed, { errorFallback: 'Stale keyed' })
      ).toBe(false);
    });
    expect(opFromStaleSingle).not.toHaveBeenCalled();
    expect(opFromStaleKeyed).not.toHaveBeenCalled();

    act(() => {
      capturedBindOrigin()('stale-space-error-leak');
    });
    expect(result.current.errorChannel.error).toBeNull();
    act(() => {
      result.current.errorChannel.bindOrigin()('staging-real-error');
    });
    expect(result.current.errorChannel.error).toBe('staging-real-error');
    act(() => {
      capturedDismiss();
    });
    expect(result.current.errorChannel.error).toBe('staging-real-error');
  });
});
