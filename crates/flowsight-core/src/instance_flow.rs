//! Query-local data flow. An edge can be infeasible for a particular caller
//! without being removed from the shared graph.
mod index;
pub(crate) mod syntax;
use crate::{symbol_graph::SymbolGraph, types::*};
pub(crate) use index::Index;
use index::Product;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use syntax::{plain, Test};

#[derive(Clone, Debug, Default, Eq, PartialEq, Hash)]
struct Frame {
    receiver: String,
    params: BTreeMap<String, String>,
    aliases: BTreeMap<String, String>,
    allocated: BTreeMap<String, BTreeSet<String>>,
    tests: BTreeSet<Test>,
}

type Position = (usize, usize);

impl Frame {
    fn canonical(&self, mut key: String) -> String {
        for _ in 0..8 {
            let Some(to) = self.aliases.get(&key) else {
                break;
            };
            if to == &key {
                break;
            }
            key = to.clone();
        }
        key
    }
    fn attach(&mut self, key: &str, product: &Product, links: Vec<(String, String)>) {
        self.allocated.insert(key.into(), product.types.clone());
        for (field, source) in links {
            self.aliases.insert(format!("{key}.{field}"), source);
        }
    }
    fn enter(&mut self, g: &SymbolGraph, id: &str) {
        let Some(owner) = g.func_meta.get(id).and_then(|f| f.class_name.as_deref()) else {
            return;
        };
        for ty in g.ancestry(owner) {
            if let Some(members) = g.instances.members.get(ty) {
                for (field, p) in members {
                    let key = format!("{}.{field}", self.receiver);
                    if self.allocated.contains_key(&key) {
                        continue;
                    }
                    let links = p
                        .links
                        .iter()
                        .filter(|(_, v)| members.contains_key(*v))
                        .map(|(k, v)| (k.clone(), format!("{}.{v}", self.receiver)))
                        .collect();
                    self.attach(&key, p, links);
                }
            }
        }
    }
    fn start(g: &SymbolGraph, id: &str, registration: Option<Test>) -> Self {
        let mut state = Self {
            receiver: "this".into(),
            ..Default::default()
        };
        state.enter(g, id);
        state.tests.extend(registration);
        state
    }

    // Resolve copies at the point they were made, so a later rebind of the
    // original variable cannot silently change the earlier copy.
    fn value(
        &mut self,
        g: &SymbolGraph,
        id: &str,
        expr: &str,
        at: Position,
        depth: usize,
    ) -> Option<String> {
        if depth > 8 {
            return None;
        }
        let f = g.func_meta.get(id)?;
        let expr = expr.trim().trim_start_matches('&').trim();
        if expr.starts_with('"') || matches!(expr, "true" | "false") || expr.parse::<i64>().is_ok()
        {
            return Some(expr.into());
        }
        let normalized = expr.replace("->", ".");
        let mut parts = normalized.split('.');
        let name = parts.next()?;
        if !plain(name) {
            return None;
        }
        let mut key = if name == "this" {
            self.receiver.clone()
        } else if let Some(w) = f
            .instance_facts
            .writes
            .iter()
            .rev()
            .find(|w| w.dst == name && w.at <= at && at < w.end)
        {
            if w.conditional && !w.block_end.is_some_and(|end| at < end) {
                return None;
            }
            if let Some(p) = g.instances.sites.get(id).and_then(|s| s.get(&w.at)) {
                let key = format!("{id}@{}:{}", w.at.0, w.at.1);
                let mut links = Vec::new();
                for (k, v) in &p.links {
                    if let Some(source) =
                        self.value(g, id, v, (w.at.0, w.at.1.saturating_sub(1)), depth + 1)
                    {
                        links.push((k.clone(), source));
                    }
                }
                self.attach(&key, p, links);
                key
            } else if !w.value.is_empty() && w.value != "nullptr" {
                self.value(
                    g,
                    id,
                    &w.value,
                    (w.at.0, w.at.1.saturating_sub(1)),
                    depth + 1,
                )?
            } else if w.local {
                format!("{id}@{}:{}", w.at.0, w.at.1)
            } else {
                return None;
            }
        } else if let Some(actual) = self.params.get(name) {
            actual.clone()
        } else if f.params.iter().any(|p| p.name == name) {
            format!("{id}@{name}")
        } else if f.class_name.is_some() {
            self.canonical(format!("{}.{name}", self.receiver))
        } else {
            format!("{id}@{name}")
        };
        for field in parts {
            if !plain(field) && !field.contains('[') {
                return None;
            }
            key = self.canonical(format!("{key}.{field}"));
        }
        Some(key)
    }

