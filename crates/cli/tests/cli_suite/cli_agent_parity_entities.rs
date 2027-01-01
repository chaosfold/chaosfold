use kernel_cli::{
    run_cli, AssetAction, Cli, Commands, DreamAction, EvalAction, LearningAction, MemoryAction,
    ReflectAction, TimelineAction,
    TodoAction,
};
use kernel_uds::UdsClient;
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use tempfile::TempDir;
use crate::cli_harness::cli_bin;

pub(crate) async fn run_agent_parity_entities(
    home: &TempDir,
    home_path: &std::path::PathBuf,
    client: &UdsClient,
    details_file: &std::path::PathBuf,
    csv_file: &std::path::PathBuf,
    daemon_child: &mut std::process::Child,
) {
    // 5. Todo, Timeline, Learning, Reflection, Eval Get/Update, Asset Register/Describe/Discover/Access/Refresh, Dream Complete/Read/Search
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Todo {
                action: TodoAction::Create {
                    title: "Ship CLI first".into(),
                    description: Some("End-to-end verified".into()),
                    workstream: Some("cli-first-ws".into()),
                    priority: Some(1),
                    status: Some("open".into()),
                    blocker_reason: None,
                    due_at: None,
                    tags: vec!["cli".into()],
                    scope: Some("personal".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    let (_, todos_v) = client
        .request_raw(
            http::Method::POST,
            "/api/v1/todos/manage",
            Some(json!({ "action": "list", "scope": "all" })),
            None,
            None,
        )
        .await
        .unwrap();
    let todo_id = todos_v["todos"][0]["id"].as_str().unwrap().to_string();
    for cmd in [
        Commands::Todo {
            action: TodoAction::List {
                workstream: None,
                status: Some("open".into()),
                scope: Some("all".into()),
            },
        },
        Commands::Todo {
            action: TodoAction::Get {
                id: todo_id.clone(),
            },
        },
        Commands::Todo {
            action: TodoAction::Update {
                id: todo_id.clone(),
                title: None,
                description: None,
                workstream: Some("cli-first-ws".into()),
                clear_workstream: false,
                status: Some("done".into()),
                priority: Some(0),
                blocker_reason: None,
                due_at: None,
                tags: vec!["shipped".into()],
                scope: Some("personal".into()),
                expected_revision: None,
            },
        },
        Commands::Todo {
            action: TodoAction::Update {
                id: todo_id.clone(),
                title: None,
                description: None,
                workstream: None,
                clear_workstream: true,
                status: None,
                priority: None,
                blocker_reason: None,
                due_at: None,
                tags: vec![],
                scope: None,
                expected_revision: None,
            },
        },
        Commands::Todo {
            action: TodoAction::Delete {
                id: todo_id.clone(),
            },
        },
        Commands::Timeline {
            action: TimelineAction::Log {
                summary: "Shipped CLI-first".into(),
                details: None,
                details_file: Some(details_file.clone()),
                kind: "milestone".into(),
                commit_sha: Some("abc1234".into()),
                workstream: Some("cli-first-ws".into()),
                todo_id: Some(todo_id),
                files: vec!["crates/cli/src/agent_cmds.rs".into()],
                scope_id: Some("personal".into()),
                no_workstream: true,
            },
        },
        Commands::Session {
            action: kernel_cli::SessionAction::Ack {
                reason: Some("casual Q&A acknowledged".into()),
            },
        },
        Commands::Session {
            action: kernel_cli::SessionAction::Ack { reason: None },
        },
        Commands::Learning {
            action: LearningAction::Capture {
                summary: "CLI-first eliminates MCP schema cache drift".into(),
                details: None,
                details_file: Some(details_file.clone()),
                learning_type: "best-practice".into(),
                why: Some("Transferable architecture lesson".into()),
                pattern_key: Some("cli.first".into()),
                workstream: Some("cli-first-ws".into()),
                scope_id: Some("personal".into()),
                related_files: vec!["crates/cli/src/agent_cmds.rs".into()],
                suggested_targets: vec!["cli.first-rule".into()],
            },
        },
        Commands::Reflect {
            action: ReflectAction::Scan,
        },
        Commands::Reflect {
            action: ReflectAction::List {
                status: None,
                limit: 20,
            },
        },
        Commands::Eval {
            action: EvalAction::Record {
                case_id: "cli-first-eval".into(),
                question: "How should large docs be attached?".into(),
                answer: "Use --file".into(),
                required_facts: vec!["--file".into()],
                forbidden_facts: vec![],
                source_memory_ids: vec!["cli.first-rule".into()],
                tags: vec!["cli".into()],
                status: Some("active".into()),
                scope: Some("personal".into()),
            },
        },
        Commands::Eval {
            action: EvalAction::Get {
                case_id: "cli-first-eval".into(),
            },
        },
        Commands::Eval {
            action: EvalAction::Update {
                case_id: "cli-first-eval".into(),
                question: None,
                answer: Some("Always prefer --file for large docs.".into()),
                required_facts: vec!["--file".into()],
                forbidden_facts: vec![],
                retire_claims: vec![],
                source_memory_ids: vec!["cli.first-rule".into()],
                clear_source_memories: false,
                tags: vec!["cli".into()],
                clear_tags: false,
                status: Some("active".into()),
                json_stdin: false,
            },
        },
        Commands::Asset {
            action: AssetAction::Register {
                source_url: format!("file://{}", csv_file.display()),
                uri: Some("dataset://cli/events".into()),
                title: Some("CLI Events CSV".into()),
                description: Some("Registered via chaosfold asset register".into()),
                virtual_path: Some("Analytics/Events".into()),
                when_to_use: Some("Test CLI asset register".into()),
                link_memories: vec!["cli.first-rule".into()],
                inline_bundle: false,
                scope: None,
                json_stdin: false,
            },
        },
        Commands::Asset {
            action: AssetAction::Describe {
                asset_id: "dataset://cli/events".into(),
                title: None,
                description: Some("Updated via chaosfold asset describe".into()),
                virtual_path: Some("Analytics/Events".into()),
                when_to_use: Some("Updated guidance".into()),
                access_recipe: Some("SELECT * FROM events".into()),
                link_memories: vec![],
                json_stdin: false,
            },
        },
        Commands::Asset {
            action: AssetAction::Discover {
                query: Some("Events".into()),
                kind: None,
                include_skills: false,
                include_inactive: false,
            },
        },
        Commands::Asset {
            action: AssetAction::Disable {
                asset_id: "dataset://cli/events".into(),
                reason: Some("paused for backfill".into()),
            },
        },
        Commands::Asset {
            action: AssetAction::Discover {
                query: Some("Events".into()),
                kind: None,
                include_skills: false,
                include_inactive: true,
            },
        },
        Commands::Asset {
            action: AssetAction::Deprecate {
                asset_id: "dataset://cli/events".into(),
                reason: Some("superseded".into()),
                replaced_by: Some("dataset://cli/events-v2".into()),
            },
        },
        Commands::Asset {
            action: AssetAction::Enable {
                asset_id: "dataset://cli/events".into(),
            },
        },
        Commands::Asset {
            action: AssetAction::Access {
                asset_id: "dataset://cli/events".into(),
                subpath: None,
                materialize: false,
            },
        },
        Commands::Asset {
            action: AssetAction::Refresh {
                asset_id: "dataset://cli/events".into(),
            },
        },
        Commands::Memory {
            action: MemoryAction::Rebalance {
                dry_run: true,
                scope: Some("personal".into()),
                plan_stdin: false,
            },
        },
        Commands::Dream {
            action: DreamAction::Probe,
        },
        Commands::Dream {
            action: DreamAction::SearchTranscripts {
                query: "hello".into(),
                limit: 5,
            },
        },
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home_path.clone()),
                space: None,
                session_id: None,
                command: cmd,
            })
            .await
            .unwrap(),
            0
        );
    }

    // Missing transcript session / nonexistent dream run MUST propagate daemon HTTP 4xx as Err
    for bad_dream in [
        Commands::Dream {
            action: DreamAction::ReadTranscript {
                session_id: "missing_ses".into(),
                from_turn: 0,
                limit: 10,
            },
        },
        Commands::Dream {
            action: DreamAction::Complete {
                run_id: Some("missing_run".into()),
                notes: Some("noop".into()),
                json_stdin: false,
            },
        },
    ] {
        assert!(
            run_cli(Cli {
                home: Some(home_path.clone()),
                space: None,
                session_id: None,
                command: bad_dream,
            })
            .await
            .is_err(),
            "online dream error responses must return Err instead of exit code 0"
        );
    }

    let (_, lrns_v) = client
        .request_raw(http::Method::GET, "/api/v1/learnings?limit=5", None, None, None)
        .await
        .unwrap();
    let lrn_id = lrns_v["learnings"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Learning {
                action: LearningAction::Get { id: lrn_id },
            },
        })
        .await
        .unwrap(),
        0
    );

    let create_prop = |alias: &str| {
        let mut c = Command::new(cli_bin())
            .env("CHAOSFOLD_SESSION_ID", "ses_cli_env")
            .args([
                "--home",
                home.path().to_str().unwrap(),
                "reflect",
                "create",
                "--json-stdin",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let payload = json!({
            "kind": "add_alias",
            "title": format!("Add alias {}", alias),
            "target_memory_key": "cli.first-rule",
            "rationale": "CLI reflection test",
            "payload": { "alias": alias }
        });
        c.stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        let out = c.wait_with_output().unwrap();
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        v["proposal"]["id"].as_str().unwrap().to_string()
    };
    let p_apply = create_prop("cli-alias-apply");
    let p_reject = create_prop("cli-alias-reject");
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Reflect {
                action: ReflectAction::Apply { id: p_apply },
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
            command: Commands::Reflect {
                action: ReflectAction::Reject {
                    id: p_reject,
                    archive_sources: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    let p_reject_archive = create_prop("cli-alias-reject-archive");
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Reflect {
                action: ReflectAction::Reject {
                    id: p_reject_archive,
                    archive_sources: true,
                },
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
            command: Commands::Learning {
                action: LearningAction::List {
                    status: "inbox".into(),
                    learning_type: Some("correction".into()),
                    query: Some("cli".into()),
                    workstream: Some("cli-ws".into()),
                    scope: Some("all".into()),
                    limit: 20,
                    offset: 0,
                },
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
            command: Commands::Learning {
                action: LearningAction::List {
                    status: "inbox".into(),
                    learning_type: None,
                    query: None,
                    workstream: None,
                    scope: None,
                    limit: 20,
                    offset: 0,
                },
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
            command: Commands::Learning {
                action: LearningAction::Archive {
                    ids: vec![],
                    learning_type: Some("observation".into()),
                    before: Some("30d".into()),
                    dl_prefix: Some("DL-".into()),
                    status: Some("inbox".into()),
                    scope: Some("all".into()),
                    dry_run: true,
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // 9. Daily CLI commands (note, list, get, sync-transcripts) & Locate date filters
    let note_file = home_path.join("daily-summary.md");
    fs::write(&note_file, "Shipped Daily Episodic Log").unwrap();
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Daily {
                action: kernel_cli::DailyAction::Note {
                    date: "2026-01-14".into(),
                    headline: Some("Wednesday milestone".into()),
                    summary: None,
                    summary_file: Some(note_file.clone()),
                    notes: Some("Personal note".into()),
                    notes_file: None,
                    highlights: vec!["Added Daily tab".into()],
                    tags: vec!["daily".into()],
                    scope_id: Some("personal".into()),
                    tz_offset: Some(120),
                    json_stdin: false,
                },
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
            command: Commands::Daily {
                action: kernel_cli::DailyAction::List {
                    days: 14,
                    from: Some("2026-01-06".into()),
                    to: Some("2026-01-18".into()),
                    tz_offset: Some(-300),
                    scope: Some("all".into()),
                },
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
            command: Commands::Daily {
                action: kernel_cli::DailyAction::List {
                    days: 7,
                    from: None,
                    to: None,
                    tz_offset: None,
                    scope: None,
                },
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
            command: Commands::Daily {
                action: kernel_cli::DailyAction::Note {
                    date: "2026-01-15".into(),
                    headline: Some("Minimal note".into()),
                    summary: None,
                    summary_file: None,
                    notes: None,
                    notes_file: None,
                    highlights: vec![],
                    tags: vec![],
                    scope_id: None,
                    tz_offset: None,
                    json_stdin: false,
                },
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
            command: Commands::Daily {
                action: kernel_cli::DailyAction::Get {
                    date: "2026-01-14".into(),
                    to: None,
                    tz_offset: None,
                    scope: None,
                },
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
            command: Commands::Daily {
                action: kernel_cli::DailyAction::Get {
                    date: "2026-01-14".into(),
                    to: Some("2026-01-16".into()),
                    tz_offset: Some(330),
                    scope: Some("all".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    let brain_dir = home_path.join("fake-brain");
    let conv_log = brain_dir.join("conv-cli-1/.system_generated/logs/transcript.jsonl");
    fs::create_dir_all(conv_log.parent().unwrap()).unwrap();
    fs::write(
        &conv_log,
        format!(
            "{}\n",
            json!({"step_index":0,"type":"USER_INPUT","created_at":"2026-01-14T05:00:00Z","content":"<USER_REQUEST>\nLast Wednesday cache discussion\n</USER_REQUEST>"})
        ),
    )
    .unwrap();
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Daily {
                action: kernel_cli::DailyAction::SyncTranscripts {
                    brain_dir: Some(brain_dir.to_string_lossy().to_string()),
                    codex_sessions_dir: None,
                    claude_projects_dir: None,
                    cursor_projects_dir: None,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    // Exercise Locate date-filter branches: from-only, to-only, and blank whitespace
    for (f, t) in [
        (Some("2026-01-14".into()), None),
        (None, Some("2026-01-18".into())),
        (Some("   ".into()), Some("   ".into())),
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home_path.clone()),
                space: None,
            session_id: None,
                command: Commands::Locate {
                    query: Some("CLI".into()),
                    file: None,
                    symbol: None,
                    pattern_key: None,
                    asset_uri: None,
                    scopes: vec!["all".into()],
                    project_scope: None,
                    from: f,
                    to: t,
                    tz_offset: Some(0),
                    limit: 5,
                    full: false,
                },
            })
            .await
            .unwrap(),
            0
        );
    }

    let _ = daemon_child.kill();
    let _ = daemon_child.wait();
}
