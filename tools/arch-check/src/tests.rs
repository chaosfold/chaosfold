use super::*;
use crate::cfg_eval::{collect_lint_escapes, is_cfg_test_attrs};
use crate::exhaustiveness::check_exhaustive_functions;
use crate::module_graph::PackageModuleCollector;
use crate::span_index::index_parsed_file;
use std::collections::BTreeSet;

#[test]
fn cfg_eval_recursive_predicates_raw_idents_stmt_escapes_and_cfg_divergence() {
    let src = r#"
        #![r#allow(unused_imports)]

        #[cfg(test)]
        fn pure_test_fn() { let _ = 1; }

        #[cfg(all(unix, test))]
        fn all_test_fn() { let _ = 2; }

        #[cfg(any(test, all(unix, test)))]
        fn any_all_test_fn() { let _ = 3; }

        #[cfg(any(target_os = "macos", test))]
        pub fn macos_prod_fn() -> bool { true }

        #[cfg(all(any(unix, test, windows)))]
        pub fn nested_any_prod_fn() -> bool { true }

        #[cfg_attr(not(test), allow(unused_imports))]
        use std::fs::File;

        #[cfg_attr(all(), allow(clippy::disallowed_methods))]
        pub fn sneaky_escape() {
            #[cfg_attr(unix, allow(unused_must_use))]
            let _ = std::fs::read("example");
            #[expect(unused_variables)]
            let x = 1;
        }

        #[cfg(not(debug_assertions))]
        pub fn release_only_hidden() {}

        #[cfg(not(clippy))]
        pub fn clippy_hidden() {}

        #[cfg_attr(test, allow(dead_code))]
        pub fn legitimate_cfg_test_attr() {}

        #[cfg_attr(all(unix, test), allow(unused))]
        pub fn legitimate_all_test_cfg_attr() {}

        #[cfg_attr(unix, cfg_attr(all(), expect(unused)))]
        pub fn nested_cfg_attr_escape() {}

        #[path = "tests.rs"]
        pub mod rogue_test_path;

        pub mod tests;
    "#;
    let ast = syn::parse_file(src).unwrap();
    let idx = index_parsed_file("demo-pkg", "src", "crates/demo/src/lib.rs", &[], src, &ast);

    let names: Vec<&str> = idx.items.iter().map(|i| i.item_path.as_str()).collect();
    assert!(!names.iter().any(|n| n.contains("pure_test_fn")));
    assert!(!names.iter().any(|n| n.contains("all_test_fn")));
    assert!(!names.iter().any(|n| n.contains("any_all_test_fn")));
    assert!(names.contains(&"demo_pkg::macos_prod_fn"));
    assert!(names.contains(&"demo_pkg::nested_any_prod_fn"));

    assert!(idx.escapes.iter().any(|e| e.attr_kind == "allow"));
    assert!(idx.escapes.iter().any(|e| e.attr_kind == "cfg_attr(allow)" && e.item_path == "demo_pkg"));
    assert!(idx.escapes.iter().any(|e| e.attr_kind == "cfg_attr(allow)" && e.item_path.ends_with("sneaky_escape")));
    assert!(idx.escapes.iter().any(|e| e.attr_kind == "expect" && e.item_path.ends_with("sneaky_escape")));
    assert!(idx.escapes.iter().any(|e| e.attr_kind == "cfg_attr(expect)" && e.item_path.ends_with("nested_cfg_attr_escape")));
    assert!(idx.escapes.iter().any(|e| e.attr_kind == "cfg_divergence" && e.detail.contains("debug_assertions")));
    assert!(idx.escapes.iter().any(|e| e.attr_kind == "cfg_divergence" && e.detail.contains("clippy")));
    assert!(!idx.escapes.iter().any(|e| e.item_path.ends_with("legitimate_cfg_test_attr")));
    assert!(!idx.escapes.iter().any(|e| e.item_path.ends_with("legitimate_all_test_cfg_attr")));
    assert_eq!(idx.prod_test_refs.len(), 2, "prod_test_refs: {:?}", idx.prod_test_refs);

    let ast2 = syn::parse_file("#[cfg(not(test))]\nfn prod() {}\n").unwrap();
    let syn::Item::Fn(f) = &ast2.items[0] else { panic!("fn") };
    assert!(!is_cfg_test_attrs(&f.attrs));
    let mut esc = Vec::new();
    collect_lint_escapes(&f.attrs, "f.rs", "demo::prod", &mut esc);
    assert!(esc.is_empty());
}

