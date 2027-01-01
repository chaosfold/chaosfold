use crate::cfg_eval::is_cfg_test_attrs;
use proc_macro2::{TokenStream, TokenTree};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{File, ItemFn, ItemImpl, ItemMod, ItemUse, Macro, Path as SynPath, UseTree};

const MAX_SITES_PER_EDGE: usize = 5;

#[derive(Debug, Clone, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct EdgeSite {
    pub file: String,
    pub line: usize,
    pub raw_path: String,
}

#[derive(Serialize)]
pub struct ModuleGraphReport {
    pub package: String,
    pub top_modules: Vec<String>,
    pub edges: Vec<String>,
    pub cyclic_edges: Vec<String>,
    pub edge_sites: BTreeMap<String, Vec<EdgeSite>>,
    pub sccs: Vec<Vec<String>>,
    pub unresolved_refs: Vec<UnresolvedRef>,
}

#[derive(Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct UnresolvedRef {
    pub file: String,
    pub from_mod: String,
    pub raw_path: String,
    pub line: usize,
}

pub struct PackageModuleCollector {
    package: String,
    top_mods: BTreeSet<String>,
    root_exports: BTreeSet<String>,
    root_reexport_origin: BTreeMap<String, String>,
    edges: BTreeSet<(String, String)>,
    edge_sites: BTreeMap<(String, String), BTreeSet<EdgeSite>>,
    unresolved: BTreeSet<UnresolvedRef>,
}

impl PackageModuleCollector {
    pub fn new(package: &str, top_mods: BTreeSet<String>) -> Self {
        Self {
            package: package.to_string(),
            top_mods,
            root_exports: BTreeSet::new(),
            root_reexport_origin: BTreeMap::new(),
            edges: BTreeSet::new(),
            edge_sites: BTreeMap::new(),
            unresolved: BTreeSet::new(),
        }
    }

    pub fn register_root_symbols(&mut self, ast: &File) {
        for item in &ast.items {
            match item {
                syn::Item::Use(u) if !is_cfg_test_attrs(&u.attrs) => {
                    let mut paths = Vec::new();
                    expand_use_with_alias(&u.tree, &mut Vec::new(), &mut paths);
                    for (segs, alias) in paths {
                        let origin = resolve_origin_mod(&segs, &self.top_mods);
                        if let Some(leaf) = alias.or_else(|| segs.last().cloned()) {
                            if leaf != "*" && leaf != "self" {
                                self.root_exports.insert(leaf.clone());
                                if let Some(orig) = origin {
                                    self.root_reexport_origin.insert(leaf, orig);
                                }
                            }
                        }
                    }
                }
                syn::Item::Mod(m) if !is_cfg_test_attrs(&m.attrs) && m.content.is_some() => {
                    self.top_mods.insert(m.ident.to_string());
                }
                syn::Item::Struct(s) => { self.root_exports.insert(s.ident.to_string()); }
                syn::Item::Enum(e) => { self.root_exports.insert(e.ident.to_string()); }
                syn::Item::Fn(f) => { self.root_exports.insert(f.sig.ident.to_string()); }
                syn::Item::Const(c) => { self.root_exports.insert(c.ident.to_string()); }
                syn::Item::Type(t) => { self.root_exports.insert(t.ident.to_string()); }
                syn::Item::Trait(t) => { self.root_exports.insert(t.ident.to_string()); }
                _ => {}
            }
        }
    }

    pub fn scan_file(&mut self, file: &str, mod_segments: &[String], ast: &File) {
        if mod_segments.is_empty() {
            for item in &ast.items {
                if let syn::Item::Mod(m) = item {
                    if !is_cfg_test_attrs(&m.attrs) {
                        if let Some((_, items)) = &m.content {
                            let from_mod = m.ident.to_string();
                            let inline_file = File { shebang: None, attrs: Vec::new(), items: items.clone() };
                            self.scan_file(file, &[from_mod], &inline_file);
                        }
                    }
                }
            }
            return;
        }
        let from_mod = &mod_segments[0];
        if !self.top_mods.contains(from_mod) {
            return;
        }
        let mut visitor = RefVisitor {
            file,
            from_mod,
            depth: mod_segments.len(),
            top_mods: &self.top_mods,
            root_exports: &self.root_exports,
            root_reexport_origin: &self.root_reexport_origin,
            edges: &mut self.edges,
            edge_sites: &mut self.edge_sites,
            unresolved: &mut self.unresolved,
        };
        visitor.visit_file(ast);
    }

