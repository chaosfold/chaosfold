//! Unchecked `Store::commit_*` CAS-bypass call detector (`ARCH-E029`).
//!
//! Flags unconditionally unchecked commit methods (`commit_ops`, `commit_ops_with_outcome`,
//! `commit_scoped_ops`, `commit_scoped_ops_with_outcome`) and multi-check calls passing an
//! empty slice/array/vec (`&[]`, `vec![]`, `Vec::new()`), regardless of multiline `rustfmt`
//! formatting, trailing commas, or nested parenthesized args. Single-check `Store::commit_*_checked*`
//! methods take `&RevisionCheck` directly and are enforced by the Rust type system.

use crate::variant_guard::norm_ident_str;
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use serde::Serialize;
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::{Expr, ExprCall, ExprMethodCall, Lit, Stmt, Token};

#[derive(Debug, Serialize)]
pub struct UncheckedCommitSite {
    pub package: String,
    pub file: String,
    pub item_path: String,
    pub method: String,
    pub reason: String,
    pub line: usize,
}

const UNCHECKED_METHODS: &[&str] = &[
    "commit_ops",
    "commit_ops_with_outcome",
    "commit_scoped_ops",
    "commit_scoped_ops_with_outcome",
];

const CHECKED_MANY_METHODS: &[&str] = &[
    "commit_ops_checked_many",
    "commit_ops_checked_many_with_outcome",
    "commit_scoped_ops_checked_many",
    "commit_scoped_ops_checked_many_with_outcome",
];

pub(crate) fn check_method_call(node: &ExprMethodCall) -> Option<(String, &'static str, usize)> {
    let raw = node.method.to_string();
    let method = norm_ident_str(&raw);
    let reason = classify_commit_call(method, &node.args)?;
    Some((method.to_string(), reason, node.method.span().start().line))
}

pub(crate) fn check_ufcs_call(node: &ExprCall) -> Option<(String, &'static str, usize)> {
    let Expr::Path(ep) = &*node.func else {
        return None;
    };
    let segs: Vec<String> = path_segments_norm(&ep.path);
    if segs.len() < 2 || segs[segs.len() - 2] != "Store" {
        return None;
    }
    let last = ep.path.segments.last()?;
    let method = &segs[segs.len() - 1];
    let reason = classify_commit_call(method, &node.args)?;
    Some((method.clone(), reason, last.ident.span().start().line))
}

fn has_preceding_store_colons(tts: &[TokenTree], idx: usize) -> bool {
    if idx < 3 {
        return false;
    }
    let prev_colons = matches!(
        (tts.get(idx - 2), tts.get(idx - 1)),
        (Some(TokenTree::Punct(p1)), Some(TokenTree::Punct(p2)))
            if p1.as_char() == ':' && p2.as_char() == ':'
    );
    if !prev_colons {
        return false;
    }
    matches!(
        tts.get(idx - 3),
        Some(TokenTree::Ident(id)) if norm_ident_str(&id.to_string()) == "Store"
    )
}

fn has_preceding_dot(tts: &[TokenTree], idx: usize) -> bool {
    idx >= 1
        && matches!(
            tts.get(idx - 1),
            Some(TokenTree::Punct(p)) if p.as_char() == '.'
        )
}