#[test]
fn span_index_handles_traits_assoc_consts_expr_includes_and_attributes() {
    let src = r#"
        pub mod sub {
            pub use crate::alpha::{One as RenamedOne, Two, *};
            pub struct S { pub a: i32, b: i32 }
            pub(crate) struct Restricted;
            pub struct EmptyPub;
            pub enum E { #[allow(dead_code)] V(i32) }
            pub type Alias = i32;
            pub union U { x: i32 }
            extern "C" {}
            extern crate std as my_std;
            pub const C: usize = include!("val.in");
            pub static ST: usize = 2;
            impl S {
                pub const CALL: fn() = || {};
                type Assoc = i32;
                pub fn run(&self) {
                    fn inner() {}
                    inner();
                    match self.a {
                        #[allow(unused)]
                        _ => {}
                    }
                    #[allow(unused_must_use)]
                    let _ = (1 + 2);
                    #[allow(unused)]
                    println!("hi");
                }
            }
            impl &S { pub fn r(&self) {} }
            impl (u8, u8) { pub fn t(&self) {} }
            impl std::fmt::Display for S {
                fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    write!(f, "{}", self.a)
                }
            }
            trait TA {
                const K: usize = 1;
                type T;
                fn x(&self) -> i32 { 1 }
                fn req(&self) -> i32;
            }
            trait TB {
                fn x(&self) -> i32 { 2 }
            }
        }
        include!(concat!(env!("OUT_DIR"), "/generated.rs"));
    "#;
    let ast = syn::parse_file(src).unwrap();
    let idx = index_parsed_file("demo-pkg", "src", "crates/demo/src/lib.rs", &[], src, &ast);

    let paths: Vec<&str> = idx.items.iter().map(|i| i.item_path.as_str()).collect();
    assert!(paths.contains(&"demo_pkg::sub::S::run"));
    assert!(paths.contains(&"demo_pkg::sub::S::run::inner"));
    assert!(paths.contains(&"demo_pkg::sub::S::CALL"));
    assert!(paths.contains(&"demo_pkg::sub::<S as std::fmt::Display>::fmt"));
    assert!(paths.contains(&"demo_pkg::sub::trait::TA::x"));
    assert!(paths.contains(&"demo_pkg::sub::trait::TB::x"));
    assert!(paths.contains(&"demo_pkg::sub::trait::TA::K"));
    assert!(paths.contains(&"demo_pkg::sub::C"));
    assert!(paths.contains(&"demo_pkg::sub::ST"));
    assert_eq!(idx.includes.len(), 2, "item + expr include! both captured");
    assert!(idx.escapes.len() >= 4, "variant/arm/local/macro escapes captured");
    assert!(idx.exports.iter().any(|e| e.kind == "pub_struct" && e.path.contains("{a}")));
    assert!(idx.exports.iter().any(|e| e.path.contains("as RenamedOne")));
    assert!(idx.exports.iter().any(|e| e.path.ends_with("::*")));

    let line_idx = span_index::LineIndex::new("ab\ncd");
    assert_eq!(line_idx.byte_offset("ab\ncd", 0, 0), 0);
    assert_eq!(line_idx.byte_offset("ab\ncd", 99, 0), 5);
    assert_eq!(line_idx.byte_offset("ab\ncd", 2, 99), 5);
}

#[test]
fn module_graph_resolves_root_reexports_macro_paths_and_inline_mods() {
    let top: BTreeSet<String> = ["a", "b", "c", "d"].into_iter().map(String::from).collect();
    let mut col = PackageModuleCollector::new("demo", top);
    let root_ast = syn::parse_file(
        "pub use a::KnownFromA;\npub use crate::b::KnownFromB as AliasB;\npub mod inline_m { use crate::d::D; }\n",
    )
    .unwrap();
    col.register_root_symbols(&root_ast);
    col.scan_file("crates/demo/src/lib.rs", &[], &root_ast);

    let a_ast = syn::parse_file("use crate::AliasB; use crate::Mystery;").unwrap();
    let b_ast = syn::parse_file("fn f() { let _ = format!(\"{}\", crate::c::C); }").unwrap();
    let c_ast = syn::parse_file("use super::a::A; use crate::KnownFromA; use crate::d::D;").unwrap();
    let d_ast = syn::parse_file("pub struct D;").unwrap();

    col.scan_file("crates/demo/src/a.rs", &["a".into()], &a_ast);
    col.scan_file("crates/demo/src/b.rs", &["b".into()], &b_ast);
    col.scan_file("crates/demo/src/c.rs", &["c".into()], &c_ast);
    col.scan_file("crates/demo/src/d.rs", &["d".into()], &d_ast);

    let g = col.finish();
    assert_eq!(g.sccs, vec![vec!["a".to_string(), "b".to_string(), "c".to_string()]]);
    assert_eq!(g.cyclic_edges, vec!["demo::a -> b", "demo::b -> c", "demo::c -> a"]);
    assert!(g.edges.contains(&"inline_m -> d".to_string()));
    assert_eq!(g.unresolved_refs.len(), 1);
    assert_eq!(g.unresolved_refs[0].raw_path, "crate::Mystery");
}

