use crate::preprocessor::{eval_const_expr, prune_inactive_branches};
use crate::types::{
    is_heap_api, AstCallArg, AstDirectCall, AstIndirectCall, AstLocalDecl, AstParam,
    AstParamForward, AstSlotCopy, AstSlotWrite, DeclRef, FileSymbolSummary, FuncSummary,
    GlobalVarSummary, MacroCallInfo, SlotKey, StructInitFieldBinding, TableInitBinding,
    TypeDefSummary, TypeFieldSummary, TypeKind,
};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use tree_sitter::{Node, Parser};

pub fn is_cpp_file(rel_file: &str, content: &str) -> bool {
    let low = rel_file.to_ascii_lowercase();
    if low.ends_with(".cpp")
        || low.ends_with(".cc")
        || low.ends_with(".cxx")
        || low.ends_with(".hpp")
        || low.ends_with(".hxx")
        || low.ends_with(".hh")
    {
        return true;
    }
    if low.ends_with(".h") {
        // Heuristic for C++ headers with .h extension
        return content.contains("\nclass ")
            || content.contains("\nnamespace ")
            || content.contains("template<")
            || content.contains("template <");
    }
    false
}

pub fn parse_file_summary(
    rel_file: &str,
    abs_path: &std::path::Path,
    raw_content: &str,
    mtime_ns: u128,
    file_size: u64,
    content_hash: [u8; 32],
    project_defines: &HashMap<String, Option<String>>,
    strict_macros: bool,
    external_consts: &HashMap<String, i64>,
    external_var_types: &HashMap<String, String>,
) -> FileSymbolSummary {
    let prune_res = prune_inactive_branches(raw_content, project_defines, strict_macros);
    parse_preprocessed(
        rel_file,
        abs_path,
        &prune_res,
        mtime_ns,
        file_size,
        content_hash,
        is_cpp_file(rel_file, raw_content),
        external_consts,
        external_var_types,
    )
}

pub(crate) fn parse_preprocessed(
    rel_file: &str,
    abs_path: &std::path::Path,
    prune_res: &crate::preprocessor::PruneResult,
    mtime_ns: u128,
    file_size: u64,
    content_hash: [u8; 32],
    is_cpp: bool,
    external_consts: &HashMap<String, i64>,
    external_var_types: &HashMap<String, String>,
) -> FileSymbolSummary {
    let is_header = abs_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(crate::project_db::is_header_ext);
    let source = &prune_res.pruned_source;
    let includes = extract_includes(source);
    let (all_defines, mut const_macros) = extract_defines(source, external_consts);

    // Update consts with any external macros
    for (k, v) in external_consts {
        const_macros.entry(k.clone()).or_insert(*v);
    }

    // 3. Parse AST using thread-local reusable tree-sitter-c / tree-sitter-cpp Parser
    // Tree-sitter C may consume all following definitions when a postfix
    // compiler attribute separates an array declarator from its initializer.
    // Keep original bytes for source evidence and preserve every source offset.
    let normalized = if !is_cpp && source.contains("__attribute__") {
        static POSTFIX: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let re = POSTFIX.get_or_init(|| regex::Regex::new(
            r"\]\s*(__attribute__\s*\(\s*\((?:[^()]|\([^()]*\))*\)\s*\))\s*="
        ).unwrap());
        re.replace_all(source, |cap:&regex::Captures| {
            let mut bytes=cap[0].as_bytes().to_vec();
            let offset=cap.get(1).unwrap().start()-cap.get(0).unwrap().start();
            for byte in &mut bytes[offset..offset+cap[1].len()] {
                if !byte.is_ascii_whitespace() {*byte=b' ';}
            }
            String::from_utf8(bytes).unwrap()
        })
    } else if is_cpp && source.contains("foreach") {
        // Qt foreach(type item, container) has the same nesting as a range-for.
        // Normalize only this statement form and keep byte offsets unchanged.
        static EACH: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let re=EACH.get_or_init(||regex::Regex::new(r"(?m)^([ \t]*)foreach([ \t]*\([^,()\n]+),").unwrap());
        re.replace_all(source, "${1}for    ${2}:")
    } else {std::borrow::Cow::Borrowed(source.as_str())};
    // A backslash followed by CRLF inside a continued string can swallow the
    // following functions during error recovery. Keep offsets stable for slicing.
    let normalized = if normalized.contains("\\\r\n") {
        std::borrow::Cow::Owned(normalized.replace("\\\r\n"," \\\n"))
    } else { normalized };
    let tree_opt = parse_with_thread_local_parser(&normalized, is_cpp);
    let Some(tree) = tree_opt else {
        return empty_summary(
            rel_file,
            abs_path,
            mtime_ns,
            file_size,
            content_hash,
            is_cpp,
            is_header,
            includes,
            const_macros,
            all_defines,
            prune_res.pruned_lines,
        );
    };

    let src_bytes = source.as_bytes();
    let lines: Vec<&str> = source.split('\n').collect();

    let mut type_defs = Vec::new();
    let mut globals = Vec::new();
    let mut functions = Vec::new();
    let mut declarations = Vec::new();
    let mut top_level_macros = Vec::new();

    let mut file_var_types = external_var_types.clone();

    // The preprocessor has already selected this translation unit. Make file-scope
    // C enumerators available to the same numeric evaluator as table keys.
    if !is_cpp {
        collect_enumerators(tree.root_node(), src_bytes, &mut const_macros);
    }

    // First pass on top-level items to collect types and global variable types
    collect_top_level(
        tree.root_node(),
        src_bytes,
        rel_file,
        &lines,
        None,
        None,
        &mut type_defs,
        &mut globals,
        &mut declarations,
        &mut top_level_macros,
        &mut file_var_types,
    );

    // Collect functions (including C++ namespace / class methods)
    collect_functions(
        tree.root_node(),
        src_bytes,
        rel_file,
        &lines,
        None,
        None,
        &file_var_types,
        &mut functions,
        is_cpp,
    );

    // Attach initcall / RT-Thread / Zephyr / linker section registration hints onto functions
    let mut initcalls: HashMap<String, String> = HashMap::new();
    for mc in &top_level_macros {
        let m = mc.macro_name.as_str();
        let is_section_reg = matches!(
            m,
            "module_init"
                | "module_exit"
                | "early_initcall"
                | "core_initcall"
                | "postcore_initcall"
                | "arch_initcall"
                | "subsys_initcall"
                | "fs_initcall"
                | "device_initcall"
                | "late_initcall"
                | "INIT_BOARD_EXPORT"
                | "INIT_PREV_EXPORT"
                | "INIT_DEVICE_EXPORT"
                | "INIT_COMPONENT_EXPORT"
                | "INIT_ENV_EXPORT"
                | "INIT_APP_EXPORT"
                | "MSH_CMD_EXPORT"
                | "MSH_CMD_EXPORT_ALIAS"
                | "FINSH_FUNCTION_EXPORT"
                | "FINSH_FUNCTION_EXPORT_ALIAS"
                | "SYS_INIT"
                | "SHELL_CMD_REGISTER"
        ) || m.ends_with("_initcall")
            || m.ends_with("_EXPORT");
        if is_section_reg {
            if let Some(arg0) = mc.args.first() {
                let clean_arg = arg0.trim().trim_start_matches('&').trim();
                if is_c_ident(clean_arg) {
                    initcalls.insert(clean_arg.to_string(), mc.macro_name.clone());
                }
            }
        }
    }
    for f in &mut functions {
        if let Some(kind) = initcalls.get(&f.name) {
            f.initcall_kind = Some(kind.clone());
        }
    }

    FileSymbolSummary {
        resolved_includes: Vec::new(),
        contexts: Vec::new(),
        parse_hash: content_hash,
        rel_file: rel_file.to_string(),
        abs_path: abs_path.to_path_buf(),
        mtime_ns,
        file_size,
        content_hash,
        is_cpp,
        is_header,
        includes,
        const_macros,
        all_defines,
        type_defs,
        globals,
        functions,
        declarations,
        top_level_macros,
        pruned_ifdef_lines: prune_res.pruned_lines,
    }
}

fn empty_summary(
    rel_file: &str,
    abs_path: &std::path::Path,
    mtime_ns: u128,
    file_size: u64,
    content_hash: [u8; 32],
    is_cpp: bool,
    is_header: bool,
    includes: Vec<String>,
    const_macros: HashMap<String, i64>,
    all_defines: HashMap<String, Option<String>>,
    pruned_ifdef_lines: usize,
) -> FileSymbolSummary {
    FileSymbolSummary {
        resolved_includes: Vec::new(),
        contexts: Vec::new(),
        parse_hash: content_hash,
        rel_file: rel_file.to_string(),
        abs_path: abs_path.to_path_buf(),
        mtime_ns,
        file_size,
        content_hash,
        is_cpp,
        is_header,
        includes,
        const_macros,
        all_defines,
        type_defs: Vec::new(),
        globals: Vec::new(),
        functions: Vec::new(),
        declarations: Vec::new(),
        top_level_macros: Vec::new(),
        pruned_ifdef_lines,
    }
}

