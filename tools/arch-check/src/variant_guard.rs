//! Scoped closed `OpPayload` mutable write-variant construction detector (`ARCH-E028`).
//! Covers all 8 governed control-plane write variants (`AssetUpsert`, `WorkstreamUpsert`,
//! `TodoUpsert`, `MemoryUpsert`, `LearningUpdateStatus`, `DailyNoteUpsert`, `RecipeUpsert`,
//! `EvalCaseUpsert`).
//! Pre-indexes `use` imports per lexical scope independently of declaration order, normalizes
//! raw `r#` identifiers, distinguishes `matches!` subject expressions from patterns (even when
//! nested inside `debug_assert!`), and avoids false positives on unrelated local structs.

use crate::cfg_eval::is_cfg_test_attrs;
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use syn::{Block, Item, Stmt, UseTree};

const ENUM_NAME: &str = "OpPayload";
const GOVERNED_VARIANTS: &[&str] = &[
    "AssetUpsert",
    "WorkstreamUpsert",
    "TodoUpsert",
    "MemoryUpsert",
    "LearningUpdateStatus",
    "DailyNoteUpsert",
    "RecipeUpsert",
    "EvalCaseUpsert",
];

pub(crate) fn declared_governed_variants() -> Vec<String> {
    GOVERNED_VARIANTS
        .iter()
        .map(|v| format!("{ENUM_NAME}::{v}"))
        .collect()
}

pub(crate) fn norm_ident_str(raw: &str) -> &str {
    raw.strip_prefix("r#").unwrap_or(raw)
}

fn match_governed_variant(name: &str) -> Option<&'static str> {
    GOVERNED_VARIANTS.iter().copied().find(|&v| v == name)
}

#[derive(Clone, Default)]
pub(crate) struct VariantImportScope {
    op_payload_aliases: Vec<String>,
    bare_variant_names: Vec<(String, &'static str)>,
}

impl VariantImportScope {
    pub(crate) fn root() -> Self {
        Self {
            op_payload_aliases: vec![ENUM_NAME.to_string()],
            bare_variant_names: Vec::new(),
        }
    }

