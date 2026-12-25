use crate::project_db::{normalize_slash, read_text_auto};
use crate::symbol_graph::SymbolGraph;
use crate::types::{
    CallChainContextDto, EdgeKind, EntryPathDto, ExecDomainKind, FileSymbolSummary,
    SharedGlobalRiskDto,
};
use regex::Regex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::OnceLock;
use walkdir::WalkDir;

#[derive(Debug, Clone)]
pub(crate) struct RootEntryInfo {
    pub id: String,
    pub name: String,
    pub domain: ExecDomainKind,
    pub tag: String,
    pub priority: u8,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct GlobalAccessSummary {
    pub isr_readers: Vec<String>,
    pub isr_writers: Vec<String>,
    pub task_readers: Vec<String>,
    pub task_writers: Vec<String>,
    pub is_race_risk: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ExecContextIndex {
    pub(crate) roots: HashMap<String, RootEntryInfo>,
    pub(crate) isr_reachable: HashMap<String, Vec<String>>,
    pub(crate) task_reachable: HashMap<String, Vec<String>>,
    pub(crate) global_access: HashMap<String, GlobalAccessSummary>,
    pub(crate) table_regs_by_symbol: HashMap<String, Vec<String>>,
    pub(crate) vector_table_isrs: HashMap<String, (String, usize)>,
}

/// Scan workspace startup assembly / vector table files (`startup*.s`, `*vector*.s`)
/// for Cortex-M / ARM / RISC-V interrupt vector entries (`DCD Foo_IRQHandler` / `.word Foo_Handler`).
pub(crate) fn scan_startup_vector_handlers(root_dir: &Path) -> HashMap<String, (String, usize)> {
    static RE_ASM_VEC: OnceLock<Regex> = OnceLock::new();
    let re_asm = RE_ASM_VEC.get_or_init(|| {
        Regex::new(r"(?i)^\s*(?:DCD|\.word|\.long)\s+([A-Za-z_][A-Za-z0-9_]*)\b").unwrap()
    });

    let mut out: HashMap<String, (String, usize)> = HashMap::new();
    let mut visited_files = 0usize;

    for entry in WalkDir::new(root_dir)
        .max_depth(5)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 0 || !e.file_type().is_dir() {
                return true;
            }
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            !matches!(
                name.as_str(),
                ".git" | "node_modules" | "target" | "build" | "out" | "dist" | ".vscode"
            )
        })
        .flatten()
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let fname = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let is_asm = fname.ends_with(".s") || fname.ends_with(".asm");
        if !is_asm {
            continue;
        }
        if !(fname.contains("startup") || fname.contains("vector") || fname.contains("irq")) {
            continue;
        }
        visited_files += 1;
        if visited_files > 24 {
            break;
        }
        let Some(txt) = read_text_auto(entry.path()) else {
            continue;
        };
        let rel = entry
            .path()
            .strip_prefix(root_dir)
            .map(normalize_slash)
            .unwrap_or_else(|_| normalize_slash(entry.path()));

        for (idx, raw_line) in txt.lines().enumerate() {
            let line = raw_line.split(';').next().unwrap_or(raw_line);
            let line = line.split("//").next().unwrap_or(line);
            if let Some(caps) = re_asm.captures(line) {
                let sym = caps[1].trim();
                if matches!(
                    sym,
                    "__initial_sp"
                        | "_estack"
                        | "Default_Handler"
                        | "Reset_Handler"
                        | "0"
                        | "__Vectors"
                        | "g_pfnVectors"
                ) {
                    continue;
                }
                out.entry(sym.to_string())
                    .or_insert_with(|| (rel.clone(), idx + 1));
            }
        }
    }

    out
}

