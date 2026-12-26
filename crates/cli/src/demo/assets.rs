use anyhow::Result;
use kernel_core::models::AssetDescriptor;
use kernel_core::ops::OpPayload;
use kernel_core::skill_bundle::compute_skill_bundle_hash;
use kernel_core::view::{validate_view_spec_str, ViewMount, VIEW_TIER_V1};
use kernel_data::ingest_tabular_bytes_to_parquet;
use kernel_store::Store;
use serde_json::{json, Value};
use std::collections::BTreeMap;

use super::clock::{DemoClock, DEMO_DEVICE_LABEL, DEMO_REPLICA_ID};
use super::fixtures::{
    parse_fixture, DatasetAssetSpec, DatasetKey, SkillSpec, ViewRecipeSpec, DATASET_ASSETS_JSON,
    SKILLS_JSON, VIEW_RECIPES_JSON,
};

struct IngestedDataset {
    blob_hash: String,
    byte_size: usize,
    row_count: usize,
    schema_json: Value,
}

async fn ingest_dataset(store: &Store, key: DatasetKey) -> Result<IngestedDataset> {
    let mat =
        ingest_tabular_bytes_to_parquet(key.jsonl().as_bytes(), Some("jsonl"), 100, 5_000).await?;
    let blob_hash = store.write_managed_blob(&mat.parquet_bytes)?;
    Ok(IngestedDataset {
        blob_hash,
        byte_size: mat.parquet_bytes.len(),
        row_count: mat.row_count,
        schema_json: mat.schema_json,
    })
}

fn build_dataset_provenance(spec: &DatasetAssetSpec, data: &IngestedDataset, ts: &str) -> Value {
    let pub_id = format!("pub_demo_{}", spec.id);
    let mut prov = json!({
        "demo": true,
        "role": spec.role,
        "row_count": data.row_count,
        "head_publication_id": pub_id,
        "versions": [{
            "publication_id": pub_id,
            "version": "v1",
            "kind": "structured_dataset",
            "mime_type": "application/vnd.apache.parquet",
            "local_blob_sha256": data.blob_hash,
            "blake3": data.blob_hash,
            "byte_size": data.byte_size,
            "row_count": data.row_count,
            "encrypted": false,
            "created_at": ts
        }]
    });
    if let (Some(ws_id), Some(ws_slug)) = (&spec.workstream_id, &spec.workstream_slug) {
        prov["workstream_id"] = json!(ws_id);
        prov["workstream_slug"] = json!(ws_slug);
    }
    prov
}

fn build_dataset_asset_op(spec: DatasetAssetSpec, data: IngestedDataset, ts: &str) -> OpPayload {
    let provenance = build_dataset_provenance(&spec, &data, ts);
    let etag = data.blob_hash[..16].to_string();
    OpPayload::AssetUpsert {
        id: spec.id,
        uri: spec.uri,
        title: spec.title,
        description: spec.description,
        kind: "structured_dataset".into(),
        storage_mode: "managed".into(),
        source_url: String::new(),
        mount_name: "managed_local".into(),
        remote_prefix: String::new(),
        local_blob_sha256: data.blob_hash,
        mime_type: "application/vnd.apache.parquet".into(),
        byte_size: data.byte_size as i64,
        object_count: 1,
        etag,
        schema: data.schema_json,
        descriptor: AssetDescriptor {
            virtual_path: spec.virtual_path,
            when_to_use: spec.when_to_use,
            access_recipe: spec.access_recipe,
            ..Default::default()
        },
        current_version: "v1".into(),
        tags: spec.tags,
        derived_from: vec![],
        provenance,
        verification_status: "verified".into(),
        timestamp: ts.into(),
    }
}

