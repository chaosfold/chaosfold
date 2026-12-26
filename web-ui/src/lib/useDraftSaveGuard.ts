import { useCallback, useEffect, useMemo, useRef } from 'react';

export interface DraftSaveTicket {
  readonly editorGen: number;
  readonly dirtyGen: number;
}

export interface DraftSaveGuard {
  resetSession: () => void;
  markDirty: () => void;
  beginSave: () => DraftSaveTicket;
  isSessionCurrent: (ticket: DraftSaveTicket) => boolean;
  hasNewerEdits: (ticket: DraftSaveTicket) => boolean;
}

export function useDraftSaveGuard(): DraftSaveGuard {
  const editorGenRef = useRef(0);
  const dirtyGenRef = useRef(0);

  useEffect(
    () => () => {
      editorGenRef.current += 1;
    },
    []
  );

  const resetSession = useCallback(() => {
    editorGenRef.current += 1;
  }, []);

  const markDirty = useCallback(() => {
    dirtyGenRef.current += 1;
  }, []);

  const beginSave = useCallback(
    (): DraftSaveTicket => ({
      editorGen: editorGenRef.current,
      dirtyGen: dirtyGenRef.current,
    }),
    []
  );

  const isSessionCurrent = useCallback(
    (ticket: DraftSaveTicket) => editorGenRef.current === ticket.editorGen,
    []
  );

  const hasNewerEdits = useCallback(
    (ticket: DraftSaveTicket) => dirtyGenRef.current !== ticket.dirtyGen,
    []
  );

  return useMemo(
    () => ({ resetSession, markDirty, beginSave, isSessionCurrent, hasNewerEdits }),
    [resetSession, markDirty, beginSave, isSessionCurrent, hasNewerEdits]
  );
}
