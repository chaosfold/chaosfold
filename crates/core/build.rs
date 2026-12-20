use std::env;
use std::path::PathBuf;
use std::process::Command;

fn resolve_git_sha() -> String {
    if let Ok(explicit) = env::var("CHAOSFOLD_BUILD_GIT_SHA") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    if let Ok(out) = Command::new("git")
        .current_dir(manifest_dir)
        .args(["rev-parse", "--short=7", "HEAD"])
        .output()
    {
        if out.status.success() {
            let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !sha.is_empty() {
                return sha;
            }
        }
    }
    "unknown".to_string()
}

fn main() {
    println!("cargo:rerun-if-env-changed=CHAOSFOLD_BUILD_GIT_SHA");
    if let Ok(manifest) = env::var("CARGO_MANIFEST_DIR") {
        let head_path = PathBuf::from(manifest).join("../../.git/HEAD");
        if head_path.is_file() {
            println!("cargo:rerun-if-changed={}", head_path.display());
        }
    }
    println!("cargo:rustc-env=CHAOSFOLD_GIT_SHA={}", resolve_git_sha());
}