pub fn extract_includes(content: &str) -> Vec<String> {
    static INC_RE: OnceLock<Regex> = OnceLock::new();
    let inc_re = INC_RE.get_or_init(|| Regex::new(r#"#\s*include\s*["<]([^">]+)[">]"#).unwrap());
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for caps in inc_re.captures_iter(content) {
        let p = caps[1].replace('\\', "/");
        if seen.insert(p.clone()) {
            out.push(p);
        }
    }
    out
}

/// Extract `#include` paths from active preprocessor branches only (skipping `#if 0` and
/// inactive target/chip `#ifdef` branches). Also returns lightweight top-level `#define`s
/// when `collect_defines` is requested (used for `*_conf.h` macro propagation during BFS).
pub fn extract_active_includes(
    raw_content: &str,
    project_defines: &HashMap<String, Option<String>>,
    strict_macros: bool,
    collect_defines: bool,
) -> (Vec<String>, HashMap<String, Option<String>>) {
    let pruned = prune_inactive_branches(raw_content, project_defines, strict_macros);
    let includes = extract_includes(&pruned.pruned_source);
    let defines = if collect_defines {
        let empty = HashMap::new();
        extract_defines(&pruned.pruned_source, &empty).0
    } else {
        HashMap::new()
    };
    (includes, defines)
}

fn parse_with_thread_local_parser(source: &str, is_cpp: bool) -> Option<tree_sitter::Tree> {
    use std::cell::RefCell;
    thread_local! {
        static C_PARSER: RefCell<Option<Parser>> = RefCell::new(None);
        static CPP_PARSER: RefCell<Option<Parser>> = RefCell::new(None);
    }
    if is_cpp {
        CPP_PARSER.with(|cell| {
            let mut opt = cell.borrow_mut();
            if opt.is_none() {
                let mut p = Parser::new();
                p.set_language(&tree_sitter_cpp::LANGUAGE.into()).ok()?;
                *opt = Some(p);
            }
            opt.as_mut()?.parse(source, None)
        })
    } else {
        C_PARSER.with(|cell| {
            let mut opt = cell.borrow_mut();
            if opt.is_none() {
                let mut p = Parser::new();
                p.set_language(&tree_sitter_c::LANGUAGE.into()).ok()?;
                *opt = Some(p);
            }
            opt.as_mut()?.parse(source, None)
        })
    }
}

fn extract_defines(
    content: &str,
    external_consts: &HashMap<String, i64>,
) -> (HashMap<String, Option<String>>, HashMap<String, i64>) {
    let mut all_defines: HashMap<String, Option<String>> = HashMap::new();
    let mut consts = external_consts.clone();
    for raw_line in content.lines() {
        let trimmed = raw_line.trim();
        if !trimmed.starts_with('#') {
            continue;
        }
        let after_hash = trimmed[1..].trim_start();
        if let Some(rest) = after_hash
            .strip_prefix("define")
            .filter(|r| r.starts_with(char::is_whitespace))
        {
            let body = rest
                .split("//")
                .next()
                .unwrap_or("")
                .split("/*")
                .next()
                .unwrap_or("")
                .trim();
            if body.is_empty() {
                continue;
            }
            let name_end = body
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(body.len());
            let name = &body[..name_end];
            if !is_c_ident(name) {
                continue;
            }
            let after_name = &body[name_end..];
            let val_opt = if after_name.starts_with('(') {
                None
            } else {
                let v = after_name.trim();
                if v.is_empty() { None } else { Some(v.to_string()) }
            };
            if let Some(ref val) = val_opt {
                if let Some(num) = eval_const_expr(val, &consts) {
                    consts.insert(name.to_string(), num);
                }
            }
            all_defines.insert(name.to_string(), val_opt);
        } else if let Some(rest) = after_hash
            .strip_prefix("undef")
            .filter(|r| r.starts_with(char::is_whitespace))
        {
            let ident = rest
                .split("//")
                .next()
                .unwrap_or("")
                .split("/*")
                .next()
                .unwrap_or("")
                .trim();
            if is_c_ident(ident) {
                all_defines.remove(ident);
                consts.remove(ident);
            }
        }
    }
    (all_defines, consts)
}

pub(crate) fn utf16_column(src: &[u8], offset: usize, byte_column: usize) -> usize {
    let prefix = &src[offset - byte_column..offset];
    std::str::from_utf8(prefix)
        .map(|s| s.encode_utf16().count())
        .unwrap_or(byte_column)
}

pub(crate) fn node_text<'a>(node: Node, src: &'a [u8]) -> &'a str {
    node.utf8_text(src).unwrap_or("")
}

fn contains_kind(node: Node, kind: &str) -> bool {
    if node.kind() == kind {
        return true;
    }
    let mut c = node.walk();
    for ch in node.children(&mut c) {
        if contains_kind(ch, kind) {
            return true;
        }
    }
    false
}

fn find_first_kind<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    if node.kind() == kind {
        return Some(node);
    }
    let mut c = node.walk();
    for ch in node.children(&mut c) {
        if let Some(found) = find_first_kind(ch, kind) {
            return Some(found);
        }
    }
    None
}

fn clean_type_name(raw: &str) -> String {
    raw.trim()
        .trim_start_matches("const ")
        .trim_start_matches("volatile ")
        .trim_start_matches("static ")
        .trim_start_matches("struct ")
        .trim_start_matches("union ")
        .trim_start_matches("enum ")
        .trim_start_matches("class ")
        .trim()
        .to_string()
}

fn extract_decl_base_type(decl: Node, src: &[u8]) -> Option<String> {
    if let Some(ty) = decl.child_by_field_name("type") {
        let cleaned = clean_type_name(node_text(ty, src));
        if !cleaned.is_empty() {
            return Some(cleaned);
        }
    }
    None
}

fn extract_declarator_ident(node: Node, src: &[u8]) -> Option<String> {
    match node.kind() {
        "identifier" | "field_identifier" | "type_identifier" | "destructor_name" => {
            let t = node_text(node, src).trim();
            if t.is_empty() { None } else { Some(t.to_string()) }
        }
        "qualified_identifier" | "scoped_identifier" => {
            if let Some(name) = node.child_by_field_name("name") {
                extract_declarator_ident(name, src)
            } else {
                let txt = node_text(node, src).trim();
                txt.rsplit("::").next().map(|s| s.to_string())
            }
        }
        "init_declarator" => node
            .child_by_field_name("declarator")
            .and_then(|d| extract_declarator_ident(d, src)),
        "pointer_declarator"
        | "reference_declarator"
        | "array_declarator"
        | "parenthesized_declarator"
        | "attributed_declarator"
        | "function_declarator" => {
            if let Some(d) = node.child_by_field_name("declarator") {
                extract_declarator_ident(d, src)
            } else {
                let mut c = node.walk();
                for ch in node.children(&mut c) {
                    if let Some(id) = extract_declarator_ident(ch, src) {
                        return Some(id);
                    }
                }
                None
            }
        }
        _ => None,
    }
}

fn extract_array_dims(node: Node, src: &[u8]) -> Vec<String> {
    let mut dims = Vec::new();
    let mut cur = Some(node);
    while let Some(n) = cur {
        if n.kind() == "array_declarator" {
            if let Some(sz) = n.child_by_field_name("size") {
                dims.push(node_text(sz, src).trim().to_string());
            } else {
                dims.push(String::new());
            }
            cur = n.child_by_field_name("declarator");
        } else if matches!(
            n.kind(),
            "init_declarator" | "pointer_declarator" | "parenthesized_declarator"
        ) {
            cur = n.child_by_field_name("declarator");
        } else {
            break;
        }
    }
    dims
}

#[allow(clippy::too_many_arguments)]
fn collect_top_level(
    node: Node,
    src: &[u8],
    rel_file: &str,
    _lines: &[&str],
    ns: Option<&str>,
    cls: Option<&str>,
    type_defs: &mut Vec<TypeDefSummary>,
    globals: &mut Vec<GlobalVarSummary>,
    declarations: &mut Vec<DeclRef>,
    top_level_macros: &mut Vec<MacroCallInfo>,
    var_types: &mut HashMap<String, String>,
) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "type_definition" => {
                parse_typedef(child, src, type_defs);
            }
            "struct_specifier" | "union_specifier" | "class_specifier" | "enum_specifier" => {
                parse_aggregate_type(child, src, None, type_defs);
            }
            "declaration" | "field_declaration" => {
                parse_top_level_decl(
                    child,
                    src,
                    rel_file,
                    type_defs,
                    globals,
                    declarations,
                    var_types,
                );
            }
            "expression_statement" | "call_expression" => {
                // Top-level macros like module_init(foo); EXPORT_SYMBOL(bar);
                let call = if child.kind() == "call_expression" {
                    Some(child)
                } else {
                    find_first_kind(child, "call_expression")
                };
                if let Some(cn) = call {
                    if let Some(fn_node) = cn.child_by_field_name("function") {
                        let mname = node_text(fn_node, src).trim().to_string();
                        let mut args = Vec::new();
                        if let Some(al) = cn.child_by_field_name("arguments") {
                            let mut ac = al.walk();
                            for arg in al.children(&mut ac) {
                                if !matches!(arg.kind(), "(" | ")" | ",") {
                                    args.push(node_text(arg, src).trim().to_string());
                                }
                            }
                        }
                        top_level_macros.push(MacroCallInfo {
                            macro_name: mname,
                            args,
                            line: cn.start_position().row + 1,
                        });
                    }
                }
            }
            "namespace_definition" => {
                let next_ns = child
                    .child_by_field_name("name")
                    .map(|n| node_text(n, src).trim().to_string())
                    .or_else(|| ns.map(|s| s.to_string()));
                if let Some(body) = child.child_by_field_name("body") {
                    collect_top_level(
                        body,
                        src,
                        rel_file,
                        _lines,
                        next_ns.as_deref(),
                        cls,
                        type_defs,
                        globals,
                        declarations,
                        top_level_macros,
                        var_types,
                    );
                }
            }
            "preproc_if"
            | "preproc_ifdef"
            | "preproc_else"
            | "preproc_elif"
            | "linkage_specification"
            | "declaration_list" => {
                collect_top_level(
                    child,
                    src,
                    rel_file,
                    _lines,
                    ns,
                    cls,
                    type_defs,
                    globals,
                    declarations,
                    top_level_macros,
                    var_types,
                );
            }
            _ => {}
        }
    }
}

