import { useCallback, useEffect, useRef, useState } from 'react';

export interface UploadTokenSet {
  uploadingCount: number;
  hasActiveUploads: () => boolean;
  beginUpload: () => () => void;
  resetUploads: () => void;
}

/**
 * Session-owned in-flight upload tracker. Each upload acquires an opaque symbol token
 * and can release only its own token; resetting the session invalidates all prior tokens
 * so late `.finally()` callbacks from a cancelled editor/composer never release a new session's lock.
 */
export function useUploadTokenSet(): UploadTokenSet {
  const [uploadingCount, setUploadingCount] = useState(0);
  const tokensRef = useRef<Set<symbol>>(new Set());
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      tokensRef.current.clear();
    };
  }, []);

  const syncCount = useCallback(() => {
    if (mountedRef.current) setUploadingCount(tokensRef.current.size);
  }, []);

  const beginUpload = useCallback(() => {
    const token = Symbol('upload');
    tokensRef.current.add(token);
    syncCount();
    return () => {
      if (tokensRef.current.delete(token)) {
        syncCount();
      }
    };
  }, [syncCount]);

  const resetUploads = useCallback(() => {
    if (tokensRef.current.size > 0) {
      tokensRef.current.clear();
      syncCount();
    }
  }, [syncCount]);

  const hasActiveUploads = useCallback(() => tokensRef.current.size > 0, []);

  return { uploadingCount, hasActiveUploads, beginUpload, resetUploads };
}
