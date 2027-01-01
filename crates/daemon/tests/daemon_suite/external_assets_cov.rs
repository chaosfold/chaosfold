use axum::extract::Query;
use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::Router;
use kernel_core::config::{Config, CredentialsFile, MountConfig};
use kernel_core::models::{AssetDescriptor, AssetRecord};
use kernel_daemon::external_assets::{
    guess_mime, hydrated_cache_path, list_asset_objects,
    probe_external_asset,
    read_asset_content_preview, walk_dir_bounded,
    ContentPreviewOutcome, ProbeOutcome, MAX_REMOTE_PREVIEW_BYTES,
};
use std::collections::HashMap;
use std::fs;
use tempfile::tempdir;
use tokio::net::TcpListener;

pub(crate) struct ClearCloudEnvsOnDrop;
impl Drop for ClearCloudEnvsOnDrop {
    fn drop(&mut self) {
        clear_cloud_envs();
    }
}

pub(crate) fn clear_cloud_envs() {
    for k in [
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_REGION",
        "CF_TEST_S3_ID",
        "CF_TEST_S3_KEY",
        "CF_TEST_BLANK",
    ] {
        std::env::remove_var(k);
    }
}

pub(crate) async fn mock_s3_handler(
    method: axum::http::Method,
    uri: Uri,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let path = uri.path();
    if method == axum::http::Method::HEAD {
        if path.ends_with("/missing.txt") {
            return StatusCode::NOT_FOUND.into_response();
        }
        if path.ends_with(".parquet") {
            // Omit Content-Type intentionally to exercise guess_mime fallback in probe_with_operator
            return (
                StatusCode::OK,
                [(header::CONTENT_LENGTH, "256"), (header::ETAG, "\"pq-etag\"")],
            )
                .into_response();
        }
        return (
            StatusCode::OK,
            [
                (header::CONTENT_LENGTH, "42"),
                (header::CONTENT_TYPE, "application/json"),
                (header::ETAG, "\"json-etag\""),
            ],
        )
            .into_response();
    }

    // ListBucketResult XML for GET
    let prefix = q.get("prefix").cloned().unwrap_or_default();
    if prefix.starts_with("err_dir") {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }

    if prefix.starts_with("parquet_dir") {
        let mut xml = String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>mock-s3</Name><Prefix>parquet_dir/</Prefix><IsTruncated>false</IsTruncated>"#,
        );
        // Dir entry (trailing slash + CommonPrefixes) to hit `is_dir() { continue; }`
        xml.push_str("<CommonPrefixes><Prefix>parquet_dir/nested/</Prefix></CommonPrefixes>");
        xml.push_str("<Contents><Key>parquet_dir/sub/</Key><LastModified>2026-01-01T00:00:00Z</LastModified><ETag>\"dir\"</ETag><Size>0</Size></Contents>");
        // 22 files so sample_files.len() < 20 hits both true and false, with .parquet files
        for i in 0..22 {
            let ext = if i % 2 == 0 { "parquet" } else { "json" };
            xml.push_str(&format!(
                "<Contents><Key>parquet_dir/file_{:02}.{}</Key><LastModified>2026-01-01T00:00:00Z</LastModified><ETag>\"e{}\"</ETag><Size>100</Size></Contents>",
                i, ext, i
            ));
        }
        xml.push_str("</ListBucketResult>");
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/xml")],
            xml,
        )
            .into_response();
    }

    let xml = r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>mock-s3</Name><Prefix>plain_dir/</Prefix><IsTruncated>false</IsTruncated><Contents><Key>plain_dir/readme.md</Key><LastModified>2026-01-01T00:00:00Z</LastModified><ETag>"e1"</ETag><Size>55</Size></Contents></ListBucketResult>"#;
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/xml")],
        xml,
    )
        .into_response()
}