fn parse_typedef(node: Node, src: &[u8], out: &mut Vec<TypeDefSummary>) {
    let mut alias_names = Vec::new();
    let mut is_ptr_alias = false;
    let mut cursor = node.walk();
    for ch in node.children(&mut cursor) {
        if matches!(
            ch.kind(),
            "type_identifier" | "pointer_declarator" | "function_declarator" | "array_declarator"
        ) {
            if ch.kind() == "pointer_declarator" || contains_kind(ch, "pointer_declarator") {
                is_ptr_alias = true;
            }
            if let Some(id) = extract_declarator_ident(ch, src) {
                alias_names.push(id);
            }
        }
    }

    if let Some(ty) = node.child_by_field_name("type") {
        match ty.kind() {
            "struct_specifier" | "union_specifier" | "class_specifier" | "enum_specifier" => {
                parse_aggregate_type(ty, src, alias_names.first().map(|s| s.as_str()), out);
                for extra in alias_names.iter().skip(1) {
                    if let Some(base_n) = alias_names.first() {
                        out.push(TypeDefSummary {
                            name: extra.clone(),
                            kind: TypeKind::TypedefAlias(base_n.clone()),
                            fields: Vec::new(),
                            base_classes: Vec::new(),
                            is_ptr_alias,
                        });
                    }
                }
            }
            _ => {
                let target_t = clean_type_name(node_text(ty, src));
                for alias in alias_names {
                    out.push(TypeDefSummary {
                        name: alias,
                        kind: TypeKind::TypedefAlias(target_t.clone()),
                        fields: Vec::new(),
                        base_classes: Vec::new(),
                        is_ptr_alias,
                    });
                }
            }
        }
    }
}

fn parse_aggregate_type(
    node: Node,
    src: &[u8],
    typedef_alias: Option<&str>,
    out: &mut Vec<TypeDefSummary>,
) {
    let kind = match node.kind() {
        "union_specifier" => TypeKind::Union,
        "class_specifier" => TypeKind::Class,
        "enum_specifier" => TypeKind::Enum,
        _ => TypeKind::Struct,
    };

    let tag_name = node
        .child_by_field_name("name")
        .map(|n| node_text(n, src).trim().to_string())
        .filter(|s| !s.is_empty());

    let mut base_classes = Vec::new();
    let mut c = node.walk();
    for ch in node.children(&mut c) {
        if ch.kind() == "base_class_clause" {
            let mut bc = ch.walk();
            for sub in ch.children(&mut bc) {
                if sub.kind() == "type_identifier" {
                    base_classes.push(node_text(sub, src).trim().to_string());
                }
            }
        }
    }

    let mut fields = Vec::new();
    if let Some(body) = node.child_by_field_name("body") {
        let mut bc = body.walk();
        for ch in body.children(&mut bc) {
            if ch.kind() == "field_declaration" {
                let base_t = extract_decl_base_type(ch, src).unwrap_or_else(|| "int".to_string());
                let mut fc = ch.walk();
                for sub in ch.children(&mut fc) {
                    if matches!(
                        sub.kind(),
                        "field_identifier"
                            | "pointer_declarator"
                            | "array_declarator"
                            | "function_declarator"
                    ) {
                        let is_ptr = sub.kind() == "pointer_declarator"
                            || contains_kind(sub, "pointer_declarator");
                        let is_fn_ptr = contains_kind(sub, "function_declarator");
                        let dims = extract_array_dims(sub, src);
                        if let Some(fname) = extract_declarator_ident(sub, src) {
                            fields.push(TypeFieldSummary {
                                is_virtual: is_fn_ptr && node_text(ch,src)
                                    .split(|c:char| !c.is_ascii_alphanumeric() && c!='_')
                                    .any(|v| matches!(v,"virtual"|"override")),
                                name: fname,
                                base_type: base_t.clone(),
                                is_ptr,
                                is_fn_ptr,
                                array_dims: dims,
                            });
                        }
                    }
                }
            }
        }
    }

    if let Some(tn) = tag_name {
        if !fields.is_empty() || matches!(kind, TypeKind::Enum | TypeKind::Class) || !base_classes.is_empty() {
            out.push(TypeDefSummary {
                name: tn.clone(),
                kind: kind.clone(),
                fields: fields.clone(),
                base_classes: base_classes.clone(),
                is_ptr_alias: false,
            });
        }
        if let Some(alias) = typedef_alias {
            if alias != tn {
                out.push(TypeDefSummary {
                    name: alias.to_string(),
                    kind: if fields.is_empty() {
                        TypeKind::TypedefAlias(tn)
                    } else {
                        kind
                    },
                    fields,
                    base_classes,
                    is_ptr_alias: false,
                });
            }
        }
    } else if let Some(alias) = typedef_alias {
        out.push(TypeDefSummary {
            name: alias.to_string(),
            kind,
            fields,
            base_classes,
            is_ptr_alias: false,
        });
    }
}

fn parse_top_level_decl(
    decl: Node,
    src: &[u8],
    rel_file: &str,
    type_defs: &mut Vec<TypeDefSummary>,
    globals: &mut Vec<GlobalVarSummary>,
    declarations: &mut Vec<DeclRef>,
    var_types: &mut HashMap<String, String>,
) {
    // Check if inline struct definition inside declaration
    if let Some(ty) = decl.child_by_field_name("type") {
        if matches!(
            ty.kind(),
            "struct_specifier" | "union_specifier" | "class_specifier" | "enum_specifier"
        ) && ty.child_by_field_name("body").is_some()
        {
            parse_aggregate_type(ty, src, None, type_defs);
        }
    }

    // A comment or string inside an initializer can itself contain "static".
    let has_storage = |keyword: &str| {
        decl.children(&mut decl.walk()).any(|n| {
            n.kind() == "storage_class_specifier" && node_text(n, src) == keyword
        })
    };
    let is_static = has_storage("static");
    let is_extern = has_storage("extern");
    let base_type = extract_decl_base_type(decl, src).unwrap_or_default();
    let line = decl.start_position().row + 1;

    let mut dc = decl.walk();
    for sub in decl.children(&mut dc) {
        if matches!(
            sub.kind(),
            "init_declarator"
                | "pointer_declarator"
                | "array_declarator"
                | "function_declarator"
                | "identifier"
        ) {
            if sub.kind() == "function_declarator"
                || (contains_kind(sub, "function_declarator")
                    && !contains_kind(sub, "pointer_declarator"))
            {
                if let Some(fn_name) = extract_declarator_ident(sub, src) {
                    declarations.push(DeclRef {
                        name: fn_name,
                        is_extern,
                        line,
                    });
                }
                continue;
            }
            let Some(vname) = extract_declarator_ident(sub, src) else {
                continue;
            };
            let is_ptr =
                sub.kind() == "pointer_declarator" || contains_kind(sub, "pointer_declarator");
            let dims = extract_array_dims(sub, src);

            if !base_type.is_empty() {
                var_types
                    .entry(vname.clone())
                    .or_insert_with(|| base_type.clone());
            }

            let mut bindings = Vec::new();
            let mut table_bindings = Vec::new();
            if sub.kind() == "init_declarator" {
                if let Some(val_node) = sub.child_by_field_name("value") {
                    extract_init_bindings(val_node, src, &mut bindings);
                    if !dims.is_empty() || val_node.kind() == "initializer_list" {
                        extract_table_bindings(val_node, src, !dims.is_empty(), &mut table_bindings);
                    }
                }
            }

            globals.push(GlobalVarSummary {
                is_const: decl.children(&mut decl.walk()).any(|n|
                    n.kind() == "type_qualifier" && node_text(n, src) == "const"),
                name: vname,
                type_str: if is_ptr {
                    format!("{} *", base_type)
                } else {
                    base_type.clone()
                },
                base_type: base_type.clone(),
                is_static,
                is_ptr,
                array_dims: dims,
                rel_file: rel_file.to_string(),
                line,
                struct_init_bindings: bindings,
                table_bindings,
            });
        }
    }
}

fn collect_enumerators(root: Node, src: &[u8], constants: &mut HashMap<String, i64>) {
    for item in root.named_children(&mut root.walk()) {
        let spec = match item.kind() {
            "enum_specifier" => item,
            "type_definition" | "declaration" => {
                let Some(ty) = item.child_by_field_name("type") else { continue };
                if ty.kind() != "enum_specifier" { continue; }
                ty
            }
            _ => continue,
        };
        let Some(body) = spec.child_by_field_name("body") else { continue };
        let mut next = Some(0i64);
        for entry in body.named_children(&mut body.walk()).filter(|n| n.kind()=="enumerator") {
            let Some(name) = entry.child_by_field_name("name") else { continue };
            let value = match entry.child_by_field_name("value") {
                Some(expr) => crate::preprocessor::eval_const_expr(node_text(expr, src), constants),
                None => next,
            };
            if let Some(number) = value {
                constants.insert(node_text(name, src).into(), number);
            }
            next = value.and_then(|n| n.checked_add(1));
        }
    }
}

