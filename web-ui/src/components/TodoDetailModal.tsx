import { useEffect, useState } from 'react';
import type { TodoHandlerWorkstream } from '../lib/workstreamDag';
import type { Todo } from '../types';
import {
  summarizeTodoDescription,
  type TodoEditorPane,
  type TodoEditPayload,
  type TodoModalMode,
  type TodoSummaryResult,
} from './modals/todoSummary';
import { TodoModalEditBody } from './modals/TodoModalEditBody';
import {
  TodoDescriptionPreview,
  TodoModalHeader,
  TodoModalViewBody,
  TodoWorkstreamBadges,
} from './modals/TodoModalSubcomponents';
import { useTodoDraftEditor, type TodoSaveHandler } from './modals/useTodoDraftEditor';

export {
  summarizeTodoDescription,
  TodoDescriptionPreview,
  TodoWorkstreamBadges,
  type TodoEditorPane,
  type TodoEditPayload,
  type TodoModalMode,
  type TodoSummaryResult,
};

interface TodoDetailModalProps {
  todo: Todo | null;
  mode?: TodoModalMode;
  workstreamSlug?: string;
  handlers?: TodoHandlerWorkstream[];
  unassignedLabel?: string | null;
  unassignedTitle?: string;
  onModeChange?: (mode: TodoModalMode) => void;
  onClose: () => void;
  onSave?: TodoSaveHandler;
  onConflictReload?: () => Promise<void> | void;
  onOpenWorkstream?: (slug: string) => void;
}

export function TodoDetailModal({
  todo,
  mode = 'view',
  workstreamSlug,
  handlers = [],
  unassignedLabel,
  unassignedTitle,
  onModeChange,
  onClose,
  onSave,
  onConflictReload,
  onOpenWorkstream,
}: TodoDetailModalProps) {
  const [copiedId, setCopiedId] = useState(false);
  const isEdit = mode === 'edit';
  const editor = useTodoDraftEditor({ todo, isEdit, onSave, onClose, onConflictReload });

  useEffect(() => {
    setCopiedId(false);
  }, [todo?.id]);

  useEffect(() => {
    if (!todo) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        onClose();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [todo, onClose]);

  if (!todo) return null;

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={isEdit ? `Edit todo: ${todo.title}` : `Todo document: ${todo.title}`}
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4 backdrop-blur-[2px]"
      onClick={() => {
        if (!isEdit) onClose();
      }}
    >
      <div
        className={`flex w-full flex-col overflow-hidden rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] shadow-2xl ${
          isEdit ? 'h-[84vh] max-w-5xl' : 'max-h-[85vh] max-w-3xl'
        }`}
        onClick={(e) => e.stopPropagation()}
      >
        <TodoModalHeader
          todo={todo}
          isEdit={isEdit}
          displayPriority={isEdit ? editor.draftPrio : todo.priority}
          copiedId={copiedId}
          workstreamSlug={workstreamSlug}
          handlers={handlers}
          unassignedLabel={unassignedLabel}
          unassignedTitle={unassignedTitle}
          onCopiedId={() => setCopiedId(true)}
          onModeChange={onModeChange}
          onClose={onClose}
          onOpenWorkstream={onOpenWorkstream}
        />

        {isEdit ? (
          <TodoModalEditBody todo={todo} editor={editor} onClose={onClose} />
        ) : (
          <TodoModalViewBody todo={todo} />
        )}
      </div>
    </div>
  );
}
