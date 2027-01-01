//! Source-level AST governance detectors for rules that must remain active across uncompiled
//! platform `#[cfg(...)]` branches and `--skip-clippy` paths:
//! - `raw_covered_frontier_reads` (`ARCH-E046`): detects `.covered_frontier` field accesses,
//!   struct pattern destructuring, and macro token references.
//! - `raw_fs_rename_source_guard` (`ARCH-E047`): detects `fs::rename` / `std::fs::rename` /
//!   `tokio::fs::rename` (including imported aliases and macro invocations) across all targets.
//! - `extract_op_payload_variants` (`ARCH-E045`): enumerates every variant declared on
//!   `pub enum OpPayload` in `crates/core/src/ops.rs`.

use crate::cfg_eval::is_cfg_test_attrs;
use crate::variant_guard::norm_ident_str;
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use serde::Serialize;
use syn::spanned::Spanned;
use syn::{Block, ExprField, File, Item, Member, PatStruct, Stmt, UseTree};

const FRONTIER_FIELD: &str = "covered_frontier";

#[derive(Debug, Serialize)]
pub struct SourceFieldSite {
    pub package: String,
    pub file: String,
    pub item_path: String,
    pub field: String,
    pub kind: String,
    pub line: usize,
}

#[derive(Debug, Serialize)]
pub struct SourceRenameSite {
    pub package: String,
    pub file: String,
    pub item_path: String,
    pub callee: String,
    pub line: usize,
}

#[derive(Clone, Default)]
pub(crate) struct RenameImportScope {
    fs_module_aliases: Vec<String>,
    bare_rename_aliases: Vec<String>,
}

impl RenameImportScope {
    pub(crate) fn root() -> Self {
        Self {
            fs_module_aliases: vec!["fs".to_string()],
            bare_rename_aliases: Vec::new(),
        }
    }

    pub(crate) fn child_for_items(&self, items: &[Item]) -> Self {
        let mut next = self.clone();
        loop {
            let before = next.fs_module_aliases.len() + next.bare_rename_aliases.len();
            for item in items {
                if let Item::Use(iu) = item {
                    if !is_cfg_test_attrs(&iu.attrs) {
                        next.ingest_use_tree(&iu.tree, false);
                    }
                }
            }
            if next.fs_module_aliases.len() + next.bare_rename_aliases.len() == before {
                break;
            }
        }
        next
    }

    pub(crate) fn child_for_block(&self, block: &Block) -> Self {
        let mut next = self.clone();
        loop {
            let before = next.fs_module_aliases.len() + next.bare_rename_aliases.len();
            for stmt in &block.stmts {
                if let Stmt::Item(Item::Use(iu)) = stmt {
                    if !is_cfg_test_attrs(&iu.attrs) {
                        next.ingest_use_tree(&iu.tree, false);
                    }
                }
            }
            if next.fs_module_aliases.len() + next.bare_rename_aliases.len() == before {
                break;
            }
        }
        next
    }

    fn ingest_use_tree(&mut self, tree: &UseTree, under_fs: bool) {
        match tree {
            UseTree::Path(p) => {
                let seg = norm_ident_str(&p.ident.to_string()).to_string();
                let next_under = under_fs || seg == "fs" || self.is_fs_alias(&seg);
                self.ingest_use_tree(&p.tree, next_under);
            }
            UseTree::Name(n) => {
                let seg = norm_ident_str(&n.ident.to_string()).to_string();
                if under_fs && seg == "rename" {
                    push_unique(&mut self.bare_rename_aliases, seg);
                }
            }
            UseTree::Rename(r) => {
                let src = norm_ident_str(&r.ident.to_string()).to_string();
                let dst = norm_ident_str(&r.rename.to_string()).to_string();
                if under_fs && src == "rename" {
                    push_unique(&mut self.bare_rename_aliases, dst);
                } else if (under_fs && src == "self") || src == "fs" || self.is_fs_alias(&src) {
                    push_unique(&mut self.fs_module_aliases, dst);
                } else if self.is_bare_rename(&src) {
                    push_unique(&mut self.bare_rename_aliases, dst);
                }
            }
            UseTree::Glob(_) => {
                if under_fs {
                    push_unique(&mut self.bare_rename_aliases, "rename".to_string());
                }
            }
            UseTree::Group(g) => {
                for item in &g.items {
                    self.ingest_use_tree(item, under_fs);
                }
            }
        }
    }