fn extract_init_bindings(node: Node, src: &[u8], out: &mut Vec<StructInitFieldBinding>) {
    if node.kind() == "initializer_pair" {
        let mut field_name: Option<String> = None;
        if let Some(desig) = node.child_by_field_name("designator") {
            let dtxt = node_text(desig, src).trim().trim_start_matches('.').trim();
            if is_c_ident(dtxt) {
                field_name = Some(dtxt.to_string());
            }
        }
        if field_name.is_none() {
            let mut c = node.walk();
            for ch in node.children(&mut c) {
                if ch.kind() == "field_designator" {
                    let dtxt = node_text(ch, src).trim().trim_start_matches('.').trim();
                    if is_c_ident(dtxt) {
                        field_name = Some(dtxt.to_string());
                        break;
                    }
                }
            }
        }
        if let (Some(fld), Some(val)) = (field_name, node.child_by_field_name("value")) {
            if let Some(target_fn) = extract_fn_ident_from_expr(val, src) {
                out.push(StructInitFieldBinding {
                    field: fld,
                    target_fn,
                    line: node.start_position().row + 1,
                });
            }
        }
        return;
    }

    let mut c = node.walk();
    for ch in node.children(&mut c) {
        extract_init_bindings(ch, src, out);
    }
}

fn is_likely_table_key_token(tok: &str) -> bool {
    let t = tok.trim();
    if t.is_empty() {
        return false;
    }
    if t.starts_with("0x") || t.starts_with("0X") || t.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
        return true;
    }
    if t.starts_with('\'') || t.starts_with('"') {
        return true;
    }
    let has_upper = t.bytes().any(|b| b.is_ascii_uppercase());
    let has_lower = t.bytes().any(|b| b.is_ascii_lowercase());
    has_upper && !has_lower && t.len() >= 2
}

fn extract_table_bindings(
    val_node: Node,
    src: &[u8],
    is_array: bool,
    out: &mut Vec<TableInitBinding>,
) {
    if val_node.kind() != "initializer_list" || !is_array {
        return;
    }
    let mut c = val_node.walk();
    let mut idx = 0usize;
    for elem in val_node.named_children(&mut c) {
        if elem.kind() == "comment" {
            continue;
        }
        let elem_line = elem.start_position().row + 1;
        if elem.kind() == "initializer_list" {
            let mut key_expr: Option<String> = None;
            let mut fn_candidates: Vec<(Option<String>, String)> = Vec::new();
            let mut rc = elem.walk();
            for item in elem.named_children(&mut rc) {
                if item.kind() == "comment" {
                    continue;
                }
                if item.kind() == "initializer_pair" {
                    let fld = item
                        .child_by_field_name("designator")
                        .map(|d| node_text(d, src).trim().trim_start_matches('.').trim().to_string());
                    if let Some(v) = item.child_by_field_name("value") {
                        let vtxt = node_text(v, src).trim();
                        if key_expr.is_none() && is_likely_table_key_token(vtxt) {
                            key_expr = Some(vtxt.to_string());
                        } else if let Some(fn_id) = extract_fn_ident_from_expr(v, src) {
                            if !is_likely_table_key_token(&fn_id) {
                                fn_candidates.push((fld, fn_id));
                            }
                        }
                    }
                } else {
                    let itxt = node_text(item, src).trim();
                    if key_expr.is_none() && is_likely_table_key_token(itxt) {
                        key_expr = Some(itxt.to_string());
                    } else if let Some(fn_id) = extract_fn_ident_from_expr(item, src) {
                        if !is_likely_table_key_token(&fn_id) {
                            fn_candidates.push((None, fn_id));
                        }
                    }
                }
            }
            let effective_key = key_expr.or_else(|| Some(format!("[{}]", idx)));
            for (fld, fn_id) in fn_candidates {
                out.push(TableInitBinding {
                    key_expr: effective_key.clone(),
                    field: fld,
                    target_fn: fn_id,
                    line: elem_line,
                });
            }
        } else if elem.kind() == "initializer_pair" {
            let key_expr = elem.child_by_field_name("designator").map(|d| {
                node_text(d, src)
                    .trim()
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .trim()
                    .to_string()
            });
            if let Some(v) = elem.child_by_field_name("value") {
                if let Some(fn_id) = extract_fn_ident_from_expr(v, src) {
                    if !is_likely_table_key_token(&fn_id) {
                        out.push(TableInitBinding {
                            key_expr: key_expr.filter(|k| !k.is_empty()).or_else(|| Some(format!("[{}]", idx))),
                            field: None,
                            target_fn: fn_id,
                            line: elem_line,
                        });
                    }
                }
            }
        } else if let Some(fn_id) = extract_fn_ident_from_expr(elem, src) {
            if !is_likely_table_key_token(&fn_id) {
                out.push(TableInitBinding {
                    key_expr: Some(format!("[{}]", idx)),
                    field: None,
                    target_fn: fn_id,
                    line: elem_line,
                });
            }
        }
        idx += 1;
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_functions(
    node: Node,
    src: &[u8],
    rel_file: &str,
    lines: &[&str],
    ns: Option<&str>,
    cls: Option<&str>,
    file_var_types: &HashMap<String, String>,
    out: &mut Vec<FuncSummary>,
    is_cpp: bool,
) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "function_definition" => {
                if let Some(f) = extract_function(
                    child,
                    src,
                    rel_file,
                    lines,
                    ns,
                    cls,
                    file_var_types,
                    is_cpp,
                ) {
                    out.push(f);
                }
            }
            "namespace_definition" => {
                let next_ns = child
                    .child_by_field_name("name")
                    .map(|n| node_text(n, src).trim().to_string())
                    .or_else(|| ns.map(|s| s.to_string()));
                if let Some(body) = child.child_by_field_name("body") {
                    collect_functions(
                        body,
                        src,
                        rel_file,
                        lines,
                        next_ns.as_deref(),
                        cls,
                        file_var_types,
                        out,
                        is_cpp,
                    );
                }
            }
            "class_specifier" | "struct_specifier" => {
                let next_cls = child
                    .child_by_field_name("name")
                    .map(|n| node_text(n, src).trim().to_string())
                    .or_else(|| cls.map(|s| s.to_string()));
                if let Some(body) = child.child_by_field_name("body") {
                    collect_functions(
                        body,
                        src,
                        rel_file,
                        lines,
                        ns,
                        next_cls.as_deref(),
                        file_var_types,
                        out,
                        is_cpp,
                    );
                }
            }
            "preproc_if"
            | "preproc_ifdef"
            | "preproc_else"
            | "preproc_elif"
            | "linkage_specification"
            | "declaration_list"
            | "field_declaration_list" => {
                collect_functions(
                    child,
                    src,
                    rel_file,
                    lines,
                    ns,
                    cls,
                    file_var_types,
                    out,
                    is_cpp,
                );
            }
            _ => {}
        }
    }
}

