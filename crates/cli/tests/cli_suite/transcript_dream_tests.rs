use serde_json::{json, Value};
use std::fs;
use std::process::Command;
use crate::cli_harness::{cli_bin, short_tempdir};

#[tokio::test]
async fn cli_transcript_and_dream_subcommands_cover_all_paths() {
    let home = short_tempdir();
    let home_str = home.path().to_str().unwrap().to_string();
    let transcript = home.path().join("sample-session.jsonl");
    fs::write(
        &transcript,
        format!(
            "{}\n{}\n",
            json!({"role": "user", "content": "Hard rule: cli_dream_token_42 must always keep full test coverage"}),
            json!({"role": "assistant", "content": "Understood, cli_dream_token_42 has been recorded."})
        ),
    )
    .unwrap();

    // 1. `chaosfold ingest-transcript`
    let ing_out = Command::new(cli_bin())
        .args([
            "--home",
            &home_str,
            "ingest-transcript",
            transcript.to_str().unwrap(),
            "--host",
            "auto",
            "--session-id",
            "ses_cli_1",
            "--cwd",
            "/tmp/proj",
        ])
        .output()
        .unwrap();
    assert!(
        ing_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ing_out.stderr)
    );
    let ing_json: Value = serde_json::from_slice(&ing_out.stdout).unwrap();
    assert_eq!(ing_json["new_turns"], 2);

    // 2. `chaosfold locate --query cli_dream_token_42 --scope transcripts`
    let loc_out = Command::new(cli_bin())
        .args([
            "--home",
            &home_str,
            "locate",
            "--query",
            "cli_dream_token_42",
            "--scope",
            "transcripts",
        ])
        .output()
        .unwrap();
    assert!(loc_out.status.success());
    let loc_json: Value = serde_json::from_slice(&loc_out.stdout).unwrap();
    assert_eq!(loc_json["related_evidence"].as_array().unwrap().len(), 2);

    // 3. `chaosfold dream status`
    let st_out = Command::new(cli_bin())
        .args(["--home", &home_str, "dream", "status"])
        .output()
        .unwrap();
    assert!(st_out.status.success());
    let st_json: Value = serde_json::from_slice(&st_out.stdout).unwrap();
    assert_eq!(st_json["undreamed_sessions"], 1);

    // 4. `chaosfold dream prepare` -> returns run_id & bounded packet
    let prep_out = Command::new(cli_bin())
        .args([
            "--home",
            &home_str,
            "dream",
            "prepare",
            "--executor",
            "codex",
            "--max-chars",
            "8000",
        ])
        .output()
        .unwrap();
    assert!(prep_out.status.success());
    let prep_json: Value = serde_json::from_slice(&prep_out.stdout).unwrap();
    let run_id = prep_json["run_id"].as_str().unwrap().to_string();

    // 5. `chaosfold dream abort <run_id>`
    let ab_out = Command::new(cli_bin())
        .args([
            "--home",
            &home_str,
            "dream",
            "abort",
            &run_id,
            "--notes",
            "cli test abort",
        ])
        .output()
        .unwrap();
    assert!(ab_out.status.success());
    let ab_json: Value = serde_json::from_slice(&ab_out.stdout).unwrap();
    assert_eq!(ab_json["status"], "aborted");

    // 6. `chaosfold purge-transcript ses_cli_1`
    let purge_out = Command::new(cli_bin())
        .args(["--home", &home_str, "purge-transcript", "ses_cli_1"])
        .output()
        .unwrap();
    assert!(purge_out.status.success());
    let purge_json: Value = serde_json::from_slice(&purge_out.stdout).unwrap();
    assert_eq!(purge_json["ok"], true);
    assert_eq!(purge_json["removed_blobs"], 1);
}
