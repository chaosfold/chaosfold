use crate::cfg_eval::{collect_lint_escapes, is_cfg_test_attrs, LintEscape};
use crate::commit_guard::{
    check_method_call, check_ufcs_call, scan_macro_tokens as scan_commit_macro_tokens,
    UncheckedCommitSite,
};
use crate::source_guards::{
    check_covered_frontier_field, check_covered_frontier_pat, check_fs_rename_path,
    scan_frontier_macro_tokens, scan_rename_macro_tokens, RenameImportScope, SourceFieldSite,
    SourceRenameSite,
};
use crate::variant_guard::{
    matches_subject_tokens, norm_ident_str, scan_macro_tokens, VariantImportScope,
};
use proc_macro2::Span;
use serde::Serialize;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{
    Arm, Attribute, Block, Expr, Field, File, ImplItemConst, ImplItemFn, ImplItemType, ItemConst,
    ItemEnum, ItemExternCrate, ItemFn, ItemForeignMod, ItemImpl, ItemMod, ItemStatic, ItemStruct,
    ItemTrait, ItemType, ItemUnion, ItemUse, Local, Macro, Meta, PatStruct, TraitItemConst,
    TraitItemFn, TraitItemType, Type, UseTree, Variant, Visibility,
};

#[derive(Serialize)]
pub struct ItemSpan {
    pub package: String,
    pub target: String,
    pub file: String,
    pub item_path: String,
    pub item_kind: String,
    pub visibility: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub line_start: usize,
    pub line_end: usize,
}

#[derive(Serialize)]
pub struct PublicExport {
    pub package: String,
    pub file: String,
    pub kind: String,
    pub path: String,
    pub line: usize,
}

#[derive(Serialize)]
pub struct IncludeSite {
    pub package: String,
    pub file: String,
    pub item_path: String,
    pub line: usize,
    pub tokens: String,
}

#[derive(Debug, Serialize)]
pub struct ProdTestFileRef {
    pub package: String,
    pub file: String,
    pub mod_name: String,
    pub path_hint: String,
    pub line: usize,
}

#[derive(Debug, Serialize)]
pub struct VariantConstructSite {
    pub package: String,
    pub file: String,
    pub item_path: String,
    pub variant: String,
    pub line: usize,
}

pub struct LineIndex {
    line_starts: Vec<usize>,
    len: usize,
}

impl LineIndex {
    pub fn new(src: &str) -> Self {
        let mut line_starts = vec![0usize];
        for (idx, b) in src.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(idx + 1);
            }
        }
        Self { line_starts, len: src.len() }
    }

    pub fn byte_offset(&self, src: &str, line_1: usize, col_0: usize) -> usize {
        if line_1 == 0 {
            return 0;
        }
        let Some(&start) = self.line_starts.get(line_1 - 1) else {
            return self.len;
        };
        let rest = &src[start..];
        for (seen, (rel_b, ch)) in rest.char_indices().enumerate() {
            if seen == col_0 || ch == '\n' {
                return start + rel_b;
            }
        }
        self.len
    }

    pub fn span_bytes(&self, src: &str, span: Span) -> (usize, usize, usize, usize) {
        let s = span.start();
        let e = span.end();
        let bs = self.byte_offset(src, s.line, s.column);
        let be = self.byte_offset(src, e.line, e.column);
        (bs, be.max(bs), s.line, e.line)
    }
}

pub struct FileIndexOutput {
    pub items: Vec<ItemSpan>,
    pub escapes: Vec<LintEscape>,
    pub exports: Vec<PublicExport>,
    pub includes: Vec<IncludeSite>,
    pub prod_test_refs: Vec<ProdTestFileRef>,
    pub variant_constructions: Vec<VariantConstructSite>,
    pub unchecked_commit_calls: Vec<UncheckedCommitSite>,
    pub raw_covered_frontier_sites: Vec<SourceFieldSite>,
    pub raw_fs_rename_sites: Vec<SourceRenameSite>,
    pub has_prod_fn: bool,
}