impl ExecContextIndex {
    pub(crate) fn build(
        graph: &SymbolGraph,
        summaries: &HashMap<String, FileSymbolSummary>,
        vector_table_isrs: HashMap<String, (String, usize)>,
    ) -> Self {
        let mut roots: HashMap<String, RootEntryInfo> = HashMap::new();
        let mut table_regs_by_symbol: HashMap<String, Vec<String>> = HashMap::new();

        let mut register_root = |info: RootEntryInfo| {
            let replace = roots
                .get(&info.id)
                .map(|old| info.priority < old.priority)
                .unwrap_or(true);
            if replace {
                roots.insert(info.id.clone(), info);
            }
        };

        // 1. main / Reset_Handler
        for (sid, node) in &graph.nodes {
            if node.is_external {
                continue;
            }
            if node.name == "main" || node.name == "Reset_Handler" {
                register_root(RootEntryInfo {
                    id: sid.clone(),
                    name: node.name.clone(),
                    domain: ExecDomainKind::Main,
                    tag: if node.name == "Reset_Handler" {
                        "Reset 入口".to_string()
                    } else {
                        "Main 入口".to_string()
                    },
                    priority: 2,
                });
            }
        }

        // 2. ISRs (from naming, request_irq, or startup vector tables)
        for (sid, node) in &graph.nodes {
            if node.is_isr && !node.is_external {
                let tag = if let Some((vfile, vline)) = vector_table_isrs.get(&node.name) {
                    let short = Path::new(vfile)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(vfile);
                    format!("ISR · {}:{}", short, vline)
                } else {
                    "ISR 中断".to_string()
                };
                register_root(RootEntryInfo {
                    id: sid.clone(),
                    name: node.name.clone(),
                    domain: ExecDomainKind::Isr,
                    tag,
                    priority: 0,
                });
            }
        }

        // 3. RTOS Tasks
        for (sid, stk) in &graph.rtos_task_stacks {
            if let Some(node) = graph.nodes.get(sid) {
                register_root(RootEntryInfo {
                    id: sid.clone(),
                    name: node.name.clone(),
                    domain: ExecDomainKind::RtosTask,
                    tag: format!("RTOS Task · {}B", stk),
                    priority: 1,
                });
            }
        }
        // Also detect RTOS task targets from async task-creation edges even when stack size was symbolic
        for edge in graph.edges.values() {
            if edge.kind == EdgeKind::AsyncCallback
                && edge
                    .label
                    .as_deref()
                    .is_some_and(|l| l.starts_with("启动线程/任务"))
            {
                if let Some(node) = graph.nodes.get(&edge.target) {
                    if !node.is_external {
                        let tag = edge
                            .label
                            .as_deref()
                            .and_then(|l| l.split('[').nth(1))
                            .map(|s| s.trim_end_matches(']').to_string())
                            .unwrap_or_else(|| "RTOS Task".to_string());
                        register_root(RootEntryInfo {
                            id: node.id.clone(),
                            name: node.name.clone(),
                            domain: ExecDomainKind::RtosTask,
                            tag,
                            priority: 1,
                        });
                    }
                }
            }
        }

        // 4. Linker section initcalls & commands
        for (sid, fm) in &graph.func_meta {
            if let Some(ref ic) = fm.initcall_kind {
                register_root(RootEntryInfo {
                    id: sid.clone(),
                    name: fm.name.clone(),
                    domain: ExecDomainKind::Initcall,
                    tag: ic.clone(),
                    priority: 3,
                });
            }
        }

        // 5. Global struct ops & table-driven registrations
        for sum in summaries.values() {
            for g in &sum.globals {
                for b in &g.struct_init_bindings {
                    if let Some(sid) = graph.find_symbol_near(&sum.rel_file, &b.target_fn) {
                        let reg = format!("{}.{} @ {}:{}", g.name, b.field, sum.rel_file, b.line);
                        let list = table_regs_by_symbol.entry(sid.clone()).or_default();
                        if !list.contains(&reg) && list.len() < 8 {
                            list.push(reg);
                        }
                        if let Some(node) = graph.nodes.get(&sid) {
                            register_root(RootEntryInfo {
                                id: sid,
                                name: node.name.clone(),
                                domain: ExecDomainKind::DriverOps,
                                tag: format!("{}.{}", g.name, b.field),
                                priority: 5,
                            });
                        }
                    }
                }
                for tb in &g.table_bindings {
                    if let Some(sid) = graph.find_symbol_near(&sum.rel_file, &tb.target_fn) {
                        let slot = match (&tb.key_expr, &tb.field) {
                            (Some(k), Some(f)) => format!("{}[{}].{}", g.name, k, f),
                            (Some(k), None) => format!("{}[{}]", g.name, k),
                            (None, Some(f)) => format!("{}.{}", g.name, f),
                            (None, None) => format!("{}[]", g.name),
                        };
                        let reg = format!("{} @ {}:{}", slot, sum.rel_file, tb.line);
                        let list = table_regs_by_symbol.entry(sid.clone()).or_default();
                        if !list.contains(&reg) && list.len() < 8 {
                            list.push(reg);
                        }
                        if let Some(node) = graph.nodes.get(&sid) {
                            register_root(RootEntryInfo {
                                id: sid,
                                name: node.name.clone(),
                                domain: ExecDomainKind::TableReg,
                                tag: slot,
                                priority: 4,
                            });
                        }
                    }
                }
            }
        }

        // 6. Forward synchronous propagation from ISR roots vs Task/Main roots
        // Stopping at AsyncCallback edges keeps ISR-sync execution cleanly separated from Task execution!
        let mut isr_reachable: HashMap<String, Vec<String>> = HashMap::new();
        let mut task_reachable: HashMap<String, Vec<String>> = HashMap::new();

        let propagate = |start_id: &str,
                         root_name: &str,
                         target_map: &mut HashMap<String, Vec<String>>| {
            let mut visited: HashSet<String> = HashSet::from([start_id.to_string()]);
            let mut q: VecDeque<String> = VecDeque::from([start_id.to_string()]);
            while let Some(curr) = q.pop_front() {
                let list = target_map.entry(curr.clone()).or_default();
                if list.len() < 4 && !list.iter().any(|n| n == root_name) {
                    list.push(root_name.to_string());
                }
                if visited.len() >= 1024 {
                    break;
                }
                if let Some(out_eids) = graph.outgoing.get(&curr) {
                    for eid in out_eids {
                        let Some(edge) = graph.edges.get(eid) else {
                            continue;
                        };
                        if edge.kind == EdgeKind::AsyncCallback {
                            continue;
                        }
                        if visited.insert(edge.target.clone()) {
                            q.push_back(edge.target.clone());
                        }
                    }
                }
            }
        };

        let mut sorted_roots: Vec<&RootEntryInfo> = roots.values().collect();
        sorted_roots.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.name.cmp(&b.name)));

        for r in &sorted_roots {
            if r.domain == ExecDomainKind::Isr {
                propagate(&r.id, &r.name, &mut isr_reachable);
            } else {
                propagate(&r.id, &r.name, &mut task_reachable);
            }
        }

        // 7. Compute ISR <-> Task shared global variable race risks
        let mut global_access: HashMap<String, GlobalAccessSummary> = HashMap::new();
        let mut sorted_sids: Vec<&String> = graph.func_meta.keys().collect();
        sorted_sids.sort();

        for sid in sorted_sids {
            let fm = &graph.func_meta[sid];
            let in_isr = isr_reachable.contains_key(sid);
            let in_task = task_reachable.contains_key(sid);
            if !in_isr && !in_task {
                continue;
            }
            let push_unique = |vec: &mut Vec<String>, name: &str| {
                if vec.len() < 8 && !vec.iter().any(|v| v == name) {
                    vec.push(name.to_string());
                }
            };
            for g in &fm.reads_globals {
                let entry = global_access.entry(g.clone()).or_default();
                if in_isr {
                    push_unique(&mut entry.isr_readers, &fm.name);
                }
                if in_task {
                    push_unique(&mut entry.task_readers, &fm.name);
                }
            }
            for g in &fm.writes_globals {
                let entry = global_access.entry(g.clone()).or_default();
                if in_isr {
                    push_unique(&mut entry.isr_writers, &fm.name);
                }
                if in_task {
                    push_unique(&mut entry.task_writers, &fm.name);
                }
            }
        }

        for acc in global_access.values_mut() {
            let touched_isr = !acc.isr_readers.is_empty() || !acc.isr_writers.is_empty();
            let touched_task = !acc.task_readers.is_empty() || !acc.task_writers.is_empty();
            let has_write = !acc.isr_writers.is_empty() || !acc.task_writers.is_empty();
            acc.is_race_risk = touched_isr && touched_task && has_write;
        }

        Self {
            roots,
            isr_reachable,
            task_reachable,
            global_access,
            table_regs_by_symbol,
            vector_table_isrs,
        }
    }

    pub(crate) fn apply_node_flags(&self, graph: &mut SymbolGraph) {
        let race_vars: HashSet<&str> = self
            .global_access
            .iter()
            .filter(|(_, acc)| acc.is_race_risk)
            .map(|(k, _)| k.as_str())
            .collect();

        for (sid, node) in &mut graph.nodes {
            node.is_isr_reachable = self.isr_reachable.contains_key(sid);
            node.has_race_risk = node
                .reads_globals
                .iter()
                .chain(node.writes_globals.iter())
                .any(|g| race_vars.contains(g.as_str()));
        }
    }

    pub(crate) fn build_context(&self, graph: &SymbolGraph, center_id: &str) -> CallChainContextDto {
        let isr_entries = self
            .isr_reachable
            .get(center_id)
            .cloned()
            .unwrap_or_default();
        let task_entries = self
            .task_reachable
            .get(center_id)
            .cloned()
            .unwrap_or_default();
        let mut table_registrations = self
            .table_regs_by_symbol
            .get(center_id)
            .cloned()
            .unwrap_or_default();

        if let Some(node) = graph.nodes.get(center_id) {
            if let Some((vfile, vline)) = self.vector_table_isrs.get(&node.name) {
                let reg = format!("VectorTable {} @ {}:{}", node.name, vfile, vline);
                if !table_registrations.contains(&reg) {
                    table_registrations.insert(0, reg);
                }
            }
        }

        // Reverse BFS from center_id to find shortest entry paths (up to 6 distinct roots)
        let entry_paths = self.find_entry_paths(graph, center_id, 6, 10);
        let max_sync_stack_bytes = entry_paths
            .iter()
            .map(|p| p.sync_stack_bytes)
            .max()
            .unwrap_or_else(|| {
                graph
                    .nodes
                    .get(center_id)
                    .map(|n| n.stack_bytes + n.frame_overhead_bytes)
                    .unwrap_or(0)
            });

        // Shared globals accessed by center_id
        let mut shared_globals: Vec<SharedGlobalRiskDto> = Vec::new();
        let mut race_global_names: Vec<String> = Vec::new();
        if let Some(center) = graph.nodes.get(center_id) {
            let reads: HashSet<&str> = center.reads_globals.iter().map(|s| s.as_str()).collect();
            let writes: HashSet<&str> = center.writes_globals.iter().map(|s| s.as_str()).collect();
            let mut all_vars: Vec<&str> = reads.union(&writes).copied().collect();
            all_vars.sort();

            for var_name in all_vars {
                let acc = self.global_access.get(var_name);
                let is_race = acc.map(|a| a.is_race_risk).unwrap_or(false);
                if is_race {
                    race_global_names.push(var_name.to_string());
                }
                let mut isr_accessors = Vec::new();
                let mut task_accessors = Vec::new();
                if let Some(a) = acc {
                    for w in &a.isr_writers {
                        isr_accessors.push(format!("{}(W)", w));
                    }
                    for r in &a.isr_readers {
                        if !a.isr_writers.contains(r) {
                            isr_accessors.push(format!("{}(R)", r));
                        }
                    }
                    for w in &a.task_writers {
                        task_accessors.push(format!("{}(W)", w));
                    }
                    for r in &a.task_readers {
                        if !a.task_writers.contains(r) {
                            task_accessors.push(format!("{}(R)", r));
                        }
                    }
                }
                let gmeta = graph.globals_by_name.get(var_name);
                let center_access = match (reads.contains(var_name), writes.contains(var_name)) {
                    (true, true) => "READ_WRITE",
                    (false, true) => "WRITE",
                    _ => "READ",
                }
                .to_string();

                shared_globals.push(SharedGlobalRiskDto {
                    name: var_name.to_string(),
                    type_str: gmeta
                        .map(|g| g.type_str.clone())
                        .unwrap_or_else(|| "global".to_string()),
                    file: gmeta.map(|g| g.rel_file.clone()).unwrap_or_default(),
                    line: gmeta.map(|g| g.line).unwrap_or(0),
                    isr_accessors,
                    task_accessors,
                    is_race_risk: is_race,
                    center_access,
                });
            }
            // Sort race risks first
            shared_globals.sort_by(|a, b| {
                b.is_race_risk
                    .cmp(&a.is_race_risk)
                    .then_with(|| a.name.cmp(&b.name))
            });
        }

        CallChainContextDto {
            isr_reachable: !isr_entries.is_empty(),
            task_reachable: !task_entries.is_empty(),
            isr_entries,
            task_entries,
            table_registrations,
            entry_paths,
            shared_globals,
            race_global_names,
            max_sync_stack_bytes,
        }
    }

    fn find_entry_paths(
        &self,
        graph: &SymbolGraph,
        center_id: &str,
        max_paths: usize,
        max_depth: usize,
    ) -> Vec<EntryPathDto> {
        let mut results: Vec<(u8, usize, EntryPathDto)> = Vec::new();
        let mut found_roots: HashSet<String> = HashSet::new();

        // Queue holds (curr_node, rev_nodes [center..curr], rev_edges [e_to_center..e_from_curr])
        let mut q: VecDeque<(String, Vec<String>, Vec<String>)> = VecDeque::from([(
            center_id.to_string(),
            vec![center_id.to_string()],
            Vec::new(),
        )]);
        let mut best_depth: HashMap<String, usize> = HashMap::from([(center_id.to_string(), 0)]);
        let mut budget = 2500usize;

        while let Some((curr, rev_nodes, rev_edges)) = q.pop_front() {
            if let Some(root) = self.roots.get(&curr) {
                if found_roots.insert(curr.clone()) {
                    let mut path_node_ids = rev_nodes.clone();
                    path_node_ids.reverse();
                    let mut path_edge_ids = rev_edges.clone();
                    path_edge_ids.reverse();

                    let path_node_names: Vec<String> = path_node_ids
                        .iter()
                        .map(|id| {
                            graph
                                .nodes
                                .get(id)
                                .map(|n| n.name.clone())
                                .unwrap_or_else(|| id.clone())
                        })
                        .collect();

                    let mut crosses_async = false;
                    let mut last_async_idx: Option<usize> = None;
                    for (i, eid) in path_edge_ids.iter().enumerate() {
                        if graph
                            .edges
                            .get(eid)
                            .is_some_and(|e| e.kind == EdgeKind::AsyncCallback)
                        {
                            crosses_async = true;
                            last_async_idx = Some(i);
                        }
                    }

                    // Sync stack starts after the last async context switch (or at root if purely sync)
                    let sync_start_node_idx = last_async_idx.map(|i| i + 1).unwrap_or(0);
                    let sync_stack_bytes: u32 = path_node_ids[sync_start_node_idx..]
                        .iter()
                        .filter_map(|id| graph.nodes.get(id))
                        .map(|n| n.stack_bytes.saturating_add(n.frame_overhead_bytes))
                        .sum();

                    let node = graph.nodes.get(&curr);
                    let dto = EntryPathDto {
                        entry_id: curr.clone(),
                        entry_name: root.name.clone(),
                        domain: root.domain.clone(),
                        file: node.map(|n| n.file.clone()).unwrap_or_default(),
                        line_start: node.map(|n| n.line_start).unwrap_or(1),
                        tag: root.tag.clone(),
                        crosses_async,
                        path_node_ids,
                        path_node_names,
                        path_edge_ids,
                        sync_stack_bytes,
                    };
                    results.push((root.priority, rev_edges.len(), dto));
                    if results.len() >= max_paths * 2 {
                        break;
                    }
                }
            }

            if rev_edges.len() >= max_depth || budget == 0 {
                continue;
            }
            if let Some(in_eids) = graph.incoming.get(&curr) {
                for eid in in_eids {
                    if budget == 0 {
                        break;
                    }
                    let Some(edge) = graph.edges.get(eid) else {
                        continue;
                    };
                    let prev = &edge.source;
                    if rev_nodes.contains(prev) {
                        continue;
                    }
                    let next_depth = rev_edges.len() + 1;
                    if best_depth.get(prev).is_some_and(|&d| d < next_depth) {
                        continue;
                    }
                    best_depth.insert(prev.clone(), next_depth);
                    budget -= 1;

                    let mut next_nodes = rev_nodes.clone();
                    next_nodes.push(prev.clone());
                    let mut next_edges = rev_edges.clone();
                    next_edges.push(eid.clone());
                    q.push_back((prev.clone(), next_nodes, next_edges));
                }
            }
        }

        results.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.entry_name.cmp(&b.2.entry_name))
        });
        results.into_iter().take(max_paths).map(|(_, _, p)| p).collect()
    }
}

