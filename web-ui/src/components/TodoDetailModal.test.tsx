import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { api, ApiError } from '../lib/api';
import type { Todo, TodoAttachment } from '../types';
import {
  summarizeTodoDescription,
  TodoDescriptionPreview,
  TodoDetailModal,
  TodoWorkstreamBadges,
} from './TodoDetailModal';

function makeTodo(overrides: Partial<Todo> = {}): Todo {
  return {
    id: 'tod_01TESTTODO00000000000000',
    scope_id: 'personal',
    workstream_id: 'ws_1',
    title: 'Design Memory Activation Associative Recall',
    description:
      '# Background\n\n- Supports **dual-component CRDT decay**\n- See [design doc](https://example.com) and `activation_score`\n\n> Quoted context\n\n```ts\nconst x = 1;\n```\n\n1. Evaluate lightweight indexing\n2. Measure trigger precision and recall latency across long coding sessions with multi-hop graph neighbors.',
    status: 'open',
    priority: 1,
    blocker_reason: '',
    due_at: null,
    tags: ['memory', 'activation'],
    source: 'agent',
    attachments: [],
    created_at: '2026-01-29T10:00:00Z',
    updated_at: '2026-01-29T14:00:00Z',
    revision: 'rev_1',
    ...overrides,
  };
}

describe('summarizeTodoDescription', () => {
  it('strips Markdown syntax and keeps short descriptions untruncated', () => {
    const res = summarizeTodoDescription(
      '## Plan\n- Ship **fast** `chaosfold` helper with ![alt](img.png) and [docs](https://example.com)'
    );
    expect(res.truncated).toBe(false);
    expect(res.text).toBe('Plan Ship fast chaosfold helper with alt and docs');
  });

  it('truncates long descriptions with ellipsis', () => {
    const res = summarizeTodoDescription('A'.repeat(200), 40);
    expect(res.truncated).toBe(true);
    expect(res.text).toBe(`${'A'.repeat(40)}…`);
  });
});

describe('TodoDescriptionPreview', () => {
  it('renders summary preview with View Markdown Doc action for long Markdown', () => {
    const onOpenDoc = vi.fn();
    const todo = makeTodo();
    render(<TodoDescriptionPreview todo={todo} onOpenDoc={onOpenDoc} />);
    expect(screen.getByText('Summary preview')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /View markdown document for/i }));
    expect(onOpenDoc).toHaveBeenCalledWith(todo);
  });

  it('renders Markdown details label for short or syntax-only text', () => {
    const onOpenDoc = vi.fn();
    const { rerender } = render(
      <TodoDescriptionPreview todo={makeTodo({ description: 'Short note' })} onOpenDoc={onOpenDoc} />
    );
    expect(screen.getByText('Markdown details')).toBeInTheDocument();
    expect(screen.getByText('Short note')).toBeInTheDocument();

    rerender(
      <TodoDescriptionPreview todo={makeTodo({ description: '```ts\n```' })} onOpenDoc={onOpenDoc} />
    );
    expect(screen.getByText('Markdown details')).toBeInTheDocument();
  });
});