pub fn index_parsed_file(
    package: &str,
    target: &str,
    file: &str,
    mod_prefix: &[String],
    src: &str,
    ast: &File,
) -> FileIndexOutput {
    let line_index = LineIndex::new(src);
    let mut visitor = SpanVisitor {
        package: package.to_string(),
        target: target.to_string(),
        file: file.to_string(),
        src,
        line_index,
        mod_stack: mod_prefix.to_vec(),
        impl_stack: Vec::new(),
        fn_stack: Vec::new(),
        items: Vec::new(),
        escapes: Vec::new(),
        exports: Vec::new(),
        includes: Vec::new(),
        prod_test_refs: Vec::new(),
        variant_constructions: Vec::new(),
        unchecked_commit_calls: Vec::new(),
        raw_covered_frontier_sites: Vec::new(),
        raw_fs_rename_sites: Vec::new(),
        import_scopes: vec![VariantImportScope::root().child_for_items(&ast.items)],
        rename_scopes: vec![RenameImportScope::root().child_for_items(&ast.items)],
        has_prod_fn: false,
    };
    let root_path = visitor.current_scope();
    collect_lint_escapes(&ast.attrs, file, &root_path, &mut visitor.escapes);
    visitor.visit_file(ast);
    FileIndexOutput {
        items: visitor.items,
        escapes: visitor.escapes,
        exports: visitor.exports,
        includes: visitor.includes,
        prod_test_refs: visitor.prod_test_refs,
        variant_constructions: visitor.variant_constructions,
        unchecked_commit_calls: visitor.unchecked_commit_calls,
        raw_covered_frontier_sites: visitor.raw_covered_frontier_sites,
        raw_fs_rename_sites: visitor.raw_fs_rename_sites,
        has_prod_fn: visitor.has_prod_fn,
    }
}

struct SpanVisitor<'a> {
    package: String,
    target: String,
    file: String,
    src: &'a str,
    line_index: LineIndex,
    mod_stack: Vec<String>,
    impl_stack: Vec<String>,
    fn_stack: Vec<String>,
    items: Vec<ItemSpan>,
    escapes: Vec<LintEscape>,
    exports: Vec<PublicExport>,
    includes: Vec<IncludeSite>,
    prod_test_refs: Vec<ProdTestFileRef>,
    variant_constructions: Vec<VariantConstructSite>,
    unchecked_commit_calls: Vec<UncheckedCommitSite>,
    raw_covered_frontier_sites: Vec<SourceFieldSite>,
    raw_fs_rename_sites: Vec<SourceRenameSite>,
    import_scopes: Vec<VariantImportScope>,
    rename_scopes: Vec<RenameImportScope>,
    has_prod_fn: bool,
}

impl<'a> SpanVisitor<'a> {
    fn active_import_scope(&self) -> &VariantImportScope {
        self.import_scopes.last().expect("root import scope present")
    }
    fn active_rename_scope(&self) -> &RenameImportScope {
        self.rename_scopes.last().expect("root rename scope present")
    }
    fn current_scope(&self) -> String {
        let mut parts = vec![self.package.replace('-', "_")];
        parts.extend(self.mod_stack.iter().cloned());
        parts.extend(self.impl_stack.iter().cloned());
        parts.extend(self.fn_stack.iter().cloned());
        parts.join("::")
    }

    fn qualified_item(&self, name: &str) -> String {
        format!("{}::{}", self.current_scope(), name)
    }

    fn record_item(&mut self, name: &str, kind: &str, vis: &Visibility, span: Span) -> String {
        let item_path = self.qualified_item(name);
        let (byte_start, byte_end, line_start, line_end) = self.line_index.span_bytes(self.src, span);
        self.items.push(ItemSpan {
            package: self.package.clone(),
            target: self.target.clone(),
            file: self.file.clone(),
            item_path: item_path.clone(),
            item_kind: kind.to_string(),
            visibility: format_vis(vis),
            byte_start,
            byte_end,
            line_start,
            line_end,
        });
        item_path
    }

