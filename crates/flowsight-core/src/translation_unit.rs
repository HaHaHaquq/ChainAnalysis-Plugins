//! Index a translation unit in preprocessing order. Only identical header views
//! share an AST. Actual file names stay separate from internal variant keys.
use crate::ast_parser::{is_cpp_file, parse_preprocessed};
use crate::cache_store::{blake3_bytes, file_mtime_and_size};
use crate::preprocessor::{preprocess_with_includes, Defines, PruneResult};
use crate::project_db::{normalize_slash, read_text_auto};
use crate::types::{CompileContext, FileSymbolSummary, ProjectSourceKind, WorkspaceProjectModel};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

type Summaries = HashMap<String, FileSymbolSummary>;
pub(crate) type Overlays = HashMap<PathBuf, String>;

pub(crate) fn relative(root: &Path, path: &Path) -> String {
    normalize_slash(path.strip_prefix(root).unwrap_or(path))
}

pub(crate) fn contexts(model: &WorkspaceProjectModel) -> Vec<CompileContext> {
    let Some(target) = model.active_target() else {
        return Vec::new();
    };
    let mut units = target.contexts(&model.root_dir);
    let headers = if units.is_empty() && model.source_kind == ProjectSourceKind::IncludeInferred {
        &model.all_header_files
    } else {
        &target.headers
    };
    units.extend(
        headers
            .iter()
            .map(|p| target.context_for(p, &model.root_dir)),
    );
    units.retain(|u| !target.excluded_files.contains(&u.source));
    if model.source_kind==ProjectSourceKind::CompileCommands && target.defines.iter().any(|(k,_)|k=="QT_CORE_LIB"){
        // Qt registration is recovered from connect() in the original sources.
        // Generated dispatch stubs must not become callers in the application.
        units.retain(|u| !u.source.file_name().and_then(|n|n.to_str()).is_some_and(|n|
            n.starts_with("moc_")||n.starts_with("qrc_")||
            (n=="dummy.cpp" && u.source.components().any(|c|c.as_os_str()=="mkspecs"))));
    }
    units
}

struct Input {
    text: String,
    hash: [u8; 32],
    mtime: u128,
    size: u64,
}

struct View {
    path: PathBuf,
    input: Arc<Input>,
    pruned: PruneResult,
    cpp: bool,
    includes: Vec<String>,
    hash: [u8; 32],
    contexts: Vec<String>,
    root: bool,
    command_defines: Vec<(String, Option<String>)>,
}

struct Batch<'a> {
    model: &'a WorkspaceProjectModel,
    overlays: &'a Overlays,
    inputs: HashMap<PathBuf, Arc<Input>>,
    sdk_roots: Vec<PathBuf>,
    paths: HashMap<PathBuf, Option<PathBuf>>,
    views: HashMap<String, View>,
    variants: HashMap<(PathBuf, [u8; 32]), String>,
    occupied: HashSet<String>,
}

impl<'a> Batch<'a> {
    fn new(model: &'a WorkspaceProjectModel, overlays: &'a Overlays) -> Self {
        Self {
            model,
            overlays,
            inputs: HashMap::new(),
            // Defer Qt SDK templates to Clang. Keep user libraries, including external ones.
            sdk_roots: model.active_target().into_iter().flat_map(|t|&t.include_dirs)
                .filter(|d|d.join("QtCore/qglobal.h").is_file()).cloned().collect(),
            paths: HashMap::new(),
            views: HashMap::new(),
            variants: HashMap::new(),
            occupied: HashSet::new(),
        }
    }

    fn input(&mut self, path: &Path) -> Option<Arc<Input>> {
        if let Some(input) = self.inputs.get(path) {
            return Some(input.clone());
        }
        let text = self
            .overlays
            .get(path)
            .cloned()
            .or_else(|| read_text_auto(path))?;
        let (mtime, size) = file_mtime_and_size(path);
        let input = Arc::new(Input {
            hash: blake3_bytes(text.as_bytes()),
            text,
            mtime,
            size,
        });
        self.inputs.insert(path.to_owned(), input.clone());
        Some(input)
    }

