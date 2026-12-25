//! Per-build constructor and factory summaries. Only keep facts common to
//! every possible construction. Ambiguity or a different write invalidates a fact.
use super::{
    syntax::{plain, Construction, Store},
    *,
};

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub(super) struct Product {
    pub types: BTreeSet<String>,
    pub links: BTreeMap<String, String>,
}
#[derive(Default, Clone, Debug)]
struct Constructor {
    fields: BTreeMap<String, usize>,
    constants: BTreeMap<String, String>,
}
#[derive(Default, Clone, Debug)]
pub(crate) struct Index {
    constructors: HashMap<String, Constructor>,
    pub(super) members: HashMap<String, BTreeMap<String, Product>>,
    pub(super) sites: HashMap<String, BTreeMap<(usize, usize), Product>>,
    pub(crate) enabled: HashSet<String>,
}
fn parameter(f: &FuncSummary, s: &str) -> Option<usize> {
    f.params
        .iter()
        .position(|p| !p.name.is_empty() && p.name == s)
}
fn literal(s: &str) -> bool {
    s.starts_with(['"', '\''])
        || matches!(s, "true" | "false")
        || s.starts_with(|c: char| c.is_ascii_digit())
}
fn member<'a>(class: &str, s: &'a str) -> &'a str {
    s.strip_prefix("this.")
        .or_else(|| s.strip_prefix(class)?.strip_prefix("::"))
        .unwrap_or(s)
}

fn constructor(
    g: &SymbolGraph,
    cls: &str,
    all: &HashMap<String, Vec<&FuncSummary>>,
    depth: usize,
) -> Constructor {
    let mut out = Constructor::default();
    if depth > 8 {
        return out;
    }
    let Some([f]) = all.get(cls).map(Vec::as_slice) else {
        return out;
    };
    let facts = &f.instance_facts;
    let mut assigned = HashSet::new();
    let mut bind = |name: &str, value: &str, valid: bool| {
        if !assigned.insert(name.to_owned()) || !valid {
            out.fields.remove(name);
            out.constants.remove(name);
        } else if let Some(i) = parameter(f, value) {
            out.fields.insert(name.into(), i);
        } else if literal(value) {
            out.constants.insert(name.into(), value.into());
        }
    };
    for init in &facts.initializers {
        if g.type_map
            .get(cls)
            .is_some_and(|t| t.base_classes.contains(&init.ty))
        {
            let base = constructor(g, &init.ty, all, depth + 1);
            for (field, i) in base.fields {
                if let Some(arg) = init.args.get(i) {
                    bind(&field, arg, true);
                }
            }
            for (field, value) in base.constants {
                bind(&field, &value, true);
            }
        } else if let [arg] = init.args.as_slice() {
            bind(&init.ty, arg, true);
        }
    }
    for w in &facts.writes {
        if !w.local && !shadowed(f, w) {
            bind(member(cls, &w.dst), &w.value, !w.conditional);
        }
    }
    out
}
fn shadowed(f: &FuncSummary, w: &Store) -> bool {
    let name = &w.dst;
    let root = name.split(['.', '[']).next().unwrap_or(name);
    parameter(f, root).is_some()
        || f.instance_facts
            .writes
            .iter()
            .any(|d| d.local && d.dst == root && d.at <= w.at && w.at < d.end)
}

