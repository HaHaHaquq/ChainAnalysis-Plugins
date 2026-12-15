use crate::symbol_graph::SymbolGraph;
use crate::types::{
    ArchLayer, ArchitectureOverviewResponse, EdgeKind, EdgeRelationType, FocusedFlowResponse,
    ModuleBridgeEdgeDto, ModuleFeatureDto, ModuleNodeDto, RelationEdgeDto, ResolvedEdge,
    SymbolNodeDto, WorkspaceProjectModel,
};
use std::collections::{HashMap, HashSet, VecDeque};

const NOISE_FN_NAMES: &[&str] = &[
    "memset",
    "memcpy",
    "memmove",
    "memcmp",
    "strlen",
    "strcmp",
    "strncmp",
    "strcpy",
    "strncpy",
    "snprintf",
    "sprintf",
    "printf",
    "puts",
    "log_info",
    "log_debug",
    "log_error",
    "log_info_hexdump",
    "btstack_assert",
    "assert",
];

fn is_noise_fn(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    NOISE_FN_NAMES.contains(&low.as_str())
        || low.starts_with("log_")
        || low.starts_with("__builtin_")
}

fn to_edge_dto(e: &ResolvedEdge) -> RelationEdgeDto {
    RelationEdgeDto {
        id: e.id.clone(),
        source: e.source.clone(),
        target: e.target.clone(),
        kind: e.kind.clone(),
        relation_type: e.relation_type.clone(),
        label: e.label.clone(),
        registered_at: e.registered_at.clone(),
        call_site_line: e.call_site_line,
        call_site_file: e.call_site_file.clone(),
        call_site_expr: e.call_site_expr.clone(),
        conditions: e.conditions.clone(),
    }
}

fn is_generic_dir(seg: &str) -> bool {
    matches!(
        seg.to_ascii_lowercase().as_str(),
        "src"
            | "source"
            | "sources"
            | "inc"
            | "include"
            | "core"
            | "system"
            | "user"
            | "drivers"
            | "driver"
            | "libraries"
            | "lib"
            | "middleware"
            | "components"
            | "ble"
            | "classic"
            | "module"
            | "modules"
            | "common"
            | "port"
            | "platform"
            | "."
            | ".."
    )
}

fn infer_module_label(rel_file: &str) -> String {
    let norm = rel_file.replace('\\', "/");
    let parts: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
    let file_name = parts.last().copied().unwrap_or("unknown");
    let stem = file_name
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(file_name);
    let low_stem = stem.to_ascii_lowercase();

    // Well-known embedded protocol & subsystem prefixes (e.g., BTstack, LwIP, USB, MCU HAL)
    const KNOWN_PREFIXES: &[(&str, &str)] = &[
        ("gatt", "GATT"),
        ("att", "ATT"),
        ("l2cap", "L2CAP"),
        ("hci_transport", "HCI / CTRL"),
        ("hci", "HCI"),
        ("h4", "HCI / CTRL"),
        ("sm", "SM"),
        ("sdp", "SDP"),
        ("rfcomm", "RFCOMM"),
        ("avdtp", "AVDTP"),
        ("a2dp", "A2DP"),
        ("hfp", "HFP"),
        ("hid", "HID"),
        ("hog", "APP"),
        ("usbd", "USBD"),
        ("usbh", "USBH"),
        ("usb", "USB"),
        ("lwip", "LWIP"),
        ("tcp", "TCP"),
        ("udp", "UDP"),
        ("eth", "ETH"),
        ("hal_", "HAL / CTRL"),
        ("bsp_", "BSP"),
        ("uart", "UART / CTRL"),
        ("spi", "SPI"),
        ("i2c", "I2C"),
        ("flash", "FLASH"),
        ("iap_manager", "IAP_MGR"),
        ("iap_protocol", "IAP_PROTO"),
        ("boot", "BOOT"),
        ("main", "APP"),
    ];

    for (prefix, label) in KNOWN_PREFIXES {
        if low_stem == *prefix
            || low_stem.starts_with(&format!("{}_", prefix))
            || (*prefix == "hal_" && low_stem.starts_with("hal_"))
            || (*prefix == "bsp_" && low_stem.starts_with("bsp_"))
        {
            return (*label).to_string();
        }
    }

    // Check if inside an example/demo/app directory
    if parts.iter().any(|p| {
        let lp = p.to_ascii_lowercase();
        lp == "example" || lp == "examples" || lp == "demo" || lp == "demos" || lp == "app"
    }) {
        return "APP".to_string();
    }

    // Meaningful parent folder if available
    if parts.len() >= 2 {
        for seg in parts[..parts.len() - 1].iter().rev() {
            if !is_generic_dir(seg) {
                return seg.to_ascii_uppercase();
            }
        }
    }

    // Fall back to first underscore token or stem
    let token = stem.split('_').next().unwrap_or(stem);
    if token.len() >= 2 {
        token.to_ascii_uppercase()
    } else {
        stem.to_ascii_uppercase()
    }
}

