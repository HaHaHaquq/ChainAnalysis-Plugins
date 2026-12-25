use flowsight_core::{FeatureChainResponse, ProjectSourceKind, WorkspaceEngine};
use std::{collections::HashMap, fs};
use tempfile::TempDir;

fn project(files: &[(&str, &str)]) -> (TempDir, WorkspaceEngine) {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        fs::write(dir.path().join(path), text).unwrap();
    }
    let (model, cache, _) =
        WorkspaceEngine::prepare_model(dir.path(), Some(dir.path()), None, None);
    let (engine, _) = WorkspaceEngine::build_from_model(model, cache, |_| {});
    (dir, engine)
}

fn chain(engine: &WorkspaceEngine, root: &str) -> FeatureChainResponse {
    let node = engine
        .graph
        .nodes
        .values()
        .find(|n| n.name == root)
        .unwrap();
    engine
        .get_feature_chain(&node.id, 4, &HashMap::new(), None)
        .unwrap()
}

fn targets(engine: &WorkspaceEngine, root: &str) -> Vec<String> {
    let response = chain(engine, root);
    // Feature chains also include a one-hop upstream preview.
    let mut names: Vec<_> = response
        .edges
        .iter()
        .filter(|e| e.target != response.root_symbol_id)
        .map(|e| engine.graph.nodes[&e.target].name.clone())
        .collect();
    names.sort();
    names
}

#[test]
fn compile_commands_are_scoped_to_each_source() {
    let (dir, mut engine) = project(&[
        ("compile_commands.json", r#"[
            {"file":"a.c","directory":".","arguments":["cc","-DMODE=1","a.c"]},
            {"file":"multi.c","directory":".","arguments":["cc","-DMODE=1","multi.c"]},
            {"file":"multi.c","directory":".","arguments":["cc","-DMODE=0","multi.c"]},
            {"file":"b.c","directory":".","command":"cc -DMODE=1 -U MODE -D MODE=0 b.c"}
        ]"#),
        ("multi.c", "void yes(void); void no(void);\nvoid multi(void){\n#if MODE\nyes();\n#else\nno();\n#endif\n}"),
        ("other.c", "void outside(void){}"),
        ("settings.h", "#define ENABLED 1\n"),
        ("a.c", "#include \"settings.h\"\nvoid yes(void){} void no(void){}\nvoid a(void){\n#if MODE && ENABLED\nyes();\n#else\nno();\n#endif\n}"),
        ("b.c", "void yes(void); void no(void);\nvoid b(void){\n#if MODE\nyes();\n#else\nno();\n#endif\n}"),
    ]);
    assert_eq!(engine.model.source_kind, ProjectSourceKind::CompileCommands);
    let variants = engine.search_symbols("multi", 10);
    assert_eq!(variants.len(), 2);
    let mut choices: Vec<_> = variants
        .iter()
        .map(|v| {
            let sites = engine.call_sites(&v.id).unwrap();
            assert_eq!(sites.len(), 1);
            sites[0].expr.as_str()
        })
        .collect();
    choices.sort();
    assert_eq!(choices, ["no()", "yes()"]);
    assert_eq!(targets(&engine, "a"), ["yes"]);
    assert_eq!(targets(&engine, "b"), ["no"]);
    assert!(engine.ensure_file_indexed("other.c"));
    assert!(engine
        .resolve_at_cursor("other.c", 1, 7)
        .focus_symbol
        .is_some());
    assert!(engine.search_symbols("outside", 1).is_empty());
    fs::write(dir.path().join("settings.h"), "#define ENABLED 0\n").unwrap();
    engine.did_change_file("settings.h", None).unwrap();
    assert_eq!(targets(&engine, "a"), ["no"]);
    assert_eq!(targets(&engine, "b"), ["no"]);
}

