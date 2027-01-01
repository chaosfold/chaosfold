//! Publication, promotion, and Data Plane location command compilers for [`DatasetCommand`]
//! (`Wave 2C`). Split from `command.rs` by domain responsibility while staying inside the
//! sole `crates/store/src/dataset/` managed-dataset `OpPayload::AssetUpsert` factory boundary.

use super::command::{
    collect_resolved_wire_set, preserve_ack_watermarks, DatasetCommandOutput,
    NewDatasetPublication, ObservedBranchPromotion, PublicationLocationTransition,
};
use super::resolve::{extract_head_publication_id, extract_head_publication_id_for_asset};
use super::types::{DatasetKind, PublicationId};
use kernel_core::models::{AssetDescriptor, AssetRecord};
use kernel_core::ops::OpPayload;
use serde_json::{json, Map, Value};

fn extract_entry_hash(v_obj: &Map<String, Value>) -> &str {
    if let Some(s) = v_obj.get("blake3").and_then(Value::as_str) {
        if !s.is_empty() {
            return s;
        }
    }
    v_obj
        .get("local_blob_sha256")
        .and_then(Value::as_str)
        .unwrap_or("")
}

fn extract_head_hash(ast: &AssetRecord) -> &str {
    for key in ["latest_blake3", "blake3_hash"] {
        if let Some(s) = ast.provenance.get(key).and_then(Value::as_str) {
            if !s.is_empty() {
                return s;
            }
        }
    }
    &ast.local_blob_sha256
}

fn patch_single_version_location(
    v_obj: &mut Map<String, Value>,
    tr: &PublicationLocationTransition,
    head_pub_id: Option<&str>,
    head_blake3: &str,
    current_version: &str,
) -> Option<bool> {
    let v_pid = v_obj.get("publication_id").and_then(Value::as_str).unwrap_or("");
    let v_tag = v_obj.get("version").and_then(Value::as_str).unwrap_or("");
    let v_b3 = extract_entry_hash(v_obj);
    let tr_ver = match &tr.version {
        Some(v) => v.as_str(),
        None => "",
    };
    let matches_entry = match &tr.publication_id {
        Some(pid) => v_pid == pid.as_str() && v_b3 == tr.expected_blake3.as_str(),
        None => v_tag == tr_ver && v_b3 == tr.expected_blake3.as_str(),
    };
    if !matches_entry {
        return None;
    }
    let cur_key = v_obj.get("object_key").and_then(Value::as_str).unwrap_or("");
    let cur_enc = v_obj.get("encrypted").and_then(Value::as_bool).unwrap_or(false)
        || cur_key.ends_with(".enc");
    if (cur_enc && !tr.next_encrypted)
        || cur_key != tr.planned_prev_key
        || cur_enc != tr.planned_prev_encrypted
    {
        return None;
    }
    let is_head = tr.expected_blake3.as_str() == head_blake3
        && match head_pub_id {
            Some(hpid) => !v_pid.is_empty() && v_pid == hpid,
            None => tr_ver == current_version,
        };
    v_obj.insert("object_key".into(), json!(tr.next_remote_key));
    v_obj.insert("source_url".into(), json!(tr.next_source_url));
    v_obj.insert("mount_name".into(), json!(tr.next_mount_name));
    v_obj.insert("encrypted".into(), json!(tr.next_encrypted));
    v_obj.remove("location_hlc_sort");
    Some(is_head)
}

struct PatchedHeadLocation {
    remote_key: String,
    source_url: String,
    mount_name: String,
}