pub(crate) async fn mock_cloud_objects_and_preview(
    method: axum::http::Method,
    uri: Uri,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let path = uri.path();
    if method == axum::http::Method::HEAD {
        if path.ends_with("/huge.parquet") {
            let huge = (MAX_REMOTE_PREVIEW_BYTES + 1024).to_string();
            return (
                StatusCode::OK,
                [(header::CONTENT_LENGTH, huge), (header::ETAG, "\"big\"".into())],
            )
                .into_response();
        }
        if path.ends_with("/missing.csv") {
            return StatusCode::NOT_FOUND.into_response();
        }
        if path.ends_with("/bad_read.csv") {
            return (
                StatusCode::OK,
                [(header::CONTENT_LENGTH, "16"), (header::ETAG, "\"br\"".into())],
            )
                .into_response();
        }
        if path.ends_with("/no_ct.csv") {
            return (
                StatusCode::OK,
                [(header::CONTENT_LENGTH, "11"), (header::ETAG, "\"noct\"".into())],
            )
                .into_response();
        }
        return (
            StatusCode::OK,
            [
                (header::CONTENT_LENGTH, "11"),
                (header::CONTENT_TYPE, "text/csv"),
                (header::ETAG, "\"ok1\"".into()),
            ],
        )
            .into_response();
    }

    if q.contains_key("list-type") || q.contains_key("prefix") {
        let prefix = q.get("prefix").cloned().unwrap_or_default();
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>mock-s3</Name><Prefix>{0}</Prefix><IsTruncated>false</IsTruncated><CommonPrefixes><Prefix>{0}date=2026-01/</Prefix></CommonPrefixes><Contents><Key>{0}</Key><LastModified>2026-01-01T00:00:00Z</LastModified><ETag>"self"</ETag><Size>0</Size></Contents><Contents><Key>{0}sample2.csv</Key><LastModified>2026-01-01T00:00:00Z</LastModified><ETag>"e2"</ETag><Size>12</Size></Contents><Contents><Key>{0}sample.csv</Key><LastModified>2026-01-01T00:00:00Z</LastModified><ETag>"e1"</ETag><Size>11</Size></Contents></ListBucketResult>"#,
            prefix
        );
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/xml")],
            xml,
        )
            .into_response();
    }

    if path.ends_with("/bad_read.csv") {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/csv")],
        "col1,col2\n1",
    )
        .into_response()
}

pub(crate) fn sample_asset(
    mount_name: &str,
    source_url: &str,
    remote_prefix: &str,
    etag: &str,
    provenance: serde_json::Value,
) -> AssetRecord {
    AssetRecord {
        id: "ast_1".into(),
        scope_id: "personal".into(),
        uri: "asset://test/a".into(),
        title: "Test".into(),
        description: String::new(),
        kind: "raw_blob".into(),
        storage_mode: "external".into(),
        source_url: source_url.into(),
        mount_name: mount_name.into(),
        remote_prefix: remote_prefix.into(),
        local_blob_sha256: String::new(),
        mime_type: String::new(),
        byte_size: 10,
        object_count: 1,
        etag: etag.into(),
        schema: serde_json::json!({}),
        descriptor: AssetDescriptor::default(),
        current_version: "v1".into(),
        tags: vec![],
        derived_from: vec![],
        provenance,
        verification_status: "verified".into(),
        revision: "r1".into(),
        created_at: String::new(),
        updated_at: String::new(),
    }
}

#[test]
fn guess_mime_hydrated_cache_path_and_walk_dir_bounded() {
    assert_eq!(guess_mime("doc.MD"), "text/markdown");
    assert_eq!(guess_mime("a.json"), "application/json");
    assert_eq!(guess_mime("b.jsonl"), "application/json");
    assert_eq!(guess_mime("c.pdf"), "application/pdf");
    assert_eq!(guess_mime("d.png"), "image/png");
    assert_eq!(guess_mime("e.jpg"), "image/jpeg");
    assert_eq!(guess_mime("f.jpeg"), "image/jpeg");
    assert_eq!(guess_mime("g.csv"), "text/csv");
    assert_eq!(guess_mime("h.parquet"), "application/vnd.apache.parquet");
    assert_eq!(guess_mime("i.py"), "text/x-python");
    assert_eq!(guess_mime("j.unknown"), "application/octet-stream");

    let dir = tempdir().unwrap();
    let p_ext = hydrated_cache_path(dir.path(), "s3", "bkt", "dir/data.parquet", "etag1");
    assert!(p_ext.to_string_lossy().ends_with(".parquet"));
    assert!(p_ext.to_string_lossy().contains("hydrated"));

    let p_no_ext = hydrated_cache_path(dir.path(), "s3", "bkt", "dir/blob", "etag2");
    assert!(!p_no_ext.to_string_lossy().ends_with('.'));

    // walk_dir_bounded hits seen >= max_entries early return
    let sub = dir.path().join("walk").join("nested");
    fs::create_dir_all(&sub).unwrap();
    for i in 0..5 {
        fs::write(sub.join(format!("f{}.txt", i)), "abc").unwrap();
    }
    let mut visited = 0usize;
    walk_dir_bounded(&dir.path().join("walk"), 2, &mut |_p, len| {
        assert_eq!(len, 3);
        visited += 1;
    })
    .unwrap();
    assert_eq!(visited, 2);

    // walk_dir_bounded error on missing dir exercises fs::read_dir(&cur)?
    assert!(walk_dir_bounded(&dir.path().join("does-not-exist"), 10, &mut |_, _| {}).is_err());
}

