interface CreateWorkstreamModalProps {
  slug: string;
  title: string;
  goal: string;
  onSlugChange: (v: string) => void;
  onTitleChange: (v: string) => void;
  onGoalChange: (v: string) => void;
  onClose: () => void;
  onCreate: () => void;
}

export function CreateWorkstreamModal({
  slug,
  title,
  goal,
  onSlugChange,
  onTitleChange,
  onGoalChange,
  onClose,
  onCreate,
}: CreateWorkstreamModalProps) {
  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/35 p-4"
      onClick={onClose}
    >
      <div
        className="w-full max-w-md space-y-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5 shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <h3 className="text-sm font-semibold">Create New Workstream</h3>
        <input
          value={slug}
          onChange={(e) => onSlugChange(e.target.value)}
          placeholder="Slug (e.g. api-latency-audit)"
          className="font-mono-code w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
        />
        <input
          value={title}
          onChange={(e) => onTitleChange(e.target.value)}
          placeholder="Display title"
          className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
        />
        <textarea
          rows={3}
          value={goal}
          onChange={(e) => onGoalChange(e.target.value)}
          placeholder="Primary goal…"
          className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
        />
        <div className="flex justify-end gap-2">
          <button
            onClick={onClose}
            className="rounded-lg border border-[var(--border-hairline)] px-3 py-1.5 text-xs"
          >
            Cancel
          </button>
          <button
            onClick={onCreate}
            className="rounded-lg bg-indigo-600 px-3.5 py-1.5 text-xs font-medium text-white"
          >
            Create
          </button>
        </div>
      </div>
    </div>
  );
}