fn apply_version_location_transitions(
    ast: &AssetRecord,
    transitions: &[PublicationLocationTransition],
    prov_obj: &mut Map<String, Value>,
    vers: &mut [Value],
) -> (Option<PatchedHeadLocation>, usize) {
    let head_pub_id = extract_head_publication_id_for_asset(ast)
        .or_else(|| extract_head_publication_id(&ast.provenance));
    let head_blake3 = extract_head_hash(ast);
    let head_enc = ast.provenance.get("encrypted").and_then(Value::as_bool).unwrap_or(false)
        || ast.remote_prefix.ends_with(".enc");
    let mut matched_any = false;
    let mut skipped = 0usize;
    let mut head_loc = PatchedHeadLocation {
        remote_key: ast.remote_prefix.clone(),
        source_url: ast.source_url.clone(),
        mount_name: ast.mount_name.clone(),
    };
    for tr in transitions {
        let mut tr_matched = false;
        for item in vers.iter_mut() {
            let Some(v_obj) = item.as_object_mut() else {
                continue;
            };
            let Some(is_head) = patch_single_version_location(
                v_obj,
                tr,
                head_pub_id.as_deref(),
                head_blake3,
                &ast.current_version,
            ) else {
                continue;
            };
            tr_matched = true;
            matched_any = true;
            if is_head && !(head_enc && !tr.next_encrypted) {
                head_loc.remote_key = tr.next_remote_key.clone();
                head_loc.source_url = tr.next_source_url.clone();
                head_loc.mount_name = tr.next_mount_name.clone();
                prov_obj.insert("encrypted".into(), json!(tr.next_encrypted));
            }
        }
        if !tr_matched {
            skipped += 1;
        }
    }
    (if matched_any { Some(head_loc) } else { None }, skipped)
}

pub(super) fn compile_versioned_location_update(
    ast: &AssetRecord,
    transitions: Vec<PublicationLocationTransition>,
    now: &str,
) -> DatasetCommandOutput {
    let Some(orig_prov) = ast.provenance.as_object() else {
        return DatasetCommandOutput {
            op: None,
            skipped: transitions.len(),
        };
    };
    let Some(orig_vers) = orig_prov.get("versions").and_then(Value::as_array) else {
        return DatasetCommandOutput {
            op: None,
            skipped: transitions.len(),
        };
    };
    let mut prov_obj = orig_prov.clone();
    let mut vers = orig_vers.clone();
    let (head_opt, skipped) =
        apply_version_location_transitions(ast, &transitions, &mut prov_obj, &mut vers);
    let Some(head_loc) = head_opt else {
        return DatasetCommandOutput { op: None, skipped };
    };
    prov_obj.insert("versions".into(), Value::Array(vers));
    DatasetCommandOutput {
        op: Some(OpPayload::AssetUpsert {
            id: ast.id.clone(),
            uri: ast.uri.clone(),
            title: ast.title.clone(),
            description: ast.description.clone(),
            kind: ast.kind.clone(),
            storage_mode: "managed".into(),
            source_url: head_loc.source_url,
            mount_name: head_loc.mount_name,
            remote_prefix: head_loc.remote_key,
            local_blob_sha256: ast.local_blob_sha256.clone(),
            mime_type: ast.mime_type.clone(),
            byte_size: ast.byte_size,
            object_count: ast.object_count,
            etag: ast.etag.clone(),
            schema: ast.schema.clone(),
            descriptor: ast.descriptor.clone(),
            current_version: ast.current_version.clone(),
            tags: ast.tags.clone(),
            derived_from: ast.derived_from.clone(),
            provenance: Value::Object(prov_obj),
            verification_status: ast.verification_status.clone(),
            timestamp: now.to_string(),
        }),
        skipped,
    }
}

