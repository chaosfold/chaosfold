import { api, getActiveSpace } from '../../lib/api';
import type { CanvasLayout, Todo, Workstream } from '../../types';
import type { TodoEditPayload } from '../TodoDetailModal';
import type { WorkstreamGuards } from './useWorkstreamData';

function captureWorkstreamActionContext(guards: WorkstreamGuards, slug: string) {
  const originSpace = getActiveSpace();
  const originScopeGen = guards.scopeGenRef.current;
  const originNavGen = guards.navGenRef.current;
  return {
    sameScope: () =>
      getActiveSpace() === originSpace && guards.scopeGenRef.current === originScopeGen,
    sameNav: () =>
      getActiveSpace() === originSpace &&
      guards.scopeGenRef.current === originScopeGen &&
      guards.navGenRef.current === originNavGen &&
      guards.selectedSlugRef.current === slug,
  };
}

export async function saveCanvasLayoutAction(
  slug: string,
  layout: CanvasLayout,
  expectedRevision: string | undefined,
  guards: WorkstreamGuards,
  loadDetail: (slug: string) => Promise<unknown>
): Promise<string | undefined> {
  const ctx = captureWorkstreamActionContext(guards, slug);
  const res = await api.manageWorkstream({
    action: 'update',
    slug,
    canvas_layout: layout,
    expected_revision: expectedRevision,
  });
  if (ctx.sameNav()) {
    try {
      await loadDetail(slug);
    } catch {
      // Preserve committed revision receipt even if post-commit detail refresh fails transiently
    }
  }
  return res.workstream?.revision;
}

export async function toggleWorkstreamTodoAction(
  slug: string,
  todo: Todo,
  guards: WorkstreamGuards,
  loadDetail: (slug: string) => Promise<unknown>,
  loadList: () => Promise<void>
) {
  const ctx = captureWorkstreamActionContext(guards, slug);
  const res = await api.manageTodo({
    action: 'update',
    id: todo.id,
    status: todo.status === 'done' ? 'next' : 'done',
    ...(todo.status === 'blocked' ? { blocker_reason: '' } : {}),
    expected_revision: todo.revision,
  });
  if (!ctx.sameScope()) return;
  await Promise.allSettled([
    ...(ctx.sameNav() ? [loadDetail(slug)] : []),
    ...(res.reopened_workstream ? [loadList()] : []),
  ]);
}

export async function saveEditTodoAction(
  slug: string,
  todo: Todo,
  payload: TodoEditPayload,
  guards: WorkstreamGuards,
  loadDetail: (slug: string) => Promise<unknown>
): Promise<Todo> {
  const ctx = captureWorkstreamActionContext(guards, slug);
  const res = await api.manageTodo({
    action: 'update',
    id: todo.id,
    title: payload.title,
    description: payload.description,
    priority: payload.priority,
    attachments: payload.attachments,
    expected_revision: payload.expected_revision,
  });
  if (ctx.sameNav()) {
    await loadDetail(slug).catch(() => {});
  }
  return res.todo;
}

export async function deleteWorkstreamTodoAction(
  slug: string,
  todo: Todo,
  guards: WorkstreamGuards,
  loadDetail: (slug: string) => Promise<unknown>
) {
  const ctx = captureWorkstreamActionContext(guards, slug);
  await api.manageTodo({
    action: 'delete',
    id: todo.id,
    expected_revision: todo.revision,
  });
  if (ctx.sameNav()) {
    await loadDetail(slug).catch(() => {});
  }
}

export async function addWorkstreamCautionAction(
  slug: string,
  newCaution: string,
  guards: WorkstreamGuards,
  clearNewCaution: () => void,
  loadDetail: (slug: string) => Promise<unknown>
) {
  const text = newCaution.trim();
  if (!text) return;
  const ctx = captureWorkstreamActionContext(guards, slug);
  await api.manageWorkstream({ action: 'update', slug, add_cautions: [text] });
  if (!ctx.sameNav()) return;
  clearNewCaution();
  await loadDetail(slug).catch(() => {});
}

export async function removeWorkstreamCautionAction(
  current: Workstream,
  cautionIndex: number,
  guards: WorkstreamGuards,
  loadDetail: (slug: string) => Promise<unknown>
) {
  const ctx = captureWorkstreamActionContext(guards, current.slug);
  const nextCautions = (current.cautions ?? []).filter((_, idx) => idx !== cautionIndex);
  await api.manageWorkstream({
    action: 'update',
    slug: current.slug,
    cautions: nextCautions,
    expected_revision: current.revision,
  });
  if (ctx.sameNav()) {
    await loadDetail(current.slug).catch(() => {});
  }
}

export async function setWorkstreamStatusAction(
  slug: string,
  nextStatus: 'active' | 'done',
  todoCascade: 'none' | 'complete' | 'cancel',
  guards: WorkstreamGuards,
  clearConfirm: () => void,
  loadList: () => Promise<void>,
  loadDetail: (slug: string) => Promise<unknown>
) {
  const ctx = captureWorkstreamActionContext(guards, slug);
  await api.manageWorkstream({
    action: 'update',
    slug,
    status: nextStatus,
    ...(todoCascade === 'complete'
      ? { complete_open_todos: true }
      : todoCascade === 'cancel'
        ? { cancel_open_todos: true }
        : {}),
  });
  if (!ctx.sameScope()) return;
  if (ctx.sameNav()) clearConfirm();
  await Promise.allSettled([loadList(), ...(ctx.sameNav() ? [loadDetail(slug)] : [])]);
}

export async function toggleWorkstreamPinAction(
  slug: string,
  currentlyPinned: boolean,
  guards: WorkstreamGuards,
  clearConfirm: () => void,
  loadList: () => Promise<void>,
  loadDetail: (slug: string) => Promise<unknown>
) {
  const ctx = captureWorkstreamActionContext(guards, slug);
  await api.manageWorkstream({ action: currentlyPinned ? 'unpin' : 'pin', slug });
  if (!ctx.sameScope()) return;
  if (ctx.sameNav()) clearConfirm();
  await Promise.allSettled([loadList(), ...(ctx.sameNav() ? [loadDetail(slug)] : [])]);
}

export async function clearWorkstreamBlockersAction(
  current: Workstream,
  guards: WorkstreamGuards,
  clearConfirm: () => void,
  loadList: () => Promise<void>,
  loadDetail: (slug: string) => Promise<unknown>
) {
  const ctx = captureWorkstreamActionContext(guards, current.slug);
  await api.manageWorkstream({
    action: 'update',
    slug: current.slug,
    blockers: [],
    ...(current.status === 'blocked' ? { status: 'active' } : {}),
    expected_revision: current.revision,
  });
  if (!ctx.sameScope()) return;
  if (ctx.sameNav()) clearConfirm();
  await Promise.allSettled([loadList(), ...(ctx.sameNav() ? [loadDetail(current.slug)] : [])]);
}
