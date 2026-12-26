import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { api, setActiveSpace } from '../lib/api';
import {
  extractPastedImageFiles,
  fileToBase64,
  handlePasteTodoImages,
  TodoAttachmentGallery,
  TodoImageUploadButton,
  TodoPendingAttachments,
} from './TodoAttachments';
import type { TodoAttachment } from '../types';

const sampleAtt: TodoAttachment = {
  blob_file: 'a'.repeat(64) + '.png',
  filename: 'bug-shot.png',
  mime_type: 'image/png',
  byte_size: 2048,
};

describe('TodoAttachments', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    setActiveSpace('default');
  });

  it('uploads selected image files via file picker, ignores empty change, and surfaces Error & non-Error failures', async () => {
    const onUploaded = vi.fn();
    const onError = vi.fn();
    let resolveUpload!: (v: { attachment: TodoAttachment }) => void;
    const uploadSpy = vi
      .spyOn(api, 'uploadTodoImage')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveUpload = res;
          })
      )
      .mockRejectedValueOnce(new Error('Unsupported format'))
      .mockRejectedValueOnce('raw-err');

    render(<TodoImageUploadButton onUploaded={onUploaded} onError={onError} />);

    const input = screen.getByLabelText('Upload todo image') as HTMLInputElement;
    // Empty file list is a safe no-op
    fireEvent.change(input, { target: { files: [] } });
    expect(uploadSpy).not.toHaveBeenCalled();

    const pngFile = new File([new Uint8Array([0x89, 0x50, 0x4e, 0x47])], 'bug-shot.png', {
      type: 'image/png',
    });
    fireEvent.change(input, { target: { files: [pngFile] } });
    expect(screen.getByText('Uploading…')).toBeInTheDocument();
    await waitFor(() => {
      expect(uploadSpy).toHaveBeenCalledTimes(1);
    });
    resolveUpload({ attachment: sampleAtt });
    await waitFor(() => {
      expect(onUploaded).toHaveBeenCalledWith([sampleAtt]);
    });
    expect(screen.getByText('Attach Image')).toBeInTheDocument();

    // Error instance failure
    fireEvent.change(input, { target: { files: [pngFile] } });
    await waitFor(() => {
      expect(onError).toHaveBeenCalledWith('Unsupported format');
    });

    // Non-Error rejection fallback
    fireEvent.change(input, { target: { files: [pngFile] } });
    await waitFor(() => {
      expect(onError).toHaveBeenCalledWith('Image upload failed');
    });
  });

  it('handles compact label, missing files property, clipboard image extraction, and paste upload flows', async () => {
    const onUploaded = vi.fn();
    const onError = vi.fn();
    render(<TodoImageUploadButton compact onUploaded={onUploaded} onError={onError} />);
    expect(screen.getByText('Image')).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText('Upload todo image'), { target: { files: null } });

    // Clipboard without clipboardData or non-image / null getAsFile items
    expect(extractPastedImageFiles({} as never)).toEqual([]);
    const f = new File([new Uint8Array([1, 2, 3])], 'clip.png', { type: 'image/png' });
    const fakeEvent = {
      preventDefault: vi.fn(),
      clipboardData: {
        items: [
          { type: 'text/plain', getAsFile: () => null },
          { type: 'image/png', getAsFile: () => null },
          { type: 'image/png', getAsFile: () => f },
        ],
      },
    } as never;
    expect(extractPastedImageFiles(fakeEvent)).toEqual([f]);

    // Paste with no image is a no-op
    await handlePasteTodoImages({ clipboardData: { items: [] } } as never, onUploaded, onError);
    expect(onUploaded).not.toHaveBeenCalled();

    // Paste upload success + Error + non-Error failures
    vi.spyOn(api, 'uploadTodoImage')
      .mockResolvedValueOnce({ attachment: sampleAtt })
      .mockRejectedValueOnce(new Error('Paste too large'))
      .mockRejectedValueOnce('paste-raw-err');

    await handlePasteTodoImages(fakeEvent, onUploaded, onError);
    expect(onUploaded).toHaveBeenCalledWith([sampleAtt]);

    await handlePasteTodoImages(fakeEvent, onUploaded, onError);
    expect(onError).toHaveBeenCalledWith('Paste too large');

    await handlePasteTodoImages(fakeEvent, onUploaded, onError);
    expect(onError).toHaveBeenCalledWith('Image upload failed');
  });

  it('renders pending attachment chips, removes items, renders gallery thumbnails, and opens/closes Lightbox', () => {
    const onRemove = vi.fn();
    const { container, rerender } = render(
      <TodoPendingAttachments attachments={[]} error={null} onRemove={onRemove} />
    );
    expect(container.firstChild).toBeNull();

    rerender(
      <TodoPendingAttachments
        attachments={[sampleAtt]}
        error="Minor warning"
        onRemove={onRemove}
      />
    );
    expect(screen.getByText('Minor warning')).toBeInTheDocument();
    expect(screen.getByText('bug-shot.png')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Remove bug-shot.png' }));
    expect(onRemove).toHaveBeenCalledWith(sampleAtt.blob_file);

    // Gallery: empty / undefined returns null
    const emptyGal = render(<TodoAttachmentGallery attachments={undefined} />);
    expect(emptyGal.container.firstChild).toBeNull();
    emptyGal.rerender(<TodoAttachmentGallery attachments={[]} />);
    expect(emptyGal.container.firstChild).toBeNull();

    // Gallery with image -> opens Lightbox -> inner click does not close -> Close button & backdrop close
    emptyGal.rerender(<TodoAttachmentGallery attachments={[sampleAtt]} />);
    fireEvent.click(screen.getByTitle('Preview bug-shot.png'));
    const dialog = screen.getByRole('dialog', { name: 'Image preview: bug-shot.png' });
    expect(dialog).toBeInTheDocument();
    expect(screen.getByText('(2.0 KB)')).toBeInTheDocument();

    // Inner modal click stops propagation
    fireEvent.click(screen.getByText('(2.0 KB)'));
    expect(screen.getByRole('dialog')).toBeInTheDocument();

    // Close button closes dialog
    fireEvent.click(screen.getByRole('button', { name: 'Close image preview' }));
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

    // Re-open and close via backdrop click
    fireEvent.click(screen.getByTitle('Preview bug-shot.png'));
    fireEvent.click(screen.getByRole('dialog'));
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });

  it('aborts remaining multi-file uploads and ignores callbacks when activeSpace changes mid-upload (P1-09)', async () => {
    const onUploaded = vi.fn();
    const onError = vi.fn();
    let resolveFirst!: (v: { attachment: TodoAttachment }) => void;
    const uploadSpy = vi
      .spyOn(api, 'uploadTodoImage')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveFirst = res;
          })
      );

    render(<TodoImageUploadButton onUploaded={onUploaded} onError={onError} />);
    const f1 = new File([new Uint8Array([1, 2])], 'first.png', { type: 'image/png' });
    const f2 = new File([new Uint8Array([3, 4])], 'second.png', { type: 'image/png' });
    fireEvent.change(screen.getByLabelText('Upload todo image'), { target: { files: [f1, f2] } });

    await waitFor(() => {
      expect(uploadSpy).toHaveBeenCalledTimes(1);
    });
    expect(uploadSpy).toHaveBeenCalledWith('first.png', expect.any(String), { space: 'default' });

    // Switch activeSpace while file 1 is in-flight -> file 2 must never upload, callbacks must not fire
    onError.mockClear();
    setActiveSpace('team-alpha');
    resolveFirst({ attachment: sampleAtt });

    await waitFor(() => {
      expect(screen.getByText('Attach Image')).toBeInTheDocument();
    });
    expect(uploadSpy).toHaveBeenCalledTimes(1);
    expect(onUploaded).not.toHaveBeenCalled();
    expect(onError).not.toHaveBeenCalled();
  });

  it('rejects fileToBase64 cleanly on FileReader error or abort instead of hanging', async () => {
    const origReader = globalThis.FileReader;
    class FailingReader {
      error: DOMException | null = new DOMException('Disk read failed', 'NotReadableError');
      onload: (() => void) | null = null;
      onerror: (() => void) | null = null;
      onabort: (() => void) | null = null;
      readAsDataURL() {
        this.onerror?.();
      }
    }
    class AbortingReader {
      error: DOMException | null = null;
      onload: (() => void) | null = null;
      onerror: (() => void) | null = null;
      onabort: (() => void) | null = null;
      readAsDataURL() {
        this.onabort?.();
      }
    }
    const f = new File([new Uint8Array([1])], 'bad.png', { type: 'image/png' });
    try {
      vi.stubGlobal('FileReader', FailingReader);
      await expect(fileToBase64(f)).rejects.toThrow('Disk read failed');
      vi.stubGlobal('FileReader', AbortingReader);
      await expect(fileToBase64(f)).rejects.toThrow('File read aborted');
    } finally {
      vi.stubGlobal('FileReader', origReader);
    }
  });
});