    fn assume(&mut self, g: &SymbolGraph, id: &str, test: &Test, at: Position) -> bool {
        let Some(path) = self.value(g, id, &test.path, at, 0) else {
            return true;
        };
        if path.starts_with(['"', '\''])
            || matches!(path.as_str(), "true" | "false")
            || path.parse::<i64>().is_ok()
        {
            return (path == test.value) == test.equal;
        }
        if self.tests.iter().any(|t| {
            t.path == path
                && ((t.value == test.value && t.equal != test.equal)
                    || (t.equal && test.equal && t.value != test.value))
        }) {
            return false;
        }
        self.tests.insert(Test {
            path,
            ..test.clone()
        });
        true
    }

    fn possible(&self, g: &SymbolGraph, edge: &ResolvedEdge, key: &str) -> bool {
        let Some(method) = g.func_meta.get(&edge.target) else {
            return true;
        };
        let Some(owner) = method.class_name.as_deref() else {
            return true;
        };
        let allows = |ty: &str| {
            self.tests.iter().all(|t| {
                let Some(field) = t.path.strip_prefix(key).and_then(|s| s.strip_prefix('.')) else {
                    return true;
                };
                g.instances
                    .constant(ty, field)
                    .is_none_or(|known| (known == t.value) == t.equal)
            })
        };
        let Some(classes) = self.allocated.get(key) else {
            return allows(owner);
        };
        // An unindexed derived type can still implement this slot.
        if classes.iter().any(|c| !g.type_map.contains_key(c)) {
            return true;
        }
        classes.iter().any(|ty| {
            if !allows(ty) {
                return false;
            }
            let bases = g.ancestry(ty);
            let Some(rank) = bases.iter().position(|b| *b == owner) else {
                return false;
            };
            // Prefer the closest override; inherited implementations remain valid.
            !g.outgoing
                .get(&edge.source)
                .into_iter()
                .flatten()
                .any(|id| {
                    let other = &g.edges[id];
                    other.kind == EdgeKind::VirtualDispatch
                        && other.call_site_range == edge.call_site_range
                        && g.func_meta
                            .get(&other.target)
                            .and_then(|f| f.class_name.as_deref())
                            .is_some_and(|t| bases[..rank].contains(&t))
                })
        })
    }

    fn step(&self, g: &SymbolGraph, e: &ResolvedEdge) -> Option<Self> {
        let reset = || Some(Self::start(g, &e.target, None));
        let Some(range) = e.call_site_range else {
            return reset();
        };
        if !matches!(
            e.kind,
            EdgeKind::Direct | EdgeKind::WeakOverride | EdgeKind::VirtualDispatch
        ) {
            return reset();
        }
        let Some(f) = g.func_meta.get(&e.source) else {
            return reset();
        };
        let Some(callee) = g.func_meta.get(&e.target) else {
            return reset();
        };
        let at = (range.line, range.column);
        let mut next = self.clone();
        if let Some((_, tests)) = f.instance_facts.guards.iter().find(|(r, _)| *r == range) {
            for (test, read_at) in tests {
                if !next.assume(g, &e.source, test, *read_at) {
                    return None;
                }
            }
        }
        let site = g
            .call_sites
            .get(&e.source)
            .and_then(|s| s.iter().find(|s| s.range == range));
        let recv = if let Some(receiver) = site.and_then(|s| s.receiver.as_deref()) {
            next.value(g, &e.source, receiver, at, 0)
        } else if callee.class_name.is_some() {
            Some(self.receiver.clone())
        } else {
            None
        };
        if e.kind == EdgeKind::VirtualDispatch
            && recv.as_ref().is_some_and(|key| !next.possible(g, e, key))
        {
            return None;
        }
        let mut params = BTreeMap::new();
        if let Some(s) = site {
            for (param, arg) in callee.params.iter().zip(&s.args) {
                if !param.name.is_empty() {
                    if let Some(key) = next.value(g, &e.source, &arg.raw_text, at, 0) {
                        params.insert(param.name.clone(), key);
                    }
                }
            }
        }
        next.receiver = recv.unwrap_or_else(|| format!("@{}", e.id));
        next.params = params;
        next.enter(g, &e.target);
        Some(next)
    }
}