describe('TodoDetailModal', () => {
  it('returns null when todo is null', () => {
    const { container } = render(<TodoDetailModal todo={null} onClose={vi.fn()} />);
    expect(container.firstChild).toBeNull();
  });

  it('renders full Markdown in view mode, status badges, blocker, tags, copy ID, workstream link, edit switch, and close triggers', async () => {
    const onClose = vi.fn();
    const onModeChange = vi.fn();
    const onOpenWorkstream = vi.fn();
    const todo = makeTodo({
      status: 'blocked',
      blocker_reason: 'Waiting on schema benchmark',
    });

    const { rerender } = render(
      <TodoDetailModal
        todo={todo}
        mode="view"
        workstreamSlug="cf-core-server"
        onModeChange={onModeChange}
        onClose={onClose}
        onOpenWorkstream={onOpenWorkstream}
      />
    );

    const dialog = screen.getByRole('dialog', {
      name: /Todo document: Design Memory Activation Associative Recall/i,
    });
    expect(dialog).toBeInTheDocument();
    expect(screen.getByText('blocked')).toBeInTheDocument();
    expect(screen.getByText('Waiting on schema benchmark')).toBeInTheDocument();
    expect(screen.getByRole('heading', { name: 'Background' })).toBeInTheDocument();
    expect(screen.getByText('#memory')).toBeInTheDocument();
    expect(screen.getByText('#activation')).toBeInTheDocument();
    const updatedStamp = screen.getByTitle(/^Updated \d{4}-\d{2}-\d{2} \d{2}:\d{2}/);
    expect(updatedStamp).toHaveTextContent('2026-01-29');
    expect(screen.queryByText(/Updated Updated/i)).not.toBeInTheDocument();

    // Clicking inside modal content must not close it
    fireEvent.click(screen.getByText('Waiting on schema benchmark'));
    expect(onClose).not.toHaveBeenCalled();

    // Copy ID chip toggles copied state only when clipboard write succeeds
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText },
      configurable: true,
    });
    const copyBtn = screen.getByRole('button', { name: /Copy modal todo ID/i });
    fireEvent.click(copyBtn);
    await waitFor(() => {
      expect(screen.getByText(/· copied/)).toBeInTheDocument();
    });
    expect(writeText).toHaveBeenCalledWith('tod_01TESTTODO00000000000000');

    // Clicking linked workstream pill closes modal and navigates
    fireEvent.click(screen.getByRole('button', { name: 'cf-core-server' }));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onOpenWorkstream).toHaveBeenCalledWith('cf-core-server');

    // Clicking Edit switches the same modal into edit mode without closing
    fireEvent.click(screen.getByRole('button', { name: 'Edit todo from document modal' }));
    expect(onModeChange).toHaveBeenCalledWith('edit');

    // Non-Escape key does not close; Escape closes
    fireEvent.keyDown(window, { key: 'Enter' });
    expect(onClose).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(2);

    // Close button and backdrop click
    fireEvent.click(screen.getByRole('button', { name: 'Close todo document' }));
    expect(onClose).toHaveBeenCalledTimes(3);
    fireEvent.click(dialog);
    expect(onClose).toHaveBeenCalledTimes(4);

    // Cover remaining statuses (done, in_progress, open) & empty description & no tags
    rerender(
      <TodoDetailModal
        todo={makeTodo({ id: 'tod_2', status: 'done', description: '   ', tags: [] })}
        onClose={onClose}
      />
    );
    expect(screen.getByText('done')).toBeInTheDocument();
    expect(screen.getByText('No Markdown description recorded for this todo.')).toBeInTheDocument();

    rerender(
      <TodoDetailModal
        todo={makeTodo({ id: 'tod_3', status: 'in_progress', description: 'Working', tags: [] })}
        onClose={onClose}
      />
    );
    expect(screen.getByText('in_progress')).toBeInTheDocument();

    rerender(
      <TodoDetailModal
        todo={makeTodo({ id: 'tod_4', status: 'open', description: 'Queued', tags: [] })}
        onClose={onClose}
      />
    );
    expect(screen.getByText('open')).toBeInTheDocument();
  });

  it('supports spacious Split / Write / Preview Markdown editing, attachments, SSE draft preservation, backdrop guard, and Cmd+Enter save', async () => {
    const onClose = vi.fn();
    const onSave = vi.fn().mockResolvedValue(undefined);
    const att1: TodoAttachment = {
      blob_file: 'blob-1.png',
      filename: 'spec-1.png',
      mime_type: 'image/png',
      byte_size: 128,
    };
    const att2: TodoAttachment = {
      blob_file: 'blob-2.png',
      filename: 'spec-2.png',
      mime_type: 'image/png',
      byte_size: 256,
    };
    vi.spyOn(api, 'uploadTodoImage')
      .mockResolvedValueOnce({ attachment: att1 })
      .mockResolvedValueOnce({ attachment: att1 })
      .mockResolvedValueOnce({ attachment: att2 });

    const initialTodo = makeTodo({ description: '', attachments: undefined as unknown as TodoAttachment[] });
    const { rerender } = render(
      <TodoDetailModal todo={initialTodo} mode="edit" onClose={onClose} onSave={onSave} />
    );

    const dialog = screen.getByRole('dialog', {
      name: /Edit todo: Design Memory Activation Associative Recall/i,
    });
    expect(dialog).toBeInTheDocument();
    expect(screen.getByText('Editing')).toBeInTheDocument();
    expect(screen.getByText('Markdown Source')).toBeInTheDocument();
    expect(screen.getByText('Live Preview')).toBeInTheDocument();
    expect(screen.getByText(/Start typing Markdown to preview/)).toBeInTheDocument();

    // Backdrop click in edit mode must NOT discard unsaved draft
    fireEvent.click(dialog);
    expect(onClose).not.toHaveBeenCalled();

    // Type Markdown in Split mode -> live preview renders heading immediately
    const descBox = screen.getByLabelText('Edit todo description');
    fireEvent.change(descBox, { target: { value: '## Live Draft Heading\n- Point A' } });
    expect(screen.getByRole('heading', { name: 'Live Draft Heading' })).toBeInTheDocument();

    // Paste image into Split description textarea & upload via button (with dedup)
    const f1 = new File([new Uint8Array([1])], 'spec-1.png', { type: 'image/png' });
    const f2 = new File([new Uint8Array([2])], 'spec-2.png', { type: 'image/png' });
    fireEvent.paste(descBox, {
      clipboardData: { items: [{ type: 'image/png', getAsFile: () => f1 }] },
    });
    await waitFor(() => {
      expect(screen.getByText('spec-1.png')).toBeInTheDocument();
    });
    // Duplicate upload is deduplicated cleanly
    fireEvent.change(screen.getByLabelText('Upload edited todo image'), {
      target: { files: [f1] },
    });

    // Switch to Write mode -> hides preview, paste image into Write textarea & title input
    const modeGroup = screen.getByRole('group', { name: 'Todo editor view mode' });
    fireEvent.click(Array.from(modeGroup.querySelectorAll('button')).find((b) => b.textContent === 'Write')!);
    expect(screen.queryByText('Live Preview')).not.toBeInTheDocument();
    fireEvent.paste(screen.getByLabelText('Edit todo description'), {
      clipboardData: { items: [{ type: 'image/png', getAsFile: () => f2 }] },
    });
    await waitFor(() => {
      expect(screen.getByText('spec-2.png')).toBeInTheDocument();
    });
    fireEvent.change(screen.getByLabelText('Edit todo title'), {
      target: { value: 'Updated Spacious Title' },
    });
    fireEvent.change(screen.getByLabelText('Edit todo priority'), {
      target: { value: '0' },
    });
    // Remove first attachment
    fireEvent.click(screen.getByRole('button', { name: 'Remove spec-1.png' }));

    // Switch to Preview mode -> hides textarea, renders full Markdown preview
    fireEvent.click(Array.from(modeGroup.querySelectorAll('button')).find((b) => b.textContent === 'Preview')!);
    expect(screen.queryByLabelText('Edit todo description')).not.toBeInTheDocument();
    expect(screen.getByRole('heading', { name: 'Live Draft Heading' })).toBeInTheDocument();

    // Live SSE re-render with updated server todo object MUST preserve unsaved draft & Preview pane
    rerender(
      <TodoDetailModal
        todo={makeTodo({ title: 'Server Overwrite Attempt', description: 'Server stale body' })}
        mode="edit"
        onClose={onClose}
        onSave={onSave}
      />
    );
    expect(screen.getByLabelText('Edit todo title')).toHaveValue('Updated Spacious Title');
    expect(screen.getByRole('heading', { name: 'Live Draft Heading' })).toBeInTheDocument();

    // Non-shortcut key does not trigger save; blank title blocks save
    fireEvent.keyDown(screen.getByLabelText('Edit todo title'), { key: 'a' });
    expect(onSave).not.toHaveBeenCalled();

    // Paste image into title input & save via Ctrl+Enter shortcut
    fireEvent.paste(screen.getByLabelText('Edit todo title'), {
      clipboardData: { items: [] },
    });
    fireEvent.keyDown(screen.getByLabelText('Edit todo title'), { key: 'Enter', ctrlKey: true });
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledWith(
        expect.objectContaining({ id: 'tod_01TESTTODO00000000000000' }),
        {
          title: 'Updated Spacious Title',
          description: '## Live Draft Heading\n- Point A',
          priority: 0,
          attachments: [att2],
          expected_revision: 'rev_1',
        }
      );
      expect(onClose).toHaveBeenCalledTimes(1);
    });

    // Blank title guard does not call onSave
    onSave.mockClear();
    onClose.mockClear();
    fireEvent.change(screen.getByLabelText('Edit todo title'), { target: { value: '   ' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    expect(onSave).not.toHaveBeenCalled();

    // Cancel closes modal
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('renders TodoWorkstreamBadges for active/planned/done handlers, unassigned state, and modal handler navigation', () => {
    const onOpenWs = vi.fn();
    const { rerender } = render(
      <TodoWorkstreamBadges
        handlers={[
          { id: 'ws_1', slug: 'pr-1-stream', title: 'PR 1 Stream', readiness: 'running' },
          { id: 'ws_2', slug: 'pr-2-stream', title: 'PR 2 Stream', readiness: 'ready' },
        ]}
        onOpenWorkstream={onOpenWs}
      />
    );
    fireEvent.click(screen.getByRole('button', { name: 'Open handling workstream pr-1-stream' }));
    expect(onOpenWs).toHaveBeenCalledWith('pr-1-stream');
    expect(screen.getByRole('button', { name: 'Open handling workstream pr-2-stream' })).toBeInTheDocument();

    rerender(
      <TodoWorkstreamBadges
        handlers={[]}
        unassignedLabel="No workstream"
        unassignedTitle="Not linked"
        onOpenWorkstream={onOpenWs}
      />
    );
    expect(screen.getByText('No workstream')).toBeInTheDocument();

    const { container } = render(
      <TodoWorkstreamBadges handlers={[]} onOpenWorkstream={onOpenWs} />
    );
    expect(container.firstChild).toBeNull();

    // Handler badge inside TodoDetailModal closes modal and opens target workstream
    const onClose = vi.fn();
    const onModalOpenWs = vi.fn();
    render(
      <TodoDetailModal
        todo={makeTodo()}
        handlers={[{ id: 'ws_9', slug: 'child-exec', title: 'Child Exec', readiness: 'running' }]}
        onClose={onClose}
        onOpenWorkstream={onModalOpenWs}
      />
    );
    fireEvent.click(screen.getByRole('button', { name: 'Open handling workstream child-exec' }));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onModalOpenWs).toHaveBeenCalledWith('child-exec');
  });

  it('preserves unsaved draft on 409 conflict with Reload Latest, Overwrite with My Draft, and non-409 error handling', async () => {
    const onClose = vi.fn();
    const onConflictReload = vi.fn();
    const onSave = vi
      .fn()
      .mockRejectedValueOnce(new ApiError(409, 'Revision mismatch'))
      .mockRejectedValueOnce(new Error('Network timeout'))
      .mockRejectedValueOnce('raw failure');

    const v1 = makeTodo({ title: 'Initial Todo', description: 'Body v1', revision: 'rev_v1' });
    const v2 = makeTodo({ title: 'Remote Todo v2', description: 'Body v2', revision: 'rev_v2' });

    const { rerender } = render(
      <TodoDetailModal
        todo={v1}
        mode="edit"
        onClose={onClose}
        onSave={onSave}
        onConflictReload={onConflictReload}
      />
    );

    fireEvent.change(screen.getByLabelText('Edit todo title'), {
      target: { value: 'My Local Draft Title' },
    });
    fireEvent.change(screen.getByLabelText('Edit todo description'), {
      target: { value: 'My Local Draft Body' },
    });

    // Save with stale draftBaseRevision -> 409 preserves draft, shows conflict banner, triggers reload
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(/409 Conflict/i);
    });
    expect(onConflictReload).toHaveBeenCalledTimes(1);
    expect(screen.getByLabelText('Edit todo title')).toHaveValue('My Local Draft Title');
    expect(screen.getByLabelText('Edit todo description')).toHaveValue('My Local Draft Body');

    // Simulate parent updating `todo` prop with remote v2
    rerender(
      <TodoDetailModal
        todo={v2}
        mode="edit"
        onClose={onClose}
        onSave={onSave}
        onConflictReload={onConflictReload}
      />
    );

    // Overwrite with My Draft hits Error -> editErr displayed, draft still preserved
    fireEvent.click(screen.getByRole('button', { name: 'Overwrite with My Draft' }));
    await waitFor(() => {
      expect(screen.getByText('Network timeout')).toBeInTheDocument();
    });
    expect(onSave).toHaveBeenLastCalledWith(
      v2,
      expect.objectContaining({
        title: 'My Local Draft Title',
        expected_revision: 'rev_v2',
      })
    );

    // Non-Error rejection -> fallback error message
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    await waitFor(() => {
      expect(screen.getByText('Failed to save todo')).toBeInTheDocument();
    });

    // Trigger 409 again then click Reload Latest -> loads remote v2 draft cleanly
    onSave.mockRejectedValueOnce(new ApiError(409, 'Revision conflict', { error: 'revision_conflict' }));
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Reload Latest' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    expect(screen.getByLabelText('Edit todo title')).toHaveValue('Remote Todo v2');
    expect(screen.getByLabelText('Edit todo description')).toHaveValue('Body v2');
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();

    // Save succeeds cleanly using refreshed rev_v2
    onSave.mockResolvedValueOnce(undefined);
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    await waitFor(() => {
      expect(onSave).toHaveBeenLastCalledWith(
        v2,
        expect.objectContaining({
          title: 'Remote Todo v2',
          expected_revision: 'rev_v2',
        })
      );
    });
  });

  it('keeps modal open, preserves newer edits made during in-flight save, and advances base revision (P2-06)', async () => {
    const onClose = vi.fn();
    let resolveFirstSave!: (saved: Todo) => void;
    const onSave = vi
      .fn()
      .mockImplementationOnce(
        () =>
          new Promise<Todo>((res) => {
            resolveFirstSave = res;
          })
      )
      .mockResolvedValueOnce(makeTodo({ revision: 'rev_3', description: 'Draft B typed mid-save' }));

    const todoV1 = makeTodo({ revision: 'rev_1', description: 'Initial body' });
    render(<TodoDetailModal todo={todoV1} mode="edit" onClose={onClose} onSave={onSave} />);

    const descBox = screen.getByLabelText('Edit todo description');
    fireEvent.change(descBox, { target: { value: 'Draft A' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));

    // Continue editing while first save is still in flight
    fireEvent.change(descBox, { target: { value: 'Draft B typed mid-save' } });
    resolveFirstSave(makeTodo({ revision: 'rev_2', description: 'Draft A' }));

    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Save todo changes' })).not.toBeDisabled();
    });
    expect(onClose).not.toHaveBeenCalled();
    expect(descBox).toHaveValue('Draft B typed mid-save');

    // Second save sends advanced rev_2 and closes modal once no newer edits occur
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    await waitFor(() => {
      expect(onSave).toHaveBeenLastCalledWith(
        todoV1,
        expect.objectContaining({
          description: 'Draft B typed mid-save',
          expected_revision: 'rev_2',
        })
      );
      expect(onClose).toHaveBeenCalledTimes(1);
    });
  });

  it('drops in-flight pasted and button-uploaded todo images and errors after switching todos (R13-P2-03)', async () => {
    let resolvePaste!: (v: { attachment: TodoAttachment }) => void;
    let rejectBtn!: (err: Error) => void;
    vi.spyOn(api, 'uploadTodoImage')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolvePaste = res;
          })
      )
      .mockImplementationOnce(
        () =>
          new Promise((_, rej) => {
            rejectBtn = rej;
          })
      );

    const todoA = makeTodo({ id: 'tod_A', title: 'Todo A', attachments: [] });
    const todoB = makeTodo({ id: 'tod_B', title: 'Todo B', attachments: [] });
    const onClose = vi.fn();
    const onSave = vi.fn().mockResolvedValue(undefined);

    const { rerender } = render(
      <TodoDetailModal todo={todoA} mode="edit" onClose={onClose} onSave={onSave} />
    );

    const f1 = new File([new Uint8Array([1, 2])], 'leak-a.png', { type: 'image/png' });
    fireEvent.paste(screen.getByLabelText('Edit todo description'), {
      clipboardData: { items: [{ type: 'image/png', getAsFile: () => f1 }] },
    });
    const f2 = new File([new Uint8Array([3, 4])], 'err-a.png', { type: 'image/png' });
    fireEvent.change(screen.getByLabelText('Upload edited todo image'), {
      target: { files: [f2] },
    });

    await waitFor(() => {
      expect(api.uploadTodoImage).toHaveBeenCalledTimes(2);
    });

    // Switch to Todo B while both Todo A uploads are still in flight
    rerender(<TodoDetailModal todo={todoB} mode="edit" onClose={onClose} onSave={onSave} />);
    expect(screen.getByLabelText('Edit todo title')).toHaveValue('Todo B');

    resolvePaste({
      attachment: {
        blob_file: 'a'.repeat(64) + '.png',
        filename: 'leak-a.png',
        mime_type: 'image/png',
        byte_size: 128,
      },
    });
    rejectBtn(new Error('Stale Todo A upload error'));
    await new Promise((r) => setTimeout(r, 25));

    expect(screen.queryByText('leak-a.png')).not.toBeInTheDocument();
    expect(screen.queryByText('Stale Todo A upload error')).not.toBeInTheDocument();
  });
});
