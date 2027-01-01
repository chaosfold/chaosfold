import {
  Brain,
  CheckSquare,
  Database,
  FileText,
  Sparkles,
  StickyNote,
  Trash2,
} from 'lucide-react';
import type { CanvasCard, Todo } from '../../types';
import { CARD_STYLES } from './canvasLayout';

interface CanvasCardBodyProps {
  card: CanvasCard;
  todos: Todo[];
  onPatchCard: (id: string, patch: Partial<Pick<CanvasCard, 'title' | 'body'>>) => void;
  onOpenMemory: (key: string) => void;
  onOpenRef: (refId: string) => void;
}

function CanvasCardBody({
  card,
  todos,
  onPatchCard,
  onOpenMemory,
  onOpenRef,
}: CanvasCardBodyProps) {
  if (card.kind === 'note') {
    return (
      <div className="space-y-1.5">
        <input
          value={card.title}
          onChange={(e) => onPatchCard(card.id, { title: e.target.value })}
          className="w-full bg-transparent text-sm font-semibold focus:outline-none"
        />
        <textarea
          rows={4}
          value={card.body || ''}
          onChange={(e) => onPatchCard(card.id, { body: e.target.value })}
          className="w-full resize-none bg-transparent text-xs leading-relaxed text-[var(--ink-secondary)] focus:outline-none"
        />
      </div>
    );
  }
  if (card.kind === 'todo') {
    return (
      <div className="space-y-1.5">
        <div className="text-sm font-semibold">{card.title}</div>
        {todos.length === 0 ? (
          <div className="text-[11px] text-[var(--ink-muted)]">
            No todos bound to this workstream yet.
          </div>
        ) : (
          todos.slice(0, 6).map((t) => (
            <div key={t.id} className="flex items-center gap-1.5 text-[11px]">
              <span
                className={`h-2 w-2 rounded-full ${
                  t.status === 'done'
                    ? 'bg-emerald-500'
                    : t.status === 'blocked'
                      ? 'bg-rose-500'
                      : 'bg-amber-500'
                }`}
              />
              <span className={t.status === 'done' ? 'line-through opacity-60' : ''}>
                {t.title}
              </span>
            </div>
          ))
        )}
      </div>
    );
  }
  return (
    <div>
      <div className="line-clamp-2 text-sm font-semibold leading-snug">{card.title}</div>
      {card.entity_key && card.kind === 'memory' && (
        <div className="mt-0.5 truncate font-mono-code text-[10px] text-emerald-700 dark:text-emerald-300">
          {card.entity_key}
        </div>
      )}
      {card.body && (
        <p className="mt-1.5 line-clamp-3 break-words text-xs leading-relaxed text-[var(--ink-secondary)]">
          {card.body}
        </p>
      )}
      {card.kind === 'memory' && card.entity_key && (
        <button
          onClick={(e) => {
            e.stopPropagation();
            onOpenMemory(card.entity_key!);
          }}
          className="mt-2 inline-flex items-center gap-1 rounded-md bg-emerald-600/15 px-2 py-0.5 text-[11px] font-medium text-emerald-800 hover:bg-emerald-600/25 dark:text-emerald-300"
        >
          Inspect Memory →
        </button>
      )}
      {card.kind === 'ref' && card.entity_key && (
        <button
          onClick={(e) => {
            e.stopPropagation();
            onOpenRef(card.entity_key!);
          }}
          className="mt-2 inline-flex items-center gap-1 rounded-md bg-sky-600/15 px-2 py-0.5 text-[11px] font-medium text-sky-800 hover:bg-sky-600/25 dark:text-sky-300"
        >
          Read Document →
        </button>
      )}
    </div>
  );
}

interface CanvasCardItemProps extends CanvasCardBodyProps {
  isSelected: boolean;
  onClickCard: (card: CanvasCard) => void;
  onStartDrag: (card: CanvasCard, clientX: number, clientY: number) => void;
  onDeleteCard: (id: string) => void;
}

export function CanvasCardItem({
  card,
  todos,
  isSelected,
  onClickCard,
  onStartDrag,
  onDeleteCard,
  onPatchCard,
  onOpenMemory,
  onOpenRef,
}: CanvasCardItemProps) {
  const style = CARD_STYLES[card.color || 'paper'] || CARD_STYLES.paper;
  return (
    <div
      style={{ left: card.x, top: card.y, width: card.w, minHeight: card.h }}
      onClick={(e) => {
        e.stopPropagation();
        onClickCard(card);
      }}
      className={`pointer-events-auto absolute flex flex-col rounded-2xl border shadow-sm transition-shadow ${style} ${
        isSelected ? 'ring-2 ring-indigo-500 shadow-lg z-10' : 'hover:shadow-md'
      }`}
    >
      <div
        onPointerDown={(e) => {
          e.stopPropagation();
          onStartDrag(card, e.clientX, e.clientY);
        }}
        className="flex cursor-move items-center justify-between gap-2 border-b border-black/5 dark:border-white/5 px-3 py-2"
      >
        <div className="flex min-w-0 items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wide text-[var(--ink-secondary)]">
          {card.kind === 'goal' && <Sparkles className="h-3.5 w-3.5 text-indigo-500" />}
          {card.kind === 'memory' && <Brain className="h-3.5 w-3.5 text-emerald-500" />}
          {card.kind === 'ref' && <FileText className="h-3.5 w-3.5 text-sky-500" />}
          {card.kind === 'todo' && <CheckSquare className="h-3.5 w-3.5 text-amber-500" />}
          {card.kind === 'asset' && <Database className="h-3.5 w-3.5 text-sky-500" />}
          {card.kind === 'note' && <StickyNote className="h-3.5 w-3.5 text-amber-500" />}
          <span className="truncate">{card.kind}</span>
        </div>
        <button
          onClick={(e) => {
            e.stopPropagation();
            onDeleteCard(card.id);
          }}
          className="rounded p-0.5 text-[var(--ink-muted)] hover:bg-black/5 hover:text-rose-500"
          title="Remove card"
        >
          <Trash2 className="h-3 w-3" />
        </button>
      </div>

      <div className="flex-1 p-3 text-xs">
        <CanvasCardBody
          card={card}
          todos={todos}
          onPatchCard={onPatchCard}
          onOpenMemory={onOpenMemory}
          onOpenRef={onOpenRef}
        />
      </div>
    </div>
  );
}
