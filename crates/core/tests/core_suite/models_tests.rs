use chrono::{DateTime, Duration, Utc};
use kernel_core::models::*;
use serde_json::Value;

#[test]
fn edge_kind_and_set_field_roundtrips() {
    let edges = [
        (EdgeKind::LoadNext, "load_next"),
        (EdgeKind::Related, "related"),
        (EdgeKind::Supersedes, "supersedes"),
        (EdgeKind::Abstracts, "abstracts"),
        (EdgeKind::SubsumedBy, "subsumed_by"),
        (EdgeKind::GovernsAsset, "governs_asset"),
        (EdgeKind::RoutesSkill, "routes_skill"),
    ];
    for (k, s) in edges {
        assert_eq!(k.as_str(), s);
        assert_eq!(EdgeKind::parse(s), Some(k));
    }
    assert_eq!(EdgeKind::parse("unknown_edge"), None);

    let fields = [
        (MemorySetField::Tags, "tags"),
        (MemorySetField::Aliases, "aliases"),
        (MemorySetField::RelatedFiles, "related_files"),
        (MemorySetField::RelatedSymbols, "related_symbols"),
        (MemorySetField::SourceLearningIds, "source_learning_ids"),
        (MemorySetField::RecentConfirmationIds, "recent_confirmation_ids"),
        (MemorySetField::WhenCues, "when_cues"),
    ];
    for (f, s) in fields {
        assert_eq!(f.as_str(), s);
        assert_eq!(MemorySetField::parse(s), Some(f));
    }
    assert_eq!(MemorySetField::parse("unknown_field"), None);
}

#[test]
fn assesses_freshness_across_all_profiles_and_utilities() {
    let now = Utc::now();
    let two_hours_ago = (now - Duration::hours(2)).to_rfc3339();
    let two_days_ago = (now - Duration::hours(48)).to_rfc3339();
    let ten_days_ago = (now - Duration::days(10)).to_rfc3339();

    let conceptual = assess_freshness("conceptual", &ten_days_ago, now);
    assert_eq!(conceptual.freshness, "contextual");
    assert_eq!(conceptual.use_posture, "normal");

    let code_fresh = assess_freshness("code-env", &two_hours_ago, now);
    assert_eq!(code_fresh.freshness, "fresh");
    assert_eq!(code_fresh.use_posture, "normal");

    let code_stale = assess_freshness("code-env", &two_days_ago, now);
    assert_eq!(code_stale.freshness, "stale");
    assert_eq!(code_stale.use_posture, "skeptical");

    let code_invalid = assess_freshness("code-env", "not-rfc3339", now);
    assert_eq!(code_invalid.freshness, "stale");
    assert!(code_invalid.age_hours.is_none());

    let wf_fresh = assess_freshness("workflow", &two_days_ago, now);
    assert_eq!(wf_fresh.freshness, "fresh");
    assert_eq!(wf_fresh.use_posture, "normal");

    let wf_stale = assess_freshness("other", &ten_days_ago, now);
    assert_eq!(wf_stale.freshness, "stale");
    assert_eq!(wf_stale.use_posture, "skeptical");

    let rev1 = compute_revision(&["a", "b"]);
    let rev2 = compute_revision(&["a", "c"]);
    assert_eq!(rev1.len(), 16);
    assert_ne!(rev1, rev2);

    let ts = now_utc_rfc3339();
    assert!(DateTime::parse_from_rfc3339(&ts).is_ok());

    let u1 = new_ulid();
    let u2 = new_ulid();
    assert_ne!(u1, u2);

    let long_caution = format!("- {}", "x".repeat(200));
    let norm_cautions = normalize_workstream_cautions(vec![
        "   ".into(),
        "-   ".into(),
        "• First rule".into(),
        "first RULE".into(),
        "* Second rule".into(),
        "Third rule".into(),
        "Fourth rule".into(),
        "Fifth rule".into(),
        long_caution,
    ]);
    assert_eq!(norm_cautions.len(), MAX_WORKSTREAM_CAUTIONS);
    assert_eq!(norm_cautions[0], "Second rule");
    assert_eq!(norm_cautions[4].chars().count(), MAX_WORKSTREAM_CAUTION_CHARS);
    assert_eq!(
        normalize_workstream_cautions(vec!["Single caution".into()]),
        vec!["Single caution"]
    );

    let legacy_ws: Workstream = serde_json::from_str(
        r#"{"id":"w1","scope_id":"s","slug":"sl","title":"T","status":"active","goal":"","current_state":"","repo_refs":[],"canvas_layout":{},"revision":"r","created_at":"t","updated_at":"t"}"#,
    )
    .unwrap();
    assert!(legacy_ws.cautions.is_empty());
}