    fn is_fs_alias(&self, name: &str) -> bool {
        self.fs_module_aliases.iter().any(|a| a == name)
    }

    fn is_bare_rename(&self, name: &str) -> bool {
        self.bare_rename_aliases.iter().any(|a| a == name)
    }

    pub(crate) fn match_qualified_rename_path(&self, path: &syn::Path) -> Option<String> {
        let segs: Vec<String> = path
            .segments
            .iter()
            .map(|s| norm_ident_str(&s.ident.to_string()).to_string())
            .collect();
        match segs.as_slice() {
            [.., prev, last] if last == "rename" && self.is_fs_alias(prev) => {
                Some(segs.join("::"))
            }
            _ => None,
        }
    }

    pub(crate) fn match_bare_rename_path(&self, path: &syn::Path) -> Option<String> {
        let segs: Vec<String> = path
            .segments
            .iter()
            .map(|s| norm_ident_str(&s.ident.to_string()).to_string())
            .collect();
        let (last, prefix) = segs.split_last()?;
        let valid_prefix = prefix
            .iter()
            .all(|s| matches!(s.as_str(), "self" | "super" | "crate"));
        if valid_prefix && self.is_bare_rename(last) {
            return Some(format!("fs::rename (alias `{}`)", segs.join("::")));
        }
        None
    }
}

pub(crate) fn check_covered_frontier_field(node: &ExprField) -> Option<usize> {
    if let Member::Named(ident) = &node.member {
        if norm_ident_str(&ident.to_string()) == FRONTIER_FIELD {
            return Some(ident.span().start().line);
        }
    }
    None
}

pub(crate) fn check_covered_frontier_pat(node: &PatStruct) -> Option<usize> {
    for fp in &node.fields {
        if let Member::Named(ident) = &fp.member {
            if norm_ident_str(&ident.to_string()) == FRONTIER_FIELD {
                return Some(ident.span().start().line);
            }
        }
    }
    None
}

pub(crate) fn check_fs_rename_path(
    path: &syn::Path,
    scope: &RenameImportScope,
) -> Option<(String, usize)> {
    let callee = scope
        .match_qualified_rename_path(path)
        .or_else(|| scope.match_bare_rename_path(path))?;
    Some((callee, path.span().start().line))
}

