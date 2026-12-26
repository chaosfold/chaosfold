import { api } from '../../lib/api';
import type { CanvasLayout, Todo, TodoAttachment, Workstream } from '../../types';
import type { TodoEditPayload } from '../TodoDetailModal';
import type { WorkstreamGuards } from './useWorkstreamData';

export async function saveCanvasLayoutAction(
  slug: string,
  layout: CanvasLayout,
  expectedRevision: string | undefined,
  loadDetail: (slug: string) => Promise<void>
): Promise<string | undefined> {
  const res = await api.manageWorkstream({
    action: 'update',
    slug,
    canvas_layout: layout,
    expected_revision: expectedRevision,
  });
  await loadDetail(slug);
  return res.workstream?.revision;
}

export async function addWorkstreamTodoAction(
  detail: Workstream | null,
  quickTodo: string,
  quickTodoAttachments: TodoAttachment[],
  guards: WorkstreamGuards,
  clearQuickTodo: (expectedDraftGen?: number) => void,
  loadDetail: (slug: string) => Promise<void>,
  loadList: () => Promise<void>,
  draftGen?: number
) {
  const title = quickTodo.trim() || quickTodoAttachments[0]?.filename || '';
  if (!detail || detail.slug !== guards.selectedSlugRef.current || !title) return;
  const targetSlug = detail.slug;
  const navGen = guards.navGenRef.current;
  const res = await api.manageTodo({
    action: 'create',
    title,
    workstream_id: detail.id,
    status: 'next',
    source: 'user',
    ...(quickTodoAttachments.length > 0 ? { attachments: quickTodoAttachments } : {}),
  });
  guards.runIfNav(navGen, () => clearQuickTodo(draftGen));
  await Promise.all([
    loadDetail(targetSlug),
    ...(res.reopened_workstream ? [loadList()] : []),
  ]);
}

export async function toggleWorkstreamTodoAction(
  slug: string,
  todo: Todo,
  loadDetail: (slug: string) => Promise<void>,
  loadList: () => Promise<void>
) {
  const res = await api.manageTodo({
    action: 'update',
    id: todo.id,
    status: todo.status === 'done' ? 'next' : 'done',
    expected_revision: todo.revision,
  });
  await Promise.all([loadDetail(slug), ...(res.reopened_workstream ? [loadList()] : [])]);
}

export async function saveEditTodoAction(
  slug: string,
  todo: Todo,
  payload: TodoEditPayload,
  loadDetail: (slug: string) => Promise<void>
): Promise<Todo> {
  const res = await api.manageTodo({
    action: 'update',
    id: todo.id,
    title: payload.title,
    description: payload.description,
    priority: payload.priority,
    attachments: payload.attachments,
    expected_revision: payload.expected_revision,
  });
  await loadDetail(slug);
  return res.todo;
}

export async function deleteWorkstreamTodoAction(
  slug: string,
  todo: Todo,
  loadDetail: (slug: string) => Promise<void>
) {
  await api.manageTodo({
    action: 'delete',
    id: todo.id,
    expected_revision: todo.revision,
  });
  await loadDetail(slug);
}

export async function addWorkstreamCautionAction(
  slug: string,
  newCaution: string,
  guards: WorkstreamGuards,
  clearNewCaution: () => void,
  loadDetail: (slug: string) => Promise<void>
) {
  const text = newCaution.trim();
  if (!text) return;
  const navGen = guards.navGenRef.current;
  await api.manageWorkstream({ action: 'update', slug, add_cautions: [text] });
  guards.runIfNav(navGen, clearNewCaution);
  await loadDetail(slug);
}

export async function removeWorkstreamCautionAction(
  slug: string,
  caution: string,
  loadDetail: (slug: string) => Promise<void>
) {
  await api.manageWorkstream({ action: 'update', slug, remove_cautions: [caution] });
  await loadDetail(slug);
}

export async function setWorkstreamStatusAction(
  slug: string,
  nextStatus: 'active' | 'done',
  todoCascade: 'none' | 'complete' | 'cancel',
  guards: WorkstreamGuards,
  clearConfirm: () => void,
  loadList: () => Promise<void>,
  loadDetail: (slug: string) => Promise<void>
) {
  const navGen = guards.navGenRef.current;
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
  guards.runIfNav(navGen, clearConfirm);
  await Promise.all([loadList(), loadDetail(slug)]);
}

export async function toggleWorkstreamPinAction(
  slug: string,
  currentlyPinned: boolean,
  guards: WorkstreamGuards,
  clearConfirm: () => void,
  loadList: () => Promise<void>,
  loadDetail: (slug: string) => Promise<void>
) {
  const navGen = guards.navGenRef.current;
  await api.manageWorkstream({ action: currentlyPinned ? 'unpin' : 'pin', slug });
  guards.runIfNav(navGen, clearConfirm);
  await Promise.all([loadList(), loadDetail(slug)]);
}

export async function clearWorkstreamBlockersAction(
  current: Workstream,
  guards: WorkstreamGuards,
  clearConfirm: () => void,
  loadList: () => Promise<void>,
  loadDetail: (slug: string) => Promise<void>
) {
  const navGen = guards.navGenRef.current;
  await api.manageWorkstream({
    action: 'update',
    slug: current.slug,
    blockers: [],
    ...(current.status === 'blocked' ? { status: 'active' } : {}),
    expected_revision: current.revision,
  });
  guards.runIfNav(navGen, clearConfirm);
  await Promise.all([loadList(), loadDetail(current.slug)]);
}