/// Resolve `"rel/file.c:42 (extra)"` into `(abs_path, line)` for one-click jump to registration site.
pub(crate) fn parse_registered_location(
    root_dir: &Path,
    registered_at: Option<&str>,
) -> (Option<String>, Option<usize>) {
    let Some(raw) = registered_at else {
        return (None, None);
    };
    let head = raw.split(" (").next().unwrap_or(raw).trim();
    let Some((file_part, line_part)) = head.rsplit_once(':') else {
        return (None, None);
    };
    let Ok(line) = line_part.trim().parse::<usize>() else {
        return (None, None);
    };
    let p = Path::new(file_part);
    let abs = if p.is_absolute() {
        normalize_slash(p)
    } else {
        normalize_slash(&root_dir.join(p))
    };
    (Some(abs), Some(line))
}

#[cfg(test)]
mod tests {
    use crate::types::{EdgeKind, ExecDomainKind};
    use crate::WorkspaceEngine;
    use std::fs;

    #[test]
    fn test_embedded_vector_isr_section_macros_ipc_race_and_per_node_expand() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        fs::write(
            root.join("startup_mcu.s"),
            r#"
__Vectors
    DCD __initial_sp
    DCD Reset_Handler
    DCD Custom_DMA_Rx_ISR
"#,
        )
        .unwrap();