    fn check_attrs(&mut self, attrs: &[Attribute], item_path: &str) {
        collect_lint_escapes(attrs, &self.file, item_path, &mut self.escapes);
    }

    fn record_pub_export(&mut self, vis: &Visibility, kind: &str, path: String, span: Span) {
        if matches!(vis, Visibility::Public(_)) {
            self.exports.push(PublicExport {
                package: self.package.clone(),
                file: self.file.clone(),
                kind: kind.to_string(),
                path,
                line: span.start().line,
            });
        }
    }

    fn check_mod_test_path(&mut self, node: &ItemMod) {
        let name = node.ident.to_string();
        if node.content.is_none() && is_excluded_test_filename(&format!("{name}.rs")) {
            self.prod_test_refs.push(ProdTestFileRef {
                package: self.package.clone(),
                file: self.file.clone(),
                mod_name: name.clone(),
                path_hint: format!("{name}.rs"),
                line: node.span().start().line,
            });
        }
        if let Some(hint) = extract_path_attr(&node.attrs) {
            if is_excluded_test_filename(&hint) {
                self.prod_test_refs.push(ProdTestFileRef {
                    package: self.package.clone(),
                    file: self.file.clone(),
                    mod_name: name,
                    path_hint: hint,
                    line: node.span().start().line,
                });
            }
        }
    }

    fn record_expr_guards(&mut self, node: &Expr) {
        match node {
            Expr::Field(ef) => {
                if let Some(line) = check_covered_frontier_field(ef) {
                    self.push_frontier_site("field_access", line);
                }
            }
            Expr::Path(ep) => {
                if let Some((callee, line)) = check_fs_rename_path(&ep.path, self.active_rename_scope()) {
                    self.push_rename_site(callee, line);
                }
            }
            Expr::Struct(es) => {
                if let Some(variant) = self.active_import_scope().matches_struct_path(&es.path) {
                    self.push_variant_site(variant, es.path.span().start().line);
                }
            }
            Expr::MethodCall(mc) => {
                if let Some((method, reason, line)) = check_method_call(mc) {
                    self.push_commit_site(method, reason, line);
                }
            }
            Expr::Call(call) => {
                if let Some((method, reason, line)) = check_ufcs_call(call) {
                    self.push_commit_site(method, reason, line);
                }
            }
            _ => {}
        }
    }

    fn push_variant_site(&mut self, variant: &str, line: usize) {
        self.variant_constructions.push(VariantConstructSite {
            package: self.package.clone(),
            file: self.file.clone(),
            item_path: self.current_scope(),
            variant: format!("OpPayload::{variant}"),
            line,
        });
    }

    fn push_commit_site(&mut self, method: String, reason: &str, line: usize) {
        self.unchecked_commit_calls.push(UncheckedCommitSite {
            package: self.package.clone(),
            file: self.file.clone(),
            item_path: self.current_scope(),
            method,
            reason: reason.to_string(),
            line,
        });
    }

    fn push_frontier_site(&mut self, kind: &str, line: usize) {
        self.raw_covered_frontier_sites.push(SourceFieldSite {
            package: self.package.clone(),
            file: self.file.clone(),
            item_path: self.current_scope(),
            field: "covered_frontier".to_string(),
            kind: kind.to_string(),
            line,
        });
    }

    fn push_rename_site(&mut self, callee: String, line: usize) {
        self.raw_fs_rename_sites.push(SourceRenameSite {
            package: self.package.clone(),
            file: self.file.clone(),
            item_path: self.current_scope(),
            callee,
            line,
        });
    }

