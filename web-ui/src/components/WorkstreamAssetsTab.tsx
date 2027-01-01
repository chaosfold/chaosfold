import { useEffect, useMemo, useState } from 'react';
import type { WorkstreamAssetRelation, WorkstreamLinkedAsset } from '../types';
import { AssetInspectorPane } from './workstreams/AssetInspectorPane';
import { AssetListPane } from './workstreams/AssetListPane';
import {
  filterLinkedAssets,
  isCollectionAsset,
  parseAssetBinaryPreview,
  parseAssetTablePreview,
} from './workstreams/linkedAssets';
import { useAssetLinkPicker, useAssetPreview } from './workstreams/useWorkstreamAssets';

export { isCollectionAsset, parseAssetBinaryPreview, parseAssetTablePreview };

export interface WorkstreamAssetsTabProps {
  workstreamSlug: string;
  linkedAssets: WorkstreamLinkedAsset[];
  onChanged: () => Promise<void> | void;
  onOpenInAssets?: (assetId: string) => void;
}

export function WorkstreamAssetsTab({
  workstreamSlug,
  linkedAssets,
  onChanged,
  onOpenInAssets,
}: WorkstreamAssetsTabProps) {
  const [selectedAssetId, setSelectedAssetId] = useState<string | null>(null);
  const [search, setSearch] = useState('');
  const [relationFilter, setRelationFilter] = useState<'all' | WorkstreamAssetRelation>('all');

  const filteredAssets = useMemo(
    () => filterLinkedAssets(linkedAssets, search, relationFilter),
    [linkedAssets, search, relationFilter]
  );

  const selectedItem =
    linkedAssets.find((item) => item.asset.id === selectedAssetId) ?? filteredAssets[0] ?? null;
  const selectedAsset = selectedItem?.asset ?? null;
  const selectedAssetIsCollection = selectedAsset ? isCollectionAsset(selectedAsset) : false;

  const { preview, previewLoading, previewError, resetPreview } = useAssetPreview(
    selectedAsset,
    selectedAssetIsCollection
  );
  const picker = useAssetLinkPicker(workstreamSlug, linkedAssets, onChanged, setSelectedAssetId);

  // Reset interactive state ONLY on explicit workstream switch, NEVER on SSE `linkedAssets` refresh!
  useEffect(() => {
    setSelectedAssetId(null);
    setSearch('');
    setRelationFilter('all');
    picker.resetPicker();
    resetPreview();
  }, [workstreamSlug]);

  return (
    <div className="flex flex-1 flex-col overflow-hidden md:flex-row">
      <AssetListPane
        totalLinkedCount={linkedAssets.length}
        filteredAssets={filteredAssets}
        selectedAssetId={selectedAsset?.id ?? null}
        search={search}
        onSearchChange={setSearch}
        relationFilter={relationFilter}
        onRelationFilterChange={setRelationFilter}
        pickerOpen={picker.pickerOpen}
        pickerQuery={picker.pickerQuery}
        onPickerQueryChange={picker.setPickerQuery}
        pickerBusy={picker.pickerBusy}
        pickerError={picker.pickerError}
        pickerCandidates={picker.pickerCandidates}
        actionBusy={picker.actionBusy}
        actionError={picker.actionError}
        onOpenLinkPicker={() => void picker.openLinkPicker()}
        onClosePicker={picker.closePicker}
        onBindAsset={(asset) => void picker.handleLinkAsset(asset)}
        onSelectAsset={setSelectedAssetId}
      />
      <AssetInspectorPane
        selectedAsset={selectedAsset}
        selectedItem={selectedItem}
        isCollection={selectedAssetIsCollection}
        actionBusy={picker.actionBusy}
        preview={preview}
        previewLoading={previewLoading}
        previewError={previewError}
        onOpenInAssets={onOpenInAssets}
        onUnlink={(asset) => void picker.handleUnlinkAsset(asset)}
      />
    </div>
  );
}