        fs::write(
            root.join("firmware.c"),
            r#"
static int g_rx_ring = 0;
static int g_task_only = 0;
static void *g_rx_queue = 0;

void hw_fifo_pop(void) {
    g_rx_ring = 1;
}

void Custom_DMA_Rx_ISR(void) {
    hw_fifo_pop();
    xQueueSendFromISR(g_rx_queue, &g_rx_ring, 0);
}

void deep_step_3(void) {}
void deep_step_2(void) { deep_step_3(); }
void deep_step_1(void) { deep_step_2(); }

void proto_process(void) {
    int v = g_rx_ring;
    g_task_only = v + 1;
    deep_step_1();
}

void ProtoTask(void *arg) {
    int msg = 0;
    xQueueReceive(g_rx_queue, &msg, 100);
    proto_process();
}

void board_hw_init(void) {
    g_task_only = 0;
}
INIT_BOARD_EXPORT(board_hw_init);

int main(void) {
    xTaskCreate(ProtoTask, "proto", 512, 0, 2, 0);
    return 0;
}
"#,
        )
        .unwrap();

        let (model, cache, _) = WorkspaceEngine::prepare_model(root, None, None, None);
        let (engine, _) = WorkspaceEngine::build_from_model(model, cache, |_| {});

        // 1. Startup assembly vector table marks Custom_DMA_Rx_ISR as ISR despite custom name
        let isr_sym = engine
            .search_symbols("Custom_DMA_Rx_ISR", 5)
            .into_iter()
            .find(|s| s.name == "Custom_DMA_Rx_ISR")
            .unwrap();
        assert!(isr_sym.is_isr, "startup_mcu.s DCD entry must mark ISR");