#[test]
fn normalizes_asset_descriptor_granularity_and_catalog_status() {
    let col_auto = AssetDescriptor::default().normalized("parquet_dataset", 1, "");
    assert_eq!(col_auto.granularity, "collection");
    assert_eq!(col_auto.catalog_status, "auto_indexed");

    let multi_obj = AssetDescriptor::default().normalized("raw_blob", 5, "");
    assert_eq!(multi_obj.granularity, "collection");
    assert_eq!(multi_obj.catalog_status, "auto_indexed");

    let art_auto = AssetDescriptor::default().normalized("raw_blob", 1, "plain note");
    assert_eq!(art_auto.granularity, "artifact");
    assert_eq!(art_auto.catalog_status, "auto_indexed");

    let skill_desc = AssetDescriptor::default().normalized("skill", 1, "Skill docs");
    assert_eq!(skill_desc.granularity, "artifact");
    assert_eq!(skill_desc.catalog_status, "described");

    let explicit = AssetDescriptor {
        granularity: "ARTIFACT".into(),
        catalog_status: "AUTO_INDEXED".into(),
        when_to_use: "Use for 1min telemetry rollups".into(),
        ..Default::default()
    }
    .normalized("parquet_dataset", 10, "");
    assert_eq!(explicit.granularity, "artifact");
    assert_eq!(explicit.catalog_status, "auto_indexed");

    let auto_desc = AssetDescriptor {
        when_to_use: "Use for 1min telemetry rollups".into(),
        virtual_path: " / Analytics // Telemetry / ../ 1min \\ ".into(),
        ..Default::default()
    }
    .normalized("raw_blob", 1, "");
    assert_eq!(auto_desc.catalog_status, "described");
    assert_eq!(auto_desc.virtual_path, "Analytics/Telemetry/1min");
}

