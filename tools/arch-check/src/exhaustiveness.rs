use crate::cfg_eval::is_cfg_test_attrs;
use serde::Serialize;
use syn::spanned::Spanned;
use syn::{Arm, Expr, ExprMatch, File, Item, ItemFn, Pat, Stmt};

#[derive(Debug, Serialize)]
pub struct ExhaustivenessViolation {
    pub file: String,
    pub function_name: String,
    pub line: usize,
    pub reason: String,
}

/// Inspect governed dispatch functions in `ast`:
/// 1. Each `(fn_name, param_name)` MUST exist as a production `fn` with that parameter.
/// 2. Its top-level block MUST contain an exhaustive `match` directly on `param_name`
///    (no wrapper delegation, `if let`, `matches!`, or tuple-wrapped `(param,)` bypass).
/// 3. Every arm of the governed `match` MUST enumerate variants & fields explicitly
///    (zero `_ =>`, bare catch-all bindings, `..` rest wildcards, or match guards;
///    recursively inspecting parens, refs, `@` subpatterns, OR-patterns, structs,
///    tuple-structs, tuples, and slices). Unrelated inner matches are NOT conflated.
pub fn check_exhaustive_functions(
    file: &str,
    ast: &File,
    specs: &[(&str, &str)],
) -> Vec<ExhaustivenessViolation> {
    let mut violations = Vec::new();
    for &(fn_name, param_name) in specs {
        let found = find_prod_fns(ast, fn_name);
        if found.is_empty() {
            violations.push(ExhaustivenessViolation {
                file: file.to_string(),
                function_name: fn_name.to_string(),
                line: 1,
                reason: format!("expected governed dispatch function '{fn_name}' not found"),
            });
            continue;
        }
        for item_fn in found {
            if !fn_has_param(item_fn, param_name) {
                violations.push(ExhaustivenessViolation {
                    file: file.to_string(),
                    function_name: fn_name.to_string(),
                    line: item_fn.sig.ident.span().start().line,
                    reason: format!("governed dispatch function '{fn_name}' missing parameter '{param_name}'"),
                });
                continue;
            }
            let mut governed_matches = Vec::new();
            collect_top_level_param_matches(&item_fn.block.stmts, param_name, &mut governed_matches);
            if governed_matches.is_empty() {
                violations.push(ExhaustivenessViolation {
                    file: file.to_string(),
                    function_name: fn_name.to_string(),
                    line: item_fn.sig.ident.span().start().line,
                    reason: format!(
                        "missing required top-level exhaustive `match {param_name}` (helper delegation / if-let / tuple wrap forbidden)"
                    ),
                });
                continue;
            }
            for m in governed_matches {
                for arm in &m.arms {
                    inspect_arm(file, fn_name, arm, &mut violations);
                }
            }
        }
    }
    violations
}

fn find_prod_fns<'a>(ast: &'a File, name: &str) -> Vec<&'a ItemFn> {
    ast.items
        .iter()
        .filter_map(|item| match item {
            Item::Fn(f) if !is_cfg_test_attrs(&f.attrs) && f.sig.ident == name => Some(f),
            _ => None,
        })
        .collect()
}

fn fn_has_param(item_fn: &ItemFn, param_name: &str) -> bool {
    item_fn.sig.inputs.iter().any(|arg| {
        if let syn::FnArg::Typed(pt) = arg {
            pat_binds_ident(&pt.pat, param_name)
        } else {
            false
        }
    })
}

fn pat_binds_ident(pat: &Pat, name: &str) -> bool {
    match pat {
        Pat::Ident(pi) => pi.ident == name,
        Pat::Paren(p) => pat_binds_ident(&p.pat, name),
        Pat::Reference(r) => pat_binds_ident(&r.pat, name),
        _ => false,
    }
}

fn expr_is_param(expr: &Expr, param_name: &str) -> bool {
    match expr {
        Expr::Path(ep) => ep.qself.is_none() && ep.path.is_ident(param_name),
        Expr::Paren(p) => expr_is_param(&p.expr, param_name),
        Expr::Group(g) => expr_is_param(&g.expr, param_name),
        Expr::Reference(r) => expr_is_param(&r.expr, param_name),
        Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => expr_is_param(&u.expr, param_name),
        _ => false,
    }
}