        // 2. RT-Thread INIT_BOARD_EXPORT recognized as Initcall entry
        assert!(
            engine
                .list_entries()
                .iter()
                .any(|e| e.name == "board_hw_init"),
            "INIT_BOARD_EXPORT must appear in entry list"
        );

        // 3. RTOS IPC pairing connects Custom_DMA_Rx_ISR -> ProtoTask via AsyncCallback edge
        let has_ipc_edge = engine.graph.edges.values().any(|e| {
            e.kind == EdgeKind::AsyncCallback
                && e.label.as_deref().unwrap_or("").contains("IPC [g_rx_queue]")
        });
        assert!(has_ipc_edge, "xQueueSendFromISR -> xQueueReceive must create IPC edge");

        // 4. ISR <-> Task shared global race detection on g_rx_ring (not g_task_only)
        let proto_proc = engine
            .search_symbols("proto_process", 5)
            .into_iter()
            .find(|s| s.name == "proto_process")
            .unwrap();
        let slice = engine
            .graph
            .slice_interactive(&proto_proc.id, 1, 1, 20, true, None, &[], &[])
            .unwrap();
        assert!(
            slice.center.has_race_risk,
            "proto_process reading g_rx_ring written by ISR must flag race risk"
        );
        assert!(
            slice.call_context.race_global_names.contains(&"g_rx_ring".to_string()),
            "g_rx_ring must be detected as race global"
        );
        assert!(
            !slice.call_context.race_global_names.contains(&"g_task_only".to_string()),
            "g_task_only is task-only and must not be flagged as race"
        );
        assert!(
            slice
                .call_context
                .entry_paths
                .iter()
                .any(|p| p.domain == ExecDomainKind::RtosTask && p.entry_name == "ProtoTask"),
            "entry paths must include RTOS Task ProtoTask"
        );
        assert!(
            slice
                .call_context
                .entry_paths
                .iter()
                .any(|p| p.domain == ExecDomainKind::Isr && p.crosses_async),
            "entry paths through IPC queue must detect ISR origin crossing async boundary"
        );

        // 5. Per-node independent downstream expansion
        let step1 = slice
            .downstream_nodes
            .iter()
            .find(|n| n.name == "deep_step_1")
            .unwrap();
        assert_eq!(step1.unexpanded_outgoing_count, 1);
        assert!(!slice.downstream_nodes.iter().any(|n| n.name == "deep_step_2"));

        let expanded = engine
            .graph
            .slice_interactive(
                &proto_proc.id,
                1,
                1,
                20,
                true,
                None,
                &[],
                std::slice::from_ref(&step1.id),
            )
            .unwrap();
        assert!(expanded.downstream_nodes.iter().any(|n| n.name == "deep_step_2"));
        let step1_after = expanded
            .downstream_nodes
            .iter()
            .find(|n| n.name == "deep_step_1")
            .unwrap();
        assert_eq!(step1_after.unexpanded_outgoing_count, 0);
    }
}