#[test]
fn builds_smart_virtual_tree_fallbacks_and_suggestions() {
    assert_eq!(normalize_virtual_path(" / A // . / .. / B \\ C "), "A/B/C");
    assert_eq!(normalize_virtual_path("///"), "");

    let mk_asset = |id: &str,
                    uri: &str,
                    kind: &str,
                    mount: &str,
                    src: &str,
                    prefix: &str,
                    vp: &str,
                    tags: Vec<&str>,
                    entities: Vec<&str>,
                    described: bool| AssetRecord {
        id: id.into(),
        scope_id: "personal".into(),
        uri: uri.into(),
        title: format!("Title {}", id),
        description: String::new(),
        kind: kind.into(),
        storage_mode: "external".into(),
        source_url: src.into(),
        mount_name: mount.into(),
        remote_prefix: prefix.into(),
        local_blob_sha256: String::new(),
        mime_type: String::new(),
        byte_size: 100,
        object_count: 1,
        etag: String::new(),
        schema: Value::Object(Default::default()),
        descriptor: AssetDescriptor {
            catalog_status: if described { "described" } else { "auto_indexed" }.into(),
            entities: entities.into_iter().map(String::from).collect(),
            virtual_path: vp.into(),
            ..Default::default()
        },
        current_version: "v1".into(),
        tags: tags.into_iter().map(String::from).collect(),
        derived_from: Vec::new(),
        provenance: Value::Object(Default::default()),
        verification_status: "verified".into(),
        revision: "r1".into(),
        created_at: String::new(),
        updated_at: String::new(),
    };

    let a_explicit = mk_asset(
        "a1",
        "asset://fs/metrics_a.parquet",
        "parquet_dataset",
        "local_fs",
        "/Users/alice/Downloads/metrics_a.parquet",
        "/Users/alice/Downloads/metrics_a.parquet",
        "Analytics/Series/Core",
        vec![],
        vec![],
        true,
    );
    let a_skill = mk_asset("a2", "skill://workspace/cf", "skill", "local_fs", "", "", "", vec![], vec![], true);
    let a_skill_bare = mk_asset("a3", "skill://", "skill", "local_fs", "", "", "", vec![], vec![], false);
    let a_tbl = mk_asset("a4", "table://local/kpi", "sqlite_table", "tables_db", "", "kpi", "", vec![], vec![], false);
    let a_tag = mk_asset("a5", "asset://fs/x.csv", "raw_blob", "local_fs", "", "", "", vec!["ops"], vec![], false);
    let a_ent = mk_asset("a6", "asset://fs/y.csv", "raw_blob", "local_fs", "", "", "", vec![], vec!["SVC-A"], false);
    let a_s3_tel = mk_asset("a7", "dataset://bkt/telemetry", "parquet_dataset", "s3:bkt", "s3://bkt/telemetry/events/", "telemetry/events/", "", vec![], vec![], false);
    let a_s3_root = mk_asset("a8", "dataset://bkt/root", "external_prefix", "s3:bkt", "s3://bkt/", "", "", vec![], vec![], false);
    let a_s3 = mk_asset("a10", "dataset://s3/raw", "external_prefix", "s3:bkt", "s3://bkt/raw/", "raw/", "", vec![], vec![], false);
    let a_local = mk_asset("a11", "asset://fs/report.pdf", "raw_blob", "local_fs", "file:///Users/alice/Documents/Reports/report.pdf", "/Users/alice/Documents/Reports/report.pdf", "", vec![], vec![], false);
    let a_local_root = mk_asset("a12", "asset://fs/root", "raw_blob", "local_fs", "file:///", "", "", vec![], vec![], false);
    let a_other = mk_asset("a13", "asset://http/doc", "raw_blob", "http", "https://example.com/a.pdf", "", "", vec![], vec![], false);

    assert_eq!(effective_virtual_path(&a_explicit), "Analytics/Series/Core");
    assert_eq!(effective_virtual_path(&a_skill), "Skills/workspace");
    assert_eq!(effective_virtual_path(&a_skill_bare), "Skills");
    assert_eq!(effective_virtual_path(&a_tbl), "Crystallized Tables");
    assert_eq!(effective_virtual_path(&a_tag), "Tagged/ops");
    assert_eq!(effective_virtual_path(&a_ent), "Entities/SVC-A");
    assert_eq!(effective_virtual_path(&a_s3_tel), "Cloud S3/telemetry");
    assert_eq!(effective_virtual_path(&a_s3_root), "Cloud S3");
    assert_eq!(effective_virtual_path(&a_s3), "Cloud S3/raw");
    assert_eq!(effective_virtual_path(&a_local), "Uncategorized/Local/Documents/Reports");
    assert_eq!(effective_virtual_path(&a_local_root), "Uncategorized/Local");
    assert_eq!(effective_virtual_path(&a_other), "Uncategorized");

    let a_explicit_2 = mk_asset(
        "a1b",
        "asset://fs/metrics_b.parquet",
        "parquet_dataset",
        "local_fs",
        "/Users/alice/Downloads/metrics_b.parquet",
        "/Users/alice/Downloads/metrics_b.parquet",
        "Analytics/Series/Core",
        vec![],
        vec![],
        false,
    );
    let all = vec![a_explicit_2, a_explicit, a_skill, a_s3_tel, a_local];
    let (root, folders, unclassified) = build_virtual_tree(&all);
    assert_eq!(root.name, "/");
    assert_eq!(root.asset_count, 5);
    assert_eq!(root.described_count, 2);
    assert_eq!(unclassified, 3);
    assert!(folders.contains(&"Analytics/Series/Core".to_string()));
    assert!(folders.contains(&"Cloud S3/telemetry".to_string()));

    let existing = vec![
        "".to_string(),
        "Uncategorized/Local/tmp".to_string(),
        "Analytics".to_string(),
        "Analytics/Series/Core".to_string(),
        "Analytics/Other".to_string(),
        "Research/Reports".to_string(),
    ];
    assert_eq!(
        suggest_virtual_path(
            "/Users/alice/Downloads/analytics_core_series_2026.parquet",
            "parquet_dataset",
            &[],
            &existing
        ),
        "Analytics/Series/Core"
    );
    assert_eq!(
        suggest_virtual_path(
            "/Users/alice/Desktop/notes/random.csv",
            "raw_blob",
            &["reports".into()],
            &existing
        ),
        "Research/Reports"
    );
    assert_eq!(
        suggest_virtual_path(
            "/Users/alice/Desktop/misc/data.csv",
            "raw_blob",
            &[],
            &existing
        ),
        "Uncategorized/Local/Desktop/misc"
    );

    let mut prov = Value::Null;
    assert!(extract_ws_linked_asset_uris(&prov).is_empty());
    write_ws_linked_assets_provenance(
        &mut prov,
        &[
            "dataset://s3/series".to_string(),
            "  dataset://s3/series  ".to_string(),
            "data://shared/ops/service_metrics".to_string(),
            "  data://shared/ops/service_metrics ".to_string(),
            "asset://local/doc".to_string(),
            "".to_string(),
        ],
    );
    assert_eq!(
        extract_ws_linked_asset_uris(&prov),
        vec![
            "dataset://s3/series".to_string(),
            "data://shared/ops/service_metrics".to_string(),
            "asset://local/doc".to_string()
        ]
    );
    write_ws_linked_assets_provenance(&mut prov, &[]);
    assert!(extract_ws_linked_asset_uris(&prov).is_empty());
    assert!(prov.get("linked_asset_uris").is_none());

    assert!(is_structured_data_uri("data://shared/ops/m"));
    assert!(!is_structured_data_uri("view://shared/ops/m"));
    assert!(is_ws_data_uri("data://ws/demo/m"));
    assert!(!is_ws_data_uri("data://shared/ops/m"));
    assert_eq!(strip_structured_data_scheme("data://shared/ops/m"), Some("shared/ops/m"));
    assert_eq!(strip_structured_data_scheme("view://shared/ops/m"), None);

    let mut pin_prov = Value::Null;
    assert!(!extract_ws_pinned(&pin_prov));
    write_ws_pinned_provenance(&mut pin_prov, true);
    assert!(extract_ws_pinned(&pin_prov));
    write_ws_pinned_provenance(&mut pin_prov, false);
    assert!(!extract_ws_pinned(&pin_prov));
    assert!(pin_prov.get("pinned").is_none());
}