fn infer_color_key(label: &str, nodes: &[&SymbolNodeDto]) -> String {
    let up = label.to_ascii_uppercase();
    if up.contains("APP") || up.contains("MAIN") || up.contains("BOOT") {
        return "APP".to_string();
    }
    if up.contains("GATT") {
        return "GATT".to_string();
    }
    if up == "ATT" || up.contains("PROTO") {
        return "ATT".to_string();
    }
    if up.contains("L2CAP") || up.contains("USB") || up.contains("TCP") {
        return "L2CAP".to_string();
    }
    if up.contains("HCI") || up.contains("CTRL") || up.contains("HAL") || up.contains("UART") {
        return "HCI".to_string();
    }
    let mut app_c = 0usize;
    let mut drv_c = 0usize;
    let mut hal_c = 0usize;
    for n in nodes {
        match n.layer {
            ArchLayer::App => app_c += 1,
            ArchLayer::Callback => drv_c += 1,
            ArchLayer::Hal => hal_c += 1,
            ArchLayer::Core => {}
        }
    }
    if hal_c >= drv_c && hal_c > 0 {
        "HCI".to_string()
    } else if drv_c > app_c && drv_c > 0 {
        "L2CAP".to_string()
    } else if app_c > 0 {
        "APP".to_string()
    } else {
        "GATT".to_string()
    }
}

/// Maps every local symbol_id -> module_id (`mod:<LABEL>`), merging tiny tail modules if > 10.
fn compute_symbol_module_map(
    graph: &SymbolGraph,
) -> (HashMap<String, String>, HashMap<String, String>) {
    let mut sym_to_mod: HashMap<String, String> = HashMap::new();
    let mut mod_to_label: HashMap<String, String> = HashMap::new();
    let mut mod_counts: HashMap<String, usize> = HashMap::new();

    for (sid, node) in &graph.nodes {
        if node.is_external || node.file.is_empty() || sid.starts_with("virt:") {
            continue;
        }
        let label = infer_module_label(&node.file);
        let mid = format!("mod:{}", label);
        sym_to_mod.insert(sid.clone(), mid.clone());
        mod_to_label.entry(mid.clone()).or_insert(label);
        *mod_counts.entry(mid).or_insert(0) += 1;
    }

    // If too many tiny modules (> 9), fold smallest modules into their strongest neighbor
    const MAX_OVERVIEW_MODULES: usize = 9;
    while mod_counts.len() > MAX_OVERVIEW_MODULES {
        let Some((smallest_mod, _)) = mod_counts
            .iter()
            .min_by_key(|(m, cnt)| (**cnt, (*m).clone()))
            .map(|(m, c)| (m.clone(), *c))
        else {
            break;
        };

        let mut neighbor_weight: HashMap<String, usize> = HashMap::new();
        for e in graph.edges.values() {
            let sm = sym_to_mod.get(&e.source);
            let tm = sym_to_mod.get(&e.target);
            if let (Some(sm), Some(tm)) = (sm, tm) {
                if sm == &smallest_mod && tm != &smallest_mod {
                    *neighbor_weight.entry(tm.clone()).or_insert(0) += 1;
                } else if tm == &smallest_mod && sm != &smallest_mod {
                    *neighbor_weight.entry(sm.clone()).or_insert(0) += 1;
                }
            }
        }

        let target_mod = neighbor_weight
            .into_iter()
            .max_by_key(|(m, w)| (*w, m.clone()))
            .map(|(m, _)| m)
            .or_else(|| {
                mod_counts
                    .iter()
                    .filter(|(m, _)| *m != &smallest_mod)
                    .max_by_key(|(m, c)| (**c, (*m).clone()))
                    .map(|(m, _)| m.clone())
            });

        let Some(dst_mod) = target_mod else {
            break;
        };
        let moved = mod_counts.remove(&smallest_mod).unwrap_or(0);
        *mod_counts.entry(dst_mod.clone()).or_insert(0) += moved;
        mod_to_label.remove(&smallest_mod);
        for v in sym_to_mod.values_mut() {
            if *v == smallest_mod {
                *v = dst_mod.clone();
            }
        }
    }

    (sym_to_mod, mod_to_label)
}

