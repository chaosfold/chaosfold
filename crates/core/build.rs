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

fn resolve_git_dir(manifest: &str) -> Option<PathBuf> {
    let dot_git = PathBuf::from(manifest).join("../../.git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    if dot_git.is_file() {
        let raw = std::fs::read_to_string(&dot_git).ok()?;
        let rest = raw.trim().strip_prefix("gitdir:")?.trim();
        let p = PathBuf::from(rest);
        return Some(if p.is_absolute() {
            p
        } else {
            dot_git.parent()?.join(p)
        });
    }
    None
}

fn main() {
    println!("cargo:rerun-if-env-changed=CHAOSFOLD_BUILD_GIT_SHA");
    if let Ok(manifest) = env::var("CARGO_MANIFEST_DIR") {
        if let Some(git_dir) = resolve_git_dir(&manifest) {
            let head_path = git_dir.join("HEAD");
            if head_path.is_file() {
                println!("cargo:rerun-if-changed={}", head_path.display());
                if let Ok(head_text) = std::fs::read_to_string(&head_path) {
                    if let Some(ref_rel) = head_text.trim().strip_prefix("ref:") {
                        let ref_path = git_dir.join(ref_rel.trim());
                        if ref_path.is_file() {
                            println!("cargo:rerun-if-changed={}", ref_path.display());
                        }
                        let packed = git_dir.join("packed-refs");
                        if packed.is_file() {
                            println!("cargo:rerun-if-changed={}", packed.display());
                        }
                    }
                }
            }
        }
    }
    println!("cargo:rustc-env=CHAOSFOLD_GIT_SHA={}", resolve_git_sha());
}
