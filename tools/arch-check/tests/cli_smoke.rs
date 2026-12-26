use std::fs;
use std::process::Command;

#[test]
fn cli_binary_exercises_full_index_check_snippet_and_error_paths() {
    let bin = env!("CARGO_BIN_EXE_chaosfold-arch-check");
    let dir = std::env::temp_dir().join(format!("cf-arch-cli-smoke-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("crates/store/src/snapshot")).unwrap();
    fs::create_dir_all(dir.join("crates/store/src/alpha")).unwrap();
    fs::create_dir_all(dir.join("crates/store/bin")).unwrap();

    fs::write(
        dir.join("crates/store/src/lib.rs"),
        r#"
pub mod alpha;
pub mod beta;
pub mod snapshot;
pub use alpha::{AlphaItem as AliasedAlpha, *};
pub mod inline_mod { use crate::beta::BetaItem; pub fn f(_: BetaItem) {} }
pub struct RootStruct;
pub enum RootEnum { A }
pub fn root_fn() {}
pub const ROOT_CONST: usize = 1;
pub type RootType = u32;
pub trait RootTrait { fn ping(&self); }
"#,
    )
    .unwrap();

    fs::write(
        dir.join("crates/store/src/alpha/mod.rs"),
        r#"
#[cfg_attr(not(test), allow(unused_imports))]
use crate::beta::{BetaItem as B, *};
use crate::AliasedAlpha;
use crate::MissingRoot;

#[cfg(test)]
mod tests { pub fn ignored() {} }

#[cfg(all(unix, test))]
pub fn ignored_all_test() {}

#[cfg(any(test, all(unix, test)))]
pub fn ignored_any_test() {}

#[cfg_attr(all(unix, test), allow(dead_code))]
pub fn allowed_test_cfg_attr() {}

#[cfg(not(debug_assertions))]
pub fn hidden_release_only() {}

#[cfg(not(clippy))]
pub fn hidden_clippy() {}

#[cfg_attr(all(), allow(clippy::too_many_lines))]
#[cfg_attr(unix, cfg_attr(all(), expect(unused_variables)))]
#[r#allow(dead_code)]
pub fn escaped_fn() {
    fn inner_fn() {}
    inner_fn();
    #[cfg_attr(unix, allow(unused_must_use))]
    let _ = format!("{}", crate::beta::BetaItem);
    match 1 {
        #[allow(unused)]
        _ => {}
    }
    #[allow(unused)]
    println!("hi");
}

#[path = "tests.rs"]
pub mod sneaky_tests;

pub(crate) struct AlphaItem { pub x: i32, y: i32 }
pub struct OpaqueStruct(i32);
pub enum SampleEnum { #[allow(unused)] A }
pub type SampleType = i32;
pub union SampleUnion { a: i32 }
extern "C" {}
extern crate std as my_std;
pub const C: usize = include!("val.in");
pub static S: usize = 2;

impl AlphaItem {
    pub const ASSOC: fn() = || {};
    type AssocTy = i32;
    pub fn run(&self) { let _ = crate::beta::BetaItem; }
}
impl std::fmt::Display for &AlphaItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{}", self.x) }
}
impl (i32, i32) {
    #[cfg(test)]
    fn ignored_method() {}
}
pub trait DemoTrait {
    const TK: usize = 1;
    type TT;
    fn default_fn(&self) -> i32 { 1 }
    fn required_fn(&self) -> i32;
}
pub mod nested {
    use super::super::beta::BetaItem;
    pub fn use_beta(_: BetaItem) {}
}
include!("fake_generated.rs");
"#,
    )
    .unwrap();

    fs::write(
        dir.join("crates/store/src/beta.rs"),
        r#"
use crate::alpha::AlphaItem;
pub struct BetaItem;
pub fn cross(_: AlphaItem) {}
"#,
    )
    .unwrap();

    fs::write(
        dir.join("crates/store/src/snapshot/apply_records.rs"),
        r#"
#[cfg(test)]
fn apply_snapshot_record(_: u8) {}

pub fn apply_snapshot_record(rec: u8) {
    return match rec {
        E::Struct { id: _, .. } => {}
        (E::Tuple(a, ..)) => { let _ = a; }
        (a, ..) => { let _ = a; }
        [x, ..] => { let _ = x; }
        v @ _ => { let _ = v; }
        &(x | _) if x > 0 => {}
        other => { let _ = other; }
        _ => {}
    };
}
"#,
    )
    .unwrap();

    fs::write(dir.join("crates/store/src/broken.rs"), "pub fn broken( {").unwrap();
    fs::write(dir.join("crates/store/bin/extra.rs"), "fn main() {}\n").unwrap();
    fs::write(dir.join("crates/store/build.rs"), "fn main() {}\n").unwrap();

    let inv_json = serde_json::json!({
        "packages": [{
            "name": "kernel-store",
            "dir_rel": "crates/store",
            "src_rel": "crates/store/src",
            "targets": [
                {
                    "name": "build-script-build",
                    "kind": ["custom-build"],
                    "src_rel": "crates/store/build.rs"
                },
                {
                    "name": "extra",
                    "kind": ["bin"],
                    "src_rel": "crates/store/bin/extra.rs"
                },
                {
                    "name": "missing-build",
                    "kind": ["custom-build"],
                    "src_rel": "crates/store/missing_build.rs"
                }
            ]
        }]
    });
    let inv_path = dir.join("inv.json");
    fs::write(&inv_path, serde_json::to_string(&inv_json).unwrap()).unwrap();

    let idx_out = Command::new(bin)
        .args([
            "index",
            "--root",
            dir.to_str().unwrap(),
            "--inventory",
            inv_path.to_str().unwrap(),
        ])
        .output()
        .expect("run chaosfold-arch-check index");
    assert!(idx_out.status.success(), "stderr: {}", String::from_utf8_lossy(&idx_out.stderr));
    let report: serde_json::Value = serde_json::from_slice(&idx_out.stdout).unwrap();
    assert!(!report["lint_escapes"].as_array().unwrap().is_empty());
    assert!(!report["exhaustiveness_violations"].as_array().unwrap().is_empty());
    assert_eq!(report["include_macros"].as_array().unwrap().len(), 2);
    assert!(!report["prod_test_file_refs"].as_array().unwrap().is_empty());
    assert!(!report["parse_errors"].as_array().unwrap().is_empty());
    assert_eq!(report["module_graphs"][0]["cyclic_edges"].as_array().unwrap().len(), 2);
    assert_eq!(report["module_graphs"][0]["unresolved_refs"].as_array().unwrap().len(), 1);

    let sample = dir.join("sample.rs");
    fs::write(&sample, "pub fn clean() -> u32 { 42 }\n").unwrap();
    let ok_out = Command::new(bin)
        .args(["check-snippet", "crates/demo/src/sample.rs", sample.to_str().unwrap()])
        .output()
        .expect("run chaosfold-arch-check check-snippet");
    assert!(ok_out.status.success(), "stderr: {}", String::from_utf8_lossy(&ok_out.stderr));
    assert!(String::from_utf8_lossy(&ok_out.stdout).contains("snippet::clean"));

    for bad_args in [
        vec!["unknown-mode"],
        vec!["index", "--bad-flag"],
        vec!["index"],
    ] {
        let err_out = Command::new(bin).args(&bad_args).output().expect("run error path");
        assert_eq!(err_out.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&err_out.stderr).contains("ERROR:"));
    }

    let _ = fs::remove_dir_all(&dir);
}
