import { useCallback, useEffect, useMemo, useRef, useState, type MutableRefObject } from 'react';
import { api, getActiveSpace } from '../../lib/api';
import { useLatestRequest, type LatestRequestGuard } from '../../lib/useLatestRequest';
import type { AssetRecord, WorkstreamLinkedAsset } from '../../types';
import { filterPickerCandidates } from './linkedAssets';

export interface AssetPreviewData {
  contentType: string;
  text: string;
}

export function useAssetPreview(selectedAsset: AssetRecord | null, isCollection: boolean) {
  const [preview, setPreview] = useState<AssetPreviewData | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [previewError, setPreviewError] = useState<string | null>(null);

  useEffect(() => {
    if (!selectedAsset || isCollection) {
      setPreview(null);
      setPreviewError(null);
      setPreviewLoading(false);
      return;
    }
    let cancelled = false;
    const originSpace = getActiveSpace();
    setPreviewLoading(true);
    setPreviewError(null);
    api
      .fetchAssetText(selectedAsset.id)
      .then((res) => {
        if (!cancelled && getActiveSpace() === originSpace) {
          setPreview(res);
          setPreviewLoading(false);
        }
      })
      .catch((e: unknown) => {
        if (!cancelled && getActiveSpace() === originSpace) {
          setPreview(null);
          setPreviewError(e instanceof Error ? e.message : 'Preview unavailable');
          setPreviewLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [selectedAsset?.id, selectedAsset?.revision, isCollection]);

  const resetPreview = useCallback(() => {
    setPreview(null);
    setPreviewError(null);
  }, []);

  return { preview, previewLoading, previewError, resetPreview };
}

function beginScopedGuard(
  req: LatestRequestGuard,
  activeSlugRef: MutableRefObject<string>
): { originSlug: string; isCurrent: () => boolean } {
  const ticket = req.begin();
  const originSlug = activeSlugRef.current;
  const originSpace = getActiveSpace();
  const isCurrent = () =>
    req.isCurrent(ticket) &&
    activeSlugRef.current === originSlug &&
    getActiveSpace() === originSpace;
  return { originSlug, isCurrent };
}

async function runPickerCatalogLoad(
  query: string,
  isCurrent: () => boolean,
  setCatalogAssets: (assets: AssetRecord[]) => void,
  setPickerError: (err: string | null) => void,
  setPickerBusy: (busy: boolean) => void
) {
  setPickerError(null);
  setPickerBusy(true);
  try {
    const trimmed = query.trim();
    const res = await api.listAssets(
      trimmed ? { exclude_skills: true, limit: 100, q: trimmed } : { exclude_skills: true, limit: 100 }
    );
    if (isCurrent()) setCatalogAssets(res.assets);
  } catch (e: unknown) {
    if (isCurrent()) {
      setCatalogAssets([]);
      setPickerError(e instanceof Error ? e.message : 'Failed to load asset catalog');
    }
  } finally {
    if (isCurrent()) setPickerBusy(false);
  }
}

interface WorkstreamAssetUpdateArgs {
  workstreamSlug: string;
  payload: { add_assets?: string[]; remove_assets?: string[] };
  fallbackError: string;
  isCurrent: () => boolean;
  setBusy: (b: boolean) => void;
  setError: (err: string | null) => void;
  onSuccess: () => Promise<void> | void;
}

async function runWorkstreamAssetUpdate(args: WorkstreamAssetUpdateArgs) {
  args.setBusy(true);
  args.setError(null);
  try {
    await api.manageWorkstream({ action: 'update', slug: args.workstreamSlug, ...args.payload });
    if (args.isCurrent()) await args.onSuccess();
  } catch (e: unknown) {
    if (args.isCurrent()) {
      args.setError(e instanceof Error ? e.message : args.fallbackError);
    }
  } finally {
    if (args.isCurrent()) args.setBusy(false);
  }
}

function useScopedAssetMutations(
  activeSlugRef: MutableRefObject<string>,
  mutationReq: LatestRequestGuard,
  pickerReq: LatestRequestGuard,
  setActionBusy: (b: boolean) => void,
  setActionError: (e: string | null) => void,
  onSelectAsset: (assetId: string) => void,
  onCloseAfterLink: () => void,
  onChanged: () => Promise<void> | void
) {
  const handleLinkAsset = (asset: AssetRecord) => {
    const { originSlug, isCurrent } = beginScopedGuard(mutationReq, activeSlugRef);
    return runWorkstreamAssetUpdate({
      workstreamSlug: originSlug, payload: { add_assets: [asset.uri] }, fallbackError: 'Failed to link asset',
      isCurrent, setBusy: setActionBusy, setError: setActionError,
      onSuccess: async () => {
        pickerReq.invalidate();
        onSelectAsset(asset.id);
        onCloseAfterLink();
        await onChanged();
      },
    });
  };

  const handleUnlinkAsset = (asset: AssetRecord) => {
    const { originSlug, isCurrent } = beginScopedGuard(mutationReq, activeSlugRef);
    return runWorkstreamAssetUpdate({
      workstreamSlug: originSlug, payload: { remove_assets: [asset.uri] }, fallbackError: 'Failed to unlink asset',
      isCurrent, setBusy: setActionBusy, setError: setActionError, onSuccess: onChanged,
    });
  };

  return { handleLinkAsset, handleUnlinkAsset };
}

export function useAssetLinkPicker(
  workstreamSlug: string,
  linkedAssets: WorkstreamLinkedAsset[],
  onChanged: () => Promise<void> | void,
  onSelectAsset: (assetId: string) => void
) {
  const [pickerOpen, setPickerOpen] = useState(false);
  const [pickerLoadSeq, setPickerLoadSeq] = useState(0);
  const [pickerQuery, setPickerQuery] = useState('');
  const [catalogAssets, setCatalogAssets] = useState<AssetRecord[]>([]);
  const [pickerBusy, setPickerBusy] = useState(false);
  const [pickerError, setPickerError] = useState<string | null>(null);
  const [actionBusy, setActionBusy] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);

  const activeSlugRef = useRef(workstreamSlug);
  activeSlugRef.current = workstreamSlug;
  const pickerReq = useLatestRequest();
  const mutationReq = useLatestRequest();

  useEffect(() => () => { pickerReq.invalidate(); mutationReq.invalidate(); }, [pickerReq, mutationReq]);
  useEffect(() => {
    if (!pickerOpen) return;
    const { isCurrent } = beginScopedGuard(pickerReq, activeSlugRef);
    void runPickerCatalogLoad(pickerQuery, isCurrent, setCatalogAssets, setPickerError, setPickerBusy);
  }, [pickerOpen, pickerLoadSeq, pickerQuery, pickerReq]);

  const explicitUris = useMemo(
    () => new Set(linkedAssets.filter((item) => item.explicit).map((item) => item.asset.uri)),
    [linkedAssets]
  );
  const pickerCandidates = useMemo(
    () => filterPickerCandidates(catalogAssets, explicitUris, pickerQuery),
    [catalogAssets, explicitUris, pickerQuery]
  );

  const openLinkPicker = useCallback(() => {
    setActionError(null);
    setPickerError(null);
    setPickerOpen(true);
    setPickerLoadSeq((n) => n + 1);
  }, []);

  const closePicker = useCallback(() => {
    pickerReq.invalidate();
    setPickerOpen(false);
    setPickerBusy(false);
    setPickerError(null);
  }, [pickerReq]);

  const { handleLinkAsset, handleUnlinkAsset } = useScopedAssetMutations(
    activeSlugRef, mutationReq, pickerReq, setActionBusy, setActionError, onSelectAsset,
    () => { setPickerOpen(false); setPickerQuery(''); setPickerError(null); }, onChanged
  );

  const resetPicker = useCallback(() => {
    pickerReq.invalidate(); mutationReq.invalidate();
    setPickerOpen(false); setPickerQuery(''); setCatalogAssets([]);
    setPickerBusy(false); setPickerError(null); setActionBusy(false); setActionError(null);
  }, [pickerReq, mutationReq]);

  return {
    pickerOpen, setPickerOpen, pickerQuery, setPickerQuery, pickerBusy, pickerError, pickerCandidates,
    actionBusy, actionError, openLinkPicker, closePicker, handleLinkAsset, handleUnlinkAsset, resetPicker,
  };
}
