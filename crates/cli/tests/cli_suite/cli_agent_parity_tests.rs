use kernel_cli::{
    run_cli, AssetAction, Cli, Commands, DreamAction, MemoryAction, WsAction,
};
use kernel_uds::UdsClient;
use serde_json::json;
use std::fs;
use std::process::{Command, Stdio};
use std::time::Duration;
use crate::cli_harness::{cli_bin, short_tempdir};

#[tokio::test]
async fn cli_first_full_agent_parity_and_cwd_stop_hook_clear() {
    let home = short_tempdir();
    let work = short_tempdir();
    let home_path = home.path().to_path_buf();

    // 1. Offline error branches for daemon-only Asset & Dream subcommands
    for cmd in [
        Commands::Asset {
            action: AssetAction::Register {
                source_url: "file:///tmp/x.csv".into(),
                uri: None,
                title: None,
                description: None,
                virtual_path: None,
                when_to_use: None,
                link_memories: vec![],
                inline_bundle: false,
                scope: None,
                json_stdin: false,
            },
        },
        Commands::Dream {
            action: DreamAction::ReadTranscript {
                session_id: "s1".into(),
                from_turn: 0,
                limit: 10,
            },
        },
    ] {
        assert!(run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: cmd,
        })
        .await
        .is_err());
    }

    // 2. Boot a real live daemon over UDS
    let mut daemon_child = Command::new(cli_bin())
        .args(["--home", home.path().to_str().unwrap(), "daemon", "--http-port", "0"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let client = UdsClient::new(home.path());
    for _ in 0..400 {
        if client.healthz().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(client.healthz().await);

    // Prepare local files for zero-copy --file / --body-file / --state-file / --details-file
    let body_file = work.path().join("mem_body.md");
    fs::write(&body_file, "# CLI First Rule\nAlways prefer --file for large docs.").unwrap();
    let state_file = work.path().join("ws_state.md");
    fs::write(&state_file, "# Goal\nCLI-first parity\n# Status\nIn progress.").unwrap();
    let ref_file = work.path().join("report.md");
    fs::write(&ref_file, "# Full Report\nZero-copy attached from disk.").unwrap();
    let details_file = work.path().join("details.md");
    fs::write(&details_file, "Detailed notes from file.").unwrap();
    let csv_file = work.path().join("events.csv");
    fs::write(&csv_file, "service,p99_ms\nSVC.1001,100.5\n").unwrap();

    // 3. Memory commands: upsert (--body-file + all metadata) -> get -> feedback -> 404 error
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Memory {
                action: MemoryAction::Upsert(Box::new(kernel_cli::MemoryUpsertArgs {
                    key: "cli.first-rule".into(),
                    title: Some("CLI First Rule".into()),
                    description: Some("CLI-first memory test".into()),
                    body: None,
                    body_file: Some(body_file.clone()),
                    scope_id: Some("personal".into()),
                    layer: Some("procedural".into()),
                    status: Some("active".into()),
                    freshness: Some("workflow".into()),
                    init: Some(true),
                    pattern_key: Some("cli.first".into()),
                    tags: vec!["cli".into()],
                    aliases: vec!["cli-first".into()],
                    related_files: vec!["crates/cli/src/agent_cmds.rs".into()],
                    related_symbols: vec!["call_daemon_json".into()],
                    parents: vec![],
                    load_next: vec![],
                    related: vec![],
                    promote_learnings: vec!["lrn_cli_demo".into()],
                    expected_revision: None,
                    json_stdin: false,
                })),
            },
        })
        .await
        .unwrap(),
        0
    );
    // Child memory attached via --parent + --load-next + --related + conceptual freshness, plus `chaosfold memory orphans`
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: Some("agy-cli-first-test".into()),
            command: Commands::Memory {
                action: MemoryAction::Upsert(Box::new(kernel_cli::MemoryUpsertArgs {
                    key: "cli.child-conceptual".into(),
                    title: Some("CLI Child Conceptual".into()),
                    description: Some("Conceptual model attached to cli.first-rule".into()),
                    body: Some("Conceptual mental model for recall test.".into()),
                    body_file: None,
                    scope_id: Some("personal".into()),
                    layer: Some("detailed".into()),
                    status: Some("active".into()),
                    freshness: Some("conceptual".into()),
                    init: Some(false),
                    pattern_key: None,
                    tags: vec![],
                    aliases: vec![],
                    related_files: vec![],
                    related_symbols: vec![],
                    parents: vec!["cli.first-rule".into()],
                    load_next: vec!["cli.leaf-target".into()],
                    related: vec!["cli.first-rule".into()],
                    promote_learnings: vec![],
                    expected_revision: None,
                    json_stdin: false,
                })),
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Memory {
                action: MemoryAction::Orphans { scope: None },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Memory {
                action: MemoryAction::Orphans {
                    scope: Some("all".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    // Offline `chaosfold locate` hitting conceptual memory records recalled_conceptual_keys on session
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: Some("agy-cli-first-test".into()),
            command: Commands::Locate {
                query: Some("Conceptual mental model".into()),
                file: None,
                symbol: None,
                pattern_key: None,
                asset_uri: None,
                scopes: vec!["memories".into()],
                project_scope: Some("all".into()),
                from: None,
                to: None,
                tz_offset: None,
                limit: 5,
                full: false,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Memory {
                action: MemoryAction::Get {
                    id_or_key: "cli.first-rule".into(),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert!(run_cli(Cli {
        home: Some(home_path.clone()),
        space: None,
            session_id: None,
        command: Commands::Memory {
            action: MemoryAction::Get {
                id_or_key: "missing.key.xyz".into(),
            },
        },
    })
    .await
    .is_err());

    let (_, nav_v) = client
        .request(http::Method::POST, "/api/v1/memories/navigate", Some(json!({})), None, None)
        .await
        .unwrap();
    let trace_id = nav_v["trace_id"].as_str().unwrap().to_string();
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Memory {
                action: MemoryAction::Feedback {
                    trace_id,
                    outcome: "helpful".into(),
                    notes: Some("CLI feedback worked".into()),
                    keys: vec!["cli.test.key".into()],
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // 4. Workstream commands (all 10 actions) + Stop-hook clearing verification (auto-detected host session or X-Kernel-Cwd fallback)
    let cur_dir = std::env::current_dir().unwrap().to_string_lossy().to_string();
    let hook_sid = kernel_cli::agent_cmds::resolve_cli_session_id(None)
        .unwrap_or_else(|| "agy-cli-first-test".into());
    let _ = client
        .request(
            http::Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": "antigravity",
                "event": "post_tool_use",
                "session_id": hook_sid,
                "cwd": cur_dir,
                "touched_target": "crates/cli/src/lib.rs",
                "is_read_only": false
            })),
            None,
            None,
        )
        .await
        .unwrap();

    for ws_act in [
        WsAction::Create(Box::new(kernel_cli::WsCreateArgs {
            slug: "cli-first-ws".into(),
            title: Some("CLI First WS".into()),
            goal: Some("Verify full CLI-first workflow".into()),
            state: None,
            state_file: Some(state_file.clone()),
            status: None,
            stage: Some("Discovery".into()),
            parent: None,
            parent_todo: None,
            depends_on: vec![],
            add_cautions: vec!["Check baseline first".into()],
            add_assets: vec![],
            pin: true,
            scope: Some("personal".into()),
            json_stdin: false,
        })),
        WsAction::Unpin {
            slug: Some("cli-first-ws".into()),
        },
        WsAction::Pin {
            slug: Some("cli-first-ws".into()),
        },
        WsAction::Update(Box::new(kernel_cli::WsUpdateArgs {
            slug: Some("cli-first-ws".into()),
            title: None,
            goal: None,
            state: None,
            state_file: None,
            status: None,
            stage: Some("Implementation".into()),
            pin: false,
            unpin: true,
            parent: None,
            parent_todo: None,
            depends_on: vec![],
            add_depends_on: vec![],
            remove_depends_on: vec![],
            cancel_open_todos: false,
            complete_open_todos: false,
            add_cautions: vec![],
            remove_cautions: vec![],
            add_assets: vec![],
            remove_assets: vec![],
            decisions: vec![],
            blockers: vec![],
            next_steps: vec![],
            open_questions: vec![],
            touched_files: vec![],
            expected_revision: None,
            json_stdin: false,
        })),
        WsAction::Status {
            slug: None,
            scope: Some("all".into()),
            cwd: Some(cur_dir.clone()),
            full: false,
        },
        WsAction::Status {
            slug: None,
            scope: Some("all".into()),
            cwd: Some(cur_dir.clone()),
            full: true,
        },
        WsAction::Get {
            slug: Some("cli-first-ws".into()),
            scope: Some("all".into()),
        },
        WsAction::Dag {
            slug: Some("cli-first-ws".into()),
            scope: Some("all".into()),
        },
        WsAction::Swimlane {
            slug: Some("cli-first-ws".into()),
            scope: Some("all".into()),
        },
        WsAction::List {
            status: Some("active".into()),
            scope: Some("all".into()),
        },
        WsAction::Bind {
            slug: "cli-first-ws".into(),
        },
        WsAction::Update(Box::new(kernel_cli::WsUpdateArgs {
            slug: Some("cli-first-ws".into()),
            title: None,
            goal: None,
            state: None,
            state_file: None,
            status: Some("done".into()),
            stage: None,
            pin: false,
            unpin: false,
            parent: None,
            parent_todo: None,
            depends_on: vec![],
            add_depends_on: vec![],
            remove_depends_on: vec![],
            cancel_open_todos: true,
            complete_open_todos: false,
            add_cautions: vec![],
            remove_cautions: vec![],
            add_assets: vec![],
            remove_assets: vec![],
            decisions: vec![],
            blockers: vec![],
            next_steps: vec![],
            open_questions: vec![],
            touched_files: vec![],
            expected_revision: None,
            json_stdin: false,
        })),
        WsAction::Update(Box::new(kernel_cli::WsUpdateArgs {
            slug: Some("cli-first-ws".into()),
            title: None,
            goal: None,
            state: None,
            state_file: None,
            status: Some("done".into()),
            stage: None,
            pin: false,
            unpin: false,
            parent: None,
            parent_todo: None,
            depends_on: vec![],
            add_depends_on: vec![],
            remove_depends_on: vec![],
            cancel_open_todos: false,
            complete_open_todos: true,
            add_cautions: vec![],
            remove_cautions: vec![],
            add_assets: vec![],
            remove_assets: vec![],
            decisions: vec![],
            blockers: vec![],
            next_steps: vec![],
            open_questions: vec![],
            touched_files: vec![],
            expected_revision: None,
            json_stdin: false,
        })),
        WsAction::Bind {
            slug: "cli-first-ws".into(),
        },
        WsAction::Update(Box::new(kernel_cli::WsUpdateArgs {
            slug: Some("cli-first-ws".into()),
            title: None,
            goal: None,
            state: Some("# Updated\nCleared Stop hook via X-Kernel-Cwd.".into()),
            state_file: None,
            status: Some("active".into()),
            stage: Some("Verification".into()),
            pin: true,
            unpin: false,
            parent: None,
            parent_todo: None,
            depends_on: vec![],
            add_depends_on: vec![],
            remove_depends_on: vec![],
            cancel_open_todos: false,
            complete_open_todos: false,
            add_cautions: vec!["Keep coverage 100%".into()],
            remove_cautions: vec!["Check baseline".into()],
            add_assets: vec![],
            remove_assets: vec!["asset://nonexistent/noop".into()],
            decisions: vec!["Adopt CLI-first".into()],
            blockers: vec![],
            next_steps: vec!["Ship release".into()],
            open_questions: vec![],
            touched_files: vec!["crates/cli/src/agent_cmds.rs".into()],
            expected_revision: None,
            json_stdin: false,
        })),
        WsAction::AddRef {
            slug: "cli-first-ws".into(),
            ref_name: "report.md".into(),
            description: Some("Disk report".into()),
            content: None,
            file: Some(ref_file.clone()),
        },
        WsAction::SearchRefs {
            slug: Some("cli-first-ws".into()),
            query: Some("report".into()),
        },
        WsAction::GetRef {
            ref_name: "report.md".into(),
            slug: Some("cli-first-ws".into()),
        },
        WsAction::Compact {
            slug: Some("cli-first-ws".into()),
        },
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home_path.clone()),
                space: None,
            session_id: None,
                command: Commands::Ws { action: ws_act },
            })
            .await
            .unwrap(),
            0
        );
    }

    // Stop hook for `hook_sid` MUST now have 0 touched_count!
    let (_, stop_v) = client
        .request(
            http::Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": "antigravity",
                "event": "stop",
                "session_id": hook_sid,
                "cwd": cur_dir
            })),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(stop_v["touched_count"], 0);
    assert!(stop_v["reminder"].is_null());

    crate::cli_agent_parity_entities::run_agent_parity_entities(&home, &home_path, &client, &details_file, &csv_file, &mut daemon_child).await;
}