impl Index {
    pub(crate) fn build(g: &SymbolGraph, summaries: &HashMap<String, FileSymbolSummary>) -> Self {
        let mut index = Self::default();
        let mut constructors: HashMap<String, Vec<&FuncSummary>> = HashMap::new();
        for (id, f) in &g.func_meta {
            if summaries.get(&f.file_key).is_some_and(|s| s.is_cpp) {
                index.enabled.insert(id.clone());
            }
            if f.class_name.as_ref() == Some(&f.name) {
                constructors.entry(f.name.clone()).or_default().push(f);
            }
        }
        for cls in constructors.keys() {
            index
                .constructors
                .insert(cls.clone(), constructor(g, cls, &constructors, 0));
        }
        // Invalidate before computing any product. A different iteration order
        // of the function map must never change the result.
        for f in g.func_meta.values() {
            let Some(cls) = &f.class_name else { continue };
            if f.name == *cls {
                continue;
            }
            for w in &f.instance_facts.writes {
                if w.local || shadowed(f, w) {
                    continue;
                }
                let field = member(cls, &w.dst);
                for ty in g.ancestry(cls) {
                    if let Some(c) = index.constructors.get_mut(ty) {
                        c.constants
                            .retain(|k, _| k != field && !k.starts_with(&format!("{field}[")));
                        c.fields.remove(field);
                    }
                }
            }
        }
        let mut invalid = HashSet::new();
        for (id, f) in &g.func_meta {
            for w in &f.instance_facts.writes {
                let product = index.product(g, f, w);
                if let Some(v) = &product {
                    index
                        .sites
                        .entry(id.clone())
                        .or_default()
                        .insert(w.at, v.clone());
                    index.enabled.insert(id.clone());
                }
                let Some(cls) = &f.class_name else { continue };
                if w.local || shadowed(f, w) {
                    continue;
                }
                let field = member(cls, &w.dst);
                if !plain(field) || w.value == "nullptr" {
                    continue;
                }
                let key = (cls.clone(), field.to_string());
                if let Some(mut v) = product.filter(|_| !w.conditional) {
                    // A same-named parameter or a local in a factory caller is
                    // not a persistent alias to this object's field. Require the
                    // source field to have been set earlier on the same path.
                    v.links.retain(|_, source| {
                        parameter(f, source).is_none()
                            && f.instance_facts
                                .writes
                                .iter()
                                .rev()
                                .find(|previous| {
                                    member(cls, &previous.dst) == source
                                        && previous.at < w.at
                                        && w.at < previous.end
                                })
                                .is_some_and(|previous| {
                                    !previous.local
                                        && !previous.conditional
                                        && previous.value != "nullptr"
                                })
                    });
                    let fields = index.members.entry(cls.clone()).or_default();
                    if fields.insert(field.into(), v).is_some() {
                        invalid.insert(key);
                    }
                } else {
                    invalid.insert(key);
                }
            }
        }
        for (cls, field) in &invalid {
            if let Some(fields) = index.members.get_mut(cls) {
                fields.remove(field);
            }
        }
        index
    }

    fn product(&self, g: &SymbolGraph, f: &FuncSummary, w: &Store) -> Option<Product> {
        let mut out = Product::default();
        let mut add = |alloc: &Construction, substitute: &dyn Fn(&str) -> Option<String>| {
            let mut links = BTreeMap::new();
            if let Some(ctor) = self.constructors.get(&alloc.ty) {
                for (field, i) in &ctor.fields {
                    if let Some(arg) = alloc.args.get(*i).and_then(|s| substitute(s)) {
                        links.insert(field.clone(), arg);
                    }
                }
            }
            if out.types.is_empty() {
                out.links = links;
            } else {
                out.links.retain(|k, v| links.get(k) == Some(v));
            }
            out.types.insert(alloc.ty.clone());
        };
        if let Some(alloc) = &w.allocation {
            add(alloc, &|s| plain(s).then(|| s.to_string()));
        } else {
            let call = f.direct_calls.iter().find(|c| {
                c.result.as_deref() == Some(&w.dst)
                    && (c.range.end_line, c.range.end_column) == w.at
            })?;
            let mut candidates = g
                .name_to_ids
                .get(&call.callee)?
                .iter()
                .filter_map(|id| g.func_meta.get(id))
                .filter(|a| {
                    a.params.len() == call.args.len()
                        && call
                            .qualifier
                            .as_ref()
                            .is_none_or(|q| a.class_name.as_ref() == Some(q))
                });
            let factory = candidates.next()?;
            if candidates.next().is_some() {
                return None;
            }
            for alloc in &factory.instance_facts.returns {
                add(alloc.as_ref()?, &|s| {
                    let arg = &call.args.get(parameter(factory, s)?)?.raw_text;
                    plain(arg).then(|| arg.clone())
                });
            }
        }
        (!out.types.is_empty()).then_some(out)
    }

    pub(super) fn constant(&self, cls: &str, field: &str) -> Option<&str> {
        self.constructors
            .get(cls)?
            .constants
            .get(field)
            .map(String::as_str)
    }
}
