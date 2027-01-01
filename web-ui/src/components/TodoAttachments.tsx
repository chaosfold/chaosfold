import { useEffect, useRef, useState, type ChangeEvent } from 'react';
import { ImagePlus, X } from 'lucide-react';
import { getActiveSpace } from '../lib/api';
import type { TodoAttachment } from '../types';
import {
  extractPastedImageFiles,
  fileToBase64,
  getTodoImageSrc,
  handlePasteTodoImages,
  uploadTodoImageFiles,
} from './todoAttachmentsApi';

export { extractPastedImageFiles, fileToBase64, handlePasteTodoImages, uploadTodoImageFiles };

interface TodoImageUploadButtonProps {
  onUploaded: (added: TodoAttachment[]) => void;
  onError: (msg: string | null) => void;
  captureIsCancelled?: () => () => boolean;
  beginUpload?: () => () => void;
  compact?: boolean;
  disabled?: boolean;
  inputAriaLabel?: string;
}

export function TodoImageUploadButton({
  onUploaded,
  onError,
  captureIsCancelled,
  beginUpload,
  compact = false,
  disabled = false,
  inputAriaLabel = 'Upload todo image',
}: TodoImageUploadButtonProps) {
  const [activeUploads, setActiveUploads] = useState(0);
  const activeTokensRef = useRef<Set<symbol>>(new Set());
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      activeTokensRef.current.clear();
    };
  }, []);

  const handleChange = async (e: ChangeEvent<HTMLInputElement>) => {
    const files = Array.from(e.target.files ?? []);
    e.target.value = '';
    if (disabled || files.length === 0) return;
    const targetSpace = getActiveSpace();
    const isOriginCancelled = captureIsCancelled?.();
    const isCancelled = () => !mountedRef.current || Boolean(isOriginCancelled?.());
    const localToken = Symbol('btn-upload');
    activeTokensRef.current.add(localToken);
    setActiveUploads(activeTokensRef.current.size);
    const endParentUpload = beginUpload?.();
    onError(null);
    try {
      const added = await uploadTodoImageFiles(files, {
        space: targetSpace,
        isCancelled,
      });
      if (added && !isCancelled() && getActiveSpace() === targetSpace) {
        onUploaded(added);
      }
    } catch (err) {
      if (!isCancelled() && getActiveSpace() === targetSpace) {
        onError(err instanceof Error ? err.message : 'Image upload failed');
      }
    } finally {
      endParentUpload?.();
      if (activeTokensRef.current.delete(localToken) && mountedRef.current) {
        setActiveUploads(activeTokensRef.current.size);
      }
    }
  };

  const uploading = activeUploads > 0;

  const isBusy = uploading || disabled;

  return (
    <label
      className={`inline-flex cursor-pointer items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-[11px] font-medium text-[var(--ink-secondary)] hover:border-indigo-400 hover:text-[var(--ink-primary)] ${
        isBusy ? 'pointer-events-none opacity-55' : ''
      }`}
      title="Attach screenshot or image (or paste with Cmd/Ctrl+V)"
    >
      <ImagePlus className="h-3.5 w-3.5 text-indigo-500" />
      <span>{uploading ? 'Uploading…' : compact ? 'Image' : 'Attach Image'}</span>
      <input
        type="file"
        accept="image/png,image/jpeg,image/webp,image/gif"
        multiple
        disabled={disabled}
        aria-label={inputAriaLabel}
        onChange={(e) => void handleChange(e)}
        className="sr-only"
      />
    </label>
  );
}

interface TodoPendingAttachmentsProps {
  attachments: TodoAttachment[];
  error: string | null;
  onRemove: (blobFile: string) => void;
}

export function TodoPendingAttachments({
  attachments,
  error,
  onRemove,
}: TodoPendingAttachmentsProps) {
  if (attachments.length === 0 && !error) return null;

  return (
    <div className="space-y-1.5">
      {error && (
        <p role="alert" className="text-[11px] text-rose-600 dark:text-rose-400">
          {error}
        </p>
      )}
      {attachments.length > 0 && (
        <div className="flex flex-wrap gap-1.5">
          {attachments.map((att) => (
            <div
              key={att.blob_file}
              className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-1 pr-2 text-[11px]"
            >
              <img
                src={getTodoImageSrc(att.blob_file)}
                alt={att.filename}
                className="h-8 w-8 rounded object-cover"
              />
              <span className="max-w-[140px] truncate text-[var(--ink-secondary)]">
                {att.filename}
              </span>
              <button
                type="button"
                aria-label={`Remove ${att.filename}`}
                onClick={() => onRemove(att.blob_file)}
                className="rounded p-0.5 text-[var(--ink-muted)] hover:bg-[var(--bg-subtle)] hover:text-rose-600"
              >
                <X className="h-3 w-3" />
              </button>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

interface TodoAttachmentGalleryProps {
  attachments?: TodoAttachment[];
}

export function TodoAttachmentGallery({ attachments }: TodoAttachmentGalleryProps) {
  const [preview, setPreview] = useState<TodoAttachment | null>(null);

  useEffect(() => {
    if (!preview) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !e.isComposing) {
        e.preventDefault();
        e.stopImmediatePropagation();
        setPreview(null);
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [preview]);

  if (!attachments || attachments.length === 0) return null;

  return (
    <>
      <div className="mt-1.5 flex flex-wrap gap-1.5">
        {attachments.map((att) => (
          <button
            key={att.blob_file}
            type="button"
            onClick={() => setPreview(att)}
            title={`Preview ${att.filename}`}
            className="group relative overflow-hidden rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] transition hover:border-indigo-400"
          >
            <img
              src={getTodoImageSrc(att.blob_file)}
              alt={att.filename}
              className="h-11 w-11 object-cover transition group-hover:scale-105"
            />
          </button>
        ))}
      </div>

      {preview && (
        <div
          role="dialog"
          aria-modal="true"
          aria-label={`Image preview: ${preview.filename}`}
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/75 p-6 backdrop-blur-[2px]"
          onClick={() => setPreview(null)}
        >
          <div
            className="relative max-h-[90vh] max-w-4xl overflow-hidden rounded-2xl border border-white/15 bg-[var(--bg-surface)] p-3 shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="mb-2 flex items-center justify-between gap-3 px-1 text-xs">
              <div className="truncate font-medium text-[var(--ink-primary)]">
                {preview.filename}{' '}
                <span className="font-mono-code text-[10px] text-[var(--ink-muted)]">
                  ({(preview.byte_size / 1024).toFixed(1)} KB)
                </span>
              </div>
              <button
                type="button"
                aria-label="Close image preview"
                onClick={() => setPreview(null)}
                className="rounded-lg p-1 text-[var(--ink-muted)] hover:bg-[var(--bg-subtle)] hover:text-[var(--ink-primary)]"
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <img
              src={getTodoImageSrc(preview.blob_file)}
              alt={preview.filename}
              className="max-h-[80vh] w-auto rounded-xl object-contain"
            />
          </div>
        </div>
      )}
    </>
  );
}