    fn ingest_item_alias(&mut self, item: &Item) {
        match item {
            Item::Use(iu) if !is_cfg_test_attrs(&iu.attrs) => {
                self.ingest_use_tree(&iu.tree, false);
            }
            Item::Type(ty) if !is_cfg_test_attrs(&ty.attrs) => {
                if let syn::Type::Path(tp) = &*ty.ty {
                    if let Some(last) = tp.path.segments.last() {
                        let last_name = norm_ident_str(&last.ident.to_string()).to_string();
                        if self.is_enum_alias(&last_name) {
                            let alias = norm_ident_str(&ty.ident.to_string()).to_string();
                            push_unique(&mut self.op_payload_aliases, alias);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn child_for_items(&self, items: &[Item]) -> Self {
        let mut next = self.clone();
        loop {
            let before = next.op_payload_aliases.len() + next.bare_variant_names.len();
            for item in items {
                next.ingest_item_alias(item);
            }
            if next.op_payload_aliases.len() + next.bare_variant_names.len() == before {
                break;
            }
        }
        next
    }

    pub(crate) fn child_for_block(&self, block: &Block) -> Self {
        let mut next = self.clone();
        loop {
            let before = next.op_payload_aliases.len() + next.bare_variant_names.len();
            for stmt in &block.stmts {
                if let Stmt::Item(item) = stmt {
                    next.ingest_item_alias(item);
                }
            }
            if next.op_payload_aliases.len() + next.bare_variant_names.len() == before {
                break;
            }
        }
        next
    }

    fn ingest_use_tree(&mut self, tree: &UseTree, under_op_payload: bool) {
        match tree {
            UseTree::Path(p) => {
                let seg = norm_ident_str(&p.ident.to_string()).to_string();
                let next_under = under_op_payload || self.is_enum_alias(&seg);
                self.ingest_use_tree(&p.tree, next_under);
            }
            UseTree::Name(n) => {
                let seg = norm_ident_str(&n.ident.to_string()).to_string();
                if under_op_payload {
                    if let Some(variant) = match_governed_variant(&seg) {
                        push_unique_pair(&mut self.bare_variant_names, seg, variant);
                    }
                }
            }
            UseTree::Rename(r) => {
                let src = norm_ident_str(&r.ident.to_string()).to_string();
                let dst = norm_ident_str(&r.rename.to_string()).to_string();
                if under_op_payload {
                    if let Some(variant) = match_governed_variant(&src) {
                        push_unique_pair(&mut self.bare_variant_names, dst, variant);
                    } else if src == "self" {
                        push_unique(&mut self.op_payload_aliases, dst);
                    }
                } else if src == ENUM_NAME || self.is_enum_alias(&src) {
                    push_unique(&mut self.op_payload_aliases, dst);
                } else if let Some(variant) = self.bare_variant_target(&src) {
                    push_unique_pair(&mut self.bare_variant_names, dst, variant);
                }
            }
            UseTree::Glob(_) => {
                if under_op_payload {
                    for &variant in GOVERNED_VARIANTS {
                        push_unique_pair(
                            &mut self.bare_variant_names,
                            variant.to_string(),
                            variant,
                        );
                    }
                }
            }
            UseTree::Group(g) => {
                for item in &g.items {
                    self.ingest_use_tree(item, under_op_payload);
                }
            }
        }
    }

    fn is_enum_alias(&self, name: &str) -> bool {
        self.op_payload_aliases.iter().any(|a| a == name)
    }

    fn bare_variant_target(&self, name: &str) -> Option<&'static str> {
        self.bare_variant_names
            .iter()
            .find(|(alias, _)| alias == name)
            .map(|(_, variant)| *variant)
    }

    pub(crate) fn matches_struct_path(&self, path: &syn::Path) -> Option<&'static str> {
        let segs: Vec<String> = path
            .segments
            .iter()
            .map(|s| norm_ident_str(&s.ident.to_string()).to_string())
            .collect();
        match segs.as_slice() {
            [] => None,
            [only] => self.bare_variant_target(only),
            [.., last] => match_governed_variant(last),
        }
    }
}

fn push_unique(vec: &mut Vec<String>, val: String) {
    if !vec.iter().any(|x| x == &val) {
        vec.push(val);
    }
}

fn push_unique_pair(vec: &mut Vec<(String, &'static str)>, alias: String, variant: &'static str) {
    if !vec.iter().any(|(a, v)| a == &alias && *v == variant) {
        vec.push((alias, variant));
    }
}

/// Extract ONLY expression-position tokens from a `matches!(subject, pat [if guard])` invocation:
/// the subject (before the first top-level `,`) AND any guard expression (after top-level `if`
/// following the first `,`), skipping pattern tokens between `,` and `if`.
pub(crate) fn matches_subject_tokens(tokens: &TokenStream) -> TokenStream {
    let mut out = Vec::new();
    let mut phase = 0u8; // 0 = subject, 1 = pattern, 2 = guard
    for tt in tokens.clone() {
        match phase {
            0 => {
                if matches!(&tt, TokenTree::Punct(p) if p.as_char() == ',') {
                    phase = 1;
                } else {
                    out.push(tt);
                }
            }
            1 => {
                if matches!(&tt, TokenTree::Ident(id) if norm_ident_str(&id.to_string()) == "if") {
                    phase = 2;
                }
            }
            _ => out.push(tt),
        }
    }
    out.into_iter().collect()
}

fn has_preceding_colons(tts: &[TokenTree], idx: usize) -> bool {
    if idx < 2 {
        return false;
    }
    matches!(
        (tts.get(idx - 2), tts.get(idx - 1)),
        (Some(TokenTree::Punct(p1)), Some(TokenTree::Punct(p2)))
            if p1.as_char() == ':' && p2.as_char() == ':'
    )
}

/// Recursively scan a macro's token stream for governed `OpPayload::<Variant> { .. }`
/// constructions, skipping pattern arguments of any nested `matches!(subject, pat [if guard])`.
pub(crate) fn scan_macro_tokens(
    tokens: &TokenStream,
    scope: &VariantImportScope,
    out_hits: &mut Vec<(usize, &'static str)>,
) {
    let tts: Vec<TokenTree> = tokens.clone().into_iter().collect();
    let mut idx = 0usize;
    while idx < tts.len() {
        match &tts[idx] {
            TokenTree::Ident(id) => {
                let raw = id.to_string();
                let name = norm_ident_str(&raw);
                if name == "matches"
                    && matches!(tts.get(idx + 1), Some(TokenTree::Punct(p)) if p.as_char() == '!')
                {
                    if let Some(TokenTree::Group(g)) = tts.get(idx + 2) {
                        let exprs = matches_subject_tokens(&g.stream());
                        scan_macro_tokens(&exprs, scope, out_hits);
                        idx += 3;
                        continue;
                    }
                }
                let followed_by_brace = matches!(
                    tts.get(idx + 1),
                    Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Brace
                );
                if followed_by_brace {
                    let preceded_by_colons = has_preceding_colons(&tts, idx);
                    let hit_variant = if preceded_by_colons {
                        match_governed_variant(name)
                    } else {
                        scope.bare_variant_target(name)
                    };
                    if let Some(variant) = hit_variant {
                        out_hits.push((id.span().start().line, variant));
                    }
                }
            }
            TokenTree::Group(g) => {
                scan_macro_tokens(&g.stream(), scope, out_hits);
            }
            _ => {}
        }
        idx += 1;
    }
}