fn extract_function(
    fn_node: Node,
    src: &[u8],
    rel_file: &str,
    lines: &[&str],
    ns: Option<&str>,
    enclosing_cls: Option<&str>,
    file_var_types: &HashMap<String, String>,
    is_cpp: bool,
) -> Option<FuncSummary> {
    let decl_node = fn_node.child_by_field_name("declarator")?;
    let body_node = fn_node.child_by_field_name("body")?;
    let fn_decl = find_first_kind(decl_node, "function_declarator")?;
    let name_node = fn_decl.child_by_field_name("declarator")?;

    let (fn_name, scope_cls) = if matches!(name_node.kind(), "qualified_identifier" | "scoped_identifier") {
        let raw_q = node_text(name_node, src).trim();
        let parts: Vec<&str> = raw_q.split("::").collect();
        let nm = parts.last().copied().unwrap_or(raw_q).trim().to_string();
        let c_part = if parts.len() >= 2 {
            Some(parts[..parts.len() - 1].join("::"))
        } else {
            enclosing_cls.map(|s| s.to_string())
        };
        (nm, c_part)
    } else {
        (
            extract_declarator_ident(name_node, src)?,
            enclosing_cls.map(|s| s.to_string()),
        )
    };

    if fn_name.is_empty() {
        return None;
    }

    let qualified_name = match (ns, scope_cls.as_deref()) {
        (Some(n), Some(c)) if !c.contains("::") => format!("{}::{}::{}", n, c, fn_name),
        (_, Some(c)) => format!("{}::{}", c, fn_name),
        (Some(n), None) => format!("{}::{}", n, fn_name),
        (None, None) => fn_name.clone(),
    };

    let line_start = fn_node.start_position().row + 1;
    let line_end = fn_node.end_position().row + 1;
    let name_leaf = find_ident_leaf(name_node).unwrap_or(name_node);
    let name_pos = name_leaf.start_position();
    let name_line = name_pos.row + 1;
    let name_col = utf16_column(src, name_leaf.start_byte(), name_pos.column);

    let header_slice = &src[fn_node.start_byte()..body_node.start_byte().min(src.len())];
    let header_raw = std::str::from_utf8(header_slice).unwrap_or("");
    let signature = header_raw.split_whitespace().collect::<Vec<_>>().join(" ");

    let tokens: Vec<&str> = header_raw
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .collect();
    let is_static = tokens.contains(&"static");
    let is_weak = tokens.contains(&"__WEAK")
        || tokens.contains(&"__weak")
        || header_raw.contains("weak");
    let is_inline = tokens.contains(&"inline") || tokens.contains(&"__inline");
    let is_virtual = tokens.contains(&"virtual");
    let is_override = tokens.contains(&"override");
    let is_isr = fn_name.ends_with("_IRQHandler")
        || fn_name.ends_with("_Handler")
        || tokens.contains(&"__interrupt");
    let attr_initcall = if header_raw.contains("constructor") && header_raw.contains("attribute") {
        Some("__attribute__((constructor))".to_string())
    } else if header_raw.contains("section(") && header_raw.contains("attribute") {
        header_raw
            .split("section(")
            .nth(1)
            .and_then(|s| s.split(')').next())
            .map(|sec| format!("section({})", sec.trim()))
    } else {
        None
    };

    let doc_brief = extract_preceding_doc_brief(lines, line_start.saturating_sub(1));

    let body_start_idx = body_node.start_position().row;
    let body_end_idx = body_node.end_position().row;
    let snippet = build_snippet(lines, body_start_idx + 1, body_end_idx);

    // Parameters
    let mut params = Vec::new();
    let mut local_var_types = HashMap::new();
    let mut param_name_to_idx = HashMap::new();

    if let Some(plist) = fn_decl.child_by_field_name("parameters") {
        let mut pc = plist.walk();
        let mut p_idx = 0usize;
        for ch in plist.children(&mut pc) {
            if ch.kind() == "parameter_declaration" {
                let raw_p = node_text(ch, src).trim();
                if raw_p == "void" {
                    continue;
                }
                let type_name = extract_decl_base_type(ch, src);
                let p_decl = ch.child_by_field_name("declarator");
                let is_ptr = p_decl
                    .map(|d| d.kind() == "pointer_declarator" || contains_kind(d, "pointer_declarator"))
                    .unwrap_or(false);
                let is_fn_ptr = p_decl
                    .map(|d| contains_kind(d, "function_declarator"))
                    .unwrap_or(false);
                let p_name = p_decl
                    .and_then(|d| extract_declarator_ident(d, src))
                    .unwrap_or_default();
                if !p_name.is_empty() {
                    param_name_to_idx.insert(p_name.clone(), p_idx);
                    if let Some(ref tn) = type_name {
                        local_var_types.insert(p_name.clone(), tn.clone());
                    }
                }
                params.push(AstParam {
                    index: p_idx,
                    name: p_name,
                    type_name,
                    is_ptr,
                    is_fn_ptr,
                });
                p_idx += 1;
            }
        }
    }

    let mut ctx = BodyWalkCtx {
        is_cpp,
        instance_facts: Default::default(),
        src,
        param_name_to_idx,
        local_var_types,
        file_var_types,
        conditions: Vec::new(),
        local_decls: Vec::new(),
        seen_locals: HashSet::new(),
        has_vla_or_alloca: false,
        has_switch: false,
        switch_expr: None,
        switch_cases: Vec::new(),
        direct_calls: Vec::new(),
        indirect_calls: Vec::new(),
        slot_writes: Vec::new(),
        slot_copies: Vec::new(),
        param_forwards: Vec::new(),
        config_assignments: Vec::new(),
        referenced_idents: HashSet::new(),
        written_idents: HashSet::new(),
        heap_apis: Vec::new(),
    };

    if is_cpp && scope_cls.as_ref() == Some(&fn_name) {
        ctx.instance_facts.constructor(fn_node, src);
    }
    ctx.walk(body_node);

    let reads_globals: Vec<String> = ctx
        .referenced_idents
        .iter()
        .filter(|id| file_var_types.contains_key(*id) && !ctx.local_var_types.contains_key(*id))
        .cloned()
        .collect();
    let writes_globals: Vec<String> = ctx
        .written_idents
        .iter()
        .filter(|id| file_var_types.contains_key(*id) && !ctx.local_var_types.contains_key(*id))
        .cloned()
        .collect();

    Some(FuncSummary {
        instance_facts: ctx.instance_facts,
        file_key: rel_file.to_owned(),
        name: fn_name,
        qualified_name,
        class_name: scope_cls,
        namespace: ns.map(|s| s.to_string()),
        signature,
        rel_file: rel_file.to_string(),
        line_start,
        line_end,
        name_line,
        name_col,
        is_static,
        is_weak,
        is_inline,
        is_virtual,
        is_override,
        is_isr,
        initcall_kind: attr_initcall,
        doc_brief,
        snippet,
        has_switch: ctx.has_switch,
        switch_expr: ctx.switch_expr,
        switch_cases: ctx.switch_cases,
        params,
        local_decls: ctx.local_decls,
        has_vla_or_alloca: ctx.has_vla_or_alloca,
        direct_calls: ctx.direct_calls,
        indirect_calls: ctx.indirect_calls,
        slot_writes: ctx.slot_writes,
        slot_copies: ctx.slot_copies,
        param_forwards: ctx.param_forwards,
        config_assignments: ctx.config_assignments,
        reads_globals,
        writes_globals,
        heap_apis: ctx.heap_apis,
    })
}

fn find_ident_leaf<'a>(node: Node<'a>) -> Option<Node<'a>> {
    if matches!(
        node.kind(),
        "identifier" | "field_identifier" | "destructor_name"
    ) {
        return Some(node);
    }
    if let Some(name) = node.child_by_field_name("name") {
        return find_ident_leaf(name);
    }
    if let Some(d) = node.child_by_field_name("declarator") {
        return find_ident_leaf(d);
    }
    let mut c = node.walk();
    for ch in node.children(&mut c) {
        if let Some(leaf) = find_ident_leaf(ch) {
            return Some(leaf);
        }
    }
    None
}

fn build_snippet(lines: &[&str], start_idx: usize, end_idx: usize) -> String {
    if start_idx >= lines.len() || start_idx >= end_idx {
        return String::new();
    }
    let slice = &lines[start_idx..end_idx.min(lines.len())];
    let picked: Vec<&str> = slice
        .iter()
        .copied()
        .filter(|l| {
            let t = l.trim();
            !t.is_empty() && t != "{" && t != "}"
        })
        .take(12)
        .collect();
    picked.join("\n")
}

fn extract_preceding_doc_brief(lines: &[&str], fn_start_idx: usize) -> Option<String> {
    let mut idx = fn_start_idx;
    let mut comment_lines: Vec<String> = Vec::new();
    let mut in_block = false;

    while idx > 0 && fn_start_idx - idx <= 30 {
        idx -= 1;
        let t = lines[idx].trim();
        if t.is_empty() {
            if !comment_lines.is_empty() && !in_block {
                break;
            }
            continue;
        }
        if t.ends_with("*/") {
            in_block = true;
        }
        if in_block {
            let cleaned = t
                .trim_start_matches("/**")
                .trim_start_matches("/*")
                .trim_end_matches("*/")
                .trim_start_matches('*')
                .trim();
            if !cleaned.is_empty() && !cleaned.chars().all(|c| c == '*' || c == '-' || c == '=') {
                comment_lines.push(cleaned.to_string());
            }
            if t.starts_with("/*") {
                break;
            }
        } else if t.starts_with("//") {
            let cleaned = t.trim_start_matches('/').trim();
            if !cleaned.is_empty() {
                comment_lines.push(cleaned.to_string());
            }
        } else {
            break;
        }
    }

    if comment_lines.is_empty() {
        return None;
    }
    comment_lines.reverse();

    let mut brief_parts = Vec::new();
    let mut collecting_brief = false;
    for l in &comment_lines {
        if let Some(pos) = l.find("@brief").or_else(|| l.find("\\brief")) {
            collecting_brief = true;
            let rest = l[(pos + 6)..].trim();
            if !rest.is_empty() {
                brief_parts.push(rest.to_string());
            }
        } else if collecting_brief {
            if l.starts_with('@') || l.starts_with('\\') {
                break;
            }
            brief_parts.push(l.clone());
            if brief_parts.len() >= 3 {
                break;
            }
        }
    }

    let raw = if !brief_parts.is_empty() {
        brief_parts.join(" ")
    } else {
        comment_lines
            .into_iter()
            .filter(|l| !l.starts_with('@') && !l.contains("Copyright"))
            .take(2)
            .collect::<Vec<_>>()
            .join(" ")
    };

    let compact = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.is_empty() { None } else { Some(compact) }
}

struct BodyWalkCtx<'a> {
    is_cpp: bool,
    instance_facts: crate::instance_flow::syntax::Facts,
    src: &'a [u8],
    param_name_to_idx: HashMap<String, usize>,
    local_var_types: HashMap<String, String>,
    file_var_types: &'a HashMap<String, String>,
    conditions: Vec<String>,
    local_decls: Vec<AstLocalDecl>,
    seen_locals: HashSet<String>,
    has_vla_or_alloca: bool,
    has_switch: bool,
    switch_expr: Option<String>,
    switch_cases: Vec<String>,
    direct_calls: Vec<AstDirectCall>,
    indirect_calls: Vec<AstIndirectCall>,
    slot_writes: Vec<AstSlotWrite>,
    slot_copies: Vec<AstSlotCopy>,
    param_forwards: Vec<AstParamForward>,
    config_assignments: Vec<String>,
    referenced_idents: HashSet<String>,
    written_idents: HashSet<String>,
    heap_apis: Vec<String>,
}