    fn record_macro_guards(&mut self, macro_name: &str, tokens: &proc_macro2::TokenStream) {
        let mut hits = Vec::new();
        let scope = self.active_import_scope();
        if macro_name == "matches" {
            let subj = matches_subject_tokens(tokens);
            scan_macro_tokens(&subj, scope, &mut hits);
        } else {
            scan_macro_tokens(tokens, scope, &mut hits);
        }
        for (line, variant) in hits {
            self.push_variant_site(variant, line);
        }
        let mut commit_hits = Vec::new();
        scan_commit_macro_tokens(tokens, &mut commit_hits);
        for (method, reason, line) in commit_hits {
            self.push_commit_site(method, reason, line);
        }
        let mut frontier_hits = Vec::new();
        scan_frontier_macro_tokens(tokens, &mut frontier_hits);
        for (line, kind) in frontier_hits {
            self.push_frontier_site(kind, line);
        }
        let mut rename_hits = Vec::new();
        scan_rename_macro_tokens(tokens, self.active_rename_scope(), &mut rename_hits);
        for (callee, line) in rename_hits {
            self.push_rename_site(callee, line);
        }
    }
}

pub fn is_excluded_test_filename(rel_or_hint: &str) -> bool {
    let norm = rel_or_hint.replace('\\', "/");
    let base = norm.rsplit('/').next().unwrap_or(&norm);
    base == "tests.rs"
        || base.ends_with("_tests.rs")
        || norm.starts_with("tests/")
        || norm.contains("/tests/")
}

fn extract_path_attr(attrs: &[Attribute]) -> Option<String> {
    for attr in attrs {
        if !attr.path().is_ident("path") {
            continue;
        }
        if let Meta::NameValue(nv) = &attr.meta {
            if let Expr::Lit(lit) = &nv.value {
                if let syn::Lit::Str(s) = &lit.lit {
                    return Some(s.value());
                }
            }
        }
    }
    None
}

impl<'ast, 'a> Visit<'ast> for SpanVisitor<'a> {
    fn visit_item_mod(&mut self, node: &'ast ItemMod) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        self.check_mod_test_path(node);
        let name = node.ident.to_string();
        let path = self.record_item(&name, "mod", &node.vis, node.span());
        self.check_attrs(&node.attrs, &path);
        self.record_pub_export(&node.vis, "pub_mod", path, node.span());
        if let Some((_, ref items)) = node.content {
            let child_scope = self.active_import_scope().child_for_items(items);
            let child_rename = self.active_rename_scope().child_for_items(items);
            self.import_scopes.push(child_scope);
            self.rename_scopes.push(child_rename);
            self.mod_stack.push(name);
            visit::visit_item_mod(self, node);
            self.mod_stack.pop();
            self.rename_scopes.pop();
            self.import_scopes.pop();
        }
    }

    fn visit_block(&mut self, node: &'ast Block) {
        let child_scope = self.active_import_scope().child_for_block(node);
        let child_rename = self.active_rename_scope().child_for_block(node);
        self.import_scopes.push(child_scope);
        self.rename_scopes.push(child_rename);
        visit::visit_block(self, node);
        self.rename_scopes.pop();
        self.import_scopes.pop();
    }

    fn visit_item_fn(&mut self, node: &'ast ItemFn) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        self.has_prod_fn = true;
        let name = node.sig.ident.to_string();
        let path = self.record_item(&name, "fn", &node.vis, node.span());
        self.check_attrs(&node.attrs, &path);
        self.record_pub_export(&node.vis, "pub_fn", path, node.span());
        self.fn_stack.push(name);
        visit::visit_item_fn(self, node);
        self.fn_stack.pop();
    }

    fn visit_item_impl(&mut self, node: &'ast ItemImpl) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let label = format_impl_label(node);
        let scope = format!("{}::{}", self.current_scope(), label);
        self.check_attrs(&node.attrs, &scope);
        self.impl_stack.push(label);
        visit::visit_item_impl(self, node);
        self.impl_stack.pop();
    }