fn update_unchanged_publish_entries(p: &NewDatasetPublication, versions: &mut [Value]) -> bool {
    let mut eff_encrypted = p.encrypted;
    for item in versions.iter_mut() {
        let Some(cur_obj) = item.as_object_mut() else {
            continue;
        };
        let pid_ok = cur_obj.get("publication_id").and_then(Value::as_str)
            == Some(p.publication_id.as_str());
        if !pid_ok {
            continue;
        }
        cur_obj.insert("local_blob_sha256".into(), json!(p.local_blob_sha256));
        if !cur_obj.contains_key("kind") {
            cur_obj.insert("kind".into(), json!(p.kind.as_str()));
        }
        if !cur_obj.contains_key("mime_type") {
            cur_obj.insert("mime_type".into(), json!(p.mime_type));
        }
        let prev_key = cur_obj.get("object_key").and_then(Value::as_str).unwrap_or("");
        if !p.remote_prefix.is_empty() {
            if prev_key != p.remote_prefix {
                cur_obj.remove("location_hlc_sort");
            }
            cur_obj.insert("object_key".into(), json!(p.remote_prefix));
            cur_obj.insert("source_url".into(), json!(p.source_url));
            cur_obj.insert("mount_name".into(), json!(p.mount_name));
            cur_obj.insert("encrypted".into(), json!(p.encrypted));
            eff_encrypted = p.encrypted;
        } else if prev_key.is_empty() {
            cur_obj.insert("encrypted".into(), json!(p.encrypted));
            eff_encrypted = p.encrypted;
        } else {
            eff_encrypted = cur_obj.get("encrypted").and_then(Value::as_bool).unwrap_or(false)
                || prev_key.ends_with(".enc");
        }
    }
    eff_encrypted
}

fn build_new_publish_version_entry(p: &NewDatasetPublication, now: &str) -> Value {
    let ver_sql_table = if p.kind == DatasetKind::StructuredJson {
        String::new()
    } else {
        match p.sql_table.as_deref() {
            Some(tbl) if !tbl.is_empty() => format!("{tbl}_{}", p.version.as_str()),
            _ => String::new(),
        }
    };
    let mut entry = json!({
        "publication_id": p.publication_id.as_str(),
        "version": p.version.as_str(),
        "kind": p.kind.as_str(),
        "mime_type": p.mime_type,
        "sql_table": ver_sql_table,
        "object_key": p.remote_prefix,
        "source_url": p.source_url,
        "mount_name": p.mount_name,
        "local_blob_sha256": p.local_blob_sha256,
        "blake3": p.blake3.as_str(),
        "byte_size": p.byte_size,
        "row_count": p.row_count,
        "columns": p.columns,
        "encrypted": p.encrypted,
        "created_at": now,
    });
    let obj = entry.as_object_mut().expect("version entry object");
    if p.crystallized.is_none() || !p.note.is_empty() {
        obj.insert("note".into(), json!(p.note));
    }
    if let Some(ref parent) = p.parent_publication_id {
        obj.insert("parent_publication_id".into(), json!(parent.as_str()));
    }
    if !p.resolved_acks.is_empty() {
        let acks: Vec<&str> = p.resolved_acks.iter().map(PublicationId::as_str).collect();
        obj.insert("resolved_publication_ids".into(), json!(acks));
    }
    if let Some(schema_map) = p.schema.as_object() {
        if !schema_map.is_empty() {
            obj.insert("schema".into(), p.schema.clone());
        }
    }
    if p.kind != DatasetKind::StructuredJson {
        if let Some(tbl) = p.sql_table.as_deref().filter(|s| !s.trim().is_empty()) {
            obj.insert("catalog_sql_table".into(), json!(tbl));
        }
    }
    if let Some(ref cryst) = p.crystallized {
        obj.insert("verification_status".into(), json!(cryst.verification_status));
        obj.insert("assertions".into(), cryst.assertions.clone());
        obj.insert("sql".into(), json!(cryst.sql));
        if let Some(ref r_uri) = cryst.recipe_uri {
            obj.insert("recipe_uri".into(), json!(r_uri));
        }
    }
    entry
}