impl<'a> BodyWalkCtx<'a> {
    fn resolve_var_type(&self, var: &str) -> Option<String> {
        self.local_var_types
            .get(var)
            .or_else(|| self.file_var_types.get(var))
            .cloned()
    }

    fn walk(&mut self, node: Node) {
        if self.is_cpp && node.kind() == "return_statement" {
            self.instance_facts.returned(node, self.src);
        }
        match node.kind() {
            "declaration" => {
                self.handle_local_declaration(node);
                // Still walk initializers for call expressions & slot writes
                let mut c = node.walk();
                for ch in node.children(&mut c) {
                    if ch.kind() == "init_declarator" {
                        if let Some(val) = ch.child_by_field_name("value") {
                            self.walk(val);
                        }
                    }
                }
            }
            "if_statement" | "conditional_expression" => {
                let cond_txt = node
                    .child_by_field_name("condition")
                    .map(|c| compact_expr(node_text(c, self.src)))
                    .unwrap_or_default();
                if let Some(cond_node) = node.child_by_field_name("condition") {
                    self.walk(cond_node);
                }
                if let Some(cons) = node.child_by_field_name("consequence") {
                    if !cond_txt.is_empty() {
                        self.conditions.push(format!("if {}", cond_txt));
                    }
                    self.walk(cons);
                    if !cond_txt.is_empty() {
                        self.conditions.pop();
                    }
                }
                if let Some(alt) = node.child_by_field_name("alternative") {
                    if !cond_txt.is_empty() {
                        self.conditions.push(format!("else !({})", cond_txt));
                    }
                    self.walk(alt);
                    if !cond_txt.is_empty() {
                        self.conditions.pop();
                    }
                }
            }
            "switch_statement" => {
                self.has_switch = true;
                if self.switch_expr.is_none() {
                    self.switch_expr = node
                        .child_by_field_name("condition")
                        .map(|c| compact_expr(node_text(c, self.src)));
                }
                if let Some(cond) = node.child_by_field_name("condition") {
                    self.walk(cond);
                }
                if let Some(body) = node.child_by_field_name("body") {
                    self.walk(body);
                }
            }
            "case_statement" => {
                let label_txt = node
                    .child_by_field_name("value")
                    .map(|v| format!("case {}", compact_expr(node_text(v, self.src))))
                    .unwrap_or_else(|| "default".to_string());
                if let Some(v) = node.child_by_field_name("value") {
                    let cs = compact_expr(node_text(v, self.src));
                    if !self.switch_cases.contains(&cs) && self.switch_cases.len() < 12 {
                        self.switch_cases.push(cs);
                    }
                }
                self.conditions.push(label_txt);
                let mut c = node.walk();
                for ch in node.children(&mut c) {
                    if Some(ch) != node.child_by_field_name("value") {
                        self.walk(ch);
                    }
                }
                self.conditions.pop();
            }
            "update_expression" => {
                if let Some(arg) = node.child_by_field_name("argument") {
                    self.walk(arg);
                }
            }
            "assignment_expression" => {
                self.handle_assignment(node);
                if let Some(right) = node.child_by_field_name("right") {
                    self.walk(right);
                }
            }
            "call_expression" => {
                // Qt SIGNAL/SLOT arguments are stringified signatures.
                if node.child_by_field_name("function").is_some_and(|f|matches!(node_text(f,self.src),"SIGNAL"|"SLOT"))
                    && node.parent().and_then(|a|a.parent()).and_then(|c|c.child_by_field_name("function"))
                        .is_some_and(|f|node_text(f,self.src).ends_with("connect")) {return;}
                self.handle_call(node);
                // In a().then(...), a() is evaluated as the receiver of then.
                if let Some(receiver)=node.child_by_field_name("function")
                    .filter(|f|f.kind()=="field_expression").and_then(|f|f.child_by_field_name("argument")) {
                    self.walk(receiver);
                }
                if let Some(al) = node.child_by_field_name("arguments") {
                    self.walk(al);
                }
            }
            "identifier" => {
                let id = node_text(node, self.src).trim();
                if is_c_ident(id) {
                    self.referenced_idents.insert(id.to_string());
                }
            }
            _ => {
                let mut c = node.walk();
                for ch in node.children(&mut c) {
                    self.walk(ch);
                }
            }
        }
    }

    fn handle_local_declaration(&mut self, decl: Node) {
        let raw = node_text(decl, self.src);
        let is_static = raw
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|t| t == "static");
        let Some(base_type) = extract_decl_base_type(decl, self.src) else {
            return;
        };

