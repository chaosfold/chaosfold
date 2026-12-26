use super::crypto::{blob_failure_reason, encrypt_if_needed, read_verified_local_blob};
use super::patch::{PendingArtifactPatch, PendingArtifactVersionPatch};
use super::sync::{DataPlaneSyncCtx, SyncWorkState};
use super::{DataPlaneSyncReport, PendingUploadRecord};
use anyhow::Result;
use kernel_core::models::AssetRecord;
use kernel_store::dataset::{DatasetView, ResolvedPublication};

struct ArtifactVersionPlan {
    publication_id: String,
    ver_tag: String,
    blob_hash: String,
    b3: String,
    planned_prev_key: String,
    planned_prev_enc: bool,
    want_enc: bool,
    reusable_key: Option<String>,
    fresh_key: String,
}

struct ArtifactVersionTarget<'a> {
    key_namespace: &'a str,
    expected_art_base: &'a str,
    ast: &'a AssetRecord,
    rel_base: &'a str,
    kind: &'a str,
    ext: &'a str,
    pub_item: ResolvedPublication<'a>,
}

fn plan_artifact_version_upload(
    ctx: &DataPlaneSyncCtx<'_>,
    target: &ArtifactVersionTarget<'_>,
) -> ArtifactVersionPlan {
    let DataPlaneSyncCtx { cfg, dp, rekey, .. } = *ctx;
    let ArtifactVersionTarget {
        key_namespace,
        expected_art_base,
        rel_base,
        ext,
        pub_item,
        ..
    } = *target;
    let publication_id = pub_item.publication_id().as_str().to_string();
    let ver_tag = pub_item
        .version()
        .map(|v| v.as_str())
        .unwrap_or("v1")
        .to_string();
    let b3 = pub_item
        .content_hash()
        .map(|h| h.as_str().to_string())
        .unwrap_or_default();
    let blob_hash = pub_item.effective_blob_sha256().unwrap_or("").to_string();
    let existing_obj_key = pub_item.object_key().unwrap_or("");
    let prev_enc = pub_item.encrypted();
    // Monotonic encryption: never downgrade encrypted versions, and always honor `encrypt_tables=true`
    let want_enc = prev_enc || cfg.data_plane.encrypt_tables;
    let reusable_key = (!rekey
        && !existing_obj_key.is_empty()
        && existing_obj_key.starts_with(expected_art_base)
        && existing_obj_key.ends_with(".enc") == want_enc)
        .then(|| existing_obj_key.to_string());
    let attempt_id = kernel_core::models::new_ulid().to_ascii_lowercase();
    let fresh_key = format!(
        "{}{}/{}/{}-{}-{}.{}{}",
        dp.key_prefix,
        key_namespace,
        rel_base,
        ver_tag,
        &b3[..16.min(b3.len())],
        attempt_id,
        ext,
        if want_enc { ".enc" } else { "" }
    );
    ArtifactVersionPlan {
        publication_id,
        ver_tag,
        blob_hash,
        b3,
        planned_prev_key: existing_obj_key.to_string(),
        planned_prev_enc: prev_enc,
        want_enc,
        reusable_key,
        fresh_key,
    }
}