fn build_skill_op(spec: SkillSpec, ts: &str) -> OpPayload {
    let skill_md = spec.skill_key.markdown();
    let mut files = BTreeMap::new();
    files.insert("SKILL.md".to_string(), skill_md.to_string());
    let bundle_blake3 = compute_skill_bundle_hash(&files);
    let etag = format!("bundle:{}", &bundle_blake3[..16]);
    let portable_rel = format!("./skills/{}", spec.slug);
    let schema = json!({
        "format": "skill_bundle",
        "slug": spec.slug,
        "detected_title": spec.title,
        "detected_description": spec.description,
        "bundle_blake3": bundle_blake3,
        "files": files,
        "portable_rel_path": portable_rel,
    });
    let descriptor = AssetDescriptor {
        granularity: "artifact".into(),
        catalog_status: "described".into(),
        when_to_use: spec.when_to_use,
        not_for: String::new(),
        aliases: vec![spec.slug.clone()],
        entities: vec![],
        access_recipe: format!("chaosfold skill use {}", spec.slug),
        coverage: String::new(),
        virtual_path: "Skills/Engineering".into(),
    };
    OpPayload::AssetUpsert {
        id: spec.id,
        uri: format!("asset://skills/{}", spec.slug),
        title: spec.title,
        description: spec.description,
        kind: "skill".into(),
        storage_mode: "managed".into(),
        source_url: portable_rel.clone(),
        mount_name: "control_plane".into(),
        remote_prefix: portable_rel,
        local_blob_sha256: String::new(),
        mime_type: "text/markdown".into(),
        byte_size: skill_md.len() as i64,
        object_count: 1,
        etag,
        schema,
        descriptor,
        current_version: "v1".into(),
        tags: vec!["skill".into(), "demo".into()],
        derived_from: vec![],
        provenance: json!({
            "demo": true,
            "source_replica_id": DEMO_REPLICA_ID,
            "source_device_label": DEMO_DEVICE_LABEL
        }),
        verification_status: "verified".into(),
        timestamp: ts.into(),
    }
}

fn build_view_op(spec: ViewRecipeSpec, ts: &str) -> OpPayload {
    let body = spec.spec_key.json().trim().to_string();
    validate_view_spec_str(&body, ViewMount::Nav).expect("valid demo view");
    let mut provenance = json!({
        "demo": true,
        "mount": "nav",
        "category": spec.category
    });
    if let (Some(ws_id), Some(ws_slug)) = (&spec.workstream_id, &spec.workstream_slug) {
        provenance["workstream_id"] = json!(ws_id);
        provenance["workstream_slug"] = json!(ws_slug);
    }
    OpPayload::RecipeUpsert {
        id: spec.id,
        uri: spec.uri,
        title: spec.title,
        description: spec.description,
        tier: VIEW_TIER_V1.into(),
        version: 1,
        body,
        input_assets: spec.input_assets,
        output_asset: String::new(),
        assertions: spec.assertions,
        provenance,
        verification_status: "verified".into(),
        timestamp: ts.into(),
    }
}

pub(crate) async fn push_asset_and_view_ops(
    store: &Store,
    ops: &mut Vec<OpPayload>,
    clock: &DemoClock,
) -> Result<(usize, usize, usize)> {
    let datasets: Vec<DatasetAssetSpec> = parse_fixture(DATASET_ASSETS_JSON)?;
    let skills: Vec<SkillSpec> = parse_fixture(SKILLS_JSON)?;
    let views: Vec<ViewRecipeSpec> = parse_fixture(VIEW_RECIPES_JSON)?;

    let datasets_count = datasets.len();
    let skills_count = skills.len();
    let views_count = views.len();
    let ts = clock.ts(0);

    for ds in datasets {
        let ingested = ingest_dataset(store, ds.dataset_key).await?;
        ops.push(build_dataset_asset_op(ds, ingested, ts));
    }
    ops.extend(skills.into_iter().map(|s| build_skill_op(s, ts)));
    ops.extend(views.into_iter().map(|v| build_view_op(v, ts)));
    Ok((datasets_count, views_count, skills_count))
}