#[test]
fn repeated_calls_keep_each_site() {
    let (_dir, mut engine) = project(&[(
        "a.c",
        "void yes(void){}\nvoid a(int n){\nif(n) yes();\nelse yes();\n}",
    )]);
    let initial = chain(&engine, "a");
    let mut lines: Vec<_> = initial
        .edges
        .iter()
        .map(|e| e.call_site_line.unwrap())
        .collect();
    lines.sort();
    assert_eq!(lines, [3, 4]);
    assert_ne!(initial.edges[0].conditions, initial.edges[1].conditions);
    let prefix = "/*中文🙂*/ ";
    let edit = format!("void yes(void){{}}\nvoid a(int n){{\n{prefix}yes(); yes(); unknown();\n}}");
    engine.did_change_file("a.c", Some(&edit)).unwrap();
    assert!(engine.last_change_fast_patched());
    let result = chain(&engine, "a");
    let sites = &engine.graph.call_sites[&result.root_symbol_id];
    assert_eq!(sites.len(), 3);
    assert_eq!(result.edges.len(), 2);
    let col = prefix.encode_utf16().count();
    assert_eq!(result.edges[0].call_site_range.unwrap().column, col);
    assert_eq!(result.edges[1].call_site_range.unwrap().column, col + 7);
    assert_eq!(
        engine
            .resolve_at_cursor("a.c", 3, col + 8)
            .focus_symbol
            .unwrap()
            .name,
        "yes"
    );
    assert_eq!(
        engine
            .resolve_at_cursor("a.c", 3, col + 15)
            .focus_symbol
            .unwrap()
            .name,
        "a"
    );
}

#[test]
fn direct_recursion_survives_graph_and_stack_query() {
    let (_dir, engine) = project(&[("a.c", "void recur(int n){ if(n) recur(n-1); }")]);
    let result = chain(&engine, "recur");
    assert!(result.stack_metrics.has_recursion);
    assert_eq!(result.edges.len(), 1);
    assert_eq!(result.edges[0].source, result.edges[0].target);
}

#[test]
fn header_static_inline_is_visible_only_to_includers() {
    let (_dir, engine) = project(&[
        ("driver.h", "#if MODE\nstatic inline void kick(void){fast();}\n#else\nstatic inline void kick(void){slow();}\n#endif"),
        ("impl.c", "void fast(void){} void slow(void){}"),
        ("c.c", "#define MODE 0\n#include \"driver.h\"\nvoid c(void){kick();}"),
        ("a.c", "#define MODE 1\n#include \"driver.h\"\nvoid a(void){kick();}"),
        ("b.c", "void kick(void); void b(void){kick();}"),
    ]);
    assert_eq!(targets(&engine, "a"), ["fast", "kick"]);
    assert_eq!(targets(&engine, "c"), ["kick", "slow"]);
    assert!(targets(&engine, "b").is_empty());
}

#[test]
fn strong_hook_overrides_same_file_weak_default() {
    let (_dir, engine) = project(&[
        (
            "driver.c",
            "__attribute__((weak)) void hook(void){}\nvoid drive(void){hook();}",
        ),
        ("app.c", "void hook(void){}"),
    ]);
    let result = chain(&engine, "drive");
    assert_eq!(result.edges.len(), 1);
    assert_eq!(engine.graph.nodes[&result.edges[0].target].file, "app.c");
}

#[test]
fn same_arity_overloads_have_distinct_identities() {
    let (_dir, engine) = project(&[(
        "a.cpp",
        "struct A { void send(int x){} void send(double x){} };",
    )]);
    let hits = engine.search_symbols("send", 10);
    assert_eq!(hits.len(), 2);
    assert_ne!(hits[0].signature, hits[1].signature);
}

const OPS: &str = r#"
typedef struct { void (*send)(void); } Ops;
static void uart_tx(void){}
static void spi_tx(void){}
static const Ops uart_ops = { .send = uart_tx };
static const Ops spi_ops = { .send = spi_tx };
"#;

#[test]
fn concrete_receiver_selects_its_own_table() {
    let code = format!("{OPS}\nvoid write_uart(void){{uart_ops.send();}}");
    let (_dir, engine) = project(&[("a.c", &code)]);
    assert_eq!(targets(&engine, "write_uart"), ["uart_tx"]);
}

#[test]
fn shared_dispatch_is_specific_to_the_entry_path() {
    let code = format!(
        "{OPS}\n{}",
        r#"
void transmit(const Ops *ops){ops->send();}
void console_write(void){transmit(&uart_ops);}
void flash_write(void){transmit(&spi_ops);}
"#
    );
    let (_dir, engine) = project(&[("a.c", &code)]);
    assert_eq!(targets(&engine, "console_write"), ["transmit", "uart_tx"]);
    assert_eq!(targets(&engine, "flash_write"), ["spi_tx", "transmit"]);
    assert_eq!(targets(&engine, "transmit"), ["spi_tx", "uart_tx"]);
}