        let mut c = decl.walk();
        for ch in decl.children(&mut c) {
            if matches!(
                ch.kind(),
                "init_declarator" | "pointer_declarator" | "array_declarator" | "identifier"
            ) {
                let Some(vname) = extract_declarator_ident(ch, self.src) else {
                    continue;
                };
                if is_c_keyword(&vname) {
                    continue;
                }
                let is_ptr =
                    ch.kind() == "pointer_declarator" || contains_kind(ch, "pointer_declarator");
                let dims = extract_array_dims(ch, self.src);
                self.local_var_types
                    .entry(vname.clone())
                    .or_insert_with(|| base_type.clone());

                if self.is_cpp { self.instance_facts.store(ch, Some(&vname), self.src); }
                if !is_static && self.seen_locals.insert(vname.clone()) {
                    self.local_decls.push(AstLocalDecl {
                        name: vname,
                        type_str: if is_ptr {
                            format!("{} *", base_type)
                        } else if !dims.is_empty() {
                            format!("{}[{}]", base_type, dims.join("]["))
                        } else {
                            base_type.clone()
                        },
                        base_type: base_type.clone(),
                        is_ptr,
                        is_static,
                        array_dims: dims,
                    });
                }

                // Check for inline struct init `.cb = func` on local variables
                if ch.kind() == "init_declarator" {
                    if let Some(val_node) = ch.child_by_field_name("value") {
                        let mut bindings = Vec::new();
                        extract_init_bindings(val_node, self.src, &mut bindings);
                        for b in bindings {
                            let lhs_slots = vec![
                                SlotKey::StructField(base_type.clone(), b.field.clone()),
                                SlotKey::FieldOnly(b.field.clone()),
                            ];
                            let rhs_param_index = self.param_name_to_idx.get(&b.target_fn).copied();
                            self.slot_writes.push(AstSlotWrite {
                                lhs_slots,
                                lhs_field: Some(b.field),
                                rhs_ident: b.target_fn,
                                rhs_param_index,
                                line: b.line,
                                expr: compact_expr(node_text(ch, self.src)),
                                conditions: self.conditions.clone(),
                            });
                        }
                    }
                }
            }
        }
    }

    fn handle_assignment(&mut self, assign: Node) {
        let Some(lhs) = assign.child_by_field_name("left") else {
            return;
        };
        let Some(rhs) = assign.child_by_field_name("right") else {
            return;
        };
        let line = assign.start_position().row + 1;
        let expr = compact_expr(node_text(assign, self.src));

        if self.is_cpp { self.instance_facts.store(assign, None, self.src); }
        // Track global writes
        if let Some(lhs_id) = extract_lhs_root_ident(lhs, self.src) {
            self.written_idents.insert(lhs_id);
        }

        // Track hardware/config assignment for meaningful brief
        if (lhs.kind() == "field_expression" || contains_kind(lhs, "field_expression"))
            && self.config_assignments.len() < 8
        {
            let rhs_t = compact_expr(node_text(rhs, self.src));
            if !rhs_t.contains('(') && rhs_t.len() <= 40 {
                self.config_assignments
                    .push(format!("{}={}", compact_expr(node_text(lhs, self.src)), rhs_t));
            }
        }

        let lhs_slots = self.extract_slot_keys_from_expr(lhs);
        if lhs_slots.is_empty() {
            return;
        }
        let lhs_field = lhs
            .child_by_field_name("field")
            .map(|f| node_text(f, self.src).trim().to_string());

        if let Some(rhs_ident) = extract_fn_ident_from_expr(rhs, self.src) {
            let rhs_param_index = self.param_name_to_idx.get(&rhs_ident).copied();
            if rhs_param_index.is_some() || !self.local_var_types.contains_key(&rhs_ident) {
                self.slot_writes.push(AstSlotWrite {
                    lhs_slots,
                    lhs_field,
                    rhs_ident,
                    rhs_param_index,
                    line,
                    expr,
                    conditions: self.conditions.clone(),
                });
                return;
            }
        }

        let rhs_slots = self.extract_slot_keys_from_expr(rhs);
        if !rhs_slots.is_empty() {
            self.slot_copies.push(AstSlotCopy {
                dst_slots: lhs_slots,
                src_slots: rhs_slots,
                line,
                expr,
            });
        }
    }

    // Follow only wrappers that preserve the value (including arms, not the test, of ?:).
    fn result_binding(&self, mut expr: Node) -> Option<String> {
        loop {
            let parent = expr.parent()?;
            match parent.kind() {
                "parenthesized_expression" | "cast_expression" => {}
                "conditional_expression" if parent.child_by_field_name("condition") != Some(expr) => {}
                "init_declarator" if parent.child_by_field_name("value") == Some(expr) =>
                    return extract_declarator_ident(parent, self.src),
                "assignment_expression" if parent.child_by_field_name("right") == Some(expr)
                    && parent.child_by_field_name("operator").is_some_and(|op| node_text(op, self.src) == "=") =>
                    return Some(compact_expr(node_text(parent.child_by_field_name("left")?, self.src))),
                _ => return None,
            }
            expr = parent;
        }
    }

    fn handle_call(&mut self, call: Node) {
        let Some(fn_node) = call.child_by_field_name("function") else {
            return;
        };
        let line = call.start_position().row + 1;
        let col = utf16_column(self.src, call.start_byte(), call.start_position().column);
        let range = crate::types::CallRange {
            line,
            column: col,
            end_line: call.end_position().row + 1,
            end_column: utf16_column(self.src, call.end_byte(), call.end_position().column),
        };
        if self.is_cpp { self.instance_facts.call(call, range, self.src); }
        let expr = compact_expr(node_text(call, self.src));

        let mut args = Vec::new();
        if let Some(al) = call.child_by_field_name("arguments") {
            let mut ac = al.walk();
            let mut idx = 0usize;
            for ch in al.children(&mut ac) {
                if !matches!(ch.kind(), "(" | ")" | "," | "comment") {
                    let raw_text = compact_expr(node_text(ch, self.src));
                    let ident = extract_fn_ident_from_expr(ch, self.src);
                    let address_of_ident = extract_address_of_ident(ch, self.src);
                    args.push(AstCallArg {
                        index: idx,
                        raw_text,
                        ident,
                        address_of_ident,
                    });
                    idx += 1;
                }
            }
        }

        match fn_node.kind() {
            "identifier" => {
                let callee = node_text(fn_node, self.src).trim().to_string();
                if callee == "alloca" || callee == "__builtin_alloca" {
                    self.has_vla_or_alloca = true;
                }
                if is_heap_api(&callee) && !self.heap_apis.contains(&callee) {
                    self.heap_apis.push(callee.clone());
                }
                if let Some(p_idx) = self.param_name_to_idx.get(&callee).copied() {
                    self.indirect_calls.push(AstIndirectCall {
                        range,
                        args: args.clone(),
                        receiver: callee,
                        receiver_type: None,
                        field: None,
                        callee_param_index: Some(p_idx),
                        slot_keys: Vec::new(),
                        line,
                        col,
                        expr,
                        conditions: self.conditions.clone(),
                    });
                    return;
                }

                // Parameter forwarding check: calling foo(..., cb_param, ...)
                for arg in &args {
                    if let Some(ref ident) = arg.ident {
                        if let Some(&p_idx) = self.param_name_to_idx.get(ident) {
                            self.param_forwards.push(AstParamForward {
                                param_index: p_idx,
                                callee: callee.clone(),
                                callee_arg_index: arg.index,
                                line,
                                expr: expr.clone(),
                            });
                        }
                    }
                }

                // Keep both direct call (if it's a normal function) AND check if variable is actually a global fp
                if self.file_var_types.contains_key(&callee)
                    && !self.local_var_types.contains_key(&callee)
                {
                    let slot_keys = vec![SlotKey::GlobalVar(callee.clone())];
                    self.indirect_calls.push(AstIndirectCall {
                        range,
                        args: args.clone(),
                        receiver: callee.clone(),
                        receiver_type: None,
                        field: None,
                        callee_param_index: None,
                        slot_keys,
                        line,
                        col,
                        expr: expr.clone(),
                        conditions: self.conditions.clone(),
                    });
                }

                if !is_c_keyword(&callee) {
                    self.direct_calls.push(AstDirectCall {
                        result: self.result_binding(call),
                        range,
                        callee,
                        qualifier: None,
                        line,
                        col,
                        expr,
                        args,
                        conditions: self.conditions.clone(),
                    });
                }
            }
            "qualified_identifier" | "scoped_identifier" => {
                let raw_q = node_text(fn_node, self.src).trim();
                let parts: Vec<&str> = raw_q.split("::").collect();
                let callee = parts.last().copied().unwrap_or(raw_q).trim().to_string();
                let qualifier = if parts.len() >= 2 {
                    Some(parts[..parts.len() - 1].join("::"))
                } else {
                    None
                };
                self.direct_calls.push(AstDirectCall {
                        result: self.result_binding(call),
                    range,
                    callee,
                    qualifier,
                    line,
                    col,
                    expr,
                    args,
                    conditions: self.conditions.clone(),
                });
            }
            "field_expression" => {
                let field_name = fn_node
                    .child_by_field_name("field")
                    .map(|f| node_text(f, self.src).trim().to_string());
                let recv_node = fn_node.child_by_field_name("argument");
                let receiver = recv_node
                    .and_then(|r| extract_lhs_root_ident(r, self.src))
                    .unwrap_or_else(|| "obj".to_string());
                let receiver_type = self.resolve_var_type(&receiver);
                let slot_keys = self.extract_slot_keys_from_expr(fn_node);

                // Also emit direct call candidate for C++ `obj->method()` / `this->method()`
                if let Some(ref fld) = field_name {
                    self.direct_calls.push(AstDirectCall {
                        result: self.result_binding(call),
                        range,
                        callee: fld.clone(),
                        qualifier: receiver_type.clone(),
                        line,
                        col,
                        expr: expr.clone(),
                        args: args.clone(),
                        conditions: self.conditions.clone(),
                    });
                }

                self.indirect_calls.push(AstIndirectCall {
                    range,
                    args: args.clone(),
                    receiver,
                    receiver_type,
                    field: field_name,
                    callee_param_index: None,
                    slot_keys,
                    line,
                    col,
                    expr,
                    conditions: self.conditions.clone(),
                });
            }
            "subscript_expression" => {
                let slot_keys = self.extract_slot_keys_from_expr(fn_node);
                let recv =
                    extract_lhs_root_ident(fn_node, self.src).unwrap_or_else(|| "arr".to_string());
                self.indirect_calls.push(AstIndirectCall {
                    range,
                    args: args.clone(),
                    receiver: recv,
                    receiver_type: None,
                    field: None,
                    callee_param_index: None,
                    slot_keys,
                    line,
                    col,
                    expr,
                    conditions: self.conditions.clone(),
                });
            }
            _ => {
                // Keep explicit dereferences and complex expressions even without a candidate.
                let mut inner = fn_node;
                while matches!(
                    inner.kind(),
                    "parenthesized_expression" | "pointer_expression"
                ) {
                    let Some(child) = inner.named_child(0) else {
                        break;
                    };
                    inner = child;
                }
                let receiver = extract_lhs_root_ident(inner, self.src)
                    .unwrap_or_else(|| compact_expr(node_text(fn_node, self.src)));
                self.indirect_calls.push(AstIndirectCall {
                    range,
                    args,
                    receiver_type: self.resolve_var_type(&receiver),
                    callee_param_index: if inner.kind() == "identifier" {
                        self.param_name_to_idx.get(&receiver).copied()
                    } else {
                        None
                    },
                    receiver,
                    field: inner
                        .child_by_field_name("field")
                        .map(|n| node_text(n, self.src).to_owned()),
                    slot_keys: self.extract_slot_keys_from_expr(inner),
                    line,
                    col,
                    expr,
                    conditions: self.conditions.clone(),
                });
            }
        }
    }

    fn extract_slot_keys_from_expr(&self, expr: Node) -> Vec<SlotKey> {
        let mut keys = Vec::new();
        match expr.kind() {
            "identifier" => {
                let v = node_text(expr, self.src).trim();
                if is_c_ident(v) && !is_c_keyword(v) {
                    keys.push(SlotKey::GlobalVar(v.to_string()));
                }
            }
            "subscript_expression" => {
                if let Some(arr) = expr.child_by_field_name("argument") {
                    if let Some(id) = extract_lhs_root_ident(arr, self.src) {
                        keys.push(SlotKey::GlobalVar(id));
                    }
                }
            }
            "field_expression" => {
                let field = expr
                    .child_by_field_name("field")
                    .map(|f| node_text(f, self.src).trim().to_string())
                    .unwrap_or_default();
                if !field.is_empty() {
                    if let Some(arg) = expr.child_by_field_name("argument") {
                        if let Some(cast_ty) = extract_cast_type_name(arg, self.src) {
                            keys.push(SlotKey::StructField(cast_ty, field.clone()));
                        }
                        let is_subscript = arg.kind() == "subscript_expression";
                        if let Some(base_var) = extract_lhs_root_ident(arg, self.src) {
                            if let Some(ty) = self.resolve_var_type(&base_var) {
                                keys.push(SlotKey::StructField(ty, field.clone()));
                            }
                            keys.push(SlotKey::VarField(base_var.clone(), field.clone()));
                            if is_subscript {
                                keys.push(SlotKey::GlobalVar(base_var));
                            }
                        }
                    }
                    keys.push(SlotKey::FieldOnly(field));
                }
            }
            _ => {}
        }
        keys
    }
}