/// Recursively scan a macro's token stream (e.g. `tokio::select!`, `tokio::join!`, `macro_rules!`,
/// `dbg!`) for unchecked `Store::commit_*` method or `Store::commit_*` UFCS calls.
pub(crate) fn scan_macro_tokens(
    tokens: &TokenStream,
    out_hits: &mut Vec<(String, &'static str, usize)>,
) {
    let tts: Vec<TokenTree> = tokens.clone().into_iter().collect();
    for (idx, tt) in tts.iter().enumerate() {
        match tt {
            TokenTree::Ident(id) => {
                let raw = id.to_string();
                let method = norm_ident_str(&raw);
                let is_call_pos = has_preceding_dot(&tts, idx)
                    || has_preceding_store_colons(&tts, idx);
                if !is_call_pos {
                    continue;
                }
                let Some(TokenTree::Group(arg_group)) = tts.get(idx + 1) else {
                    continue;
                };
                if arg_group.delimiter() != Delimiter::Parenthesis {
                    continue;
                }
                if UNCHECKED_METHODS.contains(&method) {
                    out_hits.push((
                        method.to_string(),
                        "unchecked commit method bypasses CAS precondition",
                        id.span().start().line,
                    ));
                } else if CHECKED_MANY_METHODS.contains(&method) {
                    let parser = Punctuated::<Expr, Token![,]>::parse_terminated;
                    if let Ok(args) = parser.parse2(arg_group.stream()) {
                        if let Some(reason) = classify_commit_call(method, &args) {
                            out_hits.push((method.to_string(), reason, id.span().start().line));
                        }
                    }
                }
            }
            TokenTree::Group(g) => {
                scan_macro_tokens(&g.stream(), out_hits);
            }
            _ => {}
        }
    }
}

fn classify_commit_call(method: &str, args: &Punctuated<Expr, Token![,]>) -> Option<&'static str> {
    if UNCHECKED_METHODS.contains(&method) {
        return Some("unchecked commit method bypasses CAS precondition");
    }
    if CHECKED_MANY_METHODS.contains(&method) {
        if args.last().is_some_and(is_empty_slice_expr) {
            return Some("checked_many commit passed empty revision checks slice");
        }
        return None;
    }
    None
}

fn unwrap_common(mut expr: &Expr) -> &Expr {
    loop {
        match expr {
            Expr::Paren(p) => expr = &p.expr,
            Expr::Group(g) => expr = &g.expr,
            Expr::Cast(c) => expr = &c.expr,
            Expr::Block(b) if b.label.is_none() && b.block.stmts.len() == 1 => {
                if let Stmt::Expr(inner, None) = &b.block.stmts[0] {
                    expr = inner;
                } else {
                    return expr;
                }
            }
            _ => return expr,
        }
    }
}

fn path_segments_norm(path: &syn::Path) -> Vec<String> {
    path.segments
        .iter()
        .map(|s| norm_ident_str(&s.ident.to_string()).to_string())
        .collect()
}

fn is_full_range(expr: &Expr) -> bool {
    matches!(unwrap_common(expr), Expr::Range(r) if r.start.is_none() && r.end.is_none())
}

fn is_empty_slice_expr(expr: &Expr) -> bool {
    let mut cur = unwrap_common(expr);
    loop {
        match cur {
            Expr::Reference(r) => cur = unwrap_common(&r.expr),
            Expr::Index(idx) if is_full_range(&idx.index) => cur = unwrap_common(&idx.expr),
            Expr::MethodCall(mc)
                if mc.args.is_empty()
                    && matches!(
                        norm_ident_str(&mc.method.to_string()),
                        "as_slice" | "as_ref" | "deref"
                    ) =>
            {
                cur = unwrap_common(&mc.receiver);
            }
            _ => break,
        }
    }
    match cur {
        Expr::Array(arr) => arr.elems.is_empty(),
        Expr::Repeat(rep) => matches!(
            unwrap_common(&rep.len),
            Expr::Lit(el) if matches!(&el.lit, Lit::Int(li) if li.base10_parse::<usize>().ok() == Some(0))
        ),
        Expr::Macro(m) => {
            let last = m
                .mac
                .path
                .segments
                .last()
                .map(|s| norm_ident_str(&s.ident.to_string()).to_string());
            last.as_deref() == Some("vec") && m.mac.tokens.is_empty()
        }
        Expr::Call(call) => {
            let Expr::Path(ep) = &*call.func else {
                return false;
            };
            if !call.args.is_empty() {
                return false;
            }
            let segs = path_segments_norm(&ep.path);
            let refs: Vec<&str> = segs.iter().map(String::as_str).collect();
            matches!(
                refs.as_slice(),
                ["Vec", "new"]
                    | ["std", "vec", "Vec", "new"]
                    | ["alloc", "vec", "Vec", "new"]
            )
        }
        _ => false,
    }
}
