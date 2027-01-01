import type { ClipboardEvent } from 'react';
import { api, getActiveSpace } from '../lib/api';
import type { TodoAttachment } from '../types';

export function fileToBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(reader.error ?? new Error('Failed to read file'));
    reader.onabort = () => reject(new Error('File read aborted'));
    reader.readAsDataURL(file);
  });
}

export async function uploadTodoImageFiles(
  files: File[],
  opts?: { space?: string; isCancelled?: () => boolean }
): Promise<TodoAttachment[] | null> {
  const targetSpace = opts?.space ?? getActiveSpace();
  const isStale = () => Boolean(opts?.isCancelled?.()) || getActiveSpace() !== targetSpace;
  const uploaded: TodoAttachment[] = [];
  for (const f of files) {
    if (isStale()) return null;
    const dataBase64 = await fileToBase64(f);
    if (isStale()) return null;
    const res = await api.uploadTodoImage(f.name, dataBase64, { space: targetSpace });
    if (isStale()) return null;
    uploaded.push(res.attachment);
  }
  return uploaded;
}

export function extractPastedImageFiles(e: ClipboardEvent<HTMLElement>): File[] {
  const items = Array.from(e.clipboardData?.items ?? []);
  const files: File[] = [];
  for (const item of items) {
    if (item.type.startsWith('image/')) {
      const f = item.getAsFile();
      if (f) files.push(f);
    }
  }
  return files;
}

export async function handlePasteTodoImages(
  e: ClipboardEvent<HTMLElement>,
  onUploaded: (added: TodoAttachment[]) => void,
  onError: (msg: string | null) => void,
  opts?: { isCancelled?: () => boolean; beginUpload?: () => () => void }
): Promise<void> {
  const files = extractPastedImageFiles(e);
  if (files.length === 0) return;
  e.preventDefault();
  const targetSpace = getActiveSpace();
  const isStale = () => Boolean(opts?.isCancelled?.()) || getActiveSpace() !== targetSpace;
  const endUpload = opts?.beginUpload?.();
  onError(null);
  try {
    const added = await uploadTodoImageFiles(files, {
      space: targetSpace,
      isCancelled: opts?.isCancelled,
    });
    if (added && !isStale()) {
      onUploaded(added);
    }
  } catch (err) {
    if (!isStale()) {
      onError(err instanceof Error ? err.message : 'Image upload failed');
    }
  } finally {
    endUpload?.();
  }
}

export function getTodoImageSrc(blobFile: string): string {
  return api.todoImageUrl(blobFile);
}