    pub fn finish(self) -> ModuleGraphReport {
        let sccs = compute_nontrivial_sccs(&self.top_mods, &self.edges);
        let mut scc_id: BTreeMap<&str, usize> = BTreeMap::new();
        for (idx, comp) in sccs.iter().enumerate() {
            for m in comp {
                scc_id.insert(m.as_str(), idx);
            }
        }
        let mut cyclic_edges = Vec::new();
        for (u, v) in &self.edges {
            if let (Some(su), Some(sv)) = (scc_id.get(u.as_str()), scc_id.get(v.as_str())) {
                if su == sv {
                    cyclic_edges.push(format!("{}::{} -> {}", self.package, u, v));
                }
            }
        }
        let edges = self
            .edges
            .iter()
            .map(|(u, v)| format!("{u} -> {v}"))
            .collect();
        let edge_sites = self
            .edge_sites
            .into_iter()
            .map(|((u, v), sites)| {
                // Keep earliest site for EVERY participating file so file-level `inspect`
                // never drops files on multi-file edges, then cap extra same-file samples.
                let mut per_file: Vec<EdgeSite> = Vec::new();
                let mut seen_files: BTreeSet<String> = BTreeSet::new();
                let mut extras: Vec<EdgeSite> = Vec::new();
                for s in sites {
                    if seen_files.insert(s.file.clone()) {
                        per_file.push(s);
                    } else if extras.len() < MAX_SITES_PER_EDGE {
                        extras.push(s);
                    }
                }
                let remaining = MAX_SITES_PER_EDGE.saturating_sub(per_file.len());
                per_file.extend(extras.into_iter().take(remaining));
                per_file.sort();
                (format!("{}::{u} -> {v}", self.package), per_file)
            })
            .collect();
        ModuleGraphReport {
            package: self.package,
            top_modules: self.top_mods.into_iter().collect(),
            edges,
            cyclic_edges,
            edge_sites,
            sccs,
            unresolved_refs: self.unresolved.into_iter().collect(),
        }
    }
}

fn resolve_origin_mod(segs: &[String], top_mods: &BTreeSet<String>) -> Option<String> {
    let first = segs.first()?.as_str();
    if first == "crate" || first == "self" {
        let second = segs.get(1)?;
        return top_mods.contains(second).then(|| second.clone());
    }
    top_mods.contains(first).then(|| first.to_string())
}

struct RefVisitor<'a> {
    file: &'a str,
    from_mod: &'a str,
    depth: usize,
    top_mods: &'a BTreeSet<String>,
    root_exports: &'a BTreeSet<String>,
    root_reexport_origin: &'a BTreeMap<String, String>,
    edges: &'a mut BTreeSet<(String, String)>,
    edge_sites: &'a mut BTreeMap<(String, String), BTreeSet<EdgeSite>>,
    unresolved: &'a mut BTreeSet<UnresolvedRef>,
}

impl<'a> RefVisitor<'a> {
    fn record_edge(&mut self, to_mod: String, full_segs: &[String], line: usize) {
        let key = (self.from_mod.to_string(), to_mod);
        self.edges.insert(key.clone());
        self.edge_sites.entry(key).or_default().insert(EdgeSite {
            file: self.file.to_string(),
            line,
            raw_path: full_segs.join("::"),
        });
    }

    fn handle_path_segments(&mut self, segs: &[String], line: usize) {
        if segs.len() < 2 {
            return;
        }
        if segs[0] == "crate" {
            self.record_root_target(&segs[1], segs, line);
            return;
        }
        let super_count = segs.iter().take_while(|s| s.as_str() == "super").count();
        if super_count > 0 && super_count >= self.depth {
            if let Some(target) = segs.get(super_count) {
                self.record_root_target(target, segs, line);
            }
        }
    }

    fn record_root_target(&mut self, target: &str, full_segs: &[String], line: usize) {
        if target == self.from_mod || target == "*" || target == "self" {
            return;
        }
        if self.top_mods.contains(target) {
            self.record_edge(target.to_string(), full_segs, line);
        } else if let Some(origin) = self.root_reexport_origin.get(target).cloned() {
            if origin != self.from_mod {
                self.record_edge(origin, full_segs, line);
            }
        } else if !self.root_exports.contains(target) {
            self.unresolved.insert(UnresolvedRef {
                file: self.file.to_string(),
                from_mod: self.from_mod.to_string(),
                raw_path: full_segs.join("::"),
                line,
            });
        }
    }