    fn visit_impl_item_fn(&mut self, node: &'ast ImplItemFn) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        self.has_prod_fn = true;
        let name = node.sig.ident.to_string();
        let path = self.record_item(&name, "method", &node.vis, node.span());
        self.check_attrs(&node.attrs, &path);
        self.record_pub_export(&node.vis, "pub_method", path, node.span());
        self.fn_stack.push(name);
        visit::visit_impl_item_fn(self, node);
        self.fn_stack.pop();
    }

    fn visit_impl_item_const(&mut self, node: &'ast ImplItemConst) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let name = node.ident.to_string();
        let path = self.record_item(&name, "assoc_const", &node.vis, node.span());
        self.check_attrs(&node.attrs, &path);
        visit::visit_impl_item_const(self, node);
    }

    fn visit_impl_item_type(&mut self, node: &'ast ImplItemType) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let path = self.qualified_item(&node.ident.to_string());
        self.check_attrs(&node.attrs, &path);
        visit::visit_impl_item_type(self, node);
    }

    fn visit_item_trait(&mut self, node: &'ast ItemTrait) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let label = format!("trait::{}", node.ident);
        let scope = format!("{}::{label}", self.current_scope());
        self.check_attrs(&node.attrs, &scope);
        self.impl_stack.push(label);
        visit::visit_item_trait(self, node);
        self.impl_stack.pop();
    }

    fn visit_trait_item_fn(&mut self, node: &'ast TraitItemFn) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let name = node.sig.ident.to_string();
        if node.default.is_some() {
            self.has_prod_fn = true;
            let path = self.record_item(&name, "trait_default_fn", &Visibility::Inherited, node.span());
            self.check_attrs(&node.attrs, &path);
            self.fn_stack.push(name);
            visit::visit_trait_item_fn(self, node);
            self.fn_stack.pop();
        } else {
            let path = self.qualified_item(&name);
            self.check_attrs(&node.attrs, &path);
        }
    }

    fn visit_trait_item_const(&mut self, node: &'ast TraitItemConst) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let path = self.record_item(&node.ident.to_string(), "trait_const", &Visibility::Inherited, node.span());
        self.check_attrs(&node.attrs, &path);
        visit::visit_trait_item_const(self, node);
    }

    fn visit_trait_item_type(&mut self, node: &'ast TraitItemType) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let path = self.qualified_item(&node.ident.to_string());
        self.check_attrs(&node.attrs, &path);
        visit::visit_trait_item_type(self, node);
    }

    fn visit_item_const(&mut self, node: &'ast ItemConst) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let name = node.ident.to_string();
        let path = self.record_item(&name, "const", &node.vis, node.span());
        self.check_attrs(&node.attrs, &path);
        visit::visit_item_const(self, node);
    }

    fn visit_item_static(&mut self, node: &'ast ItemStatic) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let name = node.ident.to_string();
        let path = self.record_item(&name, "static", &node.vis, node.span());
        self.check_attrs(&node.attrs, &path);
        visit::visit_item_static(self, node);
    }

    fn visit_item_struct(&mut self, node: &'ast ItemStruct) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let path = self.qualified_item(&node.ident.to_string());
        self.check_attrs(&node.attrs, &path);
        if matches!(node.vis, Visibility::Public(_)) {
            let pub_fields: Vec<String> = node
                .fields
                .iter()
                .filter(|f| matches!(f.vis, Visibility::Public(_)))
                .filter_map(|f| f.ident.as_ref().map(ToString::to_string))
                .collect();
            let detail = if pub_fields.is_empty() {
                path
            } else {
                format!("{path}{{{}}}", pub_fields.join(","))
            };
            self.record_pub_export(&node.vis, "pub_struct", detail, node.span());
        }
        visit::visit_item_struct(self, node);
    }

    fn visit_item_enum(&mut self, node: &'ast ItemEnum) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let path = self.qualified_item(&node.ident.to_string());
        self.check_attrs(&node.attrs, &path);
        visit::visit_item_enum(self, node);
    }