#[test]
fn exhaustiveness_requires_direct_param_match_and_catches_all_bypass_shapes() {
    // Valid: direct match on `rec`, unrelated inner match with `_ =>` is allowed!
    let good = r#"
        fn dispatch(rec: E) {
            let helper = match Some(1) { Some(v) => v, _ => 0 };
            let _ = helper;
            match rec {
                E::A { id: _, val } => { let _ = val; }
                E::B(v) => { let _ = v; }
            }
        }
    "#;
    let ast_good = syn::parse_file(good).unwrap();
    assert!(check_exhaustive_functions("good.rs", &ast_good, &[("dispatch", "rec")]).is_empty());

    // Bypass 1: wrapper delegation with no direct match on `rec`
    let wrapper = syn::parse_file("fn dispatch(rec: E) { delegate(rec); }").unwrap();
    let w_errs = check_exhaustive_functions("w.rs", &wrapper, &[("dispatch", "rec")]);
    assert_eq!(w_errs.len(), 1);
    assert!(w_errs[0].reason.contains("missing required top-level exhaustive `match rec`"));

    // Bypass 2: tuple-wrapped `match (rec,) { (other,) => ... }`
    let tuple_wrap = syn::parse_file("fn dispatch(rec: E) { match (rec,) { (other,) => delegate(other) } }").unwrap();
    let tw_errs = check_exhaustive_functions("tw.rs", &tuple_wrap, &[("dispatch", "rec")]);
    assert!(tw_errs.iter().any(|e| e.reason.contains("missing required top-level")));

    // Bypass 3: all bad arm patterns inside direct `match rec`
    let bad = r#"
        fn dispatch(rec: E) {
            match rec {
                E::A { id, .. } => { let _ = id; }
                E::B(v) if v > 0 => {}
                (E::Tup(a, ..)) => { let _ = a; }
                [first, ..] => { let _ = first; }
                x @ _ => { let _ = x; }
                &(E::C | other) => { let _ = other; }
                _ => {}
            }
        }
    "#;
    let ast_bad = syn::parse_file(bad).unwrap();
    let errs = check_exhaustive_functions("bad.rs", &ast_bad, &[("dispatch", "rec")]);
    assert!(errs.iter().any(|e| e.reason.contains("'..' field wildcard")), "{errs:?}");
    assert!(errs.iter().any(|e| e.reason.contains("match guard")), "{errs:?}");
    assert!(errs.iter().any(|e| e.reason.contains("'..' rest wildcard")), "{errs:?}");
    assert!(errs.iter().any(|e| e.reason.contains("'_ =>'")), "{errs:?}");
    assert!(errs.iter().any(|e| e.reason.contains("'other =>'")), "{errs:?}");

    assert_eq!(check_exhaustive_functions("bad.rs", &ast_bad, &[("missing_fn", "rec")]).len(), 1);
    assert_eq!(check_exhaustive_functions("bad.rs", &ast_bad, &[("dispatch", "wrong_param")]).len(), 1);
}