pub fn build_architecture_overview(
    graph: &SymbolGraph,
    model: &WorkspaceProjectModel,
) -> ArchitectureOverviewResponse {
    let project_name = model
        .active_target()
        .map(|t| t.name.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            model
                .root_dir
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
        })
        .unwrap_or_else(|| "Workspace".to_string());

    let (sym_to_mod, mod_to_label) = compute_symbol_module_map(graph);
    let entry_ids: HashSet<&str> = graph
        .entries
        .iter()
        .map(|e| e.entry_node_id.as_str())
        .collect();

    let mut mod_nodes: HashMap<String, Vec<&SymbolNodeDto>> = HashMap::new();
    let mut mod_files: HashMap<String, HashSet<String>> = HashMap::new();
    for (sid, mid) in &sym_to_mod {
        if let Some(n) = graph.nodes.get(sid) {
            mod_nodes.entry(mid.clone()).or_default().push(n);
            mod_files
                .entry(mid.clone())
                .or_default()
                .insert(n.file.clone());
        }
    }

    // Track cross-module edges & per-symbol cross-module boundary roles
    #[derive(Default)]
    struct DirStats {
        count: usize,
        has_callback: bool,
        has_table: bool,
        top_labels: HashMap<String, usize>,
    }
    let mut dir_edges: HashMap<(String, String), DirStats> = HashMap::new();
    let mut cross_in_syms: HashSet<String> = HashSet::new();
    let mut cross_out_syms: HashSet<String> = HashSet::new();
    let mut mod_out_total: HashMap<String, usize> = HashMap::new();
    let mut mod_in_total: HashMap<String, usize> = HashMap::new();

    for e in graph.edges.values() {
        let (Some(sm), Some(tm)) = (sym_to_mod.get(&e.source), sym_to_mod.get(&e.target)) else {
            continue;
        };
        if sm == tm {
            continue;
        }
        if let Some(tn) = graph.nodes.get(&e.target) {
            if is_noise_fn(&tn.name) {
                continue;
            }
        }
        cross_out_syms.insert(e.source.clone());
        cross_in_syms.insert(e.target.clone());
        *mod_out_total.entry(sm.clone()).or_insert(0) += 1;
        *mod_in_total.entry(tm.clone()).or_insert(0) += 1;

        let st = dir_edges.entry((sm.clone(), tm.clone())).or_default();
        st.count += 1;
        match e.kind {
            EdgeKind::AsyncCallback => st.has_callback = true,
            EdgeKind::OpsTable => st.has_table = true,
            _ => {}
        }
        let lbl = e
            .label
            .clone()
            .filter(|l| !l.is_empty())
            .or_else(|| graph.nodes.get(&e.target).map(|n| n.name.clone()))
            .unwrap_or_default();
        if !lbl.is_empty() {
            *st.top_labels.entry(lbl).or_insert(0) += 1;
        }
    }

    // Compute clean left-to-right rank score for each module
    let mut mod_list: Vec<(String, i32)> = mod_nodes
        .keys()
        .map(|mid| {
            let lbl = mod_to_label.get(mid).map(String::as_str).unwrap_or("");
            let up = lbl.to_ascii_uppercase();
            // Protocol/architecture semantic anchor + call-direction tie-breaker
            let base: i32 = if up == "APP" || up == "MAIN" || up == "BOOT" {
                0
            } else if up == "GATT" {
                100
            } else if up == "ATT" {
                200
            } else if up == "L2CAP" || up == "SM" {
                300
            } else if up.contains("HCI") {
                400
            } else if up.contains("CTRL") || up.contains("HAL") || up.contains("UART") {
                500
            } else {
                let out_c = *mod_out_total.get(mid).unwrap_or(&0) as i32;
                let in_c = *mod_in_total.get(mid).unwrap_or(&0) as i32;
                let has_entry = mod_nodes
                    .get(mid)
                    .map(|ns| ns.iter().any(|n| entry_ids.contains(n.id.as_str())))
                    .unwrap_or(false);
                if has_entry && out_c >= in_c {
                    50
                } else {
                    250 + (in_c - out_c).clamp(-120, 200)
                }
            };
            (mid.clone(), base)
        })
        .collect();
    mod_list.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

    let rank_map: HashMap<String, usize> = mod_list
        .iter()
        .enumerate()
        .map(|(i, (m, _))| (m.clone(), i))
        .collect();

    let mut modules: Vec<ModuleNodeDto> = Vec::new();
    for (rank, (mid, _)) in mod_list.iter().enumerate() {
        let label = mod_to_label
            .get(mid)
            .cloned()
            .unwrap_or_else(|| mid.trim_start_matches("mod:").to_string());
        let ns = mod_nodes.get(mid).map(Vec::as_slice).unwrap_or(&[]);
        let file_count = mod_files.get(mid).map(|s| s.len()).unwrap_or(0);
        let fn_count = ns.len();
        let color_key = infer_color_key(&label, ns);

        // Pick top 3 concise clickable feature entry functions for this module
        let mut scored: Vec<(&SymbolNodeDto, i32)> = ns
            .iter()
            .filter(|n| !is_noise_fn(&n.name))
            .map(|n| {
                let mut sc = 0i32;
                if entry_ids.contains(n.id.as_str()) {
                    sc += 50;
                }
                if cross_in_syms.contains(&n.id) {
                    sc += 35;
                }
                if cross_out_syms.contains(&n.id) {
                    sc += 20;
                }
                if n.has_state_machine || n.is_callback || n.is_isr {
                    sc += 15;
                }
                let deg = (graph.outgoing.get(&n.id).map(|v| v.len()).unwrap_or(0)
                    + graph.incoming.get(&n.id).map(|v| v.len()).unwrap_or(0))
                    as i32;
                sc += deg.min(16);
                (*n, sc)
            })
            .collect();
        scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.name.cmp(&b.0.name)));

        let features: Vec<ModuleFeatureDto> = scored
            .into_iter()
            .take(3)
            .map(|(n, _)| ModuleFeatureDto {
                symbol_id: n.id.clone(),
                name: n.name.clone(),
                label: format!("{}()", n.name),
                file: n.file.clone(),
                line_start: n.line_start,
            })
            .collect();

        modules.push(ModuleNodeDto {
            id: mid.clone(),
            label,
            subtitle: format!("{} 文件 · {} 函数", file_count, fn_count),
            color_key,
            rank,
            file_count,
            fn_count,
            features,
        });
    }

    // Merge opposite directed module edges into clean bidirectional bridges
    let mut visited_pairs: HashSet<(String, String)> = HashSet::new();
    let mut bridges: Vec<ModuleBridgeEdgeDto> = Vec::new();
    for ((sm, tm), fwd) in &dir_edges {
        let pair_key = if sm < tm {
            (sm.clone(), tm.clone())
        } else {
            (tm.clone(), sm.clone())
        };
        if !visited_pairs.insert(pair_key) {
            continue;
        }
        let rev = dir_edges.get(&(tm.clone(), sm.clone()));
        let bidirectional = rev.is_some();

        // Order source -> target left-to-right by rank when bidirectional
        let (src_id, dst_id, primary_stats) = if bidirectional {
            let sr = *rank_map.get(sm).unwrap_or(&0);
            let tr = *rank_map.get(tm).unwrap_or(&0);
            if sr <= tr {
                (sm.clone(), tm.clone(), fwd)
            } else {
                (tm.clone(), sm.clone(), rev.unwrap())
            }
        } else {
            (sm.clone(), tm.clone(), fwd)
        };

        let total_calls = fwd.count + rev.map(|r| r.count).unwrap_or(0);
        let has_callback = fwd.has_callback || rev.map(|r| r.has_callback).unwrap_or(false);
        let has_table = fwd.has_table || rev.map(|r| r.has_table).unwrap_or(false);

        let src_lbl = mod_to_label.get(&src_id).map(String::as_str).unwrap_or("");
        let dst_lbl = mod_to_label.get(&dst_id).map(String::as_str).unwrap_or("");
        let top_lbl = primary_stats
            .top_labels
            .iter()
            .max_by_key(|(k, v)| (**v, (*k).clone()))
            .map(|(k, _)| k.clone())
            .unwrap_or_default();

        let label = if bidirectional {
            format!("{} ↔ {} ({})", src_lbl, dst_lbl, total_calls)
        } else if !top_lbl.is_empty() && top_lbl.len() <= 22 {
            if total_calls > 1 {
                format!("{} (+{})", top_lbl, total_calls - 1)
            } else {
                top_lbl
            }
        } else {
            format!("{} → {} ({})", src_lbl, dst_lbl, total_calls)
        };

        bridges.push(ModuleBridgeEdgeDto {
            id: format!("{}--{}", src_id, dst_id),
            source_module_id: src_id,
            target_module_id: dst_id,
            label,
            call_count: total_calls,
            has_callback,
            has_table,
            bidirectional,
        });
    }
    bridges.sort_by(|a, b| b.call_count.cmp(&a.call_count).then_with(|| a.id.cmp(&b.id)));

    ArchitectureOverviewResponse {
        project_name,
        modules,
        bridges,
    }
}

