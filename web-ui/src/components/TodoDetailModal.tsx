import { useEffect, useRef, useState } from 'react';
import { copyTextWithFallback } from '../lib/clipboard';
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
import {
  useTodoDraftEditor,
  type TodoConflictReloadHandler,
  type TodoSaveHandler,
} from './modals/useTodoDraftEditor';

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
  missingFromLiveList?: boolean;
  workstreamSlug?: string;
  handlers?: TodoHandlerWorkstream[];
  unassignedLabel?: string | null;
  unassignedTitle?: string;
  highlightQuery?: string | null;
  onClearHighlight?: () => void;
  onModeChange?: (mode: TodoModalMode) => void;
  onClose: () => void;
  onSave?: TodoSaveHandler;
  onConflictReload?: TodoConflictReloadHandler;
  onOpenWorkstream?: (slug: string) => void;
}

export function TodoDetailModal({
  todo,
  mode = 'view',
  missingFromLiveList = false,
  workstreamSlug,
  handlers = [],
  unassignedLabel,
  unassignedTitle,
  highlightQuery = null,
  onClearHighlight,
  onModeChange,
  onClose,
  onSave,
  onConflictReload,
  onOpenWorkstream,
}: TodoDetailModalProps) {
  const [copiedTodoId, setCopiedTodoId] = useState<string | null>(null);
  const [copyErr, setCopyErr] = useState<string | null>(null);
  const copyGenRef = useRef(0);
  const isEdit = mode === 'edit';
  const editor = useTodoDraftEditor({ todo, isEdit, onSave, onClose, onConflictReload });

  useEffect(() => {
    copyGenRef.current += 1;
    setCopiedTodoId(null);
    setCopyErr(null);
    return () => {
      copyGenRef.current += 1;
    };
  }, [todo?.id]);

  const handleCopyTodoId = async (targetId: string) => {
    const gen = ++copyGenRef.current;
    setCopyErr(null);
    const ok = await copyTextWithFallback(targetId);
    if (copyGenRef.current !== gen) return;
    if (ok) {
      setCopiedTodoId(targetId);
    } else {
      setCopiedTodoId(null);
      setCopyErr(`Could not copy ID ${targetId} to clipboard.`);
    }
  };

  useEffect(() => {
    if (!todo) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing) return;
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
          copiedId={copiedTodoId === todo.id}
          copyErr={copyErr}
          workstreamSlug={workstreamSlug}
          handlers={handlers}
          unassignedLabel={unassignedLabel}
          unassignedTitle={unassignedTitle}
          highlightQuery={isEdit ? null : highlightQuery}
          onCopyId={() => void handleCopyTodoId(todo.id)}
          onModeChange={onModeChange}
          onClose={onClose}
          onOpenWorkstream={onOpenWorkstream}
        />

        {isEdit ? (
          <TodoModalEditBody
            todo={todo}
            editor={editor}
            missingFromLiveList={missingFromLiveList}
            onClose={onClose}
          />
        ) : (
          <TodoModalViewBody
            todo={todo}
            highlightQuery={highlightQuery}
            onClearHighlight={onClearHighlight}
          />
        )}
      </div>
    </div>
  );
}
