use axum::routing::any;
use axum::Router;
use kernel_core::config::{Config, CredentialsFile, MountConfig, MountCredentials};
use kernel_core::url_parser::parse_external_url;
use kernel_daemon::external_assets::{
    inspect_asset_health, list_asset_objects,
    probe_external_asset, probe_external_asset_with_creds, probe_prefix_bounded,
    read_asset_content_preview, validate_relative_subpath,
    ContentPreviewOutcome,
};
use std::fs;
use tempfile::tempdir;
use tokio::net::TcpListener;
use crate::external_assets_cov::*;

#[tokio::test]
async fn deep_local_probes_creds_file_object_listing_previews_and_health() {
    let _guard = crate::CLOUD_ENV_LOCK.lock().await;
    let _cleanup = ClearCloudEnvsOnDrop;
    clear_cloud_envs();

    let dir = tempdir().unwrap();

    // Deep local file probes: small CSV, large CSV (>64KiB est rows), TSV, JSONL, JSON (object, array, other, >256KiB), Markdown, parquet, duckdb, sqlite, pdf
    let small_csv = dir.path().join("small.csv");
    fs::write(&small_csv, "service,p99_ms\nSVC01,120\nSVC02,145\n").unwrap();
    let p_csv = probe_external_asset(&Config::default(), &small_csv.to_string_lossy())
        .await
        .unwrap();
    assert_eq!(p_csv.schema["format"], "csv");
    assert_eq!(p_csv.schema["columns"], serde_json::json!(["service", "p99_ms"]));
    assert_eq!(p_csv.schema["estimated_rows"], 2);

    let big_csv = dir.path().join("big.csv");
    let mut big_body = String::from("a,b\n");
    for i in 0..5000 {
        big_body.push_str(&format!("{},value_{:05}\n", i, i));
    }
    fs::write(&big_csv, big_body).unwrap();
    let p_big = probe_external_asset(&Config::default(), &big_csv.to_string_lossy())
        .await
        .unwrap();
    assert!(p_big.schema["estimated_rows"].as_u64().unwrap() > 1000);

    let tsv = dir.path().join("data.tsv");
    fs::write(&tsv, "k\tv\n1\t2\n").unwrap();
    let p_tsv = probe_external_asset(&Config::default(), &tsv.to_string_lossy())
        .await
        .unwrap();
    assert_eq!(p_tsv.schema["format"], "tsv");
    assert_eq!(p_tsv.schema["delimiter"], "\t");

    let jsonl = dir.path().join("events.jsonl");
    fs::write(&jsonl, "{\"a\":1,\"b\":2}\n42\n{\"b\":3,\"c\":4}\n").unwrap();
    let p_jsonl = probe_external_asset(&Config::default(), &jsonl.to_string_lossy())
        .await
        .unwrap();
    assert_eq!(p_jsonl.schema["format"], "jsonl");
    assert_eq!(p_jsonl.schema["keys"], serde_json::json!(["a", "b", "c"]));

    let json_obj = dir.path().join("obj.json");
    fs::write(&json_obj, r#"{"p99_ms":42.1,"err_rate":0.01}"#).unwrap();
    let p_jobj = probe_external_asset(&Config::default(), &json_obj.to_string_lossy())
        .await
        .unwrap();
    assert_eq!(p_jobj.schema["root_type"], "object");

    let json_arr = dir.path().join("arr.json");
    fs::write(&json_arr, r#"[{"id":1,"name":"x"}]"#).unwrap();
    let p_jarr = probe_external_asset(&Config::default(), &json_arr.to_string_lossy())
        .await
        .unwrap();
    assert_eq!(p_jarr.schema["root_type"], "array");
    assert_eq!(p_jarr.schema["array_len"], 1);

    let json_prim = dir.path().join("prim.json");
    fs::write(&json_prim, "42").unwrap();
    let p_jprim = probe_external_asset(&Config::default(), &json_prim.to_string_lossy())
        .await
        .unwrap();
    assert_eq!(p_jprim.schema["root_type"], "other");

    let json_huge = dir.path().join("huge.json");
    fs::write(&json_huge, " ".repeat(270_000)).unwrap();
    let p_jhuge = probe_external_asset(&Config::default(), &json_huge.to_string_lossy())
        .await
        .unwrap();
    assert_eq!(p_jhuge.schema["oversized_for_inline_parse"], true);

    let md = dir.path().join("report.md");
    fs::write(&md, "# Latency Report\n\n## Summary\n### Details\nBody\n").unwrap();
    let p_md = probe_external_asset(&Config::default(), &md.to_string_lossy())
        .await
        .unwrap();
    assert_eq!(p_md.schema["detected_title"], "Latency Report");
    assert_eq!(p_md.schema["headings"].as_array().unwrap().len(), 3);

    for (fname, expected_fmt) in [
        ("events.parquet", "parquet"),
        ("lake.duckdb", "duckdb"),
        ("meta.sqlite", "sqlite"),
        ("filing.pdf", "pdf"),
    ] {
        let fp = dir.path().join(fname);
        fs::write(&fp, b"DATA").unwrap();
        let pr = probe_external_asset(&Config::default(), &fp.to_string_lossy())
            .await
            .unwrap();
        assert_eq!(pr.schema["format"], expected_fmt);
    }

    // Partitioned directory probe (Hive key=val + subdirs + ext counts)
    let part_dir = dir.path().join("dataset_dir");
    let sub_part = part_dir.join("date=2026-01").join("region=us-east");
    fs::create_dir_all(&sub_part).unwrap();
    fs::write(sub_part.join("001.parquet"), b"PAR1").unwrap();
    fs::write(part_dir.join("notes.csv"), "a,b\n1,2\n").unwrap();
    fs::write(part_dir.join("alpha.csv"), "a,b\n3,4\n").unwrap();
    let p_dir = probe_external_asset(&Config::default(), &part_dir.to_string_lossy())
        .await
        .unwrap();
    assert_eq!(p_dir.kind, "parquet_dataset");
    assert_eq!(
        p_dir.schema["partition_keys"],
        serde_json::json!(["date", "region"])
    );
    assert_eq!(p_dir.schema["top_subdirs"], serde_json::json!(["date=2026-01"]));

    // validate_relative_subpath
    assert_eq!(validate_relative_subpath("").unwrap(), "");
    assert_eq!(validate_relative_subpath("/a/./b\\c").unwrap(), "a/b/c");
    assert!(validate_relative_subpath("../escape").is_err());

    // Local list_asset_objects (file, dir root, subdir, cap, missing dir/subpath, traversal)
    let file_ast = sample_asset(
        "local_fs",
        &format!("file://{}", small_csv.display()),
        &small_csv.to_string_lossy(),
        &p_csv.etag,
        serde_json::json!({ "source_replica_id": "rep_local", "source_device_label": "mac1" }),
    );
    let f_objs = list_asset_objects(&Config::default(), &CredentialsFile::default(), &file_ast, None, 10)
        .await
        .unwrap();
    assert_eq!(f_objs.len(), 1);
    assert_eq!(f_objs[0].path, "small.csv");

    let dir_ast = sample_asset(
        "local_fs",
        &format!("file://{}", part_dir.display()),
        &part_dir.to_string_lossy(),
        &p_dir.etag,
        serde_json::json!({}),
    );
    let d_objs_cap = list_asset_objects(&Config::default(), &CredentialsFile::default(), &dir_ast, None, 1)
        .await
        .unwrap();
    assert_eq!(d_objs_cap.len(), 1);
    let d_objs = list_asset_objects(&Config::default(), &CredentialsFile::default(), &dir_ast, None, 10)
        .await
        .unwrap();
    assert_eq!(d_objs.len(), 3);
    assert!(d_objs[0].is_dir);
    assert_eq!(d_objs[1].path, "alpha.csv");
    assert_eq!(d_objs[2].path, "notes.csv");
    let sub_objs = list_asset_objects(
        &Config::default(),
        &CredentialsFile::default(),
        &dir_ast,
        Some("date=2026-01"),
        10,
    )
    .await
    .unwrap();
    assert_eq!(sub_objs.len(), 1);
    assert!(sub_objs[0].is_dir);
    assert!(list_asset_objects(
        &Config::default(),
        &CredentialsFile::default(),
        &dir_ast,
        Some("no_such_sub"),
        10
    )
    .await
    .is_err());
    assert!(list_asset_objects(
        &Config::default(),
        &CredentialsFile::default(),
        &dir_ast,
        Some("../bad"),
        10
    )
    .await
    .is_err());

    let missing_local_ast = sample_asset(
        "local_fs",
        "file:///no/such/cf/path",
        "/no/such/cf/path",
        "e0",
        serde_json::json!({ "source_replica_id": "rep_other", "source_device_label": "mac2" }),
    );
    assert!(list_asset_objects(
        &Config::default(),
        &CredentialsFile::default(),
        &missing_local_ast,
        None,
        10
    )
    .await
    .is_err());

    // Empty source_url & HTTP -> empty list_asset_objects
    let empty_ast = sample_asset("tables_db", "", "t1", "", serde_json::json!({}));
    assert!(list_asset_objects(&Config::default(), &CredentialsFile::default(), &empty_ast, None, 10)
        .await
        .unwrap()
        .is_empty());
    let http_ast = sample_asset("http", "https://example.com/a.csv", "", "", serde_json::json!({}));
    assert!(list_asset_objects(&Config::default(), &CredentialsFile::default(), &http_ast, None, 10)
        .await
        .unwrap()
        .is_empty());

    // read_asset_content_preview: traversal, managed blob (ok + missing), local file, local dir (no subpath -> 400, subpath ok, subpath missing -> 404), HTTP (501), empty source (501)
    assert!(matches!(
        read_asset_content_preview(&Config::default(), &CredentialsFile::default(), &file_ast, Some("../x"), None).await,
        ContentPreviewOutcome::Error { status_code: 400, .. }
    ));
    assert!(matches!(
        read_asset_content_preview(&Config::default(), &CredentialsFile::default(), &file_ast, None, Some(small_csv.clone())).await,
        ContentPreviewOutcome::Bytes { .. }
    ));
    let mut mime_ast = file_ast.clone();
    mime_ast.mime_type = "text/plain".into();
    assert!(matches!(
        read_asset_content_preview(&Config::default(), &CredentialsFile::default(), &mime_ast, None, Some(small_csv.clone())).await,
        ContentPreviewOutcome::Bytes { ref mime_type, .. } if mime_type == "text/plain"
    ));
    assert!(matches!(
        read_asset_content_preview(&Config::default(), &CredentialsFile::default(), &file_ast, None, Some(dir.path().join("missing.bin"))).await,
        ContentPreviewOutcome::Error { status_code: 404, .. }
    ));
    assert!(matches!(
        read_asset_content_preview(&Config::default(), &CredentialsFile::default(), &dir_ast, None, None).await,
        ContentPreviewOutcome::Error { status_code: 400, .. }
    ));
    assert!(matches!(
        read_asset_content_preview(&Config::default(), &CredentialsFile::default(), &dir_ast, Some("notes.csv"), None).await,
        ContentPreviewOutcome::Bytes { .. }
    ));
    assert!(matches!(
        read_asset_content_preview(&Config::default(), &CredentialsFile::default(), &dir_ast, Some("nope.csv"), None).await,
        ContentPreviewOutcome::Error { status_code: 404, .. }
    ));
    assert!(matches!(
        read_asset_content_preview(&Config::default(), &CredentialsFile::default(), &mime_ast, None, None).await,
        ContentPreviewOutcome::Bytes { ref mime_type, .. } if mime_type == "text/plain"
    ));
    assert!(matches!(
        read_asset_content_preview(&Config::default(), &CredentialsFile::default(), &http_ast, None, None).await,
        ContentPreviewOutcome::Error { status_code: 501, .. }
    ));
    assert!(matches!(
        read_asset_content_preview(&Config::default(), &CredentialsFile::default(), &empty_ast, None, None).await,
        ContentPreviewOutcome::Error { status_code: 501, .. }
    ));

    // inspect_asset_health: ready (file & dir), modified, other_device (with label & fallback), missing, ready fallback
    assert_eq!(
        inspect_asset_health(&Config::default(), &CredentialsFile::default(), "rep_local", &file_ast).status,
        "ready"
    );
    assert_eq!(
        inspect_asset_health(&Config::default(), &CredentialsFile::default(), "rep_local", &dir_ast).status,
        "ready"
    );
    let mut stale_ast = file_ast.clone();
    stale_ast.etag = "mtime:0:size:0".into();
    assert_eq!(
        inspect_asset_health(&Config::default(), &CredentialsFile::default(), "rep_local", &stale_ast).status,
        "modified"
    );
    assert_eq!(
        inspect_asset_health(&Config::default(), &CredentialsFile::default(), "rep_local", &missing_local_ast).status,
        "other_device"
    );
    let missing_no_label = sample_asset(
        "local_fs",
        "file:///no/such/cf/path2",
        "/no/such/cf/path2",
        "e0",
        serde_json::json!({ "source_replica_id": "rep_other" }),
    );
    assert_eq!(
        inspect_asset_health(&Config::default(), &CredentialsFile::default(), "rep_local", &missing_no_label).status,
        "other_device"
    );
    let missing_same_dev = sample_asset(
        "local_fs",
        "file:///no/such/cf/path3",
        "/no/such/cf/path3",
        "e0",
        serde_json::json!({ "source_replica_id": "rep_local" }),
    );
    assert_eq!(
        inspect_asset_health(&Config::default(), &CredentialsFile::default(), "rep_local", &missing_same_dev).status,
        "missing"
    );
    assert_eq!(
        inspect_asset_health(&Config::default(), &CredentialsFile::default(), "rep_local", &http_ast).status,
        "ready"
    );

    // Mock cloud server with credentials.toml (zero env vars!) covering S3 creds, list_asset_objects, read_asset_content_preview, inspect_asset_health
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mock_srv = tokio::spawn(async move {
        let router = Router::new().fallback(any(mock_cloud_objects_and_preview));
        let _ = axum::serve(listener, router).await;
    });
    let ep = format!("http://{}", addr);

    let mut creds = CredentialsFile::default();
    creds.mounts.insert(
        "mock-s3".into(),
        MountCredentials {
            access_key_id: "cred-ak".into(),
            secret_access_key: "cred-sk".into(),
            region: "us-east-1".into(),
            endpoint: ep.clone(),
        },
    );
    creds.mounts.insert(
        "mock-r2".into(),
        MountCredentials {
            access_key_id: "r2-id".into(),
            secret_access_key: "r2-key".into(),
            region: "auto".into(),
            endpoint: ep.clone(),
        },
    );

    let mut cfg = Config::default();
    let s3_prefix_ast = sample_asset("s3:mock-s3", "s3://mock-s3/metrics/", "metrics/", "e1", serde_json::json!({}));
    let s3_file_ast = sample_asset("s3:mock-s3", "s3://mock-s3/metrics/sample.csv", "metrics/sample.csv", "e1", serde_json::json!({}));
    let s3_huge_ast = sample_asset("s3:mock-s3", "s3://mock-s3/metrics/huge.parquet", "metrics/huge.parquet", "e1", serde_json::json!({}));
    let s3_missing_ast = sample_asset("s3:mock-s3", "s3://mock-s3/metrics/missing.csv", "metrics/missing.csv", "e1", serde_json::json!({}));
    let s3_badread_ast = sample_asset("s3:mock-s3", "s3://mock-s3/metrics/bad_read.csv", "metrics/bad_read.csv", "e1", serde_json::json!({}));

    // CredentialsFile powers S3 probe & health check without env vars
    let s3_probe = probe_external_asset_with_creds(&cfg, &creds, "s3://mock-s3/metrics/sample.csv")
        .await
        .unwrap();
    assert_eq!(s3_probe.status, "ok");

    assert_eq!(
        inspect_asset_health(&cfg, &creds, "rep_local", &s3_prefix_ast).status,
        "cloud_ready"
    );
    assert_eq!(
        inspect_asset_health(&cfg, &CredentialsFile::default(), "rep_local", &s3_prefix_ast).status,
        "credentials_required"
    );

    // list_asset_objects on cloud prefix (root, bounded cap=1 break, sub_prefix on trailing slash & non-slash, missing creds error)
    let cloud_objs = list_asset_objects(&cfg, &creds, &s3_prefix_ast, None, 20)
        .await
        .unwrap();
    assert!(cloud_objs.iter().any(|o| o.path == "sample.csv"));
    let cloud_objs_capped = list_asset_objects(&cfg, &creds, &s3_prefix_ast, None, 1)
        .await
        .unwrap();
    assert_eq!(cloud_objs_capped.len(), 1);
    let parsed_s3_prefix = parse_external_url("s3://mock-s3/metrics/").unwrap();
    let op_s3 = match kernel_remote::build_cloud_operator(&cfg, &creds, &parsed_s3_prefix).unwrap()
    {
        kernel_remote::CloudOperatorResult::Ready { op, .. } => op,
        _ => panic!("expected ready read-only cloud operator"),
    };
    let bounded_probe = probe_prefix_bounded(&op_s3, &parsed_s3_prefix, "s3:mock-s3".into(), 1)
        .await
        .unwrap();
    assert_eq!(bounded_probe.object_count, 1);
    assert_eq!(bounded_probe.schema["probe_truncated"], true);
    let cloud_sub_prefix = list_asset_objects(&cfg, &creds, &s3_prefix_ast, Some("date=2026-01"), 20)
        .await
        .unwrap();
    assert!(!cloud_sub_prefix.is_empty());
    let cloud_sub = list_asset_objects(&cfg, &creds, &s3_file_ast, Some("nested"), 20)
        .await
        .unwrap();
    assert!(!cloud_sub.is_empty());
    assert!(list_asset_objects(&cfg, &CredentialsFile::default(), &s3_prefix_ast, None, 20)
        .await
        .is_err());

    // read_asset_content_preview on cloud objects: ok single, ok no-Content-Type fallback, ok prefix+subpath, ...
    let s3_no_ct_ast = sample_asset("s3:mock-s3", "s3://mock-s3/metrics/no_ct.csv", "metrics/no_ct.csv", "e1", serde_json::json!({}));
    assert!(matches!(
        read_asset_content_preview(&cfg, &creds, &s3_no_ct_ast, None, None).await,
        ContentPreviewOutcome::Bytes { ref mime_type, .. } if mime_type == "text/csv"
    ));
    assert!(matches!(
        read_asset_content_preview(&cfg, &creds, &s3_file_ast, None, None).await,
        ContentPreviewOutcome::Bytes { ref bytes, .. } if bytes == b"col1,col2\n1"
    ));
    // Cached cloud preview populates L3 bounded disk LRU cache and hits on subsequent read
    let cache_dir = tempdir().unwrap();
    let cache_store = kernel_store::Store::open(cache_dir.path()).unwrap();
    let cache_mgr = kernel_daemon::hydrated_cache::HydratedCacheManager::new();
    assert!(matches!(
        kernel_daemon::external_assets::read_asset_content_preview_with_cache(
            &cfg,
            &creds,
            &s3_file_ast,
            None,
            None,
            Some((&cache_store, &cache_mgr)),
        )
        .await,
        ContentPreviewOutcome::Bytes { ref bytes, .. } if bytes == b"col1,col2\n1"
    ));
    assert_eq!(cache_mgr.status(&cache_store, 1024 * 1024).unwrap().entry_count, 1);
    assert!(matches!(
        kernel_daemon::external_assets::read_asset_content_preview_with_cache(
            &cfg,
            &creds,
            &s3_file_ast,
            None,
            None,
            Some((&cache_store, &cache_mgr)),
        )
        .await,
        ContentPreviewOutcome::Bytes { ref bytes, .. } if bytes == b"col1,col2\n1"
    ));
    assert!(matches!(
        read_asset_content_preview(&cfg, &creds, &s3_prefix_ast, Some("sample.csv"), None).await,
        ContentPreviewOutcome::Bytes { .. }
    ));
    assert!(matches!(
        read_asset_content_preview(&cfg, &creds, &s3_file_ast, Some("child.csv"), None).await,
        ContentPreviewOutcome::Bytes { .. }
    ));
    assert!(matches!(
        read_asset_content_preview(&cfg, &creds, &s3_prefix_ast, None, None).await,
        ContentPreviewOutcome::Error { status_code: 400, .. }
    ));
    assert!(matches!(
        read_asset_content_preview(&cfg, &creds, &s3_huge_ast, None, None).await,
        ContentPreviewOutcome::Error { status_code: 413, .. }
    ));
    assert!(matches!(
        read_asset_content_preview(&cfg, &creds, &s3_missing_ast, None, None).await,
        ContentPreviewOutcome::Error { status_code: 404, .. }
    ));
    assert!(matches!(
        read_asset_content_preview(&cfg, &creds, &s3_badread_ast, None, None).await,
        ContentPreviewOutcome::Error { status_code: 502, .. }
    ));
    assert!(matches!(
        read_asset_content_preview(&cfg, &CredentialsFile::default(), &s3_file_ast, None, None).await,
        ContentPreviewOutcome::Error { status_code: 403, .. }
    ));

    // Bucket-first mount routing: `s3://` URLs match configured `s3`/`r2` mounts automatically,
    // while non-cloud mount backends (`fs`) fall through cleanly.
    let mut cross_cfg = Config::default();
    cross_cfg.mounts.insert(
        "mock-r2".into(),
        MountConfig {
            backend: "r2".into(),
            bucket: "bkt-on-r2".into(),
            region: "auto".into(),
            endpoint: ep.clone(),
            ..MountConfig::default()
        },
    );
    cross_cfg.mounts.insert(
        "mock-s3".into(),
        MountConfig {
            backend: "s3".into(),
            bucket: "bkt-on-s3".into(),
            region: "us-east-1".into(),
            endpoint: ep.clone(),
            ..MountConfig::default()
        },
    );
    cross_cfg.mounts.insert(
        "non-cloud-mount".into(),
        MountConfig {
            backend: "fs".into(),
            bucket: "bkt-fs-ignored".into(),
            ..MountConfig::default()
        },
    );

    let r2_probe = probe_external_asset_with_creds(
        &cross_cfg,
        &creds,
        "s3://bkt-on-r2/metrics/sample.csv",
    )
    .await
    .unwrap();
    assert_eq!(r2_probe.status, "ok");
    assert_eq!(r2_probe.mount_name, "mock-r2");
    let s3_over_r2_ast = sample_asset(
        "s3:bkt-on-r2",
        "s3://bkt-on-r2/metrics/",
        "metrics/",
        "e1",
        serde_json::json!({}),
    );
    let s3_r2_health = inspect_asset_health(&cross_cfg, &creds, "rep_local", &s3_over_r2_ast);
    assert_eq!(s3_r2_health.status, "cloud_ready");
    assert!(s3_r2_health.detail.contains("S3 bucket 'bkt-on-r2'"));

    let ignored_fs_ast = sample_asset(
        "s3:bkt-fs-ignored",
        "s3://bkt-fs-ignored/ops/",
        "ops/",
        "e1",
        serde_json::json!({}),
    );
    assert_eq!(
        inspect_asset_health(&cross_cfg, &CredentialsFile::default(), "rep_local", &ignored_fs_ast).status,
        "credentials_required"
    );

    // Virtual-host-style S3 with a dotted bucket name triggers Operator::new ConfigInvalid Err arm in read_asset_content_preview and inspect_asset_health
    cfg.mounts.insert(
        "bad-s3".into(),
        MountConfig {
            backend: "s3".into(),
            bucket: "bad.dot.bucket".into(),
            region: "us-east-1".into(),
            endpoint: ep.clone(),
            virtual_host_style: true,
            ..MountConfig::default()
        },
    );
    let mut bad_creds = creds.clone();
    bad_creds.mounts.insert(
        "bad-s3".into(),
        MountCredentials {
            access_key_id: "ak".into(),
            secret_access_key: "sk".into(),
            region: "us-east-1".into(),
            endpoint: ep.clone(),
        },
    );
    let bad_s3_ast = sample_asset(
        "s3:bad.dot.bucket",
        "s3://bad.dot.bucket/metrics/sample.csv",
        "metrics/sample.csv",
        "e1",
        serde_json::json!({}),
    );
    assert!(matches!(
        read_asset_content_preview(&cfg, &bad_creds, &bad_s3_ast, None, None).await,
        ContentPreviewOutcome::Error { status_code: 500, .. }
    ));
    assert_eq!(
        inspect_asset_health(&cfg, &bad_creds, "rep_local", &bad_s3_ast).status,
        "credentials_required"
    );

    // Live local skill directory previews SKILL.md directly when subpath is omitted
    let live_skill_dir = dir.path().join("live-skill-preview");
    fs::create_dir_all(&live_skill_dir).unwrap();
    fs::write(live_skill_dir.join("SKILL.md"), "# Live Dir Skill\n").unwrap();
    let mut live_dir_skill_ast = sample_asset(
        "local_fs",
        &live_skill_dir.to_string_lossy(),
        &live_skill_dir.to_string_lossy(),
        "",
        serde_json::json!({}),
    );
    live_dir_skill_ast.kind = "skill".into();
    live_dir_skill_ast.mime_type = "text/markdown".into();
    match read_asset_content_preview(&cfg, &creds, &live_dir_skill_ast, None, None).await {
        ContentPreviewOutcome::Bytes { bytes, mime_type, .. } => {
            assert_eq!(mime_type, "text/markdown");
            assert!(String::from_utf8_lossy(&bytes).contains("Live Dir Skill"));
        }
        other => panic!("expected live dir SKILL.md bytes, got {:?}", other),
    }

    // Portable inline skill Markdown & multi-file bundle fallback when local_fs path does not exist on disk
    let mut inline_skill_ast = sample_asset(
        "local_fs",
        "./skills/portable-skill/SKILL.md",
        "./skills/portable-skill/SKILL.md",
        "",
        serde_json::json!({ "legacy_source": "archive-v0" }),
    );
    inline_skill_ast.schema = serde_json::json!({
        "format": "skill_bundle",
        "files": { "SKILL.md": "# Portable Skill\nSynced inline across Linux & macOS." }
    });
    let h_single = inspect_asset_health(&cfg, &creds, "rep_local", &inline_skill_ast);
    assert_eq!(h_single.status, "ready");
    assert!(h_single.detail.contains("1 file)"));
    match read_asset_content_preview(&cfg, &creds, &inline_skill_ast, None, None).await {
        ContentPreviewOutcome::Bytes { bytes, mime_type, .. } => {
            assert_eq!(mime_type, "text/markdown");
            assert!(String::from_utf8_lossy(&bytes).contains("Portable Skill"));
        }
        other => panic!("expected inline markdown bytes, got {:?}", other),
    }
    assert!(matches!(
        read_asset_content_preview(&cfg, &creds, &inline_skill_ast, Some("sub.md"), None).await,
        ContentPreviewOutcome::Error { status_code: 404, .. }
    ));

    // Single-file local SKILL.md that exists on disk uses direct file stat in list_asset_objects
    let local_skill_md = dir.path().join("SKILL.md");
    fs::write(&local_skill_md, "# Single\n").unwrap();
    let mut local_single_skill_ast = sample_asset(
        "local_fs",
        &local_skill_md.to_string_lossy(),
        &local_skill_md.to_string_lossy(),
        "",
        serde_json::json!({}),
    );
    local_single_skill_ast.kind = "skill".into();
    local_single_skill_ast.schema = serde_json::json!({
        "format": "skill_bundle",
        "files": { "SKILL.md": "# Single\n" }
    });
    let single_objs = list_asset_objects(&cfg, &creds, &local_single_skill_ast, None, 10)
        .await
        .unwrap();
    assert_eq!(single_objs.len(), 1);
    assert_eq!(single_objs[0].path, "SKILL.md");

    // Multi-file inline skill bundle virtual object listing & subpath preview
    inline_skill_ast.schema = serde_json::json!({
        "format": "skill_bundle",
        "files": {
            "SKILL.md": "# Portable Skill\n",
            "scripts/a.sh": "echo a\n",
            "scripts/b.py": "print('b')\n",
            "scripts/sub/nested.py": "pass\n",
            "references/ref.md": "## Ref\n"
        }
    });
    let h_multi = inspect_asset_health(&cfg, &creds, "rep_local", &inline_skill_ast);
    assert_eq!(h_multi.status, "ready");
    assert!(h_multi.detail.contains("5 files)"));

    let root_objs = list_asset_objects(&cfg, &creds, &inline_skill_ast, None, 10)
        .await
        .unwrap();
    assert_eq!(root_objs.len(), 3); // references/ (dir), scripts/ (dir), SKILL.md (file)
    assert!(root_objs[0].is_dir);
    let capped_objs = list_asset_objects(&cfg, &creds, &inline_skill_ast, None, 1)
        .await
        .unwrap();
    assert_eq!(capped_objs.len(), 1);
    let script_objs = list_asset_objects(&cfg, &creds, &inline_skill_ast, Some("scripts"), 10)
        .await
        .unwrap();
    assert_eq!(script_objs.len(), 3); // scripts/sub (dir), scripts/a.sh, scripts/b.py
    assert!(script_objs[0].is_dir);
    assert_eq!(script_objs[0].path, "scripts/sub");
    assert!(list_asset_objects(&cfg, &creds, &inline_skill_ast, Some("missing"), 10)
        .await
        .is_err());

    match read_asset_content_preview(
        &cfg,
        &creds,
        &inline_skill_ast,
        Some("scripts/a.sh"),
        None,
    )
    .await
    {
        ContentPreviewOutcome::Bytes { bytes, mime_type, .. } => {
            assert_eq!(mime_type, "text/x-shellscript");
            assert_eq!(bytes, b"echo a\n");
        }
        other => panic!("expected inline script bytes, got {:?}", other),
    }

    // Control Plane inline skill (`mount_name == "control_plane"`) serves SKILL.md, subpaths, and virtual objects without 501
    let mut cp_skill_ast = sample_asset(
        "control_plane",
        "./skills/quality-audit",
        "./skills/quality-audit",
        "",
        serde_json::json!({}),
    );
    cp_skill_ast.kind = "skill".into();
    cp_skill_ast.schema = inline_skill_ast.schema.clone();
    let cp_objs = list_asset_objects(&cfg, &creds, &cp_skill_ast, None, 10)
        .await
        .unwrap();
    assert_eq!(cp_objs.len(), 3);
    match read_asset_content_preview(&cfg, &creds, &cp_skill_ast, None, None).await {
        ContentPreviewOutcome::Bytes { bytes, mime_type, .. } => {
            assert_eq!(mime_type, "text/markdown");
            assert!(String::from_utf8_lossy(&bytes).contains("Portable Skill"));
        }
        other => panic!("expected control_plane SKILL.md bytes, got {:?}", other),
    }
    match read_asset_content_preview(&cfg, &creds, &cp_skill_ast, Some("scripts/b.py"), None).await
    {
        ContentPreviewOutcome::Bytes { bytes, mime_type, .. } => {
            assert_eq!(mime_type, "text/x-python");
            assert_eq!(bytes, b"print('b')\n");
        }
        other => panic!("expected control_plane script bytes, got {:?}", other),
    }
    assert!(matches!(
        read_asset_content_preview(&cfg, &creds, &cp_skill_ast, Some("missing.py"), None).await,
        ContentPreviewOutcome::Error { status_code: 404, .. }
    ));

    clear_cloud_envs();
    mock_srv.abort();
}
