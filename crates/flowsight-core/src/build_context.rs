//! A compilation database is a separate target. Never union its defines or symbol
//! graph with another build. Selection is by translation unit, then header ownership.
use crate::{
    project_db::{normalize_slash, parse_compile_commands_json, read_text_auto},
    types::*,
};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};
use walkdir::WalkDir;

fn hint(dir: &Path) -> Option<PathBuf> {
    let config = read_text_auto(&dir.join(".clangd"))?;
    let cfg: serde_yaml::Value = serde_yaml::from_str(&config).ok()?;
    let value = cfg["CompileFlags"]["CompilationDatabase"].as_str()?;
    if matches!(value, "Ancestors" | "None") {
        return None;
    }
    fs::canonicalize(dir.join(value).join("compile_commands.json")).ok()
}

pub(crate) fn discover(root: &Path) -> Option<WorkspaceProjectModel> {
    let mut paths = Vec::new();
    paths.extend(hint(root));
    for dir in [
        "",
        "build",
        "out",
        "Debug",
        "Release",
        "cmake-build-debug",
        "cmake-build-release",
        ".vscode",
    ] {
        let d = root.join(dir);
        if let Ok(p) = fs::canonicalize(d.join("compile_commands.json")) {
            paths.push(p);
        }
    }
    // Search build trees only. Do not follow junctions into unrelated projects.
    for name in ["build", "out"] {
        for entry in WalkDir::new(root.join(name))
            .follow_links(false)
            .max_depth(8)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|e| {
                !matches!(
                    e.file_name().to_str(),
                    Some(".git" | "node_modules" | "CMakeFiles")
                )
            })
            .flatten()
        {
            if entry.file_name() == "compile_commands.json" && entry.file_type().is_file() {
                if let Ok(p) = fs::canonicalize(entry.path()) {
                    paths.push(p);
                }
            }
        }
    }
    // A source subtree can point at a sibling build tree even when opened alone.
    let mut children: Vec<_> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect();
    children.sort();
    paths.extend(children.iter().filter_map(|d| hint(d)));
    let mut seen = HashSet::new();
    let mut models = paths
        .into_iter()
        .filter(|p| seen.insert(p.clone()))
        .filter_map(|p| {
            let mut m = parse_compile_commands_json(root, &p)?;
            let target = &mut m.targets[0];
            target.name = normalize_slash(p.strip_prefix(root).unwrap_or(&p));
            for c in &mut target.compile_contexts {
                c.target = target.name.clone();
            }
            Some(m)
        });
    let mut model = models.next()?;
    for mut m in models {
        model.targets.append(&mut m.targets);
    }
    Some(model)
}

pub(crate) fn select(model: &WorkspaceProjectModel, path: &Path) -> Option<usize> {
    if model.source_kind != ProjectSourceKind::CompileCommands || model.targets.len() < 2 {
        return None;
    }
    let header = path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(crate::project_db::is_header_ext);
    let preferred = path
        .ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(&model.root_dir))
        .find_map(|d| hint(d).or_else(|| fs::canonicalize(d.join("compile_commands.json")).ok()));
    let mut ranked = Vec::new();
    for (idx, target) in model.targets.iter().enumerate() {
        let direct = target.sources.iter().any(|s| s == path);
        let same_folder = target.sources.iter().any(|s| s.parent() == path.parent());
        let inc = target
            .include_dirs
            .iter()
            .filter(|d| path.starts_with(d))
            .map(|d| d.components().count())
            .max()
            .unwrap_or(0);
        let hinted = preferred.is_some() && preferred == target.project_file;
        if direct || (header && (hinted || inc > 0 || same_folder)) {
            ranked.push((
                (
                    direct,
                    hinted,
                    same_folder,
                    inc,
                    idx == model.active_target_index,
                ),
                idx,
            ));
        }
    }
    ranked.sort_by_key(|v| std::cmp::Reverse(v.0));
    let first = ranked.first()?;
    if ranked.get(1).is_some_and(|next| next.0 == first.0) {
        return None;
    }
    Some(first.1)
}

pub(crate) fn activate(model: &mut WorkspaceProjectModel, index: usize) {
    model.active_target_index = index;
    if model.source_kind != ProjectSourceKind::CompileCommands {
        return;
    }
    let t = &model.targets[index];
    model.all_source_files.clone_from(&t.sources);
    model.domain_profile = if t.defines.iter().any(|(k, _)| k == "__KERNEL__")
        || t.include_dirs
            .iter()
            .any(|p| normalize_slash(p).contains("include/linux"))
    {
        DomainProfile::LinuxKernel
    } else if t.arch_bits == 32
        || matches!(
            t.compiler_flavor,
            CompilerFlavor::Armcc | CompilerFlavor::Armclang
        )
    {
        DomainProfile::EmbeddedMcu
    } else {
        crate::project_db::infer_domain_from_paths_and_files(&model.root_dir, &t.sources, &[])
    };
}