fn build_publish_provenance(
    existing: Option<&AssetRecord>,
    p: &NewDatasetPublication,
    versions: Vec<Value>,
    eff_encrypted: bool,
) -> Value {
    let mut prov = Map::new();
    if let Some(ref cryst) = p.crystallized {
        prov.insert("sql".into(), json!(cryst.sql));
        if let Some(ref tbl) = p.sql_table {
            prov.insert("sql_table".into(), json!(tbl));
        }
        prov.insert("blake3_hash".into(), json!(p.blake3.as_str()));
        prov.insert("assertions".into(), cryst.assertions.clone());
        if let Some(ref r_uri) = cryst.recipe_uri {
            prov.insert("recipe_uri".into(), json!(r_uri));
        }
    } else {
        let (ws_id, ws_slug) = match &p.workstream_meta {
            Some((id, slug)) => (json!(id), json!(slug)),
            None => (Value::Null, Value::Null),
        };
        prov.insert("workstream_id".into(), ws_id);
        prov.insert("workstream_slug".into(), ws_slug);
        let top_sql_table = if p.kind == DatasetKind::StructuredParquet {
            match p.sql_table.as_deref() {
                Some(tbl) if !tbl.is_empty() => json!(tbl),
                _ => Value::Null,
            }
        } else {
            Value::Null
        };
        prov.insert("sql_table".into(), top_sql_table);
        prov.insert("pk_columns".into(), json!(p.pk_columns));
        prov.insert("role".into(), json!(p.role));
    }
    prov.insert("head_publication_id".into(), json!(p.publication_id.as_str()));
    prov.insert("latest_blake3".into(), json!(p.blake3.as_str()));
    prov.insert("row_count".into(), json!(p.row_count));
    prov.insert("columns".into(), json!(p.columns));
    prov.insert("encrypted".into(), json!(eff_encrypted));
    prov.insert("versions".into(), Value::Array(versions));
    let resolved_ids: Vec<String> = collect_resolved_wire_set(existing, &p.resolved_acks)
        .into_iter()
        .collect();
    if !resolved_ids.is_empty() {
        prov.insert("resolved_conflict_ids".into(), json!(resolved_ids));
        preserve_ack_watermarks(existing, &p.resolved_acks, &mut prov);
    }
    Value::Object(prov)
}

fn prepare_publish_versions(
    existing: Option<&AssetRecord>,
    p: &NewDatasetPublication,
    now: &str,
) -> anyhow::Result<(Vec<Value>, bool)> {
    let mut versions: Vec<Value> = match existing {
        Some(a) => a
            .provenance
            .get("versions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let matching_entry = versions.iter().find(|item| {
        item.get("publication_id")
            .and_then(Value::as_str)
            .map(str::trim)
            == Some(p.publication_id.as_str())
    });
    if p.content_changed && matching_entry.is_some() {
        anyhow::bail!(
            "cannot author a new changed publication reusing existing publication_id '{}'",
            p.publication_id
        );
    }
    if !p.content_changed && !versions.is_empty() {
        let Some(existing_entry) = matching_entry else {
            anyhow::bail!(
                "cannot refresh unchanged publication_id '{}' that does not exist in versions",
                p.publication_id
            );
        };
        let existing_hash = existing_entry
            .get("blake3")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                existing_entry
                    .get("local_blob_sha256")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
        if let Some(existing_h) = existing_hash {
            let incoming_h = if existing_entry
                .get("blake3")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
            {
                p.blake3.as_str()
            } else {
                p.local_blob_sha256.trim()
            };
            if existing_h != incoming_h {
                anyhow::bail!(
                    "cannot refresh publication_id '{}' with mismatched content blake3 '{}' != '{}'",
                    p.publication_id,
                    incoming_h,
                    existing_h
                );
            }
        }
    }
    let eff_encrypted = if p.content_changed || versions.is_empty() {
        versions.push(build_new_publish_version_entry(p, now));
        p.encrypted
    } else {
        update_unchanged_publish_entries(p, &mut versions)
    };
    Ok((versions, eff_encrypted))
}