pub fn build_focused_flow(
    graph: &SymbolGraph,
    kind: &str,
    symbol_id: Option<&str>,
    source_module_id: Option<&str>,
    target_module_id: Option<&str>,
    expanded_ids: &[String],
    include_indirect: bool,
) -> Result<FocusedFlowResponse, String> {
    let expanded_set: HashSet<&str> = expanded_ids.iter().map(String::as_str).collect();
    let mut visible_nodes: HashSet<String> = HashSet::new();
    let title;
    let mut center_symbol_id: Option<String> = None;

    let edge_allowed = |e: &ResolvedEdge| -> bool {
        if !include_indirect
            && matches!(
                e.kind,
                EdgeKind::AsyncCallback | EdgeKind::OpsTable | EdgeKind::WeakOverride
            )
        {
            return false;
        }
        if e.relation_type == EdgeRelationType::Bind && !include_indirect {
            return false;
        }
        true
    };

    if kind.eq_ignore_ascii_case("BRIDGE") {
        let src_mod = source_module_id.ok_or_else(|| "Missing sourceModuleId".to_string())?;
        let dst_mod = target_module_id.ok_or_else(|| "Missing targetModuleId".to_string())?;
        let (sym_to_mod, mod_to_label) = compute_symbol_module_map(graph);
        let src_lbl = mod_to_label
            .get(src_mod)
            .map(String::as_str)
            .unwrap_or(src_mod);
        let dst_lbl = mod_to_label
            .get(dst_mod)
            .map(String::as_str)
            .unwrap_or(dst_mod);
        title = format!("{} ↔ {}", src_lbl, dst_lbl);

        // Collect edges crossing between src_mod and dst_mod (both directions)
        let mut cross_edges: Vec<&ResolvedEdge> = graph
            .edges
            .values()
            .filter(|e| {
                if !edge_allowed(e) {
                    return false;
                }
                let (Some(sm), Some(tm)) = (sym_to_mod.get(&e.source), sym_to_mod.get(&e.target))
                else {
                    return false;
                };
                (sm == src_mod && tm == dst_mod) || (sm == dst_mod && tm == src_mod)
            })
            .collect();

        // Prioritize table-driven & callback edges first so protocol bridges shine
        cross_edges.sort_by_key(|e| {
            let prio = match e.kind {
                EdgeKind::OpsTable => 0,
                EdgeKind::AsyncCallback => 1,
                EdgeKind::Direct => 2,
                _ => 3,
            };
            (prio, e.source.clone(), e.target.clone())
        });

        for e in cross_edges.into_iter().take(12) {
            if let Some(tn) = graph.nodes.get(&e.target) {
                if is_noise_fn(&tn.name) {
                    continue;
                }
            }
            if center_symbol_id.is_none() {
                center_symbol_id = Some(e.source.clone());
            }
            visible_nodes.insert(e.source.clone());
            visible_nodes.insert(e.target.clone());
            if visible_nodes.len() >= 14 {
                break;
            }
        }
    } else {
        // FEATURE mode: start from target symbol_id, keep clean Butterfly backbone (1 up + 2 down)
        let root_id = symbol_id.ok_or_else(|| "Missing symbolId".to_string())?;
        let root_node = graph
            .nodes
            .get(root_id)
            .ok_or_else(|| format!("Symbol not found: {}", root_id))?;
        title = format!("{}()", root_node.name);
        center_symbol_id = Some(root_id.to_string());
        visible_nodes.insert(root_id.to_string());

        // 1-hop upstream (up to 4)
        if let Some(in_eids) = graph.incoming.get(root_id) {
            let mut added_up = 0usize;
            for eid in in_eids {
                if added_up >= 4 {
                    break;
                }
                if let Some(e) = graph.edges.get(eid) {
                    if !edge_allowed(e) {
                        continue;
                    }
                    if let Some(sn) = graph.nodes.get(&e.source) {
                        if !is_noise_fn(&sn.name) && visible_nodes.insert(e.source.clone()) {
                            added_up += 1;
                        }
                    }
                }
            }
        }

        // 2-hop downstream backbone (up to 9 nodes total)
        let mut queue: VecDeque<(String, usize)> = VecDeque::new();
        queue.push_back((root_id.to_string(), 0));
        while let Some((cur, depth)) = queue.pop_front() {
            if depth >= 2 || visible_nodes.len() >= 12 {
                break;
            }
            if let Some(out_eids) = graph.outgoing.get(&cur) {
                let mut edges_sorted: Vec<&ResolvedEdge> = out_eids
                    .iter()
                    .filter_map(|eid| graph.edges.get(eid))
                    .filter(|e| edge_allowed(e))
                    .collect();
                edges_sorted.sort_by_key(|e| match e.kind {
                    EdgeKind::OpsTable => 0,
                    EdgeKind::AsyncCallback => 1,
                    EdgeKind::Direct => 2,
                    _ => 3,
                });
                let cap = if depth == 0 { 5 } else { 3 };
                let mut added = 0usize;
                for e in edges_sorted {
                    if added >= cap || visible_nodes.len() >= 12 {
                        break;
                    }
                    if let Some(tn) = graph.nodes.get(&e.target) {
                        if tn.is_external || is_noise_fn(&tn.name) {
                            continue;
                        }
                        if visible_nodes.insert(e.target.clone()) {
                            added += 1;
                            queue.push_back((e.target.clone(), depth + 1));
                        }
                    }
                }
            }
        }
    }

    // Apply on-demand `+` expansions from user clicks
    for exp_id in &expanded_set {
        if !visible_nodes.contains(*exp_id) {
            continue;
        }
        if let Some(out_eids) = graph.outgoing.get(*exp_id) {
            let mut added = 0usize;
            for eid in out_eids {
                if added >= 6 {
                    break;
                }
                if let Some(e) = graph.edges.get(eid) {
                    if !edge_allowed(e) {
                        continue;
                    }
                    if let Some(tn) = graph.nodes.get(&e.target) {
                        if !is_noise_fn(&tn.name) && visible_nodes.insert(e.target.clone()) {
                            added += 1;
                        }
                    }
                }
            }
        }
    }

    // Collect induced edges between visible nodes
    let mut edges: Vec<RelationEdgeDto> = graph
        .edges
        .values()
        .filter(|e| {
            edge_allowed(e)
                && visible_nodes.contains(&e.source)
                && visible_nodes.contains(&e.target)
        })
        .map(to_edge_dto)
        .collect();
    edges.sort_by(|a, b| a.source.cmp(&b.source).then_with(|| a.target.cmp(&b.target)));

    // Compute remaining expandable counts for `+` handles
    let mut expandable_downstream: HashMap<String, usize> = HashMap::new();
    let mut expandable_upstream: HashMap<String, usize> = HashMap::new();
    for nid in &visible_nodes {
        let hidden_out: HashSet<&str> = graph
            .outgoing
            .get(nid)
            .map(|eids| {
                eids.iter()
                    .filter_map(|eid| graph.edges.get(eid))
                    .filter(|e| edge_allowed(e) && !visible_nodes.contains(&e.target))
                    .filter(|e| {
                        graph
                            .nodes
                            .get(&e.target)
                            .map(|n| !is_noise_fn(&n.name))
                            .unwrap_or(false)
                    })
                    .map(|e| e.target.as_str())
                    .collect()
            })
            .unwrap_or_default();
        if !hidden_out.is_empty() {
            expandable_downstream.insert(nid.clone(), hidden_out.len());
        }

        let hidden_in: HashSet<&str> = graph
            .incoming
            .get(nid)
            .map(|eids| {
                eids.iter()
                    .filter_map(|eid| graph.edges.get(eid))
                    .filter(|e| edge_allowed(e) && !visible_nodes.contains(&e.source))
                    .filter(|e| {
                        graph
                            .nodes
                            .get(&e.source)
                            .map(|n| !is_noise_fn(&n.name))
                            .unwrap_or(false)
                    })
                    .map(|e| e.source.as_str())
                    .collect()
            })
            .unwrap_or_default();
        if !hidden_in.is_empty() {
            expandable_upstream.insert(nid.clone(), hidden_in.len());
        }
    }

    let mut nodes: Vec<SymbolNodeDto> = visible_nodes
        .iter()
        .filter_map(|id| graph.nodes.get(id).cloned())
        .collect();
    nodes.sort_by(|a, b| a.file.cmp(&b.file).then_with(|| a.line_start.cmp(&b.line_start)));

    Ok(FocusedFlowResponse {
        title,
        kind: kind.to_ascii_uppercase(),
        center_symbol_id,
        source_module_id: source_module_id.map(str::to_string),
        target_module_id: target_module_id.map(str::to_string),
        nodes,
        edges,
        expandable_downstream,
        expandable_upstream,
    })
}

