use crate::cli_harness::{cli_bin, short_tempdir};
use kernel_uds::UdsClient;
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const GIT_ISOLATION_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_PARAMETERS",
    "GIT_TEMPLATE_DIR",
];

fn clean_git_cmd(dir: &Path, iso_home: &Path) -> Command {
    let mut cmd = Command::new("git");
    for var in GIT_ISOLATION_VARS {
        cmd.env_remove(var);
    }
    cmd.env("HOME", iso_home)
        .env("XDG_CONFIG_HOME", iso_home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(dir);
    cmd
}

struct ChildKillGuard(Option<std::process::Child>);

impl ChildKillGuard {
    fn stop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for ChildKillGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_cli_cmd(
    home: &Path,
    iso_user_home: &Path,
    cwd: &Path,
    args: &[&str],
    stdin_payload: Option<&str>,
) -> (i32, String, String) {
    let mut cmd = Command::new(cli_bin());
    for var in GIT_ISOLATION_VARS {
        cmd.env_remove(var);
    }
    cmd.current_dir(cwd)
        .env_remove("CHAOSFOLD_HOME")
        .env_remove("CHAOSFOLD_SPACE")
        .env_remove("CHAOSFOLD_SCOPE")
        .env_remove("CHAOSFOLD_SESSION_ID")
        .env("HOME", iso_user_home)
        .env("XDG_CONFIG_HOME", iso_user_home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("CHAOSFOLD_HOME", home)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if stdin_payload.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    let mut guard = ChildKillGuard(Some(cmd.spawn().expect("spawn chaosfold cli")));
    if let Some(input) = stdin_payload {
        let stdin = guard.0.as_mut().unwrap().stdin.take().unwrap();
        let mut stdin = stdin;
        stdin.write_all(input.as_bytes()).unwrap();
    }
    let child = guard.0.take().unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn assert_cli_json(
    home: &Path,
    iso_user_home: &Path,
    cwd: &Path,
    args: &[&str],
    stdin_payload: Option<&str>,
) -> Value {
    let (code, stdout, stderr) = run_cli_cmd(home, iso_user_home, cwd, args, stdin_payload);
    assert_eq!(
        code, 0,
        "command `chaosfold {}` failed (exit={code})\nstdout:\n{stdout}\nstderr:\n{stderr}",
        args.join(" ")
    );
    serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!(
            "command `chaosfold {}` returned non-JSON ({e}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
            args.join(" ")
        )
    })
}

#[tokio::test]
async fn docs_quickstart_fresh_home_cli_smoke_and_online_offline_parity() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let readme = fs::read_to_string(repo_root.join("README.md")).expect("read README.md");
    let features = fs::read_to_string(repo_root.join("docs/features.md")).expect("read docs/features.md");
    let combined_docs = format!("{readme}\n{features}");

    // 1. Verify every curated command family we smoke-test is genuinely documented in README.md or docs/features.md
    for doc_snippet in [
        "chaosfold navigate",
        "chaosfold locate --query",
        "chaosfold memory upsert",
        "chaosfold ws create",
        "chaosfold ws status",
        "chaosfold ws dag",
        "chaosfold todo create",
        "chaosfold data put",
        "chaosfold view scaffold",
        "chaosfold view check",
        "chaosfold view put",
        "chaosfold doctor",
    ] {
        assert!(
            combined_docs.contains(doc_snippet),
            "Docs-as-Tests drift: expected `{doc_snippet}` in README.md or docs/features.md"
        );
    }

    let home = short_tempdir();
    let work = short_tempdir();
    let iso_user_home = short_tempdir();

    // Initialize clean neutral git workspace with full GIT_* env isolation
    assert!(clean_git_cmd(work.path(), iso_user_home.path())
        .args(["init", "-q"])
        .status()
        .unwrap()
        .success());
    assert!(clean_git_cmd(work.path(), iso_user_home.path())
        .args(["remote", "add", "origin", "https://git.example.com/demo-lab/service.git"])
        .status()
        .unwrap()
        .success());

    // Copy canonical fixture metrics file into temp workspace
    let metrics_path = work.path().join("service_metrics.jsonl");
    fs::copy(repo_root.join("fixtures/service_metrics.jsonl"), &metrics_path).unwrap();

    // Boot one ephemeral daemon on the completely fresh CHAOSFOLD_HOME
    let mut daemon_cmd = Command::new(cli_bin());
    for var in GIT_ISOLATION_VARS {
        daemon_cmd.env_remove(var);
    }
    let mut daemon_guard = ChildKillGuard(Some(
        daemon_cmd
            .env_remove("CHAOSFOLD_HOME")
            .env_remove("CHAOSFOLD_SPACE")
            .env_remove("CHAOSFOLD_SCOPE")
            .env_remove("CHAOSFOLD_SESSION_ID")
            .env("HOME", iso_user_home.path())
            .env("XDG_CONFIG_HOME", iso_user_home.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["--home", home.path().to_str().unwrap(), "daemon", "--http-port", "0"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    ));

    let client = UdsClient::new(home.path());
    for _ in 0..400 {
        if client.healthz().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(client.healthz().await, "ephemeral daemon failed to start");

    let started = Instant::now();
    let uh = iso_user_home.path();

    // 2. Execute curated README.md & docs/features.md Quickstart workflow end-to-end
    let _ = assert_cli_json(home.path(), uh, work.path(), &["status"], None);
    let _ = assert_cli_json(home.path(), uh, work.path(), &["navigate"], None);

    let _ = assert_cli_json(
        home.path(),
        uh,
        work.path(),
        &[
            "memory",
            "upsert",
            "ops.reliability-router",
            "--title",
            "Reliability & Resilience",
            "--layer",
            "abstract",
            "--scope-id",
            "personal",
            "--body-file",
            "-",
        ],
        Some("Topic router for retry, backoff, and fault-tolerance conventions.\n"),
    );
    let _ = assert_cli_json(
        home.path(),
        uh,
        work.path(),
        &[
            "memory",
            "upsert",
            "ops.backoff-policy",
            "--title",
            "Retry & Backoff Policy",
            "--scope-id",
            "personal",
            "--freshness",
            "conceptual",
            "--parent",
            "ops.reliability-router",
            "--body-file",
            "-",
        ],
        Some("Always add full jitter to exponential backoff and cap retry budget.\n"),
    );

    let _ = assert_cli_json(
        home.path(),
        uh,
        work.path(),
        &[
            "ws",
            "create",
            "api-latency",
            "--title",
            "API Latency v2",
            "--goal",
            "Reduce p99 latency below 80ms",
            "--add-caution",
            "Never alter wire response schema without updating contract tests",
        ],
        None,
    );
    let _ = assert_cli_json(
        home.path(),
        uh,
        work.path(),
        &[
            "ws",
            "create",
            "api-latency-profile",
            "--parent",
            "api-latency",
            "--status",
            "planned",
            "--title",
            "Profile Hot Path",
            "--goal",
            "Measure p99 breakdown across handlers",
        ],
        None,
    );
    let ws_stat = assert_cli_json(home.path(), uh, work.path(), &["ws", "status"], None);
    assert_eq!(ws_stat["bound_workstream"]["slug"], "api-latency");
    let dag = assert_cli_json(home.path(), uh, work.path(), &["ws", "dag", "api-latency"], None);
    assert_eq!(
        dag["dag"]["nodes"].as_array().unwrap().len(),
        1,
        "expected 1 child node in ws dag: {dag}"
    );

    let td = assert_cli_json(
        home.path(),
        uh,
        work.path(),
        &[
            "todo",
            "create",
            "--workstream",
            "api-latency",
            "--priority",
            "p1",
            "Benchmark batch ledger writes",
        ],
        None,
    );
    assert_eq!(td["todo"]["priority"], 1);

    let put_data = assert_cli_json(
        home.path(),
        uh,
        work.path(),
        &[
            "data",
            "put",
            "@ws/service_metrics",
            "--pk",
            "service",
            "--file",
            metrics_path.to_str().unwrap(),
        ],
        None,
    );
    assert_eq!(put_data["status"], "ok", "data put: {put_data}");
    assert_eq!(put_data["uri"], "data://ws/api-latency/service_metrics");

    let (code, scaffold_out, scaffold_err) = run_cli_cmd(
        home.path(),
        uh,
        work.path(),
        &[
            "view",
            "scaffold",
            "@ws/service_metrics",
            "--mount",
            "ws",
            "--category",
            "Operations/SLO",
        ],
        None,
    );
    assert_eq!(code, 0, "view scaffold failed: {scaffold_err}");
    let scaffold_val: Value = serde_json::from_str(&scaffold_out).expect("scaffold JSON");
    let view_spec_file = work.path().join("slo_view.json");
    let spec_payload = scaffold_val.get("spec").cloned().unwrap_or(scaffold_val);
    fs::write(
        &view_spec_file,
        serde_json::to_string_pretty(&spec_payload).unwrap(),
    )
    .unwrap();

    let view_chk = assert_cli_json(
        home.path(),
        uh,
        work.path(),
        &["view", "check", "--file", view_spec_file.to_str().unwrap()],
        None,
    );
    assert_eq!(view_chk["ok"], true, "view check: {view_chk}");
    assert_eq!(view_chk["snapshot"]["passed"], true, "view check snapshot: {view_chk}");

    let view_put = assert_cli_json(
        home.path(),
        uh,
        work.path(),
        &[
            "view",
            "put",
            "@ws/slo_overview",
            "--mount",
            "ws",
            "--category",
            "Operations/SLO",
            "--file",
            view_spec_file.to_str().unwrap(),
        ],
        None,
    );
    assert_eq!(view_put["status"], "ok", "view put: {view_put}");
    assert_eq!(view_put["view"]["uri"], "view://ws/api-latency/slo_overview");

    // Eval record (assert tag precondition!) + explicit --clear-tags CLI flag
    let ev_rec = assert_cli_json(
        home.path(),
        uh,
        work.path(),
        &[
            "eval",
            "record",
            "--case-id",
            "demo.quickstart-eval",
            "--question",
            "Is backoff jitter enforced?",
            "--answer",
            "Yes, full jitter is documented.",
            "--tag",
            "reliability",
        ],
        None,
    );
    assert_eq!(ev_rec["eval_case"]["tags"], serde_json::json!(["reliability"]));
    let ev_cleared = assert_cli_json(
        home.path(),
        uh,
        work.path(),
        &["eval", "update", "demo.quickstart-eval", "--clear-tags"],
        None,
    );
    assert_eq!(ev_cleared["eval_case"]["tags"], serde_json::json!([]));

    let loc = assert_cli_json(
        home.path(),
        uh,
        work.path(),
        &["locate", "--query", "jitter", "--scope", "all"],
        None,
    );
    assert!(
        loc["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["key"] == "ops.backoff-policy"),
        "expected ops.backoff-policy in locate hits: {loc}"
    );
    let online_status = assert_cli_json(home.path(), uh, work.path(), &["status"], None);
    assert_eq!(online_status["daemon_running"], true, "expected online daemon_running=true: {online_status}");
    assert_eq!(online_status["app"], "Chaosfold");
    let online_tree = assert_cli_json(home.path(), uh, work.path(), &["asset", "tree"], None);
    assert_eq!(online_tree["total_assets"], 1, "expected 1 materialized dataset asset: {online_tree}");
    assert!(
        online_tree["root"].to_string().contains("service_metrics"),
        "expected service_metrics in online asset tree: {online_tree}"
    );
    let doc_ok = assert_cli_json(home.path(), uh, work.path(), &["doctor"], None);
    assert_eq!(doc_ok["ok"], true, "doctor failed after quickstart: {doc_ok}");

    let elapsed = started.elapsed();

    // 3. Stop daemon and prove Offline CLI `status`, `asset tree`, & `doctor` execute strictly offline
    //    (without auto-bootstrapping any replacement daemon) and match Online parity!
    daemon_guard.stop();
    let _ = fs::remove_file(home.path().join("run/daemon.sock"));

    let offline_status = assert_cli_json(home.path(), uh, work.path(), &["status"], None);
    assert_eq!(offline_status["daemon_running"], false, "expected offline daemon_running=false: {offline_status}");
    assert_eq!(offline_status["version"], online_status["version"], "online vs offline version parity");
    assert_eq!(offline_status["space"], online_status["space"], "online vs offline space parity");
    assert_eq!(
        offline_status["init_memory_count"], online_status["init_memory_count"],
        "online vs offline init_memory_count parity"
    );
    assert_eq!(
        online_status["counts"], offline_status["counts"],
        "online vs offline status counts parity"
    );
    assert!(
        offline_status["counts"]["memories"].as_u64().unwrap_or(0) >= 2
            && offline_status["counts"]["workstreams"].as_u64().unwrap_or(0) >= 2
            && offline_status["counts"]["assets"].as_u64().unwrap_or(0) == 1,
        "expected populated counts in offline status: {}",
        offline_status["counts"]
    );
    let offline_tree = assert_cli_json(home.path(), uh, work.path(), &["asset", "tree"], None);
    assert_eq!(offline_tree["total_assets"], 1);
    assert_eq!(
        online_tree["total_assets"], offline_tree["total_assets"],
        "online vs offline asset tree total_assets parity"
    );
    assert_eq!(
        online_tree["root"], offline_tree["root"],
        "online vs offline asset tree root structure parity"
    );
    assert_eq!(
        online_tree["folders"], offline_tree["folders"],
        "online vs offline asset tree folders parity"
    );
    let offline_doc = assert_cli_json(home.path(), uh, work.path(), &["doctor"], None);
    assert_eq!(offline_doc["ok"], true);
    assert!(
        !home.path().join("run/daemon.sock").exists() && !client.healthz().await,
        "offline status/asset-tree/doctor must not auto-bootstrap a background daemon"
    );

    // Generous hang-guard ceiling (tight release perf budgets belong in scripts/bench-scale.py)
    let budget_secs: u64 = if std::env::var_os("LLVM_PROFILE_FILE").is_some() {
        90
    } else {
        60
    };
    assert!(
        elapsed < Duration::from_secs(budget_secs),
        "fresh-home docs quickstart smoke took {:?} (hang-guard {}s)",
        elapsed,
        budget_secs
    );
}