#[tokio::test]
async fn probe_local_fs_http_and_cloud_missing_and_mocked_operators() {
    let _guard = crate::CLOUD_ENV_LOCK.lock().await;
    let _cleanup = ClearCloudEnvsOnDrop;
    clear_cloud_envs();

    let dir = tempdir().unwrap();
    let cfg_empty = Config::default();

    // 1. Invalid URL -> Err
    assert!(probe_external_asset(&cfg_empty, "   ").await.is_err());

    // 2. Local FS: missing path -> Err
    let missing_path = dir.path().join("no-such-file.csv");
    assert!(probe_external_asset(
        &cfg_empty,
        &format!("file://{}", missing_path.display())
    )
    .await
    .is_err());

    // Local FS: single .parquet, SKILL.md, regular file
    let pq_file = dir.path().join("samples.parquet");
    fs::write(&pq_file, b"PAR1").unwrap();
    let out_pq = probe_external_asset(&cfg_empty, &format!("file://{}", pq_file.display()))
        .await
        .unwrap();
    assert_eq!(out_pq.kind, "parquet_dataset");
    assert_eq!(out_pq.mime_type, "application/vnd.apache.parquet");
    // Exercise Debug, Clone, Serialize, Deserialize on ProbeOutcome
    let cloned = out_pq.clone();
    assert!(format!("{:?}", cloned).contains("parquet_dataset"));
    let roundtrip: ProbeOutcome =
        serde_json::from_str(&serde_json::to_string(&out_pq).unwrap()).unwrap();
    assert_eq!(roundtrip.etag, out_pq.etag);

    let skill_file = dir.path().join("SKILL.md");
    fs::write(&skill_file, "# Skill").unwrap();
    let out_skill =
        probe_external_asset(&cfg_empty, &format!("file://{}", skill_file.display()))
            .await
            .unwrap();
    assert_eq!(out_skill.kind, "skill");
    assert_eq!(out_skill.mime_type, "text/markdown");
    assert_eq!(out_skill.schema["files"]["SKILL.md"], "# Skill");

    let skill_bundle_dir = dir.path().join("bundle-skill");
    fs::create_dir_all(skill_bundle_dir.join("scripts")).unwrap();
    fs::create_dir_all(skill_bundle_dir.join("references")).unwrap();
    fs::write(skill_bundle_dir.join("SKILL.md"), "# Bundle Skill\n").unwrap();
    fs::write(skill_bundle_dir.join("scripts/a.sh"), "echo a\n").unwrap();
    fs::write(skill_bundle_dir.join("scripts/b.py"), "print('b')\n").unwrap();
    fs::write(skill_bundle_dir.join("references/api.yaml"), "k: v\n").unwrap();
    fs::write(skill_bundle_dir.join("references/alt.yml"), "k2: v2\n").unwrap();
    fs::write(skill_bundle_dir.join("references/cfg.toml"), "x = 1\n").unwrap();
    fs::write(skill_bundle_dir.join("references/note.txt"), "hi\n").unwrap();
    let out_skill_dir = probe_external_asset(
        &cfg_empty,
        &format!("file://{}", skill_bundle_dir.display()),
    )
    .await
    .unwrap();
    assert_eq!(out_skill_dir.kind, "skill");
    assert_eq!(out_skill_dir.object_count, 7);
    assert_eq!(kernel_daemon::external_assets::guess_mime("a.sh"), "text/x-shellscript");
    assert_eq!(kernel_daemon::external_assets::guess_mime("a.yaml"), "text/yaml");
    assert_eq!(kernel_daemon::external_assets::guess_mime("a.yml"), "text/yaml");
    assert_eq!(kernel_daemon::external_assets::guess_mime("a.toml"), "application/toml");
    assert_eq!(kernel_daemon::external_assets::guess_mime("a.txt"), "text/plain");

    let csv_file = dir.path().join("data.csv");
    fs::write(&csv_file, "a,b\n1,2\n").unwrap();
    let out_csv = probe_external_asset(&cfg_empty, &format!("file://{}", csv_file.display()))
        .await
        .unwrap();
    assert_eq!(out_csv.kind, "raw_blob");
    assert_eq!(out_csv.mime_type, "text/csv");

    // Local FS: directory with subdir + 22 files including .parquet
    let pq_dir = dir.path().join("ds_pq");
    fs::create_dir_all(pq_dir.join("sub")).unwrap();
    for i in 0..22 {
        let name = if i == 0 {
            "sub/part0.parquet".to_string()
        } else {
            format!("part{:02}.json", i)
        };
        fs::write(pq_dir.join(name), b"{}").unwrap();
    }
    let out_pq_dir = probe_external_asset(&cfg_empty, &format!("file://{}", pq_dir.display()))
        .await
        .unwrap();
    assert_eq!(out_pq_dir.kind, "parquet_dataset");
    assert_eq!(out_pq_dir.object_count, 22);
    assert_eq!(
        out_pq_dir.schema["sample_files"].as_array().unwrap().len(),
        20
    );

    // Local FS: directory without .parquet -> external_prefix
    let plain_dir = dir.path().join("ds_plain");
    fs::create_dir_all(&plain_dir).unwrap();
    fs::write(plain_dir.join("a.txt"), b"hello").unwrap();
    let out_plain_dir =
        probe_external_asset(&cfg_empty, &format!("file://{}", plain_dir.display()))
            .await
            .unwrap();
    assert_eq!(out_plain_dir.kind, "external_prefix");
    assert_eq!(out_plain_dir.object_count, 1);

    // Local FS: unreadable subdir triggers walk_dir_bounded(...)? Err in probe_local_fs
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let locked_parent = dir.path().join("locked_root");
        let locked_sub = locked_parent.join("unreadable");
        fs::create_dir_all(&locked_sub).unwrap();
        fs::set_permissions(&locked_sub, fs::Permissions::from_mode(0o000)).unwrap();
        let res = probe_external_asset(&cfg_empty, &format!("file://{}", locked_parent.display())).await;
        fs::set_permissions(&locked_sub, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(res.is_err());
    }

    // 3. HTTP / HTTPS (plain and presigned)
    let out_http = probe_external_asset(&cfg_empty, "https://example.com/files/report.pdf")
        .await
        .unwrap();
    assert_eq!(out_http.status, "ok");
    assert_eq!(out_http.mount_name, "http");
    assert_eq!(out_http.mime_type, "application/pdf");
    assert_eq!(out_http.schema["presigned"], false);

    let out_presigned = probe_external_asset(
        &cfg_empty,
        "https://example.com/files/report.csv?Signature=abc",
    )
    .await
    .unwrap();
    assert_eq!(out_presigned.schema["presigned"], true);

    // 4. S3-compatible missing credentials & mount matching + endpoint fallback branches
    let mut cfg = Config::default();
    cfg.mounts.insert(
        "other-mount".into(),
        MountConfig {
            backend: "s3".into(),
            bucket: "unrelated-bucket".into(),
            region: "us-west-2".into(),
            access_key_id_env: "CF_TEST_BLANK".into(),
            ..MountConfig::default()
        },
    );

    // Blank env var falls through resolve_secret cleanly
    std::env::set_var("CF_TEST_BLANK", "   ");
    let blank_env_probe = probe_external_asset(&cfg, "s3://unrelated-bucket/a.parquet")
        .await
        .unwrap();
    assert_eq!(blank_env_probe.status, "credentials_required");
    assert_eq!(blank_env_probe.mount_name, "other-mount");

    // Blank default env var exercises resolve_secret default-env whitespace branch
    std::env::set_var("AWS_ACCESS_KEY_ID", "   ");

    // S3 missing creds (both prefix and single file)
    let s3_miss_file = probe_external_asset(&cfg, "s3://no-creds-bkt/a.parquet")
        .await
        .unwrap();
    assert_eq!(s3_miss_file.status, "credentials_required");
    assert_eq!(s3_miss_file.kind, "raw_blob");
    std::env::remove_var("AWS_ACCESS_KEY_ID");

    let s3_miss_dir = probe_external_asset(&cfg, "s3://no-creds-bkt/dir/")
        .await
        .unwrap();
    assert_eq!(s3_miss_dir.status, "credentials_required");
    assert_eq!(s3_miss_dir.kind, "external_prefix");

    // 5. Spin up local Axum mock S3 server to exercise probe_with_operator
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_port = listener.local_addr().unwrap().port();
    let mock_app = Router::new().fallback(any(mock_s3_handler));
    let mock_srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    cfg.mounts.insert(
        "s3-local".into(),
        MountConfig {
            backend: "s3".into(),
            bucket: "mock-s3".into(),
            region: "us-east-1".into(),
            endpoint: format!("http://127.0.0.1:{}", mock_port),
            access_key_id_env: "CF_TEST_S3_ID".into(),
            secret_access_key_env: "CF_TEST_S3_KEY".into(),
            ..MountConfig::default()
        },
    );
    cfg.mounts.insert(
        "s3-vhost".into(),
        MountConfig {
            backend: "r2".into(),
            bucket: "mock-vhost".into(),
            region: "us-east-1".into(),
            endpoint: format!("http://localhost:{}", mock_port),
            access_key_id_env: "CF_TEST_S3_ID".into(),
            secret_access_key_env: "CF_TEST_S3_KEY".into(),
            virtual_host_style: true,
            disable_write_with_if_match: true,
            ..MountConfig::default()
        },
    );

    // Set configured env vars for S3 + default fallback env vars test
    std::env::set_var("CF_TEST_S3_ID", "ak-test");
    std::env::set_var("CF_TEST_S3_KEY", "sk-test");

    // Exercise virtual_host_style + disable_write_with_if_match builder flags (operator builds cleanly)
    let _ = probe_external_asset(&cfg, "s3://mock-vhost/info.json").await;

    // S3 single .parquet (no Content-Type header -> guess_mime fallback + parquet_dataset)
    let s3_pq = probe_external_asset(&cfg, "s3://mock-s3/data.parquet")
        .await
        .unwrap();
    assert_eq!(s3_pq.status, "ok");
    assert_eq!(s3_pq.kind, "parquet_dataset");
    assert_eq!(s3_pq.byte_size, 256);
    assert_eq!(s3_pq.mime_type, "application/vnd.apache.parquet");

    // S3 single .json (with Content-Type header -> raw_blob)
    let s3_json = probe_external_asset(&cfg, "s3://mock-s3/info.json")
        .await
        .unwrap();
    assert_eq!(s3_json.status, "ok");
    assert_eq!(s3_json.kind, "raw_blob");
    assert_eq!(s3_json.mime_type, "application/json");
    assert_eq!(s3_json.byte_size, 42);

    // S3 single missing file -> 404 Err
    assert!(probe_external_asset(&cfg, "s3://mock-s3/missing.txt")
        .await
        .is_err());

    // S3 prefix with dir entries + >20 files + .parquet -> parquet_dataset
    let s3_pq_dir = probe_external_asset(&cfg, "s3://mock-s3/parquet_dir/")
        .await
        .unwrap();
    assert_eq!(s3_pq_dir.kind, "parquet_dataset");
    assert_eq!(s3_pq_dir.object_count, 22);
    assert_eq!(
        s3_pq_dir.schema["sample_files"].as_array().unwrap().len(),
        20
    );

    // S3 prefix without .parquet -> external_prefix
    let s3_plain_dir = probe_external_asset(&cfg, "s3://mock-s3/plain_dir/")
        .await
        .unwrap();
    assert_eq!(s3_plain_dir.kind, "external_prefix");
    assert_eq!(s3_plain_dir.object_count, 1);

    // S3 prefix server 500 error -> Err
    assert!(probe_external_asset(&cfg, "s3://mock-s3/err_dir/")
        .await
        .is_err());

    // Test default env var resolution path in resolve_secret (remove custom env, set AWS_*)
    std::env::remove_var("CF_TEST_S3_ID");
    std::env::remove_var("CF_TEST_S3_KEY");
    std::env::set_var("AWS_ACCESS_KEY_ID", "ak-default");
    std::env::set_var("AWS_SECRET_ACCESS_KEY", "sk-default");
    let s3_via_default = probe_external_asset(&cfg, "s3://mock-s3/info.json")
        .await
        .unwrap();
    assert_eq!(s3_via_default.status, "ok");

    // Invalid endpoint triggers Operator::new(builder)? Err path for S3
    cfg.mounts.get_mut("s3-local").unwrap().endpoint = "http://[invalid-host".into();
    assert!(probe_external_asset(&cfg, "s3://mock-s3/info.json")
        .await
        .is_err());

    // S3 without mount endpoint (hits false branch of `if let Some(ep)`) + invalid region fails locally in Operator::new
    std::env::set_var("AWS_REGION", "bad\nregion");
    assert!(probe_external_asset(&cfg, "s3://unmounted-s3-no-ep/info.json")
        .await
        .is_err());

    clear_cloud_envs();
    mock_srv.abort();
}