#[cfg(test)]
mod tests {
    use crate::WorkspaceEngine;
    use std::fs;

    #[test]
    fn test_btstack_table_driven_cast_and_layered_overview_bridge() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("src/ble")).unwrap();
        fs::create_dir_all(root.join("example")).unwrap();

        fs::write(
            root.join("example/gatt_counter.c"),
            r#"
extern void att_server_init(void (*write_cb)(int));
extern void att_server_notify(int val);
static void gatt_write_callback(int val) { att_server_notify(val); }
int main(void) {
    att_server_init(gatt_write_callback);
    return 0;
}
"#,
        )
        .unwrap();

        fs::write(
            root.join("src/ble/att_server.c"),
            r#"
typedef void (*att_write_cb_t)(int);
typedef void (*att_cmd_fn_t)(int);
typedef struct {
    int opcode;
    att_cmd_fn_t handler;
} att_opcode_entry_t;

extern void l2cap_send_connectionless(int val);
static att_write_cb_t g_write_cb;

void att_server_init(att_write_cb_t cb) { g_write_cb = cb; }
void att_server_notify(int val) { l2cap_send_connectionless(val); }
static void att_handle_write_request(int val) { if (g_write_cb) g_write_cb(val); }
static void att_handle_read_request(int val) { (void)val; }

static const att_opcode_entry_t g_att_opcode_tbl[] = {
    { ATT_WRITE_REQ, att_handle_write_request },
    { ATT_READ_REQ,  att_handle_read_request  }
};

void att_packet_handler(int idx, int val) {
    g_att_opcode_tbl[idx].handler(val);
}
"#,
        )
        .unwrap();

        fs::write(
            root.join("src/l2cap.c"),
            r#"
typedef void (*pkt_handler_t)(int, int);
typedef struct { void (*callback)(int); } btstack_cb_t;
extern void att_packet_handler(int idx, int val);
extern void hci_send_acl(int val);

static const pkt_handler_t fixed_channels[] = { att_packet_handler };

void l2cap_acl_handler(int cid, int val) {
    fixed_channels[cid](0, val);
}
void l2cap_dispatch_list(void *item, int val) {
    ((btstack_cb_t *)item)->callback(val);
}
void l2cap_send_connectionless(int val) {
    hci_send_acl(val);
}
"#,
        )
        .unwrap();

        fs::write(
            root.join("src/hci_transport_h4.c"),
            r#"
typedef struct { void (*send_packet)(int); } hci_transport_t;
static void h4_send_packet(int val) { (void)val; }
static const hci_transport_t hci_transport_h4 = {
    .send_packet = h4_send_packet
};
void hci_send_acl(int val) {
    hci_transport_h4.send_packet(val);
}
"#,
        )
        .unwrap();

        let storage = dir.path().join("storage");
        let (model, cache, _) = WorkspaceEngine::prepare_model(root, Some(&storage), None, None);
        let (engine, _) = WorkspaceEngine::build_from_model(model, cache, |_| {});

        // 1. Positional struct-array table resolved with Key label `表 [ATT_WRITE_REQ]`
        assert!(
            engine.graph.edges.values().any(|e| {
                e.label.as_deref() == Some("表 [ATT_WRITE_REQ]")
                    && engine
                        .graph
                        .nodes
                        .get(&e.target)
                        .map(|n| n.name == "att_handle_write_request")
                        .unwrap_or(false)
            }),
            "Positional struct-array table g_att_opcode_tbl must resolve with ATT_WRITE_REQ label"
        );

        // 2. Pure fn-ptr array `fixed_channels[]` resolved to `att_packet_handler`
        assert!(
            engine.graph.edges.values().any(|e| {
                engine
                    .graph
                    .nodes
                    .get(&e.source)
                    .map(|n| n.name == "l2cap_acl_handler")
                    .unwrap_or(false)
                    && engine
                        .graph
                        .nodes
                        .get(&e.target)
                        .map(|n| n.name == "att_packet_handler")
                        .unwrap_or(false)
            }),
            "Pure function-pointer array fixed_channels[] must resolve to att_packet_handler"
        );

        // 3. C99 ops table `hci_transport_h4.send_packet` resolved to `h4_send_packet`
        assert!(
            engine.graph.edges.values().any(|e| {
                engine
                    .graph
                    .nodes
                    .get(&e.target)
                    .map(|n| n.name == "h4_send_packet")
                    .unwrap_or(false)
            }),
            "C99 ops table hci_transport_h4.send_packet must resolve to h4_send_packet"
        );

        // 4. L0 Architecture Overview builds clean modules & bridges
        let overview = engine.get_architecture_overview();
        assert!(overview.modules.iter().any(|m| m.label == "ATT"));
        assert!(overview.modules.iter().any(|m| m.label == "L2CAP"));
        assert!(!overview.bridges.is_empty());

        // 5. L1 Bridge drill-down returns ATT <-> L2CAP boundary cleanly
        let l2cap_att = engine
            .get_focused_flow("BRIDGE", None, Some("mod:ATT"), Some("mod:L2CAP"), &[], true)
            .expect("bridge flow should succeed");
        assert!(l2cap_att.nodes.iter().any(|n| n.name == "att_server_notify" || n.name == "att_packet_handler"));
        assert!(l2cap_att.nodes.iter().any(|n| n.name == "l2cap_send_connectionless" || n.name == "l2cap_acl_handler"));

        // 6. L1 Feature drill-down from att_packet_handler includes table-driven target
        let att_pkt_id = engine
            .graph
            .nodes
            .values()
            .find(|n| n.name == "att_packet_handler")
            .unwrap()
            .id
            .clone();
        let feat_flow = engine
            .get_focused_flow("FEATURE", Some(&att_pkt_id), None, None, &[], true)
            .expect("feature flow should succeed");
        assert!(feat_flow.nodes.iter().any(|n| n.name == "att_handle_write_request"));
    }
}