#[derive(Default)]
pub(crate) struct Projection {
    pub rejected: HashSet<String>,
    pub contexts: HashMap<String, BTreeSet<DispatchContext>>,
}
impl SymbolGraph {
    pub(crate) fn feasible_path(&self, path: &[String], registration: Option<Test>) -> bool {
        let Some(first) = path.first() else {
            return true;
        };
        let mut state = Frame::start(self, &self.edges[first].source, registration);
        for id in path {
            let Some(next) = state.step(self, &self.edges[id]) else {
                return false;
            };
            state = next;
        }
        true
    }

    // A shared dispatcher can be reached with multiple object bindings. Union
    // feasible *edges*, never the incoming assumptions of different callers.
    pub(crate) fn project(
        &self,
        root: &str,
        origin: Option<&ResolvedEdge>,
        depth: usize,
    ) -> Projection {
        let mut result = Projection::default();
        if depth == 0 || depth > 16 || (!self.instances.enabled.contains(root) && origin.is_none())
        {
            return result;
        }
        let start = origin.map_or(root, |e| e.source.as_str());
        let mut state = Frame::start(self, start, None);
        let mut guards = Vec::new();
        if let Some(edge) = origin {
            let Some(next) = state.step(self, edge) else {
                return result;
            };
            state = next;
            guards.extend(edge.conditions.clone());
        }
        let mut queue = VecDeque::from([(root, state, guards, 0)]);
        let mut seen = HashSet::new();
        let mut accepted = HashSet::new();
        let mut budget = 2048;
        while let Some((id, frame, guards, level)) = queue.pop_front() {
            if level >= depth || !seen.insert((id, frame.clone(), guards.clone())) {
                continue;
            }
            for eid in self.outgoing.get(id).into_iter().flatten() {
                if budget == 0 {
                    return Projection::default();
                }
                budget -= 1;
                let e = &self.edges[eid];
                let Some(next) = frame.step(self, e) else {
                    result.rejected.insert(eid.clone());
                    continue;
                };
                accepted.insert(eid.clone());
                if e.kind == EdgeKind::VirtualDispatch {
                    let key = &next.receiver;
                    let predicates = next
                        .tests
                        .iter()
                        .filter(|t| t.path.strip_prefix(key).is_some_and(|s| s.starts_with('.')))
                        .map(|t| {
                            format!(
                                "{} {} {}",
                                t.path,
                                if t.equal { "==" } else { "!=" },
                                t.value
                            )
                        })
                        .collect();
                    result
                        .contexts
                        .entry(eid.clone())
                        .or_default()
                        .insert(DispatchContext {
                            receiver: key.clone(),
                            allocated_types: next
                                .allocated
                                .get(key)
                                .into_iter()
                                .flatten()
                                .cloned()
                                .collect(),
                            predicates,
                            conditions: guards.clone(),
                        });
                }
                if level + 1 < depth {
                    let mut propagated = guards.clone();
                    for cond in &e.conditions {
                        if !propagated.contains(cond) {
                            propagated.push(cond.clone());
                        }
                    }
                    queue.push_back((&e.target, next, propagated, level + 1));
                }
            }
        }
        result.rejected.retain(|id| !accepted.contains(id));
        result
    }
}