fn extract_cast_type_name(mut node: Node, src: &[u8]) -> Option<String> {
    while node.kind() == "parenthesized_expression" {
        let mut c = node.walk();
        let inner = node
            .named_children(&mut c)
            .find(|ch| ch.kind() != "comment")?;
        node = inner;
    }
    if node.kind() != "cast_expression" {
        return None;
    }
    let td = node.child_by_field_name("type")?;
    let raw = node_text(td, src);
    let no_star = raw.replace('*', " ");
    let cleaned = no_star
        .split_whitespace()
        .filter(|tok| !matches!(*tok, "const" | "volatile" | "struct" | "union" | "enum" | "restrict"))
        .last()?
        .trim();
    if is_c_ident(cleaned) && !is_c_keyword(cleaned) {
        Some(cleaned.to_string())
    } else {
        None
    }
}

fn extract_lhs_root_ident(node: Node, src: &[u8]) -> Option<String> {
    match node.kind() {
        "identifier" | "field_identifier" => {
            let t = node_text(node, src).trim();
            if is_c_ident(t) { Some(t.to_string()) } else { None }
        }
        "subscript_expression" | "field_expression" => {
            if let Some(f) = node.child_by_field_name("field") {
                if node.kind() == "field_expression" {
                    // For `a->b.c`, prefer the root `a` if identifier, or `b`
                    if let Some(arg) = node.child_by_field_name("argument") {
                        if let Some(r) = extract_lhs_root_ident(arg, src) {
                            return Some(r);
                        }
                    }
                    return Some(node_text(f, src).trim().to_string());
                }
            }
            node.child_by_field_name("argument")
                .and_then(|a| extract_lhs_root_ident(a, src))
        }
        "pointer_expression" | "parenthesized_expression" => {
            let mut c = node.walk();
            for ch in node.children(&mut c) {
                if let Some(id) = extract_lhs_root_ident(ch, src) {
                    return Some(id);
                }
            }
            None
        }
        _ => None,
    }
}

fn extract_fn_ident_from_expr(node: Node, src: &[u8]) -> Option<String> {
    match node.kind() {
        "identifier" => {
            let t = node_text(node, src).trim();
            if is_c_ident(t) && !is_c_keyword(t) && t != "NULL" && t != "nullptr" {
                Some(t.to_string())
            } else {
                None
            }
        }
        "pointer_expression" | "parenthesized_expression" | "cast_expression" => {
            let val = node.child_by_field_name("value").or_else(|| {
                let mut c = node.walk();
                let found = node
                    .children(&mut c)
                    .find(|ch| !matches!(ch.kind(), "&" | "*" | "(" | ")" | "type_descriptor"));
                found
            });
            val.and_then(|v| extract_fn_ident_from_expr(v, src))
        }
        _ => None,
    }
}

fn extract_address_of_ident(node: Node, src: &[u8]) -> Option<String> {
    if node.kind() == "pointer_expression" {
        let txt = node_text(node, src).trim();
        if let Some(rest) = txt.strip_prefix('&') {
            let clean = rest.trim();
            if is_c_ident(clean) {
                return Some(clean.to_string());
            }
        }
    }
    None
}

/// Real recursive `sizeof` estimator driven by AST-parsed `struct` / `union` / `typedef` & `#define` constants.
/// Never relies on hardcoded vendor struct size tables!
pub fn sizeof_c_type(
    type_name: &str,
    is_ptr: bool,
    arch_bits: u8,
    types: &HashMap<String, TypeDefSummary>,
    visited: &mut HashSet<String>,
) -> u32 {
    let ptr_sz = if arch_bits <= 16 {
        2
    } else if arch_bits == 32 {
        4
    } else {
        8
    };
    if is_ptr {
        return ptr_sz;
    }

    let cleaned = clean_type_name(type_name);
    if let Some(prim) = primitive_size(&cleaned, ptr_sz) {
        return prim;
    }

    if !visited.insert(cleaned.clone()) {
        return ptr_sz;
    }

    let sz = if let Some(td) = types.get(&cleaned) {
        match &td.kind {
            TypeKind::Enum => 4,
            TypeKind::TypedefAlias(target) => {
                sizeof_c_type(target, td.is_ptr_alias, arch_bits, types, visited)
            }
            TypeKind::Union => {
                let mut max_f = 4u32;
                for f in &td.fields {
                    let fsz = sizeof_c_type(&f.base_type, f.is_ptr || f.is_fn_ptr, arch_bits, types, visited);
                    max_f = max_f.max(fsz);
                }
                max_f
            }
            TypeKind::Struct | TypeKind::Class => {
                if td.fields.is_empty() {
                    ptr_sz * 4
                } else {
                    let mut total = 0u32;
                    for f in &td.fields {
                        let elem = sizeof_c_type(&f.base_type, f.is_ptr || f.is_fn_ptr, arch_bits, types, visited);
                        let align = elem.min(ptr_sz).max(1);
                        if total % align != 0 {
                            total += align - (total % align);
                        }
                        let count: u32 = f
                            .array_dims
                            .iter()
                            .map(|d| d.trim().parse::<u32>().unwrap_or(1).max(1))
                            .product::<u32>()
                            .max(1);
                        total = total.saturating_add(elem.saturating_mul(count));
                    }
                    if total % ptr_sz != 0 {
                        total += ptr_sz - (total % ptr_sz);
                    }
                    total.max(4)
                }
            }
        }
    } else {
        ptr_sz
    };

    visited.remove(&cleaned);
    sz
}

fn primitive_size(t: &str, ptr_sz: u32) -> Option<u32> {
    match t {
        "uint8_t" | "int8_t" | "char" | "unsigned char" | "signed char" | "bool" | "_Bool" | "u8" | "s8" => Some(1),
        "uint16_t" | "int16_t" | "short" | "unsigned short" | "u16" | "s16" | "__le16" | "__be16" => Some(2),
        "uint32_t" | "int32_t" | "int" | "unsigned int" | "unsigned" | "float" | "u32" | "s32" | "__le32" | "__be32" => Some(4),
        "uint64_t" | "int64_t" | "long long" | "unsigned long long" | "double" | "u64" | "s64" | "__le64" | "__be64" => Some(8),
        "long" | "unsigned long" | "size_t" | "ssize_t" | "uintptr_t" | "intptr_t" | "ptrdiff_t" => Some(ptr_sz),
        _ => None,
    }
}

fn compact_expr(s: &str) -> String {
    let joined = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() > 140 {
        let prefix: String = joined.chars().take(137).collect();
        format!("{}...", prefix)
    } else {
        joined
    }
}

fn is_c_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_c_keyword(w: &str) -> bool {
    matches!(
        w,
        "if" | "else"
            | "for"
            | "while"
            | "switch"
            | "case"
            | "default"
            | "return"
            | "sizeof"
            | "typeof"
            | "alignof"
            | "defined"
            | "do"
            | "goto"
            | "break"
            | "continue"
            | "struct"
            | "union"
            | "enum"
            | "class"
            | "namespace"
            | "typedef"
            | "static"
            | "inline"
            | "const"
            | "volatile"
            | "extern"
            | "void"
            | "int"
            | "char"
            | "short"
            | "long"
            | "float"
            | "double"
            | "bool"
            | "new"
            | "delete"
            | "this"
            | "true"
            | "false"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn test_real_struct_sizeof_and_gbk_parsing() {
        let code = r#"
#define PKT_LEN (256 * 2)
typedef struct {
    uint32_t header;
    uint8_t payload[128];
} pkt_t;

void helper_fn(void) {}

int process_pkt(void) {
    pkt_t pkt;
    uint8_t extra[PKT_LEN];
    helper_fn();
    return sizeof(pkt) + extra[0];
}
"#;
        let summary = parse_file_summary(
            "src/test.c",
            Path::new("/tmp/test.c"),
            code,
            0,
            code.len() as u64,
            [0u8; 32],
            &HashMap::new(),
            false,
            &HashMap::new(),
            &HashMap::new(),
        );
        let mut type_map = HashMap::new();
        for td in &summary.type_defs {
            type_map.insert(td.name.clone(), td.clone());
        }
        let mut visited = HashSet::new();
        // pkt_t = 4 (uint32_t) + 128 (uint8_t[128]) = 132 bytes
        let sz = sizeof_c_type("pkt_t", false, 32, &type_map, &mut visited);
        assert_eq!(sz, 132);
        assert_eq!(summary.const_macros.get("PKT_LEN"), Some(&512));
        assert_eq!(summary.functions.len(), 2);
        assert_eq!(summary.functions[1].local_decls.len(), 2);
    }

    #[test]
    fn test_cpp_class_virtual_and_override_parsing() {
        let code = r#"
class BaseTransport {
public:
    virtual void send(int len) {
        flush();
    }
    void flush() {}
};

class UartTransport : public BaseTransport {
public:
    void send(int len) override {
        write_reg(len);
    }
    void write_reg(int v) {}
};
"#;
        let summary = parse_file_summary(
            "src/transport.cpp",
            Path::new("/tmp/transport.cpp"),
            code,
            0,
            code.len() as u64,
            [0u8; 32],
            &HashMap::new(),
            false,
            &HashMap::new(),
            &HashMap::new(),
        );
        assert!(summary.is_cpp);
        let base_send = summary
            .functions
            .iter()
            .find(|f| f.qualified_name == "BaseTransport::send")
            .expect("BaseTransport::send parsed");
        assert!(base_send.is_virtual);
        let uart_send = summary
            .functions
            .iter()
            .find(|f| f.qualified_name == "UartTransport::send")
            .expect("UartTransport::send parsed");
        assert!(uart_send.is_override);
    }
}