    fn visit_item_type(&mut self, node: &'ast ItemType) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let path = self.qualified_item(&node.ident.to_string());
        self.check_attrs(&node.attrs, &path);
        visit::visit_item_type(self, node);
    }

    fn visit_item_union(&mut self, node: &'ast ItemUnion) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let path = self.qualified_item(&node.ident.to_string());
        self.check_attrs(&node.attrs, &path);
        visit::visit_item_union(self, node);
    }

    fn visit_item_foreign_mod(&mut self, node: &'ast ItemForeignMod) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let scope = self.current_scope();
        self.check_attrs(&node.attrs, &scope);
        visit::visit_item_foreign_mod(self, node);
    }

    fn visit_item_extern_crate(&mut self, node: &'ast ItemExternCrate) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let path = self.qualified_item(&node.ident.to_string());
        self.check_attrs(&node.attrs, &path);
    }

    fn visit_item_use(&mut self, node: &'ast ItemUse) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let scope = self.current_scope();
        self.check_attrs(&node.attrs, &scope);
        if matches!(node.vis, Visibility::Public(_)) {
            let mut leaves = Vec::new();
            flatten_use_tree(&node.tree, "", &mut leaves);
            for leaf in leaves {
                self.record_pub_export(&node.vis, "pub_use", leaf, node.span());
            }
        }
    }

    fn visit_field(&mut self, node: &'ast Field) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let scope = self.current_scope();
        self.check_attrs(&node.attrs, &scope);
        visit::visit_field(self, node);
    }

    fn visit_variant(&mut self, node: &'ast Variant) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let scope = self.current_scope();
        self.check_attrs(&node.attrs, &scope);
        visit::visit_variant(self, node);
    }

    fn visit_local(&mut self, node: &'ast Local) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let scope = self.current_scope();
        self.check_attrs(&node.attrs, &scope);
        visit::visit_local(self, node);
    }

    fn visit_arm(&mut self, node: &'ast Arm) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let scope = self.current_scope();
        self.check_attrs(&node.attrs, &scope);
        visit::visit_arm(self, node);
    }

    fn visit_pat_struct(&mut self, node: &'ast PatStruct) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        if let Some(line) = check_covered_frontier_pat(node) {
            self.push_frontier_site("destructure", line);
        }
        visit::visit_pat_struct(self, node);
    }

    fn visit_expr(&mut self, node: &'ast Expr) {
        let attrs = expr_attrs(node);
        if is_cfg_test_attrs(attrs) {
            return;
        }
        if !attrs.is_empty() {
            let scope = self.current_scope();
            self.check_attrs(attrs, &scope);
        }
        self.record_expr_guards(node);
        visit::visit_expr(self, node);
    }

    fn visit_stmt(&mut self, node: &'ast syn::Stmt) {
        if let syn::Stmt::Macro(sm) = node {
            if is_cfg_test_attrs(&sm.attrs) {
                return;
            }
            let scope = self.current_scope();
            self.check_attrs(&sm.attrs, &scope);
        }
        visit::visit_stmt(self, node);
    }

    fn visit_item_macro(&mut self, node: &'ast syn::ItemMacro) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let scope = self.current_scope();
        self.check_attrs(&node.attrs, &scope);
        visit::visit_item_macro(self, node);
    }

    fn visit_macro(&mut self, node: &'ast Macro) {
        let macro_name = node
            .path
            .segments
            .last()
            .map(|s| norm_ident_str(&s.ident.to_string()).to_string())
            .unwrap_or_default();
        if node.path.is_ident("include") {
            self.includes.push(IncludeSite {
                package: self.package.clone(),
                file: self.file.clone(),
                item_path: self.current_scope(),
                line: node.span().start().line,
                tokens: node.tokens.to_string(),
            });
        } else {
            self.record_macro_guards(&macro_name, &node.tokens);
        }
        visit::visit_macro(self, node);
    }
}

