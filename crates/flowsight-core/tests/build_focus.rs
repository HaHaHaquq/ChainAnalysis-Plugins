use flowsight_core::WorkspaceEngine;
use std::{fs, path::Path};

fn build(path: &Path) -> WorkspaceEngine {
    let (model, cache, _) = WorkspaceEngine::prepare_model(path, Some(path), None, None);
    WorkspaceEngine::build_from_model(model, cache, |_| {}).0
}

#[test]
fn focused_file_uses_its_database_in_both_directions() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::create_dir_all(root.join("build/board/debug")).unwrap();
    fs::create_dir_all(root.join("app")).unwrap();
    fs::write(
        root.join("app/.clangd"),
        "CompileFlags:\n  CompilationDatabase: ../build/board/debug\n",
    )
    .unwrap();
    fs::write(
        root.join("compile_commands.json"),
        r#"[{"directory":".","file":"mcu.c","arguments":["arm-none-eabi-gcc","-DMCU","mcu.c"]}]"#,
    )
    .unwrap();
    fs::write(root.join("build/board/debug/compile_commands.json"),r#"[{"directory":"../../..","file":"app/src.cpp","arguments":["clang++","-DAPP=1","app/src.cpp"]}]"#).unwrap();
    fs::write(root.join("mcu.c"), "void mcuOnly(void){}").unwrap();
    fs::write(
        root.join("app/part.h"),
        "#ifdef APP\nstatic inline void appOnly(){}\n#endif",
    )
    .unwrap();
    fs::write(
        root.join("app/src.cpp"),
        "#include \"part.h\"\nvoid use(){appOnly();}",
    )
    .unwrap();
    let mut e = build(root);
    assert_eq!(e.model.targets.len(), 2);
    assert_eq!(e.graph.arch_bits, 32);
    assert_eq!(e.search_symbols("appOnly", 4).len(), 0);
    let switched = e.select_file_target("app/part.h").unwrap().unwrap();
    assert_eq!(switched.active_target, "build/board/debug/compile_commands.json");
    assert!(e.select_file_target("app/src.cpp").unwrap().is_none());
    assert_eq!(e.graph.arch_bits, 64);
    assert_eq!(
        e.model.active_target().unwrap().name,
        "build/board/debug/compile_commands.json"
    );
    assert_eq!(
        e.resolve_at_cursor("app/part.h", 2, 21)
            .focus_symbol
            .unwrap()
            .name,
        "appOnly"
    );
    assert_eq!(e.search_symbols("mcuOnly", 4).len(), 0);
    let old = e.clang_job(&e.search_symbols("appOnly", 1)[0].id).unwrap();
    let switched = e.select_file_target("mcu.c").unwrap().unwrap();
    assert_eq!(switched.active_target, "compile_commands.json");
    assert!(!e.matches_clang_job(&old));
    assert_eq!(e.search_symbols("mcuOnly", 4).len(), 1);
    assert_eq!(e.search_symbols("appOnly", 4).len(), 0);
    e.select_file_target("app/src.cpp").unwrap();
    assert_eq!(e.search_symbols("appOnly", 4).len(), 1);
}
