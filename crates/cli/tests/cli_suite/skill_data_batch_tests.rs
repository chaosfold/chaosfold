use kernel_cli::{
    run_cli, Cli, Commands,
};
use kernel_uds::UdsClient;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;
use crate::cli_harness::{cli_bin, short_tempdir};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_skill_and_data_commands_roundtrip() {
    let (_, utf8_in, b64_none) = kernel_cli::read_data_put_input(
        false,
        None,
        &mut std::io::Cursor::new(b"{\"svc\":\"api\"}\n"),
    )
    .unwrap();
    assert_eq!(utf8_in.as_deref(), Some("{\"svc\":\"api\"}\n"));
    assert!(b64_none.is_none());

    let (_, txt_none, b64_in) = kernel_cli::read_data_put_input(
        false,
        Some(PathBuf::from("-")),
        &mut std::io::Cursor::new(&[0xff, 0x00, 0xfe]),
    )
    .unwrap();
    assert!(txt_none.is_none());
    assert!(b64_in.is_some());

    let home = tempfile::tempdir().unwrap();
    let home_path = home.path().to_path_buf();

    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let h_srv = home_path.clone();
    let srv = tokio::spawn(async move {
        let _ = kernel_daemon::run_daemon_with_shutdown(&h_srv, Some(0), None, async move {
            let _ = rx.await;
        })
        .await;
    });
    let uds = UdsClient::new(&home_path);
    for _ in 0..240 {
        if uds.healthz().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(uds.healthz().await);

    // 1. Bind a workstream for this session
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: Some("ses-cli-sd".into()),
            command: Commands::Ws {
                action: kernel_cli::WsAction::Create(Box::new(kernel_cli::WsCreateArgs {
                    slug: "cli-metrics".into(),
                    title: Some("CLI Metrics".into()),
                    goal: Some("Test skill & data CLI".into()),
                    state: None,
                    state_file: None,
                    status: None,
                    parent: None,
                    parent_todo: None,
                    depends_on: vec![],
                    add_cautions: vec![],
                    add_assets: vec![],
                    pin: false,
                    scope: None,
                    json_stdin: false,
                })),
            },
        })
        .await
        .unwrap(),
        0
    );

    // 2. `chaosfold skill save | ls | inspect | use (--path-only & subpath) | push`
    let sk_dir = home.path().join("cli-skill");
    fs::create_dir_all(sk_dir.join("scripts")).unwrap();
    fs::write(
        sk_dir.join("SKILL.md"),
        "---\nname: CLI Skill\ndescription: Portable skill via CLI\n---\n# CLI Skill\n",
    )
    .unwrap();
    fs::write(sk_dir.join("scripts/run.sh"), "#!/usr/bin/env bash\necho hi\n").unwrap();

    for cmd in [
        Commands::Skill {
            action: kernel_cli::SkillAction::Save {
                path: sk_dir.clone(),
                slug: Some("cli-skill".into()),
                uri: None,
                title: None,
                description: None,
                when_to_use: None,
                link_memories: vec![],
                detach_host: true,
                scope: None,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Ls {
                query: None,
                scope: Some("all".into()),
                limit: 50,
                include_inactive: false,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Inspect {
                target: "cli-skill".into(),
                file: None,
                scope: None,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Use {
                target: "cli-skill".into(),
                subpath: None,
                path_only: false,
                scope: None,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Use {
                target: "cli-skill".into(),
                subpath: None,
                path_only: true,
                scope: None,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Use {
                target: "cli-skill".into(),
                subpath: Some("scripts/run.sh".into()),
                path_only: true,
                scope: None,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Push {
                target: "cli-skill".into(),
                path: None,
                scope: None,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Push {
                target: "cli-skill".into(),
                path: Some(sk_dir.clone()),
                scope: None,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Disable {
                target: "cli-skill".into(),
                reason: Some("paused".into()),
                scope: None,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Ls {
                query: None,
                scope: Some("all".into()),
                limit: 50,
                include_inactive: true,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Deprecate {
                target: "cli-skill".into(),
                reason: Some("replaced by v2".into()),
                replaced_by: Some("skill://workspace/cli-skill-v2".into()),
                scope: None,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Enable {
                target: "cli-skill".into(),
                scope: None,
            },
        },
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home_path.clone()),
                space: None,
                session_id: Some("ses-cli-sd".into()),
                command: cmd,
            })
            .await
            .unwrap(),
            0
        );
    }

    // 3. `chaosfold data put (--file & --sql) | ls | stat | head | get (--materialize-path) | diff`
    let csv1 = home.path().join("d1.csv");
    let csv2 = home.path().join("d2.csv");
    fs::write(&csv1, "svc,score\nAPI,1.2\nAUTH,1.8\n").unwrap();
    fs::write(&csv2, "svc,score\nAPI,2.1\nAUTH,1.8\nEDGE,2.4\n").unwrap();

    for cmd in [
        Commands::Data {
            action: kernel_cli::DataAction::Put {
                target: "@ws/scores".into(),
                file: Some(csv1),
                sql: None,
                format: None,
                pk: vec![],
                title: Some("Scores".into()),
                description: Some("Benchmark scores".into()),
                note: Some("v1".into()),
                derived_from: vec![],
                clear_derived_from: false,
                workstream: None,
                encrypt: false,
                expected_revision: None,
                expected_version: None,
                resolve_conflicts: vec![],
                scope: None,
                role: Some("deliverable".into()),
            },
        },
        Commands::Data {
            action: kernel_cli::DataAction::Put {
                target: "@ws/scores".into(),
                file: Some(csv2),
                sql: None,
                format: None,
                pk: vec![],
                title: None,
                description: None,
                note: Some("v2".into()),
                derived_from: vec![],
                clear_derived_from: false,
                workstream: None,
                encrypt: false,
                expected_revision: None,
                expected_version: None,
                resolve_conflicts: vec![],
                scope: None,
                role: None,
            },
        },
        Commands::Data {
            action: kernel_cli::DataAction::Put {
                target: "@ws/top_scores".into(),
                file: None,
                sql: Some("SELECT * FROM ws_cli_metrics_scores WHERE score > 2.0".into()),
                format: None,
                pk: vec![],
                title: None,
                description: None,
                note: None,
                derived_from: vec!["data://ws/cli-metrics/scores@v2".into()],
                clear_derived_from: false,
                workstream: None,
                encrypt: false,
                expected_revision: None,
                expected_version: None,
                resolve_conflicts: vec![],
                scope: None,
                role: Some("intermediate".into()),
            },
        },
        Commands::Data {
            action: kernel_cli::DataAction::Ls {
                target: None,
                workstream: None,
                scope: None,
            },
        },
        Commands::Data {
            action: kernel_cli::DataAction::Stat {
                target: "@ws/scores".into(),
                workstream: None,
            },
        },
        Commands::Data {
            action: kernel_cli::DataAction::Head {
                target: "@ws/scores".into(),
                version: Some("v1".into()),
                limit: 10,
                workstream: None,
            },
        },
        Commands::Data {
            action: kernel_cli::DataAction::Get {
                target: "@ws/scores".into(),
                version: None,
                materialize_path: false,
                workstream: None,
            },
        },
        Commands::Data {
            action: kernel_cli::DataAction::Get {
                target: "@ws/scores".into(),
                version: Some("v2".into()),
                materialize_path: true,
                workstream: None,
            },
        },
        Commands::Data {
            action: kernel_cli::DataAction::Diff {
                left: "@ws/scores".into(),
                right: None,
                on: vec!["svc".into()],
                workstream: None,
            },
        },
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home_path.clone()),
                space: None,
                session_id: Some("ses-cli-sd".into()),
                command: cmd,
            })
            .await
            .unwrap(),
            0
        );
    }

    let batch_a = home.path().join("batch_a.csv");
    let batch_b = home.path().join("batch_b.csv");
    fs::write(&batch_a, "k,v\nA,10\nB,20\n").unwrap();
    fs::write(&batch_b, "k,v\nA,10\nB,20\n").unwrap();
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: Some("ses-cli-sd".into()),
            command: Commands::Data {
                action: kernel_cli::DataAction::PutBatch {
                    manifest: None,
                    items: vec![
                        format!("@ws/batch_a={}", batch_a.display()),
                        format!("@ws/batch_b={}", batch_b.display()),
                    ],
                    workstream: None,
                    scope: None,
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // `data resolve` dispatches cleanly over UDS and rejects when no conflicts exist
    assert!(run_cli(Cli {
        home: Some(home_path.clone()),
        space: None,
        session_id: Some("ses-cli-sd".into()),
        command: Commands::Data {
            action: kernel_cli::DataAction::Resolve {
                target: "@ws/scores".into(),
                keep: "head".into(),
                expected_revision: "dummy_rev".into(),
                resolve_conflicts: vec![],
                note: Some("cli resolve check".into()),
                workstream: None,
            },
        },
    })
    .await
    .is_err());

    // 4. `chaosfold view schema | scaffold | check | put | ls | get | disable | enable | deprecate`
    let view_spec_path = home.path().join("scores_view.json");
    std::fs::write(
        &view_spec_path,
        serde_json::to_string_pretty(&serde_json::json!({
            "schema_v": 1,
            "title": "Scores Monitor",
            "inputs": { "s": "data://ws/cli-metrics/scores" },
            "queries": {
                "main": {
                    "sql": "SELECT svc, score FROM s",
                    "base_coverage": { "input": "s" },
                    "assertions": [
                        { "id": "non_empty", "severity": "error", "rule": { "type": "min_rows", "value": 1 } }
                    ]
                }
            },
            "blocks": [
                { "id": "b1", "type": "assertion_banner", "query": "main" },
                { "id": "b2", "type": "data_table", "query": "main", "row_key": "svc",
                  "columns": [{ "key": "svc", "label": "Svc" }, { "key": "score", "label": "Score", "format": "number:2" }] }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    for vcmd in [
        Commands::View {
            action: kernel_cli::ViewAction::Schema { example: true },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Scaffold {
                targets: vec!["@ws/scores".into()],
                mount: Some("ws".into()),
                category: Some("Engineering/Scores".into()),
                title: Some("Scaffolded Scores".into()),
                description: Some("Auto-generated draft".into()),
                workstream: None,
                scope: None,
            },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Check {
                target: Some("@ws/scores_view".into()),
                file: Some(view_spec_path.clone()),
                workstream: None,
                scope: None,
            },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Put {
                target: "@ws/scores_view".into(),
                file: Some(view_spec_path.clone()),
                title: Some("Scores Live View".into()),
                description: Some("Guarded scores table".into()),
                category: Some("Engineering/Scores".into()),
                mount: Some("ws".into()),
                workstream: None,
                scope: None,
            },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Classify {
                target: Some("@ws/scores_view".into()),
                category: Some("Engineering/Benchmarks".into()),
                plan_stdin: false,
                rename_from: None,
                rename_to: None,
                workstream: None,
            },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Check {
                target: Some("@ws/scores_view".into()),
                file: None,
                workstream: None,
                scope: None,
            },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Ls {
                target: Some("@ws".into()),
                mount: Some("ws".into()),
                workstream: None,
                scope: None,
                include_inactive: false,
            },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Get {
                target: "@ws/scores_view".into(),
                workstream: None,
            },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Disable {
                target: "@ws/scores_view".into(),
                reason: Some("pause".into()),
                workstream: None,
            },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Enable {
                target: "@ws/scores_view".into(),
                reason: Some("resume".into()),
                workstream: None,
            },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Deprecate {
                target: "@ws/scores_view".into(),
                reason: Some("done".into()),
                replaced_by: None,
                workstream: None,
            },
        },
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home_path.clone()),
                space: None,
                session_id: Some("ses-cli-sd".into()),
                command: vcmd,
            })
            .await
            .unwrap(),
            0
        );
    }

    // Exercise `chaosfold data put` stdin pipe (both UTF-8 JSONL and binary Parquet via subprocess)
    let pipe_out = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!(
            "printf '{{\"svc\":\"api\",\"score\":3.1}}\\n' | '{}' --home '{}' --session-id ses-cli-sd data put @ws/piped --format jsonl",
            cli_bin(),
            home_path.display()
        ))
        .output()
        .unwrap();
    assert!(
        pipe_out.status.success(),
        "stdin put failed: {}",
        String::from_utf8_lossy(&pipe_out.stderr)
    );

    let mat_out = std::process::Command::new(cli_bin())
        .args([
            "--home",
            home_path.to_str().unwrap(),
            "--session-id",
            "ses-cli-sd",
            "data",
            "get",
            "@ws/piped",
            "--materialize-path",
        ])
        .output()
        .unwrap();
    assert!(mat_out.status.success());
    let pq_path = String::from_utf8_lossy(&mat_out.stdout).trim().to_string();

    let bin_pipe = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!(
            "cat '{}' | '{}' --home '{}' --session-id ses-cli-sd data put @ws/piped_bin",
            pq_path,
            cli_bin(),
            home_path.display()
        ))
        .output()
        .unwrap();
    assert!(
        bin_pipe.status.success(),
        "binary stdin put failed: {}",
        String::from_utf8_lossy(&bin_pipe.stderr)
    );

    // Wave 1A CLI CAS flags: stale --expected-revision fails cleanly; matching --expected-version succeeds!
    let stale_cas = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!(
            "printf '{{\"svc\":\"api\",\"score\":4.0}}\\n' | '{}' --home '{}' --session-id ses-cli-sd data put @ws/piped --format jsonl --expected-revision stale_rev_000",
            cli_bin(),
            home_path.display()
        ))
        .output()
        .unwrap();
    assert!(
        !stale_cas.status.success(),
        "stale --expected-revision MUST exit nonzero"
    );
    let ok_cas = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!(
            "printf '{{\"svc\":\"api\",\"score\":4.5}}\\n' | '{}' --home '{}' --session-id ses-cli-sd data put @ws/piped --format jsonl --expected-version v1",
            cli_bin(),
            home_path.display()
        ))
        .output()
        .unwrap();
    assert!(
        ok_cas.status.success(),
        "matching --expected-version v1 failed: {}",
        String::from_utf8_lossy(&ok_cas.stderr)
    );
    let ok_cas_json: serde_json::Value = serde_json::from_slice(&ok_cas.stdout).unwrap();
    assert_eq!(ok_cas_json["version"], "v2");
    assert!(ok_cas_json["revision"].as_str().is_some_and(|s| !s.is_empty()));

    let _ = tx.send(());
    let _ = srv.await;

    // Offline `chaosfold asset tree` filters out skills when `!include_skills && kind.is_none()`
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path),
            space: None,
            session_id: None,
            command: Commands::Asset {
                action: kernel_cli::AssetAction::Tree {
                    query: None,
                    kind: None,
                    include_skills: false,
                    include_inactive: true,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
}

#[test]
fn build_data_put_batch_items_covers_manifest_items_and_errors() {
    use kernel_cli::build_data_put_batch_items;
    use std::io::Cursor;

    let tmp = short_tempdir();
    let csv_rel = tmp.path().join("rel.csv");
    let csv_abs = tmp.path().join("abs.csv");
    fs::write(&csv_rel, "k,v\nA,1\n").unwrap();
    fs::write(&csv_abs, "k,v\nB,2\n").unwrap();

    // 1. File manifest as JSON array with relative `file` and absolute `path`
    let m_arr = tmp.path().join("manifest_arr.json");
    fs::write(
        &m_arr,
        serde_json::to_string(&serde_json::json!([
            { "target": "@ws/rel", "file": "rel.csv", "pk": ["k"] },
            { "target": "@ws/abs", "path": csv_abs.to_string_lossy() }
        ]))
        .unwrap(),
    )
    .unwrap();
    let mut empty_in = Cursor::new(Vec::<u8>::new());
    let items = build_data_put_batch_items(Some(m_arr), &[], &mut empty_in).unwrap();
    assert_eq!(items.len(), 2);
    assert!(items[0]["path"].as_str().unwrap().ends_with("rel.csv"));
    assert!(items[1]["path"].as_str().unwrap().ends_with("abs.csv"));

    // 2. Stdin manifest (`-`) as `{ "items": [...] }` combined with `--item`
    let obj_manifest = serde_json::to_string(&serde_json::json!({
        "items": [{ "target": "@ws/inline", "content": "k,v\nC,3\n", "format": "csv" }]
    }))
    .unwrap();
    let mut stdin_cur = Cursor::new(obj_manifest.into_bytes());
    let items2 = build_data_put_batch_items(
        Some(PathBuf::from("-")),
        &[format!("@ws/cli_arg={}", csv_rel.display())],
        &mut stdin_cur,
    )
    .unwrap();
    assert_eq!(items2.len(), 2);
    assert_eq!(items2[0]["target"], "@ws/inline");
    assert_eq!(items2[1]["target"], "@ws/cli_arg");

    // 3. Error branches: bad root type, outer batch preconditions (P1-11), non-object item, malformed --item, empty batch
    let mut bad_root = Cursor::new(br#"{"not_items":1}"#.to_vec());
    assert!(build_data_put_batch_items(Some(PathBuf::from("-")), &[], &mut bad_root).is_err());
    for outer_json in [
        r#"{"expected_revision":"r1","items":[{"target":"@ws/x","content":"a\n1\n"}]}"#,
        r#"{"expected_revision":"","items":[{"target":"@ws/x","content":"a\n1\n"}]}"#,
        r#"{"expected_version":"v1","items":[{"target":"@ws/x","content":"a\n1\n"}]}"#,
        r#"{"expected_version":"","items":[{"target":"@ws/x","content":"a\n1\n"}]}"#,
        r#"{"resolve_conflicts":["all"],"items":[{"target":"@ws/x","content":"a\n1\n"}]}"#,
    ] {
        let mut cur = Cursor::new(outer_json.as_bytes().to_vec());
        let err = build_data_put_batch_items(Some(PathBuf::from("-")), &[], &mut cur).unwrap_err();
        assert!(err.to_string().contains("items[]"), "err={err}");
    }
    let mut null_precond = Cursor::new(
        br#"{"expected_version":null,"expected_revision":null,"items":[{"target":"@ws/x","content":"a\n1\n"}]}"#
            .to_vec(),
    );
    assert_eq!(
        build_data_put_batch_items(Some(PathBuf::from("-")), &[], &mut null_precond)
            .unwrap()
            .len(),
        1
    );
    let mut bad_elem = Cursor::new(br#"[123]"#.to_vec());
    assert!(build_data_put_batch_items(Some(PathBuf::from("-")), &[], &mut bad_elem).is_err());
    let mut c3 = Cursor::new(Vec::<u8>::new());
    assert!(build_data_put_batch_items(None, &["missing_equals".into()], &mut c3).is_err());
    assert!(build_data_put_batch_items(None, &["=path.csv".into()], &mut c3).is_err());
    assert!(build_data_put_batch_items(None, &["@ws/x=".into()], &mut c3).is_err());
    assert!(build_data_put_batch_items(None, &[], &mut c3).is_err());

    // 4. `build_view_classify_body` covers plan_stdin (object, array, invalid), rename_category, single target, and error guards
    use kernel_cli::build_view_classify_body;
    let mut p_arr = Cursor::new(br#"[{"target":"@ws/a","category":"Eng/Bench"}]"#.to_vec());
    let b_arr = build_view_classify_body(None, None, true, None, None, Some("ws-1".into()), &mut p_arr).unwrap();
    assert_eq!(b_arr["action"], "classify");
    assert_eq!(b_arr["workstream"], "ws-1");
    assert_eq!(b_arr["items"][0]["target"], "@ws/a");

    let mut p_obj = Cursor::new(br#"{"rename_category":{"from":"Old","to":"New"}}"#.to_vec());
    let b_obj = build_view_classify_body(None, None, true, None, None, None, &mut p_obj).unwrap();
    assert_eq!(b_obj["rename_category"]["to"], "New");

    let mut p_bad = Cursor::new(br#"123"#.to_vec());
    assert!(build_view_classify_body(None, None, true, None, None, None, &mut p_bad).is_err());

    let mut empty_in2 = Cursor::new(Vec::<u8>::new());
    let b_ren = build_view_classify_body(None, None, false, Some("A".into()), Some("B".into()), None, &mut empty_in2).unwrap();
    assert_eq!(b_ren["rename_category"]["from"], "A");
    assert!(build_view_classify_body(None, None, false, Some("A".into()), None, None, &mut empty_in2).is_err());

    let b_single = build_view_classify_body(Some("@ws/v".into()), Some("Ops/Alerts".into()), false, None, None, None, &mut empty_in2).unwrap();
    assert_eq!(b_single["target"], "@ws/v");
    assert_eq!(b_single["category"], "Ops/Alerts");
    let b_ws_only = build_view_classify_body(Some("@shared/p/cockpit".into()), None, false, None, None, Some("ws-1".into()), &mut empty_in2).unwrap();
    assert_eq!(b_ws_only["target"], "@shared/p/cockpit");
    assert_eq!(b_ws_only["workstream"], "ws-1");
    assert!(build_view_classify_body(Some("@shared/p/cockpit".into()), None, false, None, None, None, &mut empty_in2).is_err());
    assert!(build_view_classify_body(None, None, false, None, None, None, &mut empty_in2).is_err());

    // 5. Wave 2A: Permanent clap-parse contract for dataset & crystallized conflict recovery hints (`P2-A`)
    use clap::Parser;
    for argv in [
        vec![
            "chaosfold", "query", "materialize", "SELECT 1 AS k",
            "--slug", "assert_rollup", "--expected-revision", "rev_123", "--resolve-conflicts", "all",
        ],
        vec![
            "chaosfold", "data", "put", "data://shared/demo-lab/metrics",
            "--file", "merged.parquet", "--expected-revision", "rev_123", "--resolve-conflicts", "all",
        ],
        vec![
            "chaosfold", "data", "resolve", "dataset://crystallized/assert_rollup",
            "--keep", "head", "--expected-revision", "rev_123",
        ],
    ] {
        Cli::try_parse_from(&argv)
            .unwrap_or_else(|e| panic!("recovery hint command {:?} failed clap parse: {e}", argv));
    }
}