async fn push_structured_artifact_version(
    ctx: &DataPlaneSyncCtx<'_>,
    target: &ArtifactVersionTarget<'_>,
    pending_uploads: &mut Vec<PendingUploadRecord>,
    report: &mut DataPlaneSyncReport,
) -> Result<Option<PendingArtifactVersionPatch>> {
    let DataPlaneSyncCtx { store, dp, opt_key, .. } = *ctx;
    let ast = target.ast;
    let plan = plan_artifact_version_upload(ctx, target);
    // Axiom 7: verify the existing remote pointer is live on the current destination before skipping.
    if let Some(ref existing_key) = plan.reusable_key {
        if dp.exists(existing_key).await {
            return Ok(None);
        }
    }
    let blob_path = store.managed_blob_path(&plan.blob_hash);
    let Some(plain) = (!plan.blob_hash.is_empty())
        .then(|| read_verified_local_blob(&blob_path, &plan.b3))
        .flatten()
    else {
        report.skipped_missing_blobs += 1;
        report.notes.push(format!(
            "local artifact blob {} for {} ({}); skipped push",
            blob_failure_reason(&blob_path),
            ast.uri,
            plan.ver_tag
        ));
        return Ok(None);
    };
    let wire = encrypt_if_needed(
        opt_key,
        plan.want_enc,
        &plan.fresh_key,
        &plain,
        &format!("artifact '{}' ({})", ast.uri, plan.ver_tag),
    )?;
    let sz = wire.len() as i64;
    dp.write(&plan.fresh_key, wire).await?;
    let marker = dp.upload_marker("data_artifact", &format!("{}:{}", ast.uri, plan.fresh_key));
    pending_uploads.push(PendingUploadRecord {
        local_key: marker,
        remote_key: plan.fresh_key.clone(),
        kind: target.kind.to_string(),
        blake3_hash: plan.b3.clone(),
        byte_size: sz,
        encrypted: plan.want_enc,
    });
    report.tables_pushed += 1;
    report.bytes_uploaded += sz;
    Ok(Some(PendingArtifactVersionPatch {
        publication_id: plan.publication_id,
        ver_tag: plan.ver_tag,
        blake3: plan.b3,
        planned_prev_key: plan.planned_prev_key,
        planned_prev_encrypted: plan.planned_prev_enc,
        remote_key: plan.fresh_key,
        encrypted: plan.want_enc,
    }))
}

pub(super) async fn sync_structured_artifacts(
    ctx: &DataPlaneSyncCtx<'_>,
    all_assets: &[AssetRecord],
    work: &mut SyncWorkState,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    let expected_art_base = format!("{}artifacts/", ctx.dp.key_prefix);
    for ast in all_assets {
        if !kernel_core::models::is_structured_data_uri(&ast.uri)
            || !matches!(ast.kind.as_str(), "structured_dataset" | "structured_json")
        {
            continue;
        }
        let view = DatasetView::from_asset(ast);
        let pubs = view.all_publications();
        if pubs.is_empty() {
            continue;
        }
        let rel_base =
            kernel_core::models::strip_structured_data_scheme(&ast.uri).unwrap_or(&ast.uri);
        let mut version_patches = Vec::new();
        for pub_item in pubs {
            let v_kind = pub_item.kind().as_str();
            let ext = if pub_item.as_json().is_some() {
                "json"
            } else {
                "parquet"
            };
            let target = ArtifactVersionTarget {
                key_namespace: "artifacts",
                expected_art_base: &expected_art_base,
                ast,
                rel_base,
                kind: v_kind,
                ext,
                pub_item,
            };
            if let Some(vp) =
                push_structured_artifact_version(ctx, &target, &mut work.pending_uploads, report)
                    .await?
            {
                version_patches.push(vp);
            }
        }
        if !version_patches.is_empty() {
            work.pending_artifact_patches.push(PendingArtifactPatch {
                uri: ast.uri.clone(),
                versions: version_patches,
            });
        }
    }
    Ok(())
}

pub(super) async fn sync_parquet_datasets(
    ctx: &DataPlaneSyncCtx<'_>,
    all_assets: &[AssetRecord],
    work: &mut SyncWorkState,
    report: &mut DataPlaneSyncReport,
) -> Result<()> {
    let expected_cryst_base = format!("{}crystallized/", ctx.dp.key_prefix);
    for ast in all_assets {
        if ast.storage_mode != "managed" || ast.kind != "parquet_dataset" {
            continue;
        }
        let view = DatasetView::from_asset(ast);
        let pubs = view.all_publications();
        if pubs.is_empty() {
            continue;
        }
        let slug = ast
            .uri
            .strip_prefix("dataset://crystallized/")
            .unwrap_or(&ast.title);
        let mut version_patches = Vec::new();
        for pub_item in pubs {
            let v_kind = pub_item.kind().as_str();
            let target = ArtifactVersionTarget {
                key_namespace: "crystallized",
                expected_art_base: &expected_cryst_base,
                ast,
                rel_base: slug,
                kind: v_kind,
                ext: "parquet",
                pub_item,
            };
            if let Some(vp) =
                push_structured_artifact_version(ctx, &target, &mut work.pending_uploads, report)
                    .await?
            {
                version_patches.push(vp);
            }
        }
        if !version_patches.is_empty() {
            work.pending_artifact_patches.push(PendingArtifactPatch {
                uri: ast.uri.clone(),
                versions: version_patches,
            });
        }
    }
    Ok(())
}
