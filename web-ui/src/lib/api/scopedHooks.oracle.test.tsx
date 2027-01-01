import { StrictMode, useLayoutEffect } from 'react';
import { describe, it, expect, beforeEach } from 'vitest';
import { act, render } from '@testing-library/react';
import {
  getActiveSpaceSnapshot,
  setActiveSpace,
  useScopedErrorChannel,
  useScopedKeyedMutation,
  useScopedMutation,
  useScopedQuery,
} from '../api';

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (v: T) => void;
  reject: (e: unknown) => void;
}

function makeDeferred<T>(): Deferred<T> {
  let resolve!: (v: T) => void;
  let reject!: (e: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function mulberry32(seed: number) {
  let a = seed >>> 0;
  return () => {
    a |= 0;
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

interface PayloadTag {
  id: number;
  space: string;
  spaceSeq: number;
  scopeGen: number;
  scopeEpoch: number;
  queryKey: string;
}

interface PendingOp {
  kind: 'query' | 'single' | 'keyed';
  keyId?: string;
  originSpace: string;
  originSpaceSeq: number;
  originScopeGen: number;
  originScopeEpoch: number;
  originQueryKey: string;
  payloadId: number;
  deferred: Deferred<PayloadTag>;
}

const SPACES = ['default', 'team-alpha', 'corp'] as const;
const FILTERS = ['pending', 'applied', 'rejected'] as const;
const KEY_IDS = ['k1', 'k2'] as const;

/**
 * Independent Reference-Model Interleaving Oracle for `scopedHooks.ts`
 * (Amazon S3 Lightweight Formal Model + Aretta Proof Maintenance).
 *
 * Maintains an independent reference model `(modelScopeEpoch, latestQueryTicketId,
 * expectedSingleBusy, expectedKeyedBusyIds, mounted)` and asserts BOTH safety AND
 * liveness across randomized interleavings of:
 *   active × scopeGen (incl. A->B->A reuse) × activeSpace (incl. A->B->A, same-tick double
 *   toggle, AND same-tick setActiveSpace + mutation.run) × queryKey × refreshTick × retry
 *   × reload × single/keyed mutations (sync & async beforeRun throws) × arbitrary out-of-order
 *   resolve/reject × dismissError × unmount with pending mutations & query.
 */
describe('scopedHooks independent reference-model interleaving oracle', () => {
  beforeEach(() => {
    setActiveSpace('default');
  });

  for (const seed of [101, 202, 303, 404, 505, 606]) {
    const clearOnError = seed % 2 === 1;
    it(`matches independent reference model & liveness invariants under seed ${seed} (clearOnError=${clearOnError})`, async () => {
      const rand = mulberry32(seed);
      const pending: PendingOp[] = [];
      let nextPayloadId = 1;

      // Independent reference model state
      let mounted = true;
      let modelScopeEpoch = 0;
      let latestQueryIdForCtx: number | null = null;
      let singleOwner: { scopeEpoch: number; spaceSeq: number; payloadId: number } | null = null;
      const keyedOwners = new Map<string, { scopeEpoch: number; spaceSeq: number; payloadId: number }>();

      // Safety & liveness counters
      let staleMutationCommits = 0;
      let postUnmountCommits = 0;
      let frame1Violations = 0;
      let acceptedQueryCommits = 0;
      let acceptedSingleSuccesses = 0;
      let acceptedKeyedSuccesses = 0;
      let rejectedDuplicateClicks = 0;

      let state = { active: true, scopeGen: 0, refreshTick: 0, queryKey: 'pending' as string };
      let latestApi!: {
        data: PayloadTag | null;
        loaded: boolean;
        qError: string | null;
        mError: string | null;
        busy: boolean;
        busyIds: Set<string>;
        retry: () => void;
        reload: () => Promise<void>;
        dismissQ: () => void;
        dismissM: () => void;
        runSingle: (prepErrorKind: 'none' | 'sync' | 'async') => Promise<boolean>;
        runKeyed: (id: string, prepErrorKind: 'none' | 'sync' | 'async') => Promise<boolean>;
      };

      let prevCommitted = { scopeGen: 0, spaceSeq: getActiveSpaceSnapshot().seq };

      function Harness(props: { active: boolean; scopeGen: number; refreshTick: number; queryKey: string }) {
        const errChan = useScopedErrorChannel(props.scopeGen);
        const query = useScopedQuery<PayloadTag | null>({
          active: props.active,
          scopeGen: props.scopeGen,
          refreshTick: props.refreshTick,
          queryKey: props.queryKey,
          initialData: null,
          errorFallback: 'query failed',
          clearOnError,
          load: () => {
            const d = makeDeferred<PayloadTag>();
            const snap = getActiveSpaceSnapshot();
            const payloadId = nextPayloadId++;
            latestQueryIdForCtx = payloadId;
            pending.push({
              kind: 'query',
              originSpace: snap.space,
              originSpaceSeq: snap.seq,
              originScopeGen: props.scopeGen,
              originScopeEpoch: modelScopeEpoch,
              originQueryKey: props.queryKey,
              payloadId,
              deferred: d,
            });
            return d.promise;
          },
        });
        const single = useScopedMutation(props.scopeGen, errChan);
        const keyed = useScopedKeyedMutation(props.scopeGen, errChan);

        useLayoutEffect(() => {
          const curSpaceSeq = getActiveSpaceSnapshot().seq;
          const changed = prevCommitted.scopeGen !== props.scopeGen || prevCommitted.spaceSeq !== curSpaceSeq;
          if (changed) {
            // Frame-1 Redline: on any scope/space transition, no stale data/error/busy may leak before paint!
            if (
              query.loaded ||
              query.data !== null ||
              query.error !== null ||
              single.busy ||
              keyed.busyIds.size > 0 ||
              errChan.error !== null
            ) {
              frame1Violations += 1;
            }
            prevCommitted = { scopeGen: props.scopeGen, spaceSeq: curSpaceSeq };
          }
        });

        latestApi = {
          data: query.data,
          loaded: query.loaded,
          qError: query.error,
          mError: errChan.error,
          busy: single.busy,
          busyIds: keyed.busyIds,
          retry: query.retry,
          reload: query.reload,
          dismissQ: query.dismissError,
          dismissM: errChan.dismiss,
          runSingle: (prepErrorKind) => {
            const originSnap = getActiveSpaceSnapshot();
            const originScopeEpoch = modelScopeEpoch;
            const originScopeGen = props.scopeGen;
            const payloadId = nextPayloadId++;
            const alreadyBusy =
              singleOwner !== null &&
              singleOwner.scopeEpoch === originScopeEpoch &&
              singleOwner.spaceSeq === originSnap.seq;
            if (!alreadyBusy && prepErrorKind === 'none') {
              singleOwner = { scopeEpoch: originScopeEpoch, spaceSeq: originSnap.seq, payloadId };
            }
            return single.run(
              () => {
                const d = makeDeferred<PayloadTag>();
                pending.push({
                  kind: 'single',
                  originSpace: originSnap.space,
                  originSpaceSeq: originSnap.seq,
                  originScopeGen,
                  originScopeEpoch,
                  originQueryKey: props.queryKey,
                  payloadId,
                  deferred: d,
                });
                return d.promise;
              },
              {
                errorFallback: 'single failed',
                beforeRun:
                  prepErrorKind === 'sync'
                    ? () => { throw new Error('sync-beforeRun'); }
                    : prepErrorKind === 'async'
                      ? async () => { throw new Error('async-beforeRun'); }
                      : undefined,
                onSuccess: () => {
                  if (!mounted) postUnmountCommits += 1;
                  if (getActiveSpaceSnapshot().seq !== originSnap.seq || modelScopeEpoch !== originScopeEpoch) {
                    staleMutationCommits += 1;
                  } else {
                    acceptedSingleSuccesses += 1;
                  }
                },
              }
            );
          },
          runKeyed: (id, prepErrorKind) => {
            const originSnap = getActiveSpaceSnapshot();
            const originScopeEpoch = modelScopeEpoch;
            const originScopeGen = props.scopeGen;
            const payloadId = nextPayloadId++;
            const existing = keyedOwners.get(id);
            const alreadyBusy =
              existing !== undefined &&
              existing.scopeEpoch === originScopeEpoch &&
              existing.spaceSeq === originSnap.seq;
            if (!alreadyBusy && prepErrorKind === 'none') {
              keyedOwners.set(id, { scopeEpoch: originScopeEpoch, spaceSeq: originSnap.seq, payloadId });
            }
            return keyed.run(
              id,
              () => {
                const d = makeDeferred<PayloadTag>();
                pending.push({
                  kind: 'keyed',
                  keyId: id,
                  originSpace: originSnap.space,
                  originSpaceSeq: originSnap.seq,
                  originScopeGen,
                  originScopeEpoch,
                  originQueryKey: props.queryKey,
                  payloadId,
                  deferred: d,
                });
                return d.promise;
              },
              {
                errorFallback: 'keyed failed',
                beforeRun:
                  prepErrorKind === 'sync'
                    ? () => { throw new Error('sync-keyed-beforeRun'); }
                    : prepErrorKind === 'async'
                      ? async () => { throw new Error('async-keyed-beforeRun'); }
                      : undefined,
                onSuccess: () => {
                  if (!mounted) postUnmountCommits += 1;
                  if (getActiveSpaceSnapshot().seq !== originSnap.seq || modelScopeEpoch !== originScopeEpoch) {
                    staleMutationCommits += 1;
                  } else {
                    acceptedKeyedSuccesses += 1;
                  }
                },
              }
            );
          },
        };

        return null;
      }

      const { rerender, unmount } = render(<Harness {...state} />);

      const assertStepInvariants = () => {
        const snap = getActiveSpaceSnapshot();
        expect(frame1Violations).toBe(0);
        expect(staleMutationCommits).toBe(0);
        expect(postUnmountCommits).toBe(0);

        // Reference model parity: busy & busyIds MUST match active-context ownership!
        const expSingleBusy =
          singleOwner !== null && singleOwner.scopeEpoch === modelScopeEpoch && singleOwner.spaceSeq === snap.seq;
        expect(latestApi.busy).toBe(expSingleBusy);
        const expKeyed = new Set<string>();
        for (const [k, v] of keyedOwners.entries()) {
          if (v.scopeEpoch === modelScopeEpoch && v.spaceSeq === snap.seq) expKeyed.add(k);
        }
        expect([...latestApi.busyIds].sort()).toEqual([...expKeyed].sort());

        // Query context, ticket monotonicity, and error-origin parity
        if (latestApi.loaded) {
          expect(latestApi.data).not.toBeNull();
          expect(latestApi.data!.space).toBe(snap.space);
          expect(latestApi.data!.spaceSeq).toBe(snap.seq);
          expect(latestApi.data!.scopeGen).toBe(state.scopeGen);
          expect(latestApi.data!.scopeEpoch).toBe(modelScopeEpoch);
          expect(latestApi.data!.queryKey).toBe(state.queryKey);
          if (latestQueryIdForCtx !== null) {
            expect(latestApi.data!.id).toBeLessThanOrEqual(latestQueryIdForCtx);
          }
        } else {
          expect(latestApi.data).toBeNull();
        }
        if (latestApi.qError !== null) {
          expect(latestApi.qError).toContain(`@${snap.seq}:${modelScopeEpoch}:${state.queryKey}`);
          if (clearOnError) {
            expect(latestApi.loaded).toBe(false);
            expect(latestApi.data).toBeNull();
          }
        }
        if (latestApi.mError !== null && !latestApi.mError.startsWith('sync-') && !latestApi.mError.startsWith('async-')) {
          expect(latestApi.mError).toContain(`@${snap.seq}:${modelScopeEpoch}:`);
        }
      };

      const settleOp = async (op: PendingOp, fail: boolean) => {
        const prevMError = latestApi.mError;
        const prevLoadedId = latestApi.data?.id ?? null;
        await act(async () => {
          if (fail) {
            op.deferred.reject(
              new Error(`err-${op.payloadId}@${op.originSpaceSeq}:${op.originScopeEpoch}:${op.originQueryKey}`)
            );
          } else {
            op.deferred.resolve({
              id: op.payloadId,
              space: op.originSpace,
              spaceSeq: op.originSpaceSeq,
              scopeGen: op.originScopeGen,
              scopeEpoch: op.originScopeEpoch,
              queryKey: op.originQueryKey,
            });
          }
          await Promise.resolve();
        });
        if (op.kind === 'single' && singleOwner?.payloadId === op.payloadId) {
          singleOwner = null;
        }
        if (op.kind === 'keyed' && op.keyId && keyedOwners.get(op.keyId)?.payloadId === op.payloadId) {
          keyedOwners.delete(op.keyId);
        }
        if (op.kind === 'query') {
          // Older same-context query settling MUST NEVER overwrite newer loaded ticket!
          if (!fail && prevLoadedId !== null && op.payloadId < prevLoadedId && latestApi.loaded) {
            expect(latestApi.data!.id).toBeGreaterThanOrEqual(prevLoadedId);
          }
          if (!fail && latestApi.loaded && latestApi.data?.id === op.payloadId) {
            acceptedQueryCommits += 1;
          }
          // Error Channel Isolation: settling query MUST NEVER wipe active mutation error!
          if (prevMError !== null) {
            expect(latestApi.mError).toBe(prevMError);
          }
        }
      };

      for (let step = 0; step < 80; step += 1) {
        const roll = rand();
        if (roll < 0.08) {
          state = { ...state, active: !state.active };
          if (!state.active) latestQueryIdForCtx = null;
          rerender(<Harness {...state} />);
        } else if (roll < 0.18) {
          const nextGen = Math.floor(rand() * 3);
          if (nextGen !== state.scopeGen) {
            modelScopeEpoch += 1;
            latestQueryIdForCtx = null;
            singleOwner = null;
            keyedOwners.clear();
          }
          state = { ...state, scopeGen: nextGen };
          rerender(<Harness {...state} />);
        } else if (roll < 0.30) {
          // Space-only transitions including same-tick A->B->A AND same-tick setActiveSpace + mutation.run!
          const nextSp = SPACES[Math.floor(rand() * SPACES.length)];
          const prevSeq = getActiveSpaceSnapshot().seq;
          const sub = rand();
          act(() => {
            setActiveSpace(nextSp);
            if (sub < 0.25) {
              const other = SPACES[(SPACES.indexOf(nextSp) + 1) % SPACES.length];
              setActiveSpace(other);
              setActiveSpace(nextSp);
            }
            if (getActiveSpaceSnapshot().seq !== prevSeq) {
              latestQueryIdForCtx = null;
              singleOwner = null;
              keyedOwners.clear();
              if (sub >= 0.55 && sub < 0.80) {
                // Same-tick switch + launch MUST preserve new mutation!
                void latestApi.runSingle('none');
              }
            }
          });
        } else if (roll < 0.38) {
          const nextFilter = FILTERS[Math.floor(rand() * FILTERS.length)];
          if (nextFilter !== state.queryKey) latestQueryIdForCtx = null;
          state = { ...state, queryKey: nextFilter };
          rerender(<Harness {...state} />);
        } else if (roll < 0.44) {
          state = { ...state, refreshTick: state.refreshTick + 1 };
          rerender(<Harness {...state} />);
        } else if (roll < 0.50) {
          act(() => {
            latestApi.retry();
            latestApi.retry();
          });
        } else if (roll < 0.56) {
          await act(async () => {
            void latestApi.reload();
          });
        } else if (roll < 0.68) {
          const modeRoll = rand();
          const prepErrorKind = modeRoll < 0.12 ? 'sync' : modeRoll < 0.24 ? 'async' : 'none';
          await act(async () => {
            const p1 = latestApi.runSingle(prepErrorKind);
            if (prepErrorKind === 'none') {
              const dupOk = await latestApi.runSingle('none');
              expect(dupOk).toBe(false);
              rejectedDuplicateClicks += 1;
            } else {
              expect(await p1).toBe(false);
            }
          });
        } else if (roll < 0.80) {
          const kid = KEY_IDS[Math.floor(rand() * KEY_IDS.length)];
          const modeRoll = rand();
          const prepErrorKind = modeRoll < 0.12 ? 'sync' : modeRoll < 0.24 ? 'async' : 'none';
          await act(async () => {
            const p1 = latestApi.runKeyed(kid, prepErrorKind);
            if (prepErrorKind === 'none') {
              const dupOk = await latestApi.runKeyed(kid, 'none');
              expect(dupOk).toBe(false);
              rejectedDuplicateClicks += 1;
            } else {
              expect(await p1).toBe(false);
            }
          });
        } else if (roll < 0.95 && pending.length > 0) {
          const idx = Math.floor(rand() * pending.length);
          const [op] = pending.splice(idx, 1);
          await settleOp(op, rand() < 0.35);
        } else {
          act(() => {
            if (rand() < 0.5) latestApi.dismissQ();
            else latestApi.dismissM();
          });
        }

        assertStepInvariants();
      }

      // Final Liveness Drain & Assertions (ensures non-vacuous execution of all paths!)
      state = { ...state, active: true };
      rerender(<Harness {...state} />);
      while (pending.length > 0) {
        const op = pending.shift()!;
        await settleOp(op, false);
      }
      // Guarantee at least one clean single, keyed, and query roundtrip succeeds post-stress!
      let finalSingle!: Promise<boolean>;
      let finalKeyed!: Promise<boolean>;
      act(() => {
        latestApi.retry();
        finalSingle = latestApi.runSingle('none');
        finalKeyed = latestApi.runKeyed('k1', 'none');
      });
      while (pending.length > 0) {
        const op = pending.shift()!;
        await settleOp(op, false);
      }
      expect(await finalSingle).toBe(true);
      expect(await finalKeyed).toBe(true);
      assertStepInvariants();
      expect(latestApi.loaded).toBe(true);
      expect(latestApi.busy).toBe(false);
      expect(latestApi.busyIds.size).toBe(0);
      expect(acceptedQueryCommits).toBeGreaterThan(0);
      expect(acceptedSingleSuccesses).toBeGreaterThan(0);
      expect(acceptedKeyedSuccesses).toBeGreaterThan(0);
      expect(rejectedDuplicateClicks).toBeGreaterThan(0);

      // Real Unmount Revocation Proof: leave single + keyed + query ALL pending across unmount!
      act(() => {
        latestApi.retry();
        void latestApi.runSingle('none');
        void latestApi.runKeyed('k2', 'none');
      });
      expect(pending.length).toBe(3);
      mounted = false;
      unmount();
      while (pending.length > 0) {
        const op = pending.shift()!;
        await act(async () => {
          op.deferred.resolve({
            id: op.payloadId,
            space: op.originSpace,
            spaceSeq: op.originSpaceSeq,
            scopeGen: op.originScopeGen,
            scopeEpoch: op.originScopeEpoch,
            queryKey: op.originQueryKey,
          });
          await Promise.resolve();
        });
      }
      expect(postUnmountCommits).toBe(0);
      expect(staleMutationCommits).toBe(0);
    });
  }

  it('maintains reference invariants under React.StrictMode double-mount', async () => {
    const { unmount } = render(
      <StrictMode>
        <StrictOracleCheck />
      </StrictMode>
    );
    unmount();
  });
});

function StrictOracleCheck() {
  const errChan = useScopedErrorChannel(0);
  const q = useScopedQuery<string[]>({
    active: true,
    scopeGen: 0,
    refreshTick: 0,
    initialData: [],
    errorFallback: 'strict query failed',
    load: () => Promise.resolve(['strict-ok']),
  });
  const s = useScopedMutation(0, errChan);
  const k = useScopedKeyedMutation(0, errChan);
  expect(s.busy).toBe(false);
  expect(k.busyIds.size).toBe(0);
  expect(q.scopeStale).toBe(false);
  return null;
}