#[cfg(unix)]
#[tokio::test]
async fn local_fs_symlink_escape_bounded_preview_and_workstream_path_guards() {
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use kernel_daemon::asset_store::{
        resolve_asset_content_response, resolve_local_asset_path_for_access,
    };
    use kernel_daemon::external_assets::MAX_REMOTE_PREVIEW_BYTES;
    use kernel_daemon::router::build_router;
    use kernel_daemon::state::AppState;
    use kernel_store::Store;
    use std::os::unix::fs::symlink;
    use std::sync::Arc;
    use tower::ServiceExt;

    let tmp = tempdir().unwrap();
    let root_dir = tmp.path().join("registered_root");
    let secret_outside = tmp.path().join("outside_secret.txt");
    fs::create_dir_all(&root_dir).unwrap();
    fs::write(&secret_outside, "TOP_SECRET_OUTSIDE").unwrap();
    fs::write(root_dir.join("ok.txt"), "safe_inside").unwrap();
    symlink(&secret_outside, root_dir.join("escape_link.txt")).unwrap();
    symlink(tmp.path().join("nonexistent_target"), root_dir.join("broken_link.txt")).unwrap();

    // Oversized (> 5 MiB) local file & managed blob
    let huge_bytes = vec![b'A'; (MAX_REMOTE_PREVIEW_BYTES as usize) + 64];
    fs::write(root_dir.join("huge.bin"), &huge_bytes).unwrap();
    let huge_blob = tmp.path().join("huge_managed.bin");
    fs::write(&huge_blob, &huge_bytes).unwrap();

    let cfg = Config::default();
    let creds = CredentialsFile::default();
    let mut ast = sample_asset(
        "local_fs",
        &format!("file://{}", root_dir.display()),
        &root_dir.to_string_lossy(),
        "",
        serde_json::json!({}),
    );
    ast.id = "ast_local_sec".into();
    ast.uri = "file://local/root".into();

    // 1. Listing omits escaping symlinks and dangling symlinks
    let objs = list_asset_objects(&cfg, &creds, &ast, None, 50).await.unwrap();
    assert!(!objs.iter().any(|o| o.path.contains("escape_link")));
    assert!(!objs.iter().any(|o| o.path.contains("broken_link")));
    assert!(objs.iter().any(|o| o.path == "ok.txt"));
    assert!(list_asset_objects(&cfg, &creds, &ast, Some("escape_link.txt"), 10)
        .await
        .is_err());
    assert!(list_asset_objects(&cfg, &creds, &ast, Some("ok.txt"), 10)
        .await
        .is_err());

    // 2. Preview rejects symlink escape with 403 and >5 MiB local & managed files with 413
    assert!(matches!(
        read_asset_content_preview(&cfg, &creds, &ast, Some("escape_link.txt"), None).await,
        ContentPreviewOutcome::Error { status_code: 403, .. }
    ));
    assert!(matches!(
        read_asset_content_preview(&cfg, &creds, &ast, Some("huge.bin"), None).await,
        ContentPreviewOutcome::Error { status_code: 413, .. }
    ));
    assert!(matches!(
        read_asset_content_preview(&cfg, &creds, &ast, None, Some(huge_blob.clone())).await,
        ContentPreviewOutcome::Error { status_code: 413, .. }
    ));

    // 3. resolve_local_asset_path_for_access rejects symlink escape in BOTH materialize=false and true
    let home = tempdir().unwrap();
    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    assert!(resolve_local_asset_path_for_access(&state, &ast, "escape_link.txt", false)
        .await
        .is_err());
    assert!(resolve_local_asset_path_for_access(&state, &ast, "escape_link.txt", true)
        .await
        .is_err());
    assert!(resolve_local_asset_path_for_access(&state, &ast, "ok.txt", false)
        .await
        .unwrap()
        .is_some());
    assert!(resolve_local_asset_path_for_access(&state, &ast, "missing.txt", false)
        .await
        .unwrap()
        .is_none());

    // 4. resolve_asset_content_response returns 413 on oversized data:// and dataset://crystallized/ artifacts
    let huge_sha = blake3::hash(&huge_bytes).to_hex().to_string();
    let managed_path = store.managed_blob_path(&huge_sha);
    fs::create_dir_all(managed_path.parent().unwrap()).unwrap();
    fs::write(&managed_path, &huge_bytes).unwrap();
    let mut data_ast = sample_asset("local_fs", "", "", "", serde_json::json!({}));
    data_ast.id = "ast_huge_data".into();
    data_ast.uri = "data://shared/test/huge".into();
    data_ast.kind = "structured_dataset".into();
    data_ast.storage_mode = "managed".into();
    data_ast.local_blob_sha256 = huge_sha.clone();
    data_ast.provenance = serde_json::json!({
        "versions": [{
            "publication_id": "pub_huge_data_1",
            "version": "v1",
            "kind": "structured_dataset",
            "hlc_sort": "0000000000001-0000-rep_test",
            "local_blob_sha256": huge_sha,
            "blake3": huge_sha,
        }]
    });
    let resp_data = resolve_asset_content_response(&state, &data_ast, None, true).await;
    assert_eq!(resp_data.status(), StatusCode::PAYLOAD_TOO_LARGE);

    fs::write(
        home.path().join("config.toml"),
        format!(
            "[mounts.m_fs]\nbackend = \"fs\"\n\n[data_plane]\nmode = \"opendal\"\nmount_name = \"m_fs\"\nroot = {:?}\n",
            tmp.path().to_string_lossy()
        ),
    )
    .unwrap();
    let mut cryst_ast = sample_asset(
        "m_fs",
        "fs://huge_managed.bin",
        "huge_managed.bin",
        "etag_huge",
        serde_json::json!({}),
    );
    cryst_ast.id = "ast_huge_cryst".into();
    cryst_ast.uri = "dataset://crystallized/huge_ds".into();
    cryst_ast.kind = "parquet_dataset".into();
    let resp_cryst = resolve_asset_content_response(&state, &cryst_ast, None, true).await;
    assert_eq!(resp_cryst.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // 5. HTTP workstream_manage rejects path traversal in slug, add_ref ref_name, and compact ref_name
    let app = build_router(state, false);
    for body in [
        serde_json::json!({"action": "create", "slug": "../evil", "title": "x"}),
        serde_json::json!({"action": "create", "slug": "good-ws", "title": "Good"}),
        serde_json::json!({"action": "add_ref", "slug": "good-ws", "ref_name": "../bad.md", "ref_content": "x"}),
        serde_json::json!({"action": "compact", "slug": "good-ws", "ref_name": "a/b.md"}),
    ] {
        let expect_ok = body["slug"] == "good-ws" && body["action"] == "create";
        let req = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/workstreams/manage")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(
            resp.status(),
            if expect_ok { StatusCode::OK } else { StatusCode::BAD_REQUEST }
        );
    }
}
