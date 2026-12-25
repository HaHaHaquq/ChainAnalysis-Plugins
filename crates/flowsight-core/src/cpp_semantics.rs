//! Match C++ calls by the receiver's class. A class method with the same
//! spelling in an unrelated scope cannot provide the implementation.
use crate::{clang_ast::Ast, symbol_graph::SymbolGraph, types::*};
use std::collections::{HashMap, HashSet};

impl SymbolGraph {
    pub(crate) fn ancestry<'a>(&'a self, ty: &'a str) -> Vec<&'a str> {
        let mut out = vec![ty];
        let mut pos = 0;
        while pos < out.len() && pos < 32 {
            if let Some(t) = self.type_map.get(out[pos]) {
                for base in &t.base_classes {
                    if !out.contains(&base.as_str()) {
                        out.push(base);
                    }
                }
            }
            pos += 1;
        }
        out
    }

    fn receiver_class(&self, f: &FuncSummary, ic: &AstIndirectCall) -> Option<String> {
        if ic.receiver == "this" {
            return f.class_name.clone();
        }
        if let Some(ty) = &ic.receiver_type {
            return Some(ty.clone());
        }
        let cls = f.class_name.as_deref()?;
        for name in self.ancestry(cls) {
            if let Some(field) = self.type_map.get(name).and_then(|t| {
                t.fields
                    .iter()
                    .find(|v| v.name == ic.receiver && !v.is_fn_ptr)
            }) {
                return Some(field.base_type.clone());
            }
        }
        None
    }

    pub(crate) fn resolve_cpp_members(&mut self, summaries: &HashMap<String, FileSymbolSummary>) {
        let mut sites = Vec::new();
        for (id, f) in &self.func_meta {
            if !summaries[&f.file_key].is_cpp {
                continue;
            }
            for ic in &f.indirect_calls {
                let Some(name) = &ic.field else { continue };
                if self.name_to_ids.contains_key(name) {
                    sites.push((
                        id.clone(),
                        ic.range,
                        self.receiver_class(f, ic).unwrap_or_default(),
                    ));
                }
            }
        }
        sites.sort_unstable();
        for (id, range, ty) in sites {
            self.rebind(&id, range, &ty, false, false);
        }
    }

    pub fn apply_clang_ast(&mut self, id: &str, ast: &Ast) {
        for method in &ast.methods {
            let matched = self.func_meta.get(id).is_some_and(|f| {
                f.indirect_calls
                    .iter()
                    .any(|ic| ic.range == method.range && ic.field.as_ref() == Some(&method.name))
            });
            if matched {
                self.rebind(
                    id,
                    method.range,
                    &method.receiver_type,
                    true,
                    method.in_lambda,
                );
            }
        }
    }

    fn rebind(&mut self, id: &str, range: CallRange, raw: &str, clang: bool, nested: bool) {
        let Some(f) = self.func_meta.get(id) else {
            return;
        };
        let Some(ic) = f.indirect_calls.iter().find(|c| c.range == range) else {
            return;
        };
        let Some(name) = &ic.field else { return };
        let ty = raw
            .trim_start_matches("const ")
            .trim_end_matches([' ', '*', '&'])
            .rsplit("::")
            .next()
            .unwrap_or("");
        let bases = self.ancestry(ty);
        let virtual_call = bases.iter().any(|c| {
            self.type_map.get(*c).is_some_and(|t| {
                t.fields
                    .iter()
                    .any(|field| field.name == *name && field.is_virtual)
            })
        });
        let ids = self
            .name_to_ids
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut targets = Vec::new();
        for candidate in ids {
            let Some(method) = self.func_meta.get(candidate) else {
                continue;
            };
            let Some(owner) = method.class_name.as_deref() else {
                continue;
            };
            if method.params.len() != ic.args.len() && !method.signature.contains('=') {
                continue;
            }
            if bases.contains(&owner) || (virtual_call && self.ancestry(owner).contains(&ty)) {
                targets.push(candidate.clone());
            }
        }
        if !virtual_call {
            for base in bases {
                let group: Vec<_> = targets
                    .iter()
                    .filter(|v| self.func_meta[*v].class_name.as_deref() == Some(base))
                    .cloned()
                    .collect();
                if !group.is_empty() {
                    targets = group;
                    break;
                }
            }
            if targets.len() > 1 {
                targets.clear();
            }
        }
        targets.sort();
        let stale: HashSet<_> = self
            .outgoing
            .get(id)
            .into_iter()
            .flatten()
            .filter(|eid| {
                let e = &self.edges[*eid];
                e.call_site_range == Some(range)
                    && matches!(
                        e.kind,
                        EdgeKind::Direct | EdgeKind::VirtualDispatch | EdgeKind::WeakOverride
                    )
            })
            .cloned()
            .collect();
        if stale.is_empty() && targets.is_empty() {
            return;
        }
        if let Some(v) = self.outgoing.get_mut(id) {
            v.retain(|key| !stale.contains(key));
        }
        for eid in stale {
            if let Some(e) = self.edges.remove(&eid) {
                if let Some(v) = self.incoming.get_mut(&e.target) {
                    v.retain(|key| key != &eid);
                    if let Some(node) = self.nodes.get_mut(&e.target) {
                        node.unexpanded_incoming_count = v.len();
                    }
                }
            }
        }
        for target in targets {
            let eid = format!("member:{}:{}:{}:{}", id, range.line, range.column, target);
            let (kind, relation_type) = if virtual_call {
                (EdgeKind::VirtualDispatch, EdgeRelationType::VirtualCall)
            } else {
                (EdgeKind::Direct, EdgeRelationType::Call)
            };
            let label = format!(
                "{}{}{}::{}",
                if clang { "Clang · " } else { "" },
                if nested { "λ · " } else { "" },
                ty,
                name
            );
            self.edges.insert(
                eid.clone(),
                ResolvedEdge {
                    id: eid.clone(),
                    source: id.into(),
                    target: target.clone(),
                    kind,
                    relation_type,
                    label: Some(label),
                    registered_at: None,
                    call_site_line: Some(range.line),
                    call_site_range: Some(range),
                    call_site_file: Some(f.rel_file.clone()),
                    call_site_expr: Some(ic.expr.clone()),
                    conditions: ic.conditions.clone(),
                },
            );
            let into = self.incoming.entry(target.clone()).or_default();
            into.push(eid.clone());
            self.nodes
                .get_mut(&target)
                .unwrap()
                .unexpanded_incoming_count = into.len();
            self.outgoing.entry(id.into()).or_default().push(eid);
        }
        if let Some(v) = self.outgoing.get_mut(id) {
            v.sort_by_key(|key| self.edges[key].call_site_range);
            self.nodes.get_mut(id).unwrap().unexpanded_outgoing_count = v.len();
        }
    }
}