pub(super) fn compile_publish(
    existing: Option<&AssetRecord>,
    p: NewDatasetPublication,
    now: &str,
) -> anyhow::Result<OpPayload> {
    let (versions, eff_encrypted) = prepare_publish_versions(existing, &p, now)?;
    let provenance = build_publish_provenance(existing, &p, versions, eff_encrypted);
    let verification_status = match &p.crystallized {
        Some(c) => c.verification_status.clone(),
        None => "verified".into(),
    };
    let etag = p
        .blake3
        .etag_prefix()
        .unwrap_or(p.blake3.as_str())
        .to_string();
    let (mut source_url, mut mount_name, mut remote_prefix) =
        (p.source_url, p.mount_name, p.remote_prefix);
    if !p.content_changed && remote_prefix.is_empty() {
        if let Some(ex) = existing {
            if !ex.remote_prefix.is_empty() {
                source_url = ex.source_url.clone();
                mount_name = ex.mount_name.clone();
                remote_prefix = ex.remote_prefix.clone();
            }
        }
    }
    Ok(OpPayload::AssetUpsert {
        id: p.id,
        uri: p.uri,
        title: p.title,
        description: p.description,
        kind: p.kind.as_str().to_string(),
        storage_mode: "managed".into(),
        source_url,
        mount_name,
        remote_prefix,
        local_blob_sha256: p.local_blob_sha256,
        mime_type: p.mime_type,
        byte_size: p.byte_size,
        object_count: 1,
        etag,
        schema: p.schema,
        descriptor: p.descriptor,
        current_version: p.version.as_str().to_string(),
        tags: p.tags,
        derived_from: p.derived_from,
        provenance,
        verification_status,
        timestamp: now.to_string(),
    })
}

fn build_promoted_version_entry(p: &ObservedBranchPromotion, now: &str) -> Value {
    let sql_table = p.sql_table.as_deref().unwrap_or_default();
    let acks: Vec<&str> = p.resolved_acks.iter().map(PublicationId::as_str).collect();
    let parent = p.parent_publication_id.as_ref().map(PublicationId::as_str);
    let ver_sql_table = if sql_table.is_empty() || p.kind == DatasetKind::StructuredJson {
        String::new()
    } else {
        format!("{sql_table}_{}", p.next_version.as_str())
    };
    let mut ver_obj = json!({
        "publication_id": p.new_publication_id.as_str(),
        "parent_publication_id": parent,
        "resolved_publication_ids": acks,
        "version": p.next_version.as_str(),
        "kind": p.kind.as_str(),
        "mime_type": p.mime_type,
        "sql_table": ver_sql_table,
        "object_key": p.remote_prefix,
        "source_url": p.source_url,
        "mount_name": p.mount_name,
        "local_blob_sha256": p.local_blob_sha256,
        "blake3": p.blake3.as_str(),
        "byte_size": p.byte_size,
        "row_count": p.row_count,
        "columns": p.columns,
        "encrypted": p.encrypted,
        "note": p.note,
        "created_at": now,
    });
    let obj = ver_obj.as_object_mut().expect("version obj");
    if let Some(schema_map) = p.schema.as_object() {
        if !schema_map.is_empty() {
            obj.insert("schema".into(), p.schema.clone());
        }
    }
    if p.kind != DatasetKind::StructuredJson {
        if let Some(tbl) = p.sql_table.as_deref().filter(|s| !s.trim().is_empty()) {
            obj.insert("catalog_sql_table".into(), json!(tbl));
        }
    }
    if p.kind == DatasetKind::Crystallized {
        obj.insert("verification_status".into(), json!("unverified"));
    }
    ver_obj
}

