use proc_macro2::Span;
use serde::Serialize;
use syn::meta::ParseNestedMeta;
use syn::spanned::Spanned;
use syn::{Attribute, Meta};

#[derive(Debug, Serialize)]
pub struct LintEscape {
    pub file: String,
    pub item_path: String,
    pub attr_kind: String,
    pub line: usize,
    pub detail: String,
}

fn norm_ident(ident: &syn::Ident) -> String {
    let raw = ident.to_string();
    raw.strip_prefix("r#").unwrap_or(&raw).to_string()
}

fn path_norm_is(path: &syn::Path, expected: &str) -> bool {
    path.get_ident().map(|i| norm_ident(i) == expected).unwrap_or(false)
}

/// Returns `true` ONLY when an attribute list demonstrably marks an item as test-only:
/// recursively evaluates `cfg(...)` where:
/// - `test` => true
/// - `all(p1, p2, ...)` => true iff ANY `pi` is demonstrably test-only
/// - `any(p1, p2, ...)` => true iff non-empty and EVERY `pi` is demonstrably test-only
/// - `not(...)` or unknown/platform predicates => false (conservative: preserve production)
pub fn is_cfg_test_attrs(attrs: &[Attribute]) -> bool {
    attrs.iter().any(is_cfg_test_attr)
}

fn is_cfg_test_attr(attr: &Attribute) -> bool {
    if !path_norm_is(attr.path(), "cfg") {
        return false;
    }
    let Meta::List(list) = &attr.meta else {
        return false;
    };
    let mut is_test = false;
    let mut count = 0usize;
    let parsed = list.parse_nested_meta(|meta| {
        count += 1;
        if eval_cfg_test_predicate(&meta) {
            is_test = true;
        }
        Ok(())
    });
    parsed.is_ok() && count == 1 && is_test
}

fn eval_cfg_test_predicate(meta: &ParseNestedMeta<'_>) -> bool {
    if path_norm_is(&meta.path, "test") {
        consume_nested_value_or_list(meta);
        return true;
    }
    if path_norm_is(&meta.path, "all") {
        let mut any_test = false;
        let ok = meta
            .parse_nested_meta(|inner| {
                if eval_cfg_test_predicate(&inner) {
                    any_test = true;
                }
                Ok(())
            })
            .is_ok();
        return ok && any_test;
    }
    if path_norm_is(&meta.path, "any") {
        let mut count = 0usize;
        let mut all_test = true;
        let ok = meta
            .parse_nested_meta(|inner| {
                count += 1;
                if !eval_cfg_test_predicate(&inner) {
                    all_test = false;
                }
                Ok(())
            })
            .is_ok();
        return ok && count > 0 && all_test;
    }
    consume_nested_value_or_list(meta);
    false
}

fn consume_nested_value_or_list(meta: &ParseNestedMeta<'_>) {
    if meta.input.peek(syn::Token![=]) {
        let _ = meta.value().and_then(|v| v.parse::<syn::Expr>());
    } else if meta.input.peek(syn::token::Paren) {
        let _ = meta.parse_nested_meta(|nested| {
            consume_nested_value_or_list(&nested);
            Ok(())
        });
    }
}

/// Detect production `#[allow(...)]`, `#[expect(...)]`, `#[cfg_attr(..., allow/expect(...))]`
/// (including `r#allow`/`r#expect`/`r#cfg_attr`), plus forbidden `#[cfg(clippy)]`,
/// `#[cfg(not(clippy))]`, and `#[cfg(not(debug_assertions))]` divergence.
pub fn collect_lint_escapes(
    attrs: &[Attribute],
    file: &str,
    item_path: &str,
    out: &mut Vec<LintEscape>,
) {
    for attr in attrs {
        if path_norm_is(attr.path(), "allow") || path_norm_is(attr.path(), "expect") {
            let kind = attr.path().get_ident().map(norm_ident).unwrap_or_default();
            push_escape(out, file, item_path, &kind, attr.span(), &meta_text(&attr.meta));
        } else if path_norm_is(attr.path(), "cfg_attr") {
            inspect_cfg_attr(attr, file, item_path, out);
        } else if path_norm_is(attr.path(), "cfg") {
            inspect_forbidden_cfg(attr, file, item_path, out);
        }
    }
}

