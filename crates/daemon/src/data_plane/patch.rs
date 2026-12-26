use super::config::{format_data_plane_source_url, ResolvedDataPlane};
use anyhow::Result;
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::OpPayload;
use kernel_store::dataset::{
    compile_dataset_command, BlobHash, DatasetCommand, PublicationId,
    PublicationLocationTransition, VersionLabel,
};
use kernel_store::Store;

pub(super) struct PendingArtifactVersionPatch {
    pub(super) publication_id: String,
    pub(super) ver_tag: String,
    pub(super) blake3: String,
    pub(super) planned_prev_key: String,
    pub(super) planned_prev_encrypted: bool,
    pub(super) remote_key: String,
    pub(super) encrypted: bool,
}

pub(super) struct PendingArtifactPatch {
    pub(super) uri: String,
    pub(super) versions: Vec<PendingArtifactVersionPatch>,
}

pub(super) struct PatchOpOutcome {
    pub(super) op: Option<(String, String, OpPayload)>,
    pub(super) skipped: usize,
}

pub(super) fn build_fresh_artifact_patch_op(
    store: &Store,
    dp: &ResolvedDataPlane,
    patch: &PendingArtifactPatch,
) -> Result<PatchOpOutcome> {
    let Some(latest) = store.get_asset(&patch.uri)? else {
        return Ok(PatchOpOutcome {
            op: None,
            skipped: patch.versions.len(),
        });
    };
    let mut transitions = Vec::with_capacity(patch.versions.len());
    let mut invalid_skipped = 0usize;
    for vp in &patch.versions {
        let Some(expected_blake3) = BlobHash::new(&vp.blake3) else {
            invalid_skipped += 1;
            continue;
        };
        transitions.push(PublicationLocationTransition {
            publication_id: PublicationId::new(&vp.publication_id),
            version: VersionLabel::new(&vp.ver_tag),
            expected_blake3,
            planned_prev_key: vp.planned_prev_key.clone(),
            planned_prev_encrypted: vp.planned_prev_encrypted,
            next_remote_key: vp.remote_key.clone(),
            next_source_url: format_data_plane_source_url(dp, &vp.remote_key),
            next_mount_name: dp.mount_name.clone(),
            next_encrypted: vp.encrypted,
        });
    }
    let out = compile_dataset_command(
        Some(&latest),
        DatasetCommand::UpdateLocation(transitions),
        &now_utc_rfc3339(),
    )?;
    Ok(PatchOpOutcome {
        op: out.op.map(|op| (latest.scope_id, latest.revision, op)),
        skipped: invalid_skipped + out.skipped,
    })
}