    fn resolve(
        &mut self,
        ctx: &CompileContext,
        parent: &Path,
        name: &str,
        quoted: bool,
    ) -> Option<PathBuf> {
        let name = name.replace('\\', "/");
        let fallback = self.model.source_kind == ProjectSourceKind::IncludeInferred;
        let dirs = quoted
            .then_some(parent)
            .into_iter()
            .chain(
                ctx.quote_dirs
                    .iter()
                    .filter(|_| quoted)
                    .map(PathBuf::as_path),
            )
            .chain(
                ctx.include_dirs
                    .iter()
                    .chain(&ctx.system_dirs)
                    .map(PathBuf::as_path),
            )
            .chain(fallback.then_some(self.model.root_dir.as_path()));
        for dir in dirs {
            let p = dir.join(&name);
            let found = self.paths.entry(p).or_insert_with_key(|candidate| {
                fs::canonicalize(candidate).ok().filter(|p| p.is_file())
            });
            if let Some(path) = found {
                if self.sdk_roots.iter().any(|root|path.starts_with(root)){return None;}
                if !self.model.active_target()?.excluded_files.contains(path) {
                    return Some(path.clone());
                }
            }
        }
        None
    }

    fn prepare(&mut self, ctx: &CompileContext) {
        let id = ctx.fingerprint();
        let mut defines: Defines = ctx.defines.iter().cloned().collect();
        let mut undefs = ctx.undefines.iter().cloned().collect();
        let mut unit = Unit {
            batch: self,
            ctx,
            id,
            visited: HashMap::new(),
            cpp: ctx
                .language
                .as_deref()
                .map(|s| s.contains("++"))
                .unwrap_or_else(|| is_cpp_file(&normalize_slash(&ctx.source), "")),
        };
        if unit.cpp && !ctx.undefines.iter().any(|k| k == "__cplusplus") {
            defines.entry("__cplusplus".into()).or_insert(None);
        }
        let mut forced = Vec::new();
        for name in &ctx.forced_includes {
            if let Some(path) = unit.batch.resolve(ctx, &ctx.directory, name, true) {
                if let Some(key) = unit.visit(&path, &mut defines, &mut undefs, 1, Vec::new()) {
                    forced.push(key);
                }
            }
        }
        unit.visit(&ctx.source, &mut defines, &mut undefs, 0, forced);
    }
}

struct Unit<'a, 'b> {
    batch: &'a mut Batch<'b>,
    ctx: &'a CompileContext,
    id: String,
    visited: HashMap<PathBuf, Option<String>>,
    cpp: bool,
}

impl Unit<'_, '_> {
    fn visit(
        &mut self,
        path: &Path,
        defs: &mut Defines,
        undefs: &mut HashSet<String>,
        depth: usize,
        mut includes: Vec<String>,
    ) -> Option<String> {
        if let Some(previous) = self.visited.get(path) {
            return previous.clone();
        }
        if depth > 96 || self.visited.len() >= 4096 {
            return None;
        }
        let input = self.batch.input(path)?;
        self.visited.insert(path.to_owned(), None);
        let parent = path.parent().unwrap_or(&self.ctx.directory);
        let explicit = matches!(
            self.batch.model.source_kind,
            ProjectSourceKind::CompileCommands | ProjectSourceKind::KeilUvprojx
        );
        let pruned = preprocess_with_includes(
            &input.text,
            defs,
            undefs,
            explicit || !self.ctx.defines.is_empty(),
            explicit,
            &mut |name, quoted, d, u| {
                if let Some(child) = self.batch.resolve(self.ctx, parent, name, quoted) {
                    if let Some(key) = self.visit(&child, d, u, depth + 1, Vec::new()) {
                        includes.push(key);
                    }
                }
            },
        );
        let rel = relative(&self.batch.model.root_dir, path);
        let cpp = self.cpp || (self.ctx.language.is_none() && is_cpp_file(&rel, &input.text));
        let mut h = blake3::Hasher::new();
        h.update(&[cpp as u8]);
        h.update(pruned.pruned_source.as_bytes());
        if depth == 0 {
            h.update(self.id.as_bytes());
        }
        for key in &includes {
            h.update(key.as_bytes());
            h.update(&self.batch.views[key].hash);
        }
        let hash = *h.finalize().as_bytes();
        let variant = (path.to_owned(), hash);
        let key = if let Some(key) = self.batch.variants.get(&variant) {
            key.clone()
        } else {
            let key = if self.batch.occupied.insert(rel.clone()) {
                rel
            } else if depth == 0 {
                // A body edit must not change a duplicate TU's symbol IDs.
                format!("{}@{}", rel, self.id)
            } else {
                format!("{}@{}", rel, &blake3::Hash::from(hash).to_hex()[..24])
            };
            self.batch.variants.insert(variant, key.clone());
            key
        };
        self.batch
            .views
            .entry(key.clone())
            .or_insert_with(|| View {
                path: path.to_owned(),
                input,
                pruned,
                cpp,
                includes,
                hash,
                contexts: Vec::new(),
                root: depth == 0,
                command_defines: if depth == 0 {
                    self.ctx.defines.iter().filter(|(k, _)| !self.ctx.undefines.contains(k)).cloned().collect()
                } else { Vec::new() },
            })
            .contexts
            .push(self.id.clone());
        self.visited.insert(path.to_owned(), Some(key.clone()));
        Some(key)
    }
}

