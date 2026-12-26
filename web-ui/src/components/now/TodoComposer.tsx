import { useEffect, useRef, useState } from 'react';
import { Plus } from 'lucide-react';
import { getActiveSpace } from '../../lib/api';
import { useDraftSaveGuard } from '../../lib/useDraftSaveGuard';
import type { TodoAttachment, WorkstreamSummary } from '../../types';
import { mergeUniqueTodoAttachments } from '../modals/todoSummary';
import {
  handlePasteTodoImages,
  TodoImageUploadButton,
  TodoPendingAttachments,
} from '../TodoAttachments';

export function TodoComposer({
  activeWorkstreams,
  onCreateTodo,
}: {
  activeWorkstreams: WorkstreamSummary[];
  onCreateTodo: (args: {
    title: string;
    priority: number;
    workstreamId: string;
    attachments: TodoAttachment[];
  }) => Promise<void>;
}) {
  const [newTodoTitle, setNewTodoTitle] = useState('');
  const [newTodoWs, setNewTodoWs] = useState('');
  const [newTodoPrio, setNewTodoPrio] = useState(2);
  const [newTodoAttachments, setNewTodoAttachments] = useState<TodoAttachment[]>([]);
  const [todoImageErr, setTodoImageErr] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const draftGuard = useDraftSaveGuard();
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const appendTodoAttachments = (added: TodoAttachment[]) => {
    draftGuard.markDirty();
    setNewTodoAttachments((prev) => mergeUniqueTodoAttachments(prev, added));
  };

  const captureUploadGuard = () => {
    const ticket = draftGuard.beginSave();
    return () => !draftGuard.isSessionCurrent(ticket);
  };

  const handleAddTodo = async () => {
    if (submitting) return;
    const title = newTodoTitle.trim() || newTodoAttachments[0]?.filename || '';
    if (!title) return;
    const ticket = draftGuard.beginSave();
    const originSpace = getActiveSpace();
    setSubmitting(true);
    try {
      await onCreateTodo({
        title,
        priority: newTodoPrio,
        workstreamId: newTodoWs,
        attachments: newTodoAttachments,
      });
      if (
        getActiveSpace() === originSpace &&
        draftGuard.isSessionCurrent(ticket) &&
        !draftGuard.hasNewerEdits(ticket)
      ) {
        draftGuard.resetSession();
        setNewTodoTitle('');
        setNewTodoAttachments([]);
        setTodoImageErr(null);
      }
    } finally {
      if (mountedRef.current) {
        setSubmitting(false);
      }
    }
  };

  return (
    <div className="mt-3 space-y-2 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-2.5">
      <div className="flex items-center justify-between text-[10px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
        <span>New Todo</span>
        <span>Sets properties for the created item</span>
      </div>
      <input
        value={newTodoTitle}
        onChange={(e) => {
          draftGuard.markDirty();
          setNewTodoTitle(e.target.value);
        }}
        onPaste={(e) =>
          void handlePasteTodoImages(e, appendTodoAttachments, setTodoImageErr, {
            isCancelled: captureUploadGuard(),
          })
        }
        placeholder="Add an actionable next step or blocker…"
        className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs"
      />
      <TodoPendingAttachments
        attachments={newTodoAttachments}
        error={todoImageErr}
        onRemove={(bf) => {
          draftGuard.markDirty();
          setNewTodoAttachments((prev) => prev.filter((a) => a.blob_file !== bf));
        }}
      />
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-1.5">
          <select
            aria-label="New todo priority"
            value={newTodoPrio}
            onChange={(e) => {
              draftGuard.markDirty();
              setNewTodoPrio(Number(e.target.value));
            }}
            className="rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-[11px]"
          >
            <option value={1}>Priority: P1 Urgent</option>
            <option value={2}>Priority: P2 Normal</option>
            <option value={3}>Priority: P3 Low</option>
          </select>
          <select
            aria-label="New todo workstream"
            value={newTodoWs}
            onChange={(e) => {
              draftGuard.markDirty();
              setNewTodoWs(e.target.value);
            }}
            className="max-w-[165px] rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-[11px]"
          >
            <option value="">No workstream (optional)</option>
            {activeWorkstreams.slice(0, 20).map((w) => (
              <option key={w.id} value={w.id}>
                {w.slug}
              </option>
            ))}
          </select>
          <TodoImageUploadButton
            captureIsCancelled={captureUploadGuard}
            onUploaded={appendTodoAttachments}
            onError={setTodoImageErr}
          />
        </div>
        <button
          disabled={submitting}
          onClick={() => void handleAddTodo()}
          className="inline-flex items-center gap-1 rounded-md bg-[var(--ink-primary)] px-2.5 py-1 text-xs font-medium text-[var(--bg-surface)] hover:opacity-90 disabled:opacity-50"
        >
          <Plus className="h-3.5 w-3.5" /> Add Todo
        </button>
      </div>
    </div>
  );
}
