use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|x| x.path())).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_files(root, &path, out);
        } else if path.is_file() {
            if let Ok(rel) = path.strip_prefix(root) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                out.push((rel_str, path));
            }
        }
    }
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let dist_dir = manifest_dir.join("../../web-ui/dist");
    println!("cargo:rerun-if-changed={}", dist_dir.display());
    println!("cargo:rerun-if-env-changed=KERNEL_REQUIRE_EMBEDDED_UI");
    let require_ui = env::var("KERNEL_REQUIRE_EMBEDDED_UI")
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false);

    let mut files = Vec::new();
    if dist_dir.join("index.html").is_file() {
        collect_files(&dist_dir, &dist_dir, &mut files);
    } else if require_ui {
        panic!(
            "KERNEL_REQUIRE_EMBEDDED_UI is set, but {} is missing. Build web-ui first (`cd web-ui && npm ci && npm run build`).",
            dist_dir.join("index.html").display()
        );
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let dest = out_dir.join("embedded_ui.rs");
    let mut code = String::from("pub static EMBEDDED_UI_FILES: &[(&str, &[u8])] = &[\n");
    for (rel, abs) in &files {
        let canonical = fs::canonicalize(abs).unwrap_or_else(|_| abs.clone());
        println!("cargo:rerun-if-changed={}", canonical.display());
        let rel_lit = format!("{:?}", rel);
        let path_lit = format!("{:?}", canonical.to_string_lossy().as_ref());
        code.push_str(&format!("    ({}, include_bytes!({})),\n", rel_lit, path_lit));
    }
    code.push_str("];\n");
    fs::write(dest, code).unwrap();
}