#[test]
fn analyze_workspace_and_cli_modes_end_to_end() {
    let dir = std::env::temp_dir().join(format!("cf-arch-check-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("crates/demo/src")).unwrap();
    fs::create_dir_all(dir.join("crates/demo/bin")).unwrap();
    fs::write(dir.join("crates/demo/src/lib.rs"), "pub mod a;\npub mod b;\n").unwrap();
    fs::write(dir.join("crates/demo/src/a.rs"), "use crate::b::B;\npub struct A;\n").unwrap();
    fs::write(dir.join("crates/demo/src/b.rs"), "use crate::a::A;\npub struct B;\n").unwrap();
    fs::write(dir.join("crates/demo/bin/extra.rs"), "fn main() {}\n").unwrap();
    fs::write(dir.join("crates/demo/build.rs"), "fn main() {}\n").unwrap();

    let inv_json = serde_json::json!({
        "packages": [{
            "name": "demo",
            "dir_rel": "crates/demo",
            "src_rel": "crates/demo/src",
            "targets": [
                {
                    "name": "build-script-build",
                    "kind": ["custom-build"],
                    "src_rel": "crates/demo/build.rs"
                },
                {
                    "name": "extra",
                    "kind": ["bin"],
                    "src_rel": "crates/demo/bin/extra.rs"
                }
            ]
        }]
    });
    let inv_path = dir.join("inv.json");
    fs::write(&inv_path, serde_json::to_string(&inv_json).unwrap()).unwrap();

    let out = run_cli_args(&[
        "index".into(),
        "--root".into(),
        dir.to_string_lossy().into_owned(),
        "--inventory".into(),
        inv_path.to_string_lossy().into_owned(),
    ])
    .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["files_scanned"], 5);
    assert!(parsed["files_with_prod_fn"].as_array().unwrap().iter().any(|v| v == "crates/demo/bin/extra.rs"));
    assert_eq!(parsed["module_graphs"][0]["cyclic_edges"].as_array().unwrap().len(), 2);

    let snip = run_cli_args(&[
        "check-snippet".into(),
        "demo.rs".into(),
        dir.join("crates/demo/src/a.rs").to_string_lossy().into_owned(),
    ])
    .unwrap();
    assert!(snip.contains("lint_escapes"));

    assert!(run_cli_args(&["bad-cmd".into()]).is_err());
    assert!(run_cli_args(&[]).is_err());
    assert!(run_cli_args(&["index".into(), "--root".into(), dir.to_string_lossy().into_owned()]).is_err());
    assert!(run_cli_args(&["index".into(), "--root".into(), dir.to_string_lossy().into_owned(), "--inventory".into(), dir.join("missing.json").to_string_lossy().into_owned()]).is_err());
    let bad_json = dir.join("bad.json");
    fs::write(&bad_json, "{").unwrap();
    assert!(run_cli_args(&["index".into(), "--root".into(), dir.to_string_lossy().into_owned(), "--inventory".into(), bad_json.to_string_lossy().into_owned()]).is_err());
    assert!(run_cli_args(&["check-snippet".into(), "x.rs".into(), dir.join("missing.rs").to_string_lossy().into_owned()]).is_err());
    let bad_rs = dir.join("bad.rs");
    fs::write(&bad_rs, "fn broken(").unwrap();
    assert!(run_cli_args(&["check-snippet".into(), "x.rs".into(), bad_rs.to_string_lossy().into_owned()]).is_err());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn variant_construction_guard_catches_expr_struct_and_ignores_patterns_and_tests() {
    let src = r#"
        use kernel_core::ops::OpPayload::{self, AssetUpsert as RenamedUpsert};

        pub fn bad_qualified() -> OpPayload {
            OpPayload::AssetUpsert { id: "a".into() }
        }

        pub fn bad_aliased() -> OpPayload {
            RenamedUpsert { id: "b".into() }
        }

        pub fn bad_in_vec_macro() -> Vec<OpPayload> {
            vec![OpPayload::AssetUpsert { id: "c".into() }]
        }

        pub fn ok_pattern_matches(op: OpPayload) -> String {
            let _ = matches!(op, OpPayload::AssetUpsert { .. });
            let OpPayload::AssetUpsert { id, .. } = op else { return String::new(); };
            match op {
                OpPayload::AssetUpsert { .. } => id,
                _ => String::new(),
            }
        }

        #[cfg(test)]
        fn ok_in_test() -> OpPayload {
            OpPayload::AssetUpsert { id: "t".into() }
        }
    "#;
    let ast = syn::parse_file(src).unwrap();
    let idx = index_parsed_file("demo-pkg", "src", "crates/demo/src/lib.rs", &[], src, &ast);
    assert_eq!(idx.variant_constructions.len(), 3, "{:?}", idx.variant_constructions);
    assert_eq!(idx.variant_constructions[0].item_path, "demo_pkg::bad_qualified");
    assert_eq!(idx.variant_constructions[0].variant, "OpPayload::AssetUpsert");
    assert_eq!(idx.variant_constructions[1].item_path, "demo_pkg::bad_aliased");
    assert_eq!(idx.variant_constructions[2].item_path, "demo_pkg::bad_in_vec_macro");
}

#[test]
fn variant_guard_handles_trailing_uses_raw_idents_matches_subject_and_unrelated_structs() {
    let src = r#"
        pub struct AssetUpsert { pub x: i32 }

        pub fn ok_unrelated_struct() -> AssetUpsert {
            AssetUpsert { x: 1 }
        }

        pub fn ok_debug_assert_matches(op: OpPayload) {
            debug_assert!(matches!(op, OpPayload::AssetUpsert { .. }));
        }

        pub fn bad_trailing_alias() -> OpPayload {
            TrailingAlias { id: "a".into() }
        }

        pub fn bad_raw_ident() -> OpPayload {
            OpPayload::r#AssetUpsert { id: "b".into() }
        }

        pub fn bad_matches_subject() -> bool {
            matches!(send(OpPayload::AssetUpsert { id: "c".into() }), Ok(_))
        }

        pub fn bad_matches_guard(op: OpPayload) -> bool {
            matches!(op, OpPayload::AssetUpsert { .. } if send(OpPayload::AssetUpsert { id: "g".into() }))
        }

        pub fn bad_reexported_qualified() -> OpPayload {
            ops::AssetUpsert { id: "r".into() }
        }

        pub mod grouped_self_alias {
            use kernel_core::ops::OpPayload::{self as GroupedPayload};
            pub fn bad_grouped_alias() -> GroupedPayload {
                GroupedPayload::AssetUpsert { id: "ga".into() }
            }
        }

        pub fn bad_block_scoped_and_type_alias() -> Vec<OpPayload> {
            type PayloadAlias = kernel_core::ops::OpPayload;
            let _ = PayloadAlias::AssetUpsert { id: "d".into() };
            let v = vec![BlockGlobAlias { id: "e".into() }];
            use ChainedPayload::AssetUpsert as BlockGlobAlias;
            use kernel_core::ops::OpPayload as ChainedPayload;
            v
        }

        pub mod nested_glob {
            use kernel_core::ops::OpPayload::*;
            pub fn bad_glob() -> OpPayload {
                AssetUpsert { id: "f".into() }
            }
        }

        use kernel_core::ops::OpPayload::AssetUpsert as TrailingAlias;
    "#;
    let ast = syn::parse_file(src).unwrap();
    let idx = index_parsed_file("demo-pkg", "src", "crates/demo/src/lib.rs", &[], src, &ast);
    let hits: Vec<&str> = idx
        .variant_constructions
        .iter()
        .map(|v| v.item_path.as_str())
        .collect();
    assert_eq!(
        hits,
        vec![
            "demo_pkg::bad_trailing_alias",
            "demo_pkg::bad_raw_ident",
            "demo_pkg::bad_matches_subject",
            "demo_pkg::bad_matches_guard",
            "demo_pkg::bad_reexported_qualified",
            "demo_pkg::grouped_self_alias::bad_grouped_alias",
            "demo_pkg::bad_block_scoped_and_type_alias",
            "demo_pkg::bad_block_scoped_and_type_alias",
            "demo_pkg::nested_glob::bad_glob",
        ],
        "unexpected variant_constructions: {:?}",
        idx.variant_constructions
    );

    // P1-05: Duplicate platform-specific production functions MUST ALL be checked for exhaustiveness!
    let dup_cfg = syn::parse_file(r#"
        #[cfg(unix)]
        fn dispatch(rec: E) { match rec { E::A => {} } }
        #[cfg(windows)]
        fn dispatch(rec: E) { match rec { _ => {} } }
    "#).unwrap();
    let dup_errs = check_exhaustive_functions("dup.rs", &dup_cfg, &[("dispatch", "rec")]);
    assert_eq!(dup_errs.len(), 1, "second cfg fn wildcard must be caught: {dup_errs:?}");
}

#[test]
fn missing_governed_exhaustive_file_is_reported() {
    let dir = std::env::temp_dir().join(format!("cf-arch-missing-gov-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("crates/store/src")).unwrap();
    fs::write(dir.join("crates/store/src/lib.rs"), "pub fn ok() {}\n").unwrap();
    let inv = WorkspaceInventoryInput {
        packages: vec![PackageInput {
            name: "kernel-store".into(),
            dir_rel: "crates/store".into(),
            src_rel: Some("crates/store/src".into()),
            targets: vec![],
        }],
    };
    let rep = analyze_workspace(&dir, &inv);
    assert!(
        rep.exhaustiveness_violations
            .iter()
            .any(|v| v.file == "crates/store/src/dataset/projection.rs"
                && v.function_name == "project_content_state"
                && v.reason.contains("was not found")),
        "expected missing governed file violation, got: {:?}",
        rep.exhaustiveness_violations
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn variant_guard_covers_all_eight_mutable_control_plane_variants() {
    let src = r#"
        use kernel_core::ops::OpPayload::{
            self, DailyNoteUpsert as DailyAlias, EvalCaseUpsert, LearningUpdateStatus,
            MemoryUpsert as MemAlias, RecipeUpsert, TodoUpsert, WorkstreamUpsert as WsAlias,
        };

        pub struct WorkstreamUpsert { pub id: i32 }
        pub struct MemoryUpsert { pub id: i32 }
        pub fn ok_unrelated() -> (WorkstreamUpsert, MemoryUpsert) {
            (WorkstreamUpsert { id: 1 }, MemoryUpsert { id: 2 })
        }
        pub fn ok_patterns(op: OpPayload) -> bool {
            matches!(
                op,
                OpPayload::WorkstreamUpsert { .. }
                    | OpPayload::TodoUpsert { .. }
                    | OpPayload::MemoryUpsert { .. }
                    | OpPayload::LearningUpdateStatus { .. }
                    | OpPayload::DailyNoteUpsert { .. }
                    | OpPayload::RecipeUpsert { .. }
                    | OpPayload::EvalCaseUpsert { .. }
            )
        }

        pub fn bad_ws_direct() -> OpPayload { OpPayload::WorkstreamUpsert { id: "w".into() } }
        pub fn bad_ws_alias() -> OpPayload { WsAlias { id: "w2".into() } }
        pub fn bad_todo_macro() -> Vec<OpPayload> { vec![TodoUpsert { id: "t".into() }] }
        pub fn bad_mem_alias() -> OpPayload { MemAlias { id: "m".into() } }
        pub fn bad_lrn_direct() -> OpPayload { LearningUpdateStatus { id: "l".into() } }
        pub fn bad_daily_alias() -> OpPayload { DailyAlias { date: "2026-02-14".into() } }
        pub fn bad_recipe_macro() -> Vec<OpPayload> { vec![RecipeUpsert { id: "r".into() }] }
        pub fn bad_eval_direct() -> OpPayload { EvalCaseUpsert { id: "e".into() } }
    "#;
    let ast = syn::parse_file(src).unwrap();
    let idx = index_parsed_file("demo-pkg", "src", "crates/demo/src/lib.rs", &[], src, &ast);
    let pairs: Vec<(&str, &str)> = idx
        .variant_constructions
        .iter()
        .map(|v| (v.item_path.as_str(), v.variant.as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("demo_pkg::bad_ws_direct", "OpPayload::WorkstreamUpsert"),
            ("demo_pkg::bad_ws_alias", "OpPayload::WorkstreamUpsert"),
            ("demo_pkg::bad_todo_macro", "OpPayload::TodoUpsert"),
            ("demo_pkg::bad_mem_alias", "OpPayload::MemoryUpsert"),
            ("demo_pkg::bad_lrn_direct", "OpPayload::LearningUpdateStatus"),
            ("demo_pkg::bad_daily_alias", "OpPayload::DailyNoteUpsert"),
            ("demo_pkg::bad_recipe_macro", "OpPayload::RecipeUpsert"),
            ("demo_pkg::bad_eval_direct", "OpPayload::EvalCaseUpsert"),
        ]
    );
}

#[test]
fn module_graph_detects_struct_literal_reverse_cycle() {
    let mut top_mods = BTreeSet::new();
    top_mods.insert("alpha".into());
    top_mods.insert("beta".into());
    let mut collector = PackageModuleCollector::new("demo-pkg", top_mods);

    let alpha_ast = syn::parse_file(
        r#"
        pub struct Payload { pub value: i32 }
        pub fn run() {
            crate::beta::consume();
        }
        "#,
    )
    .unwrap();
    let beta_ast = syn::parse_file(
        r#"
        pub fn consume() {
            let _ = crate::alpha::Payload { value: 42 };
        }
        "#,
    )
    .unwrap();

    collector.scan_file("crates/demo/src/alpha.rs", &["alpha".into()], &alpha_ast);
    collector.scan_file("crates/demo/src/beta.rs", &["beta".into()], &beta_ast);
    let rep = collector.finish();

    assert!(
        rep.edges.contains(&"alpha -> beta".to_string()),
        "expected alpha -> beta edge, got {:?}",
        rep.edges
    );
    assert!(
        rep.edges.contains(&"beta -> alpha".to_string()),
        "expected struct-literal beta -> alpha edge, got {:?}",
        rep.edges
    );
    assert_eq!(rep.sccs, vec![vec!["alpha".to_string(), "beta".to_string()]]);
    assert!(rep.unresolved_refs.is_empty(), "{:?}", rep.unresolved_refs);
}

#[test]
fn commit_guard_catches_multiline_nested_empty_slice_and_ufcs_bypasses() {
    let src = r#"
        pub fn ok_checked() {
            store.commit_ops_checked(actor(headers, "api"), Some(&scope), ops, &chk);
            store.commit_scoped_ops_checked_with_outcome(actor(), ops, &chk);
            store.commit_ops_checked_many(actor(), Some(&scope), ops, &[chk]);
            store.commit_scoped_ops_checked_many_with_outcome(actor(), ops, &checks);
            store.append_monotonic_ops(actor(), Some(&scope), mono_ops);
            helper_commit_ops(actor(), ops);
            edits::commit_ops(&store, change, &chk);
        }

        pub fn bad_macro_wrapped() {
            tokio::select! {
                Some(ops) = rx.recv() => {
                    let _ = store.commit_ops(actor, scope, ops);
                    let _ = Store::commit_scoped_ops_checked_many(&store, actor, ops, &[]);
                }
                _ = shutdown => {}
            }
        }

        pub fn bad_unchecked() {
            store.commit_ops(a, b, ops);
            store.commit_ops_with_outcome(a, b, ops);
            store.commit_scoped_ops(a, ops);
            store.commit_scoped_ops_with_outcome(a, ops);
            kernel_store::Store::commit_ops(&store, a, b, ops);
        }

        pub fn bad_checked_empty_many() {
            store.commit_ops_checked_many(
                actor(headers),
                Some(&scope),
                ops,
                &[],
            );
            store.commit_ops_checked_many_with_outcome(a, b, ops, &mut []);
            store.commit_scoped_ops_checked_many(a, ops, &vec![]);
            store.commit_scoped_ops_checked_many_with_outcome(a, ops, Vec::new().as_slice());
            store.commit_scoped_ops_checked_many(a, ops, &[chk; 0]);
            store.commit_scoped_ops_checked_many(a, ops, &[][..]);
            Store::commit_scoped_ops_checked_many(&store, a, ops, &std::vec::Vec::new());
        }

        #[cfg(test)]
        mod tests {
            fn allowed_in_tests() {
                store.commit_ops(a, b, ops);
                store.commit_scoped_ops_checked_many(a, ops, &[]);
            }
        }
    "#;
    let ast = syn::parse_file(src).unwrap();
    let idx = index_parsed_file(
        "kernel-daemon",
        "src",
        "crates/daemon/src/handlers/example.rs",
        &["handlers".into(), "example".into()],
        src,
        &ast,
    );
    let hits: Vec<(&str, &str)> = idx
        .unchecked_commit_calls
        .iter()
        .map(|c| (c.item_path.as_str(), c.method.as_str()))
        .collect();
    assert_eq!(
        hits,
        vec![
            ("kernel_daemon::handlers::example::bad_macro_wrapped", "commit_ops"),
            ("kernel_daemon::handlers::example::bad_macro_wrapped", "commit_scoped_ops_checked_many"),
            ("kernel_daemon::handlers::example::bad_unchecked", "commit_ops"),
            ("kernel_daemon::handlers::example::bad_unchecked", "commit_ops_with_outcome"),
            ("kernel_daemon::handlers::example::bad_unchecked", "commit_scoped_ops"),
            ("kernel_daemon::handlers::example::bad_unchecked", "commit_scoped_ops_with_outcome"),
            ("kernel_daemon::handlers::example::bad_unchecked", "commit_ops"),
            ("kernel_daemon::handlers::example::bad_checked_empty_many", "commit_ops_checked_many"),
            ("kernel_daemon::handlers::example::bad_checked_empty_many", "commit_ops_checked_many_with_outcome"),
            ("kernel_daemon::handlers::example::bad_checked_empty_many", "commit_scoped_ops_checked_many"),
            ("kernel_daemon::handlers::example::bad_checked_empty_many", "commit_scoped_ops_checked_many_with_outcome"),
            ("kernel_daemon::handlers::example::bad_checked_empty_many", "commit_scoped_ops_checked_many"),
            ("kernel_daemon::handlers::example::bad_checked_empty_many", "commit_scoped_ops_checked_many"),
            ("kernel_daemon::handlers::example::bad_checked_empty_many", "commit_scoped_ops_checked_many"),
        ]
    );
}

#[test]
fn detects_raw_covered_frontier_field_destructure_and_macro_sites() {
    let src = r#"
        pub fn bad_field(m: &SnapshotManifest) {
            let _ = &m.covered_frontier;
            let _ = &m.r#covered_frontier;
        }

        pub fn bad_destructure(m: SnapshotManifest) {
            let SnapshotManifest { covered_frontier: cf, .. } = m;
            let _ = cf;
        }

        pub fn bad_macro(m: &SnapshotManifest) {
            let _ = format!("{:?}", m.covered_frontier);
            let _ = matches!(m, SnapshotManifest { covered_frontier, .. } if !covered_frontier.is_empty());
        }

        pub fn ok_struct_literal() -> CompactionInputs {
            CompactionInputs { verified_frontier: BTreeMap::new() }
        }

        #[cfg(test)]
        mod tests {
            fn allowed_in_tests(m: &SnapshotManifest) {
                let _ = &m.covered_frontier;
                let SnapshotManifest { covered_frontier, .. } = m.clone();
                let _ = covered_frontier;
            }
        }
    "#;
    let ast = syn::parse_file(src).unwrap();
    let idx = index_parsed_file(
        "kernel-sync",
        "src",
        "crates/sync/src/pull.rs",
        &["pull".into()],
        src,
        &ast,
    );
    let kinds: Vec<(&str, &str)> = idx
        .raw_covered_frontier_sites
        .iter()
        .map(|s| (s.item_path.as_str(), s.kind.as_str()))
        .collect();
    assert_eq!(
        kinds,
        vec![
            ("kernel_sync::pull::bad_field", "field_access"),
            ("kernel_sync::pull::bad_field", "field_access"),
            ("kernel_sync::pull::bad_destructure", "destructure"),
            ("kernel_sync::pull::bad_macro", "macro"),
            ("kernel_sync::pull::bad_macro", "macro"),
        ]
    );
}

#[test]
fn detects_raw_fs_rename_across_uncompiled_cfg_aliases_and_macros() {
    let src = r#"
        use std::fs as sfs;
        use sfs::rename as mv_file;

        #[cfg(windows)]
        pub fn win_only_rename() {
            let _ = std::fs::rename("a", "b");
        }

        pub fn aliased_and_macro() {
            let _ = mv_file("a", "b");
            let _ = (mv_file)("a", "b");
            let _alias_fn_ptr = mv_file;
            let _ = self::mv_file("a", "b");
            let _ = tokio::fs::rename("c", "d");
            let _fn_ptr = std::fs::rename;
            let _ = dbg!(sfs::rename("e", "f"), mv_file("g", "h"));
            let _ = dbg!(std::fs::rename::<&str, &str>("i", "j"));
            let _ = my_macro!({ let f = std::fs::rename; f("k", "l") });
        }

        pub fn block_local_import() {
            use std::fs::rename;
            let _ = rename("x", "y");
        }

        pub fn ok_unrelated() {
            let _ = my_obj.rename("a", "b");
            let _ = atomic_fs::atomic_write_bytes("a", b"ok");
        }

        #[cfg(test)]
        mod tests {
            fn allowed_in_tests() {
                let _ = std::fs::rename("a", "b");
            }
        }
    "#;
    let ast = syn::parse_file(src).unwrap();
    let idx = index_parsed_file(
        "kernel-store",
        "src",
        "crates/store/src/rogue.rs",
        &["rogue".into()],
        src,
        &ast,
    );
    assert_eq!(idx.raw_fs_rename_sites.len(), 12, "got: {:?}", idx.raw_fs_rename_sites);
    assert!(idx.raw_fs_rename_sites.iter().any(|s| s.item_path.ends_with("win_only_rename")));
    assert!(idx.raw_fs_rename_sites.iter().any(|s| s.callee.contains("mv_file")));
    assert!(idx.raw_fs_rename_sites.iter().any(|s| s.callee == "tokio::fs::rename"));
    assert!(idx.raw_fs_rename_sites.iter().any(|s| s.item_path.ends_with("block_local_import")));
}

#[test]
fn records_read_dir_errors_fail_closed_extracts_op_payload_variants_and_edge_sites() {
    let tmp_path = std::env::temp_dir().join(format!(
        "cf-arch-check-source-guards-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp_path);
    std::fs::create_dir_all(&tmp_path).unwrap();
    let core_ops = tmp_path.join("crates/core/src/ops.rs");
    std::fs::create_dir_all(core_ops.parent().unwrap()).unwrap();
    std::fs::write(
        &core_ops,
        r#"
            pub enum OpPayload {
                WorkstreamUpsert { id: String },
                TimelineAppend { id: String },
                #[cfg(test)]
                TestOnlyOp,
            }
        "#,
    )
    .unwrap();
    let mod_a = tmp_path.join("crates/core/src/alpha.rs");
    let mod_b = tmp_path.join("crates/core/src/beta.rs");
    std::fs::write(&mod_a, "use crate::beta::B;\npub struct A(pub B);\n").unwrap();
    std::fs::write(&mod_b, "use crate::alpha::A;\npub struct B(pub A);\n").unwrap();

    let inv = WorkspaceInventoryInput {
        packages: vec![
            PackageInput {
                name: "kernel-core".into(),
                dir_rel: "crates/core".into(),
                src_rel: Some("crates/core/src".into()),
                targets: vec![],
            },
            PackageInput {
                name: "kernel-missing".into(),
                dir_rel: "crates/missing".into(),
                src_rel: Some("crates/missing/src".into()),
                targets: vec![],
            },
        ],
    };
    let rep = analyze_workspace(&tmp_path, &inv);
    let _ = std::fs::remove_dir_all(&tmp_path);
    assert_eq!(rep.schema_version, 3);
    assert_eq!(
        rep.all_op_payload_variants,
        vec![
            "OpPayload::TimelineAppend".to_string(),
            "OpPayload::WorkstreamUpsert".to_string(),
        ]
    );
    assert!(
        rep.parse_errors
            .iter()
            .any(|e| e.contains("crates/missing/src") && e.contains("read_dir failed")),
        "missing src_rel must fail closed via parse_errors, got: {:?}",
        rep.parse_errors
    );
    let core_mg = rep
        .module_graphs
        .iter()
        .find(|m| m.package == "kernel-core")
        .unwrap();
    let ab_sites = core_mg
        .edge_sites
        .get("kernel-core::alpha -> beta")
        .expect("edge_sites must record alpha -> beta");
    assert_eq!(ab_sites[0].file, "crates/core/src/alpha.rs");
    assert_eq!(ab_sites[0].line, 1);
    assert_eq!(ab_sites[0].raw_path, "crate::beta::B");
}