fn collect_top_level_param_matches<'a>(
    stmts: &'a [Stmt],
    param_name: &str,
    out: &mut Vec<&'a ExprMatch>,
) {
    for stmt in stmts {
        match stmt {
            Stmt::Expr(expr, _) => collect_expr_param_match(expr, param_name, out),
            Stmt::Local(local) => {
                if let Some(init) = &local.init {
                    collect_expr_param_match(&init.expr, param_name, out);
                }
            }
            Stmt::Item(_) | Stmt::Macro(_) => {}
        }
    }
}

fn collect_expr_param_match<'a>(expr: &'a Expr, param_name: &str, out: &mut Vec<&'a ExprMatch>) {
    match expr {
        Expr::Match(m) if expr_is_param(&m.expr, param_name) => out.push(m),
        Expr::Return(r) => {
            if let Some(e) = &r.expr {
                collect_expr_param_match(e, param_name, out);
            }
        }
        Expr::Block(b) => collect_top_level_param_matches(&b.block.stmts, param_name, out),
        Expr::Try(t) => collect_expr_param_match(&t.expr, param_name, out),
        Expr::Paren(p) => collect_expr_param_match(&p.expr, param_name, out),
        _ => {}
    }
}

fn inspect_arm(file: &str, fn_name: &str, arm: &Arm, out: &mut Vec<ExhaustivenessViolation>) {
    let line = arm.pat.span().start().line;
    if arm.guard.is_some() {
        push(out, file, fn_name, line, "match guard forbidden in exhaustive dispatch arm");
    }
    check_top_arm_pat(file, fn_name, &arm.pat, out);
}

fn check_top_arm_pat(file: &str, fn_name: &str, pat: &Pat, out: &mut Vec<ExhaustivenessViolation>) {
    let line = pat.span().start().line;
    match pat {
        Pat::Wild(_) => push(out, file, fn_name, line, "forbidden wildcard '_ =>' arm"),
        Pat::Ident(ident) => match &ident.subpat {
            None => push(
                out,
                file,
                fn_name,
                line,
                &format!("forbidden catch-all binding '{} =>' arm", ident.ident),
            ),
            Some((_, sub)) => check_top_arm_pat(file, fn_name, sub, out),
        },
        Pat::Paren(p) => check_top_arm_pat(file, fn_name, &p.pat, out),
        Pat::Reference(r) => check_top_arm_pat(file, fn_name, &r.pat, out),
        Pat::Or(or_pat) => {
            for case in &or_pat.cases {
                check_top_arm_pat(file, fn_name, case, out);
            }
        }
        other => check_nested_rest(file, fn_name, other, out),
    }
}

fn check_nested_rest(file: &str, fn_name: &str, pat: &Pat, out: &mut Vec<ExhaustivenessViolation>) {
    let line = pat.span().start().line;
    match pat {
        Pat::Rest(_) => push(out, file, fn_name, line, "forbidden '..' rest wildcard in pattern"),
        Pat::Struct(s) => {
            if s.rest.is_some() {
                push(out, file, fn_name, line, "forbidden '..' field wildcard in struct variant pattern");
            }
            for field in &s.fields {
                check_nested_rest(file, fn_name, &field.pat, out);
            }
        }
        Pat::TupleStruct(ts) => {
            for elem in &ts.elems {
                check_nested_rest(file, fn_name, elem, out);
            }
        }
        Pat::Tuple(t) => {
            for elem in &t.elems {
                check_nested_rest(file, fn_name, elem, out);
            }
        }
        Pat::Slice(sl) => {
            for elem in &sl.elems {
                check_nested_rest(file, fn_name, elem, out);
            }
        }
        Pat::Ident(pi) => {
            if let Some((_, sub)) = &pi.subpat {
                check_nested_rest(file, fn_name, sub, out);
            }
        }
        Pat::Paren(p) => check_nested_rest(file, fn_name, &p.pat, out),
        Pat::Reference(r) => check_nested_rest(file, fn_name, &r.pat, out),
        Pat::Or(o) => {
            for c in &o.cases {
                check_nested_rest(file, fn_name, c, out);
            }
        }
        _ => {}
    }
}

fn push(
    out: &mut Vec<ExhaustivenessViolation>,
    file: &str,
    fn_name: &str,
    line: usize,
    reason: &str,
) {
    out.push(ExhaustivenessViolation {
        file: file.to_string(),
        function_name: fn_name.to_string(),
        line,
        reason: reason.to_string(),
    });
}