fn build_promoted_provenance(
    ast: &AssetRecord,
    p: &ObservedBranchPromotion,
    now: &str,
) -> anyhow::Result<Value> {
    let mut prov = ast.provenance.as_object().cloned().unwrap_or_default();
    let mut versions = prov
        .get("versions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let pid_exists = versions.iter().any(|item| {
        item.get("publication_id")
            .and_then(Value::as_str)
            .map(str::trim)
            == Some(p.new_publication_id.as_str())
    });
    if pid_exists {
        anyhow::bail!(
            "cannot promote branch reusing existing publication_id '{}'",
            p.new_publication_id
        );
    }
    versions.push(build_promoted_version_entry(p, now));
    let all_resolved: Vec<String> = collect_resolved_wire_set(Some(ast), &p.resolved_acks)
        .into_iter()
        .collect();
    let sql_table = p.sql_table.as_deref().unwrap_or_default();
    if p.kind == DatasetKind::StructuredJson {
        prov.insert("sql_table".into(), Value::Null);
    } else if !sql_table.is_empty() {
        prov.insert("sql_table".into(), json!(sql_table));
    }
    if p.kind == DatasetKind::Crystallized {
        prov.remove("assertions");
        prov.remove("sql");
        prov.remove("recipe_uri");
    }
    let eff_pk_cols: Vec<String> = match p.pk_columns.as_deref() {
        Some(cols)
            if p.kind == DatasetKind::StructuredParquet
                && !cols.is_empty()
                && cols.iter().all(|c| p.columns.iter().any(|col| col == c)) =>
        {
            cols.to_vec()
        }
        _ => Vec::new(),
    };
    if !eff_pk_cols.is_empty() {
        prov.insert("pk_columns".into(), json!(eff_pk_cols));
    } else if prov.contains_key("pk_columns") {
        prov.insert("pk_columns".into(), json!([]));
    }
    prov.insert("head_publication_id".into(), json!(p.new_publication_id.as_str()));
    prov.insert("latest_blake3".into(), json!(p.blake3.as_str()));
    if p.kind == DatasetKind::Crystallized || prov.contains_key("blake3_hash") {
        prov.insert("blake3_hash".into(), json!(p.blake3.as_str()));
    }
    prov.insert("row_count".into(), json!(p.row_count));
    prov.insert("columns".into(), json!(p.columns));
    prov.insert("encrypted".into(), json!(p.encrypted));
    prov.insert("versions".into(), Value::Array(versions));
    prov.insert("resolved_conflict_ids".into(), json!(all_resolved));
    preserve_ack_watermarks(Some(ast), &p.resolved_acks, &mut prov);
    prov.remove("conflict_branches");
    Ok(Value::Object(prov))
}

fn build_promoted_descriptor(ast: &AssetRecord, p: &ObservedBranchPromotion) -> AssetDescriptor {
    let mut descriptor = ast.descriptor.clone();
    if p.kind.as_str() != ast.kind {
        descriptor.granularity = if p.kind == DatasetKind::StructuredJson {
            "artifact".into()
        } else {
            "collection".into()
        };
        descriptor.access_recipe = match p.sql_table.as_deref() {
            Some(tbl) if p.kind != DatasetKind::StructuredJson => {
                format!("SELECT * FROM {tbl} LIMIT 50")
            }
            _ => format!("chaosfold data get {} --materialize-path", ast.uri),
        };
    }
    descriptor
}

pub(super) fn compile_promote(
    ast: &AssetRecord,
    p: ObservedBranchPromotion,
    now: &str,
) -> anyhow::Result<OpPayload> {
    let provenance = build_promoted_provenance(ast, &p, now)?;
    let descriptor = build_promoted_descriptor(ast, &p);
    let verification_status = if p.kind == DatasetKind::Crystallized {
        "unverified".into()
    } else {
        ast.verification_status.clone()
    };
    let etag = p
        .blake3
        .etag_prefix()
        .unwrap_or(p.blake3.as_str())
        .to_string();
    Ok(OpPayload::AssetUpsert {
        id: ast.id.clone(),
        uri: ast.uri.clone(),
        title: ast.title.clone(),
        description: ast.description.clone(),
        kind: p.kind.as_str().to_string(),
        storage_mode: "managed".into(),
        source_url: p.source_url,
        mount_name: p.mount_name,
        remote_prefix: p.remote_prefix,
        local_blob_sha256: p.local_blob_sha256,
        mime_type: p.mime_type,
        byte_size: p.byte_size,
        object_count: 1,
        etag,
        schema: p.schema,
        descriptor,
        current_version: p.next_version.as_str().to_string(),
        tags: ast.tags.clone(),
        derived_from: ast.derived_from.clone(),
        provenance,
        verification_status,
        timestamp: now.to_string(),
    })
}