fn inspect_forbidden_cfg(
    attr: &Attribute,
    file: &str,
    item_path: &str,
    out: &mut Vec<LintEscape>,
) {
    let Meta::List(list) = &attr.meta else {
        return;
    };
    let mut bad: Option<&'static str> = None;
    let _ = list.parse_nested_meta(|meta| {
        check_cfg_divergence(&meta, false, &mut bad);
        Ok(())
    });
    if let Some(reason) = bad {
        push_escape(out, file, item_path, "cfg_divergence", attr.span(), reason);
    }
}

fn check_cfg_divergence(meta: &ParseNestedMeta<'_>, negated: bool, bad: &mut Option<&'static str>) {
    if path_norm_is(&meta.path, "clippy") {
        *bad = Some("forbidden cfg(clippy) divergence hides code from Clippy governance");
        consume_nested_value_or_list(meta);
        return;
    }
    if negated && path_norm_is(&meta.path, "debug_assertions") {
        *bad = Some("forbidden cfg(not(debug_assertions)) hides release-only code from dev Clippy pass");
        consume_nested_value_or_list(meta);
        return;
    }
    if path_norm_is(&meta.path, "not") {
        let _ = meta.parse_nested_meta(|inner| {
            check_cfg_divergence(&inner, !negated, bad);
            Ok(())
        });
        return;
    }
    if path_norm_is(&meta.path, "all") || path_norm_is(&meta.path, "any") {
        let _ = meta.parse_nested_meta(|inner| {
            check_cfg_divergence(&inner, negated, bad);
            Ok(())
        });
        return;
    }
    consume_nested_value_or_list(meta);
}

fn inspect_cfg_attr(
    attr: &Attribute,
    file: &str,
    item_path: &str,
    out: &mut Vec<LintEscape>,
) {
    let Meta::List(list) = &attr.meta else {
        return;
    };
    let mut idx = 0usize;
    let mut cond_is_cfg_test = false;
    let res = list.parse_nested_meta(|meta| {
        if idx == 0 {
            cond_is_cfg_test = eval_cfg_test_predicate(&meta);
        } else if !cond_is_cfg_test {
            check_cfg_attr_target(&meta, file, item_path, attr.span(), out);
        } else {
            consume_nested_value_or_list(&meta);
        }
        idx += 1;
        Ok(())
    });
    if res.is_err() {
        push_escape(
            out,
            file,
            item_path,
            "cfg_attr(unparseable)",
            attr.span(),
            "conservative reject of unparseable cfg_attr",
        );
    }
}

fn check_cfg_attr_target(
    meta: &ParseNestedMeta<'_>,
    file: &str,
    item_path: &str,
    span: Span,
    out: &mut Vec<LintEscape>,
) {
    if path_norm_is(&meta.path, "allow") || path_norm_is(&meta.path, "expect") {
        let kind = meta.path.get_ident().map(norm_ident).unwrap_or_default();
        push_escape(out, file, item_path, &format!("cfg_attr({kind})"), span, &format!("cfg_attr(..., {kind}(...))"));
        consume_nested_value_or_list(meta);
    } else if path_norm_is(&meta.path, "cfg_attr") {
        let mut inner_idx = 0usize;
        let mut inner_test = false;
        let _ = meta.parse_nested_meta(|inner| {
            if inner_idx == 0 {
                inner_test = eval_cfg_test_predicate(&inner);
            } else if !inner_test {
                check_cfg_attr_target(&inner, file, item_path, span, out);
            } else {
                consume_nested_value_or_list(&inner);
            }
            inner_idx += 1;
            Ok(())
        });
    } else {
        consume_nested_value_or_list(meta);
    }
}

fn push_escape(
    out: &mut Vec<LintEscape>,
    file: &str,
    item_path: &str,
    kind: &str,
    span: Span,
    detail: &str,
) {
    out.push(LintEscape {
        file: file.to_string(),
        item_path: item_path.to_string(),
        attr_kind: kind.to_string(),
        line: span.start().line,
        detail: detail.to_string(),
    });
}

fn meta_text(meta: &Meta) -> String {
    let name = meta.path().get_ident().map(norm_ident).unwrap_or_default();
    match meta {
        Meta::List(list) => format!("{name}({})", list.tokens),
        Meta::Path(_) | Meta::NameValue(_) => name,
    }
}