/// Rebuild only the given translation units. Other contexts retain ownership of
/// their shared headers. Reuse requires the same active text AND include closure.
pub(crate) fn index(
    model: &WorkspaceProjectModel,
    units: &[CompileContext],
    overlays: &Overlays,
    previous: &Summaries,
    retained: &mut Summaries,
) -> (Summaries, usize) {
    let mut batch = Batch::new(model, overlays);
    for (key, old) in retained.iter() {
        batch.occupied.insert(key.clone());
        batch
            .variants
            .insert((old.abs_path.clone(), old.parse_hash), key.clone());
    }
    for unit in units {
        // An explicitly listed project header already covered by a TU needs no standalone copy.
        if batch.inputs.contains_key(&unit.source)
            && model
                .active_target()
                .is_some_and(|t| t.headers.contains(&unit.source))
        {
            continue;
        }
        batch.prepare(unit);
    }

    let mut result = Summaries::new();
    let mut hits = 0;
    let mut pending = [Vec::new(), Vec::new()];
    for (key, view) in batch.views {
        if let Some(shared) = retained.get_mut(&key) {
            shared.contexts.extend(view.contexts);
        } else if let Some(old) = previous
            .get(&key)
            .filter(|s| s.parse_hash == view.hash && s.content_hash == view.input.hash)
        {
            let mut sum = old.clone();
            sum.contexts = view.contexts;
            sum.mtime_ns = view.input.mtime;
            sum.file_size = view.input.size;
            result.insert(key, sum);
            hits += 1;
        } else {
            pending[view.root as usize].push((key, view));
        }
    }
    // Headers first, then source files with types/constants from their own dependencies.
    for group in pending {
        let parsed: Vec<_> = group
            .into_par_iter()
            .map(|(key, view)| {
                let mut vars = HashMap::new();
                let mut consts = HashMap::new();
                if view.root {
                    let mut stack: Vec<_> = view.includes.iter().collect();
                    let mut seen = HashSet::new();
                    while let Some(child) = stack.pop() {
                        if !seen.insert(child) {
                            continue;
                        }
                        if let Some(s) = result.get(child).or_else(|| retained.get(child)) {
                            stack.extend(&s.resolved_includes);
                            consts.extend(s.const_macros.clone());
                            for g in &s.globals {
                                vars.insert(g.name.clone(), g.base_type.clone());
                            }
                        }
                    }
                }
                for (name, value) in &view.command_defines {
                    if let Some(n) = crate::preprocessor::eval_const_expr(value.as_deref().unwrap_or("1"), &consts) {
                        consts.entry(name.clone()).or_insert(n);
                    }
                }
                let mut sum = parse_preprocessed(
                    &relative(&model.root_dir, &view.path),
                    &view.path,
                    &view.pruned,
                    view.input.mtime,
                    view.input.size,
                    view.input.hash,
                    view.cpp,
                    &consts,
                    &vars,
                );
                for f in &mut sum.functions {
                    f.file_key = key.clone();
                }
                sum.parse_hash = view.hash;
                sum.resolved_includes = view.includes;
                sum.contexts = view.contexts;
                (key, sum)
            })
            .collect();
        result.extend(parsed);
    }
    (result, hits)
}