pub(crate) fn scan_frontier_macro_tokens(
    tokens: &TokenStream,
    out_hits: &mut Vec<(usize, &'static str)>,
) {
    scan_frontier_macro_tokens_inner(tokens, false, out_hits);
}

fn scan_frontier_macro_tokens_inner(
    tokens: &TokenStream,
    in_brace: bool,
    out_hits: &mut Vec<(usize, &'static str)>,
) {
    let tts: Vec<TokenTree> = tokens.clone().into_iter().collect();
    for (idx, tt) in tts.iter().enumerate() {
        match tt {
            TokenTree::Ident(id) if norm_ident_str(&id.to_string()) == FRONTIER_FIELD => {
                let prev_dot = idx >= 1
                    && matches!(tts.get(idx - 1), Some(TokenTree::Punct(p)) if p.as_char() == '.');
                let prev_pub = idx >= 1
                    && matches!(tts.get(idx - 1), Some(TokenTree::Ident(p)) if p == "pub");
                let next_colon = matches!(
                    tts.get(idx + 1),
                    Some(TokenTree::Punct(p)) if p.as_char() == ':'
                );
                let next_comma_or_end = tts.get(idx + 1).is_none()
                    || matches!(tts.get(idx + 1), Some(TokenTree::Punct(p)) if p.as_char() == ',');
                if prev_dot || (in_brace && !prev_pub && (next_colon || next_comma_or_end)) {
                    out_hits.push((id.span().start().line, "macro"));
                }
            }
            TokenTree::Group(g) => {
                let child_brace = g.delimiter() == Delimiter::Brace;
                scan_frontier_macro_tokens_inner(&g.stream(), child_brace, out_hits);
            }
            _ => {}
        }
    }
}

pub(crate) fn scan_rename_macro_tokens(
    tokens: &TokenStream,
    scope: &RenameImportScope,
    out_hits: &mut Vec<(String, usize)>,
) {
    let tts: Vec<TokenTree> = tokens.clone().into_iter().collect();
    for (idx, tt) in tts.iter().enumerate() {
        match tt {
            TokenTree::Ident(id) => {
                let raw = id.to_string();
                let name = norm_ident_str(&raw);
                if name == "rename" && has_preceding_fs_colons(&tts, idx, scope) {
                    out_hits.push(("fs::rename (macro)".to_string(), id.span().start().line));
                } else if scope.is_bare_rename(name)
                    && (!has_preceding_dot_or_colons(&tts, idx)
                        || has_preceding_local_scope_colons(&tts, idx))
                {
                    out_hits.push((
                        format!("fs::rename (macro alias `{name}`)"),
                        id.span().start().line,
                    ));
                }
            }
            TokenTree::Group(g) => scan_rename_macro_tokens(&g.stream(), scope, out_hits),
            _ => {}
        }
    }
}

pub(crate) fn extract_op_payload_variants(ast: &File) -> Vec<String> {
    let mut out = Vec::new();
    for item in &ast.items {
        if let Item::Enum(en) = item {
            if !is_cfg_test_attrs(&en.attrs)
                && norm_ident_str(&en.ident.to_string()) == "OpPayload"
            {
                for v in &en.variants {
                    if !is_cfg_test_attrs(&v.attrs) {
                        out.push(format!("OpPayload::{}", norm_ident_str(&v.ident.to_string())));
                    }
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn has_preceding_fs_colons(
    tts: &[TokenTree],
    idx: usize,
    scope: &RenameImportScope,
) -> bool {
    if idx < 3 {
        return false;
    }
    let colons = matches!(
        (tts.get(idx - 2), tts.get(idx - 1)),
        (Some(TokenTree::Punct(p1)), Some(TokenTree::Punct(p2)))
            if p1.as_char() == ':' && p2.as_char() == ':'
    );
    if !colons {
        return false;
    }
    matches!(
        tts.get(idx - 3),
        Some(TokenTree::Ident(id)) if scope.is_fs_alias(norm_ident_str(&id.to_string()))
    )
}

fn has_preceding_dot_or_colons(tts: &[TokenTree], idx: usize) -> bool {
    if idx >= 1 && matches!(tts.get(idx - 1), Some(TokenTree::Punct(p)) if p.as_char() == '.') {
        return true;
    }
    idx >= 2
        && matches!(
            (tts.get(idx - 2), tts.get(idx - 1)),
            (Some(TokenTree::Punct(p1)), Some(TokenTree::Punct(p2)))
                if p1.as_char() == ':' && p2.as_char() == ':'
        )
}

fn has_preceding_local_scope_colons(tts: &[TokenTree], idx: usize) -> bool {
    if idx < 3 {
        return false;
    }
    let colons = matches!(
        (tts.get(idx - 2), tts.get(idx - 1)),
        (Some(TokenTree::Punct(p1)), Some(TokenTree::Punct(p2)))
            if p1.as_char() == ':' && p2.as_char() == ':'
    );
    colons
        && matches!(
            tts.get(idx - 3),
            Some(TokenTree::Ident(id))
                if matches!(norm_ident_str(&id.to_string()), "self" | "super" | "crate")
        )
}

fn push_unique(vec: &mut Vec<String>, val: String) {
    if !vec.iter().any(|x| x == &val) {
        vec.push(val);
    }
}