fn expr_attrs(expr: &Expr) -> &[Attribute] {
    match expr {
        Expr::Array(e) => &e.attrs,
        Expr::Assign(e) => &e.attrs,
        Expr::Async(e) => &e.attrs,
        Expr::Await(e) => &e.attrs,
        Expr::Binary(e) => &e.attrs,
        Expr::Block(e) => &e.attrs,
        Expr::Break(e) => &e.attrs,
        Expr::Call(e) => &e.attrs,
        Expr::Cast(e) => &e.attrs,
        Expr::Closure(e) => &e.attrs,
        Expr::Const(e) => &e.attrs,
        Expr::Continue(e) => &e.attrs,
        Expr::Field(e) => &e.attrs,
        Expr::ForLoop(e) => &e.attrs,
        Expr::Group(e) => &e.attrs,
        Expr::If(e) => &e.attrs,
        Expr::Index(e) => &e.attrs,
        Expr::Infer(e) => &e.attrs,
        Expr::Let(e) => &e.attrs,
        Expr::Lit(e) => &e.attrs,
        Expr::Loop(e) => &e.attrs,
        Expr::Macro(e) => &e.attrs,
        Expr::Match(e) => &e.attrs,
        Expr::MethodCall(e) => &e.attrs,
        Expr::Paren(e) => &e.attrs,
        Expr::Path(e) => &e.attrs,
        Expr::Range(e) => &e.attrs,
        Expr::RawAddr(e) => &e.attrs,
        Expr::Reference(e) => &e.attrs,
        Expr::Repeat(e) => &e.attrs,
        Expr::Return(e) => &e.attrs,
        Expr::Struct(e) => &e.attrs,
        Expr::Try(e) => &e.attrs,
        Expr::TryBlock(e) => &e.attrs,
        Expr::Tuple(e) => &e.attrs,
        Expr::Unary(e) => &e.attrs,
        Expr::Unsafe(e) => &e.attrs,
        Expr::While(e) => &e.attrs,
        Expr::Yield(e) => &e.attrs,
        _ => &[],
    }
}

fn format_vis(vis: &Visibility) -> String {
    match vis {
        Visibility::Public(_) => "pub".to_string(),
        Visibility::Restricted(r) => {
            let p: Vec<String> = r.path.segments.iter().map(|s| s.ident.to_string()).collect();
            format!("pub({})", p.join("::"))
        }
        Visibility::Inherited => "private".to_string(),
    }
}

fn format_impl_label(node: &ItemImpl) -> String {
    let self_ty = format_type_name(&node.self_ty);
    if let Some((_, trait_path, _)) = &node.trait_ {
        let tr: Vec<String> = trait_path.segments.iter().map(|s| s.ident.to_string()).collect();
        format!("<{self_ty} as {}>", tr.join("::"))
    } else {
        self_ty
    }
}

fn format_type_name(ty: &Type) -> String {
    match ty {
        Type::Path(tp) => tp
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect::<Vec<_>>()
            .join("::"),
        Type::Reference(r) => format!("&{}", format_type_name(&r.elem)),
        _ => "UnknownType".to_string(),
    }
}

fn flatten_use_tree(tree: &UseTree, prefix: &str, out: &mut Vec<String>) {
    match tree {
        UseTree::Path(p) => {
            let next = join_prefix(prefix, &p.ident.to_string());
            flatten_use_tree(&p.tree, &next, out);
        }
        UseTree::Name(n) => out.push(join_prefix(prefix, &n.ident.to_string())),
        UseTree::Rename(r) => out.push(format!("{} as {}", join_prefix(prefix, &r.ident.to_string()), r.rename)),
        UseTree::Glob(_) => out.push(join_prefix(prefix, "*")),
        UseTree::Group(g) => {
            for item in &g.items {
                flatten_use_tree(item, prefix, out);
            }
        }
    }
}

fn join_prefix(prefix: &str, seg: &str) -> String {
    if prefix.is_empty() { seg.to_string() } else { format!("{prefix}::{seg}") }
}