    fn scan_macro_tokens(&mut self, stream: TokenStream) {
        let tokens: Vec<TokenTree> = stream.into_iter().collect();
        let mut i = 0;
        while i < tokens.len() {
            match &tokens[i] {
                TokenTree::Group(g) => self.scan_macro_tokens(g.stream()),
                TokenTree::Ident(id) if id == "crate" => {
                    if let Some((target, line)) = parse_macro_crate_target(&tokens, i) {
                        self.record_root_target(&target, &["crate".into(), target.clone()], line);
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }
}

fn parse_macro_crate_target(tokens: &[TokenTree], idx: usize) -> Option<(String, usize)> {
    let TokenTree::Punct(p1) = tokens.get(idx + 1)? else { return None };
    let TokenTree::Punct(p2) = tokens.get(idx + 2)? else { return None };
    if p1.as_char() != ':' || p2.as_char() != ':' {
        return None;
    }
    let TokenTree::Ident(target) = tokens.get(idx + 3)? else { return None };
    Some((target.to_string(), target.span().start().line))
}

impl<'ast, 'a> Visit<'ast> for RefVisitor<'a> {
    fn visit_item_mod(&mut self, node: &'ast ItemMod) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        self.depth += 1;
        visit::visit_item_mod(self, node);
        self.depth -= 1;
    }

    fn visit_item_fn(&mut self, node: &'ast ItemFn) {
        if !is_cfg_test_attrs(&node.attrs) {
            visit::visit_item_fn(self, node);
        }
    }

    fn visit_item_impl(&mut self, node: &'ast ItemImpl) {
        if !is_cfg_test_attrs(&node.attrs) {
            visit::visit_item_impl(self, node);
        }
    }

    fn visit_item_use(&mut self, node: &'ast ItemUse) {
        if is_cfg_test_attrs(&node.attrs) {
            return;
        }
        let mut paths = Vec::new();
        expand_use_with_alias(&node.tree, &mut Vec::new(), &mut paths);
        let line = node.span().start().line;
        for (segs, _) in paths {
            self.handle_path_segments(&segs, line);
        }
    }

    fn visit_path(&mut self, node: &'ast SynPath) {
        let segs = syn_path_segments(node);
        self.handle_path_segments(&segs, node.span().start().line);
        visit::visit_path(self, node);
    }

    fn visit_macro(&mut self, node: &'ast Macro) {
        self.scan_macro_tokens(node.tokens.clone());
        visit::visit_macro(self, node);
    }
}

fn syn_path_segments(path: &SynPath) -> Vec<String> {
    path.segments.iter().map(|s| s.ident.to_string()).collect()
}

fn expand_use_with_alias(
    tree: &UseTree,
    cur: &mut Vec<String>,
    out: &mut Vec<(Vec<String>, Option<String>)>,
) {
    match tree {
        UseTree::Path(p) => {
            cur.push(p.ident.to_string());
            expand_use_with_alias(&p.tree, cur, out);
            cur.pop();
        }
        UseTree::Name(n) => {
            cur.push(n.ident.to_string());
            out.push((cur.clone(), None));
            cur.pop();
        }
        UseTree::Rename(r) => {
            cur.push(r.ident.to_string());
            out.push((cur.clone(), Some(r.rename.to_string())));
            cur.pop();
        }
        UseTree::Glob(_) => {
            cur.push("*".to_string());
            out.push((cur.clone(), None));
            cur.pop();
        }
        UseTree::Group(g) => {
            for item in &g.items {
                expand_use_with_alias(item, cur, out);
            }
        }
    }
}

fn compute_nontrivial_sccs(
    nodes: &BTreeSet<String>,
    edges: &BTreeSet<(String, String)>,
) -> Vec<Vec<String>> {
    let mut adj: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (u, v) in edges {
        adj.entry(u.as_str()).or_default().push(v.as_str());
    }
    let mut state = TarjanState::default();
    for node in nodes {
        if !state.indices.contains_key(node.as_str()) {
            tarjan_dfs(node.as_str(), &adj, &mut state);
        }
    }
    state.sccs.sort();
    state.sccs
}

#[derive(Default)]
struct TarjanState<'a> {
    next_index: usize,
    indices: BTreeMap<&'a str, usize>,
    lowlink: BTreeMap<&'a str, usize>,
    stack: Vec<&'a str>,
    on_stack: BTreeSet<&'a str>,
    sccs: Vec<Vec<String>>,
}

fn tarjan_dfs<'a>(
    v: &'a str,
    adj: &BTreeMap<&'a str, Vec<&'a str>>,
    st: &mut TarjanState<'a>,
) {
    let idx = st.next_index;
    st.next_index += 1;
    st.indices.insert(v, idx);
    st.lowlink.insert(v, idx);
    st.stack.push(v);
    st.on_stack.insert(v);

    if let Some(neighbors) = adj.get(v) {
        for &w in neighbors {
            if !st.indices.contains_key(w) {
                tarjan_dfs(w, adj, st);
                let lw = st.lowlink[w];
                let lv = st.lowlink[v];
                st.lowlink.insert(v, lv.min(lw));
            } else if st.on_stack.contains(w) {
                let iw = st.indices[w];
                let lv = st.lowlink[v];
                st.lowlink.insert(v, lv.min(iw));
            }
        }
    }

    if st.lowlink[v] == st.indices[v] {
        let mut comp = Vec::new();
        while let Some(w) = st.stack.pop() {
            st.on_stack.remove(w);
            comp.push(w.to_string());
            if w == v {
                break;
            }
        }
        if comp.len() >= 2 {
            comp.sort();
            st.sccs.push(comp);
        }
    }
}
