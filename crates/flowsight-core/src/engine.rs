use crate::cache_store::{
    blake3_bytes, default_cache_dir, load_cache, save_cache_merged, AsyncCacheWriter,
};
use crate::project_db::{
    discover_project_model, is_header_ext, is_source_ext, normalize_slash, read_text_auto,
    synthesize_compile_commands,
};
use crate::stack_porting::{
    build_feature_chain, generate_porting_bundle, parse_su_text, scan_su_stack_usage_files,
};
use crate::symbol_graph::SymbolGraph;
use crate::translation_unit::{self, Overlays};
use crate::types::{
    ArchLayer, ButterflySliceResponse, CodeLensItemDto,
    CursorResolveResponse, FeatureChainResponse, FeatureEntryDto, FileSymbolSummary,
    IndexProgressPayload, IndexReadyPayload,
    PortingBundleResponse, SymbolNodeDto, WorkspaceInitSummary, WorkspaceProjectModel,
};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const CACHE_DEBOUNCE_MS: u64 = 1200;

pub struct WorkspaceEngine {
    pub model: WorkspaceProjectModel,
    pub cache_dir: PathBuf,
    cache_root: PathBuf,
    pub summaries: HashMap<String, FileSymbolSummary>,
    pub su_stacks: HashMap<String, u32>,
    pub graph: SymbolGraph,
    cache_writer: AsyncCacheWriter,
    cache_hash: [u8; 32],
    pub(crate) overlays: Overlays,
    pub(crate) clang:crate::clang_ast::Session,
    browse: HashMap<PathBuf, SymbolGraph>,
    last_change_fast_patched: bool,
}

impl WorkspaceEngine {
    pub fn prepare_model(
        workspace_root: &Path,
        storage_dir: Option<&Path>,
        preferred_target: Option<&str>,
        arch_bits_override: Option<u8>,
    ) -> (WorkspaceProjectModel, PathBuf, WorkspaceInitSummary) {
        let mut model = discover_project_model(workspace_root);
        if let Some(pref) = preferred_target {
            if let Some(idx) = model.targets.iter().position(|t| t.name == pref) {
                crate::build_context::activate(&mut model, idx);
            }
        }
        if let Some(bits) = arch_bits_override {
            for t in &mut model.targets {
                t.arch_bits = bits;
            }
        }

        let cache_dir = default_cache_dir(storage_dir, &model.root_dir);
        let t = model.active_target();
        let summary = WorkspaceInitSummary {
            workspace_root: normalize_slash(&model.root_dir),
            domain_profile: model.domain_profile,
            source_kind: model.source_kind,
            active_target: t.map(|x| x.name.clone()).unwrap_or_default(),
            available_targets: model.targets.iter().map(|x| x.name.clone()).collect(),
            total_sources: t.map(|x| x.sources.len()).unwrap_or(0),
            total_headers: t
                .map(|x| x.headers.len())
                .filter(|&n| n > 0)
                .unwrap_or(model.all_header_files.len()),
            include_dirs_count: t.map(|x| x.include_dirs.len()).unwrap_or(0),
            defines_count: t.map(|x| x.defines.len()).unwrap_or(0),
            arch_bits: t.map(|x| x.arch_bits).unwrap_or(64),
        };

        (model, cache_dir, summary)
    }

    pub fn build_from_model<F>(
        model: WorkspaceProjectModel,
        cache_dir: PathBuf,
        mut on_progress: F,
    ) -> (Self, IndexReadyPayload)
    where
        F: FnMut(IndexProgressPayload),
    {
        let started = Instant::now();
        let units = translation_unit::contexts(&model);
        let cache_hash = blake3_bytes(
            &bincode::serialize(&(model.source_kind, model.active_target()))
                .expect("serialize active target"),
        );
        let cache_root=cache_dir.clone();
        let cache_dir = if model.source_kind == crate::types::ProjectSourceKind::CompileCommands && model.targets.len()>1 {
            cache_dir.join(format!("db-{}",&blake3::hash(model.active_target().unwrap().name.as_bytes()).to_hex()[..16]))
        } else {cache_dir};
        let cached = load_cache(&cache_dir, cache_hash);
        on_progress(IndexProgressPayload {
            percent: 10,
            stage: "按翻译单元解析包含关系和调用点".into(),
            detail: String::new(),
            indexed_files: 0,
            total_files: units.len(),
        });
        let threads = std::thread::available_parallelism()
            .map(|n| n.get() / 2)
            .unwrap_or(1)
            .clamp(1, 6);
        let parse = || {
            translation_unit::index(
                &model,
                &units,
                &Overlays::new(),
                &cached,
                &mut HashMap::new(),
            )
        };
        let (summaries, cache_hit_count) =
            match rayon::ThreadPoolBuilder::new().num_threads(threads).build() {
                Ok(pool) => pool.install(parse),
                Err(_) => parse(),
            };
        let total_files = summaries.len();
        if cache_hit_count != total_files {
            let _ = save_cache_merged(&cache_dir, cache_hash, &summaries);
        }

        on_progress(IndexProgressPayload {
            percent: 88,
            stage: "构建四级作用域调用图与隐式回调缝合...".to_string(),
            detail: String::new(),
            indexed_files: total_files,
            total_files,
        });

        let su_stacks = scan_su_stack_usage_files(&model.root_dir);
        let graph = SymbolGraph::build(&model, &summaries, &su_stacks);

        let payload = IndexReadyPayload {
            domain_profile: model.domain_profile,
            source_kind: model.source_kind,
            total_files: summaries.len(),
            total_symbols: graph.nodes.len(),
            total_edges: graph.edges.len(),
            cache_hit_count,
            elapsed_ms: started.elapsed().as_millis() as u64,
            active_target: model
                .active_target()
                .map(|t| t.name.clone())
                .unwrap_or_default(),
            available_targets: model.targets.iter().map(|t| t.name.clone()).collect(),
            su_calibrated_count: graph.su_calibrated_count,
        };

        on_progress(IndexProgressPayload {
            percent: 100,
            stage: "FlowSight 索引就绪".to_string(),
            detail: format!(
                "{} 个符号 · {} 条关系边 (缓存命中 {})",
                payload.total_symbols, payload.total_edges, cache_hit_count
            ),
            indexed_files: total_files,
            total_files,
        });

        let engine = Self {
            model,
            cache_dir,
            cache_root,
            summaries,
            su_stacks,
            graph,
            cache_hash,
            overlays: Overlays::new(),
            clang: Default::default(),
            browse: HashMap::new(),
            cache_writer: AsyncCacheWriter::new(Duration::from_millis(CACHE_DEBOUNCE_MS)),
            last_change_fast_patched: false,
        };
        (engine, payload)
    }

    pub fn flush_cache(&self) {
        self.cache_writer.flush();
    }

    pub fn last_change_fast_patched(&self) -> bool {
        self.last_change_fast_patched
    }

    fn absolute(&self, file_path: &str) -> PathBuf {
        let path = self.model.root_dir.join(file_path);
        fs::canonicalize(&path).unwrap_or(path)
    }

    /// Out-of-target files remain navigable without contributing firmware symbols.
    pub fn ensure_file_indexed(&mut self, file_path: &str) -> bool {
        let path = self.absolute(file_path);
        if !path.is_file()
            || self.browse.contains_key(&path)
            || self.summaries.values().any(|s| s.abs_path == path)
        {
            return false;
        }
        self.index_for_browsing(path).is_ok()
    }

    fn index_for_browsing(&mut self, path: PathBuf) -> Result<usize, String> {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if !is_source_ext(ext) && !is_header_ext(ext) {
            return Err("Unsupported source file".into());
        }
        let target = self.model.active_target().ok_or("No active target")?;
        let ctx = target.context_for(&path, &self.model.root_dir);
        let (summaries, _) = translation_unit::index(
            &self.model,
            &[ctx],
            &self.overlays,
            &HashMap::new(),
            &mut HashMap::new(),
        );
        let graph = SymbolGraph::build(&self.model, &summaries, &self.su_stacks);
        let count = graph.nodes.len();
        self.browse.insert(path, graph);
        Ok(count)
    }

    pub fn graph_for(&self, id: &str) -> &SymbolGraph {
        if self.graph.nodes.contains_key(id) {
            return &self.graph;
        }
        self.browse
            .values()
            .find(|g| g.nodes.contains_key(id))
            .unwrap_or(&self.graph)
    }

    pub fn did_change_file(
        &mut self,
        file_path: &str,
        content_override: Option<&str>,
    ) -> Result<(usize, u64), String> {
        let started = Instant::now();
        self.last_change_fast_patched = false;
        self.clang=Default::default();
        let abs = self.absolute(file_path);
        let rel = translation_unit::relative(&self.model.root_dir, &abs);
        let text = match content_override {
            Some(c) => {
                self.overlays.insert(abs.clone(), c.to_string());
                c.to_string()
            }
            None => {
                self.overlays.remove(&abs);
                read_text_auto(&abs).ok_or_else(|| format!("Cannot read file: {file_path}"))?
            }
        };
        let affected: HashSet<_> = self
            .summaries
            .values()
            .filter(|s| s.abs_path == abs)
            .flat_map(|s| s.contexts.iter().cloned())
            .collect();
        if affected.is_empty() {
            let count = self.index_for_browsing(abs)?;
            return Ok((count, started.elapsed().as_millis() as u64));
        }
        if let Some(prev) = self.summaries.get(&rel) {
            if prev.content_hash == blake3_bytes(text.as_bytes()) {
                self.last_change_fast_patched = true;
                return Ok((prev.functions.len(), started.elapsed().as_millis() as u64));
            }
        }
        let units: Vec<_> = translation_unit::contexts(&self.model)
            .into_iter()
            .filter(|ctx| affected.contains(&ctx.fingerprint()))
            .collect();
        let mut previous = HashMap::new();
        let mut detached = Vec::new();
        for (key, summary) in &mut self.summaries {
            summary.contexts.retain(|id| !affected.contains(id));
            if summary.contexts.is_empty() {
                detached.push(key.clone());
            }
        }
        for key in detached {
            if let Some(summary) = self.summaries.remove(&key) {
                previous.insert(key, summary);
            }
        }
        let (updated, _) = translation_unit::index(
            &self.model,
            &units,
            &self.overlays,
            &previous,
            &mut self.summaries,
        );
        let count = updated
            .values()
            .filter(|s| s.abs_path == abs)
            .map(|s| s.functions.len())
            .sum();
        let only_body = units.len() == 1
            && units[0].source == abs
            && previous.len() == updated.len()
            && previous.iter().all(|(key, old)| {
                key == &rel
                    || updated
                        .get(key)
                        .is_some_and(|new| old.parse_hash == new.parse_hash)
            });
        for (key, summary) in updated {
            if self.overlays.is_empty()
                && previous.get(&key).is_none_or(|s| {
                    s.parse_hash != summary.parse_hash || s.content_hash != summary.content_hash
                })
            {
                self.cache_writer.schedule_dirty(
                    &self.cache_dir,
                    self.cache_hash,
                    key.clone(),
                    summary.clone(),
                );
            }
            self.summaries.insert(key, summary);
        }
        self.browse.clear();
        if only_body {
            if let (Some(old), Some(new)) = (previous.get(&rel), self.summaries.get(&rel)) {
                self.last_change_fast_patched = self.graph.try_patch_single_file(
                    &rel,
                    old,
                    new,
                    &self.su_stacks,
                    &self.summaries,
                );
            }
        }
        if !self.last_change_fast_patched {
            self.graph = SymbolGraph::build(&self.model, &self.summaries, &self.su_stacks);
        }
        Ok((count, started.elapsed().as_millis() as u64))
    }

    /// Explicit membership wins over a parent folder's compilation database.
    pub fn select_file_target(&mut self, file: &str) -> Result<Option<IndexReadyPayload>, String> {
        let path = self.absolute(file);
        if let Some(index) = crate::build_context::select(&self.model, &path) {
            if index != self.model.active_target_index {
                let name = self.model.targets[index].name.clone();
                return self.switch_target(&name).map(Some);
            }
        }
        Ok(None)
    }

    pub fn switch_target(&mut self, target_name: &str) -> Result<IndexReadyPayload, String> {
        let started = Instant::now();
        self.flush_cache();
        let idx = self
            .model
            .targets
            .iter()
            .position(|t| t.name == target_name)
            .ok_or_else(|| format!("Target not found: {}", target_name))?;
        crate::build_context::activate(&mut self.model,idx);
        let cache_dir = self.cache_root.clone();
        let model = self.model.clone();
        let (new_engine, mut payload) = Self::build_from_model(model, cache_dir, |_| {});
        let overlays=std::mem::take(&mut self.overlays);
        *self = new_engine;
        for (path, text) in overlays {
            if self.summaries.values().any(|s|s.abs_path == path) {
                self.did_change_file(&normalize_slash(&path),Some(&text))?;
            } else { self.overlays.insert(path,text); }
        }
        payload.elapsed_ms = started.elapsed().as_millis() as u64;
        Ok(payload)
    }

    pub fn synthesize_cdb(&self, out_dir: Option<&Path>) -> Result<PathBuf, String> {
        let target_dir = out_dir
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| self.cache_dir.join("cdb"));
        synthesize_compile_commands(&self.model, None, &target_dir)
    }

    pub fn resolve_at_cursor(
        &self,
        file_path: &str,
        line_1based: usize,
        col_0based: usize,
    ) -> CursorResolveResponse {
        self.browse
            .get(&self.absolute(file_path))
            .unwrap_or(&self.graph)
            .resolve_at_cursor(file_path, line_1based, col_0based)
    }

    pub fn call_sites(&self, caller: &str) -> Option<&[crate::types::CallSite]> {
        self.graph_for(caller)
            .call_sites
            .get(caller)
            .map(Vec::as_slice)
    }

    pub fn get_butterfly_slice(
        &self,
        center_symbol_id: &str,
        upstream_depth: usize,
        downstream_depth: usize,
        max_nodes_per_side: usize,
        include_bind_edges: bool,
    ) -> Option<ButterflySliceResponse> {
        self.graph_for(center_symbol_id).get_butterfly_slice(
            center_symbol_id,
            upstream_depth,
            downstream_depth,
            max_nodes_per_side,
            include_bind_edges,
        )
    }

    pub fn list_entries(&self) -> &[FeatureEntryDto] {
        &self.graph.entries
    }

    pub fn get_feature_chain(
        &self,
        root_symbol_id: &str,
        max_depth: usize,
        layer_overrides: &HashMap<String, ArchLayer>,
        su_text: Option<&str>,
    ) -> Result<FeatureChainResponse, String> {
        let extra_su = su_text.map(parse_su_text).unwrap_or_default();
        build_feature_chain(
            self.graph_for(root_symbol_id),
            &self.model,
            root_symbol_id,
            max_depth,
            80,
            layer_overrides,
            &extra_su,
        )
    }

    pub fn export_porting_bundle(
        &self,
        root_symbol_id: &str,
        layer_overrides: &HashMap<String, ArchLayer>,
        export_dir: Option<&Path>,
    ) -> Result<PortingBundleResponse, String> {
        generate_porting_bundle(
            &self.graph,
            &self.model,
            root_symbol_id,
            layer_overrides,
            export_dir,
        )
    }

    pub fn codelens_for_file(&self, file_path: &str) -> Vec<CodeLensItemDto> {
        self.browse
            .get(&self.absolute(file_path))
            .unwrap_or(&self.graph)
            .codelens_for_file(file_path)
    }

    pub fn search_symbols(&self, query: &str, limit: usize) -> Vec<SymbolNodeDto> {
        let q = query.trim().to_ascii_lowercase();
        let mut hits: Vec<(&SymbolNodeDto, i32)> = self
            .graph
            .nodes
            .values()
            .filter(|n| !n.is_external)
            .filter_map(|n| {
                let low_name = n.name.to_ascii_lowercase();
                if q.is_empty() {
                    Some((n, 0))
                } else if low_name == q {
                    Some((n, 100))
                } else if low_name.starts_with(&q) {
                    Some((n, 80))
                } else if low_name.contains(&q) || n.file.to_ascii_lowercase().contains(&q) {
                    Some((n, 40))
                } else {
                    None
                }
            })
            .collect();
        hits.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.name.cmp(&b.0.name)));
        hits.into_iter()
            .take(limit)
            .map(|(n, _)| n.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{DomainProfile, EdgeRelationType};
    use std::fs;

    #[test]
    fn test_phase2_multi_domain_static_isolation_callbacks_linux_and_cpp() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("drivers")).unwrap();
        fs::create_dir_all(root.join("cpp")).unwrap();

        // Kbuild so LinuxKernel rules trigger as well
        fs::write(
            root.join("Kbuild"),
            "obj-y += drivers/drv_a.o drivers/drv_b.o cpp/transport.o\n",
        )
        .unwrap();

        // Two files both defining `static void helper_hw(void)` - MUST NOT collide!
        fs::write(
            root.join("drivers/drv_a.c"),
            r#"
typedef void (*cb_t)(int);
static cb_t g_cb_a;

static void helper_hw(void) {}

void drv_a_on_rx(int st) {
    helper_hw();
}

static void ll_bind_a(cb_t fn) {
    g_cb_a = fn;
}

void drv_a_reg(cb_t fn) {
    ll_bind_a(fn);
}

void drv_a_irq(void) {
    if (g_cb_a) {
        g_cb_a(0);
    }
}

void drv_a_init(void) {
    drv_a_reg(drv_a_on_rx);
}
"#,
        )
        .unwrap();

        fs::write(
            root.join("drivers/drv_b.c"),
            r#"
struct work_struct { int dummy; };
struct i2c_client { int addr; };
struct i2c_driver {
    int (*probe)(struct i2c_client *);
};

static void helper_hw(void) {}

static void touch_work_fn(struct work_struct *w) {
    helper_hw();
}

static struct work_struct g_touch_work;

static irqreturn_t touch_irq_handler(int irq, void *dev_id) {
    schedule_work(&g_touch_work);
    return 0;
}

static int touch_probe(struct i2c_client *cli) {
    INIT_WORK(&g_touch_work, touch_work_fn);
    devm_request_irq(cli, 10, touch_irq_handler, 0, "touch", cli);
    return 0;
}

static struct i2c_driver touch_driver = {
    .probe = touch_probe,
};
"#,
        )
        .unwrap();

        fs::write(
            root.join("cpp/transport.cpp"),
            r#"
class BusBase {
public:
    virtual void write_byte(int b) {}
};
class SpiBus : public BusBase {
public:
    void write_byte(int b) override {}
};
"#,
        )
        .unwrap();

        let storage = dir.path().join("storage");
        let (model, cache_dir, _) =
            WorkspaceEngine::prepare_model(root, Some(&storage), None, None);
        assert_eq!(model.domain_profile, DomainProfile::LinuxKernel);

        let (engine, ready) = WorkspaceEngine::build_from_model(model, cache_dir, |_| {});
        assert!(ready.total_symbols >= 9);

        // 1. Static isolation check: drv_a_on_rx -> tu:drivers/drv_a.c#helper_hw (NOT drv_b.c!)
        let on_rx_id = engine
            .graph
            .nodes
            .keys()
            .find(|id| id.contains("drv_a_on_rx"))
            .unwrap()
            .clone();
        let on_rx_slice = engine.get_butterfly_slice(&on_rx_id, 1, 2, 20, true).unwrap();
        assert!(
            on_rx_slice
                .downstream_nodes
                .iter()
                .all(|n| n.file == "drivers/drv_a.c"),
            "static helper_hw must strictly stay in drivers/drv_a.c!"
        );

        // 2. Multi-hop callback: drv_a_irq -> drv_a_on_rx
        assert!(on_rx_slice
            .upstream_nodes
            .iter()
            .any(|n| n.name == "drv_a_irq"));

        // 3. Linux Kernel ops + request_irq + INIT_WORK/schedule_work
        let probe_id = engine
            .graph
            .nodes
            .keys()
            .find(|id| id.contains("touch_probe"))
            .unwrap()
            .clone();
        let probe_slice = engine.get_butterfly_slice(&probe_id, 1, 2, 20, true).unwrap();
        assert!(
            probe_slice
                .upstream_nodes
                .iter()
                .any(|n| n.id.starts_with("virt:ops:i2c_driver.probe")),
            "Linux i2c_driver.probe virtual trigger must be in touch_probe upstream!"
        );

        let irq_id = engine
            .graph
            .nodes
            .keys()
            .find(|id| id.contains("touch_irq_handler"))
            .unwrap()
            .clone();
        let irq_slice = engine.get_butterfly_slice(&irq_id, 1, 2, 20, true).unwrap();
        assert!(
            irq_slice
                .downstream_nodes
                .iter()
                .any(|n| n.name == "touch_work_fn"),
            "schedule_work(&g_touch_work) must stitch to touch_work_fn!"
        );

        // 4. C++ virtual dispatch: BusBase::write_byte -> SpiBus::write_byte
        let base_write = engine
            .graph
            .nodes
            .keys()
            .find(|id| id.contains("BusBase::write_byte"))
            .unwrap()
            .clone();
        let cpp_slice = engine.get_butterfly_slice(&base_write, 1, 1, 20, true).unwrap();
        assert!(cpp_slice
            .edges
            .iter()
            .any(|e| e.relation_type == EdgeRelationType::VirtualCall));

        // 5. Cursor resolution latency < 5ms
        let t0 = Instant::now();
        let cur = engine.resolve_at_cursor("drivers/drv_a.c", 27, 4);
        assert!(cur.focus_symbol.is_some());
        assert!(t0.elapsed().as_millis() < 5);

        // 6. Second open hits 100% cache!
        let (model2, cache_dir2, _) =
            WorkspaceEngine::prepare_model(root, Some(&storage), None, None);
        let (_, ready2) = WorkspaceEngine::build_from_model(model2, cache_dir2, |_| {});
        assert_eq!(ready2.cache_hit_count, ready2.total_files);
    }

    #[test]
    fn test_inline_ifdef_inside_call_args_resolved_in_engine() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("src/usbd_core.c"),
            "void USBD_Init(void *dev, int core_id, void *desc) { (void)dev; (void)core_id; (void)desc; }\n",
        )
        .unwrap();
        fs::write(
            root.join("src/app.c"),
            r#"
extern void USBD_Init(void *dev, int core_id, void *desc);
static int g_dev, g_desc;
int main(void) {
    USBD_Init(&g_dev,
#ifdef USE_USB_OTG_HS
              1,
#else
              0,
#endif
              &g_desc);
    return 0;
}
"#,
        )
        .unwrap();

        let tmp_cache = tempfile::tempdir().unwrap();
        let (model, cache_dir, _) =
            WorkspaceEngine::prepare_model(root, Some(tmp_cache.path()), None, None);
        let (engine, _) = WorkspaceEngine::build_from_model(model, cache_dir, |_| {});
        let main_node = engine
            .graph
            .nodes
            .values()
            .find(|n| n.name == "main")
            .expect("main() must exist");
        let usbd_init_node = engine
            .graph
            .nodes
            .values()
            .find(|n| n.name == "USBD_Init")
            .expect("USBD_Init() must exist");
        let has_edge = engine
            .graph
            .edges
            .values()
            .any(|e| e.source == main_node.id && e.target == usbd_init_node.id);
        assert!(has_edge, "main -> USBD_Init edge must be resolved despite inline #ifdef!");
    }

    #[test]
    fn test_target_header_closure_filters_unrelated_sdk_and_loads_external_inc() {
        let dir = tempfile::tempdir().unwrap();
        let sdk = dir.path();
        fs::create_dir_all(sdk.join("Libraries/MH2030B/inc")).unwrap();
        fs::create_dir_all(sdk.join("Libraries/MH2020/inc")).unwrap();
        fs::create_dir_all(sdk.join("Demos/IAP/src")).unwrap();

        // Active chip headers (with include guards and nested #include + chip selector)
        fs::write(
            sdk.join("Libraries/MH2030B/inc/mh20xx_dispatch.h"),
            r#"
#ifndef MH20XX_DISPATCH_H
#define MH20XX_DISPATCH_H
#if defined(MH2030B)
#include "mh2030b.h"
#elif defined(MH2020)
#include "mh2020.h"
#endif
#endif
"#,
        )
        .unwrap();

        fs::write(
            sdk.join("Libraries/MH2030B/inc/mh2030b.h"),
            r#"
#ifndef MH2030B_H
#define MH2030B_H
#define CHIP_BUF_LEN 128
typedef struct {
    unsigned char buf[CHIP_BUF_LEN];
} chip_frame_t;
static inline void chip_30b_kick(void) {}
#endif
"#,
        )
        .unwrap();

        // Unrelated chip headers (must NOT be indexed!)
        fs::write(
            sdk.join("Libraries/MH2020/inc/mh2020.h"),
            "#ifndef MH2020_H\n#define MH2020_H\n#define CHIP_BUF_LEN 9999\nstatic inline void chip_20_dead(void) {}\n#endif\n",
        )
        .unwrap();
        for i in 0..20 {
            fs::write(
                sdk.join(format!("Libraries/MH2020/inc/unrelated_{}.h", i)),
                format!("static inline void dead_fn_{}(void) {{}}\n", i),
            )
            .unwrap();
        }

        // Unincluded header sitting inside active include dir (for lazy open test)
        let extra_hdr = sdk.join("Libraries/MH2030B/inc/extra_util.h");
        fs::write(
            &extra_hdr,
            "#ifndef EXTRA_UTIL_H\n#define EXTRA_UTIL_H\nstatic inline int util_add(int a, int b) { return a + b; }\n#endif\n",
        )
        .unwrap();

        // Demo source + Keil .uvprojx pointing to external ../../Libraries/MH2030B/inc
        fs::write(
            sdk.join("Demos/IAP/src/main.c"),
            r#"
#include "mh20xx_dispatch.h"
int main(void) {
    chip_frame_t f;
    chip_30b_kick();
    return sizeof(f);
}
"#,
        )
        .unwrap();

        fs::write(
            sdk.join("Demos/IAP/iap.uvprojx"),
            r#"<?xml version="1.0" encoding="UTF-8" standalone="no" ?>
<Project>
  <Targets>
    <Target>
      <TargetName>MH2030B_IAP</TargetName>
      <TargetOption>
        <TargetCommonOption><uAC6>0</uAC6></TargetCommonOption>
        <TargetArmAds>
          <Cads>
            <VariousControls>
              <Define>MH2030B,USE_STDPERIPH_DRIVER</Define>
              <IncludePath>..\..\Libraries\MH2030B\inc</IncludePath>
            </VariousControls>
          </Cads>
        </TargetArmAds>
      </TargetOption>
      <Groups>
        <Group>
          <GroupName>App</GroupName>
          <Files>
            <File><FilePath>.\src\main.c</FilePath></File>
          </Files>
        </Group>
      </Groups>
    </Target>
  </Targets>
</Project>
"#,
        )
        .unwrap();

        // Case 1: Open sub-project `Demos/IAP` -> external `../../Libraries/MH2030B/inc` headers MUST be indexed!
        let storage1 = dir.path().join(".storage1");
        let (model1, cache1, _) =
            WorkspaceEngine::prepare_model(&sdk.join("Demos/IAP"), Some(&storage1), None, None);
        let (mut engine1, ready1) = WorkspaceEngine::build_from_model(model1, cache1, |_| {});

        assert_eq!(ready1.total_files, 3, "Only main.c + mh20xx_dispatch.h + mh2030b.h should be indexed");
        assert!(engine1.graph.nodes.values().any(|n| n.name == "chip_30b_kick"));
        assert!(!engine1.graph.nodes.values().any(|n| n.name == "chip_20_dead"));
        assert!(!engine1.graph.nodes.values().any(|n| n.name == "util_add"));
        assert_eq!(engine1.graph.const_map.get("CHIP_BUF_LEN"), Some(&128));

        // On-demand lazy indexing when cursor opens unindexed `extra_util.h`
        let extra_str = extra_hdr.to_string_lossy().to_string();
        assert!(engine1.ensure_file_indexed(&extra_str));
        let cur = engine1.resolve_at_cursor(&extra_str, 3, 20);
        assert_eq!(cur.focus_symbol.as_ref().map(|s| s.name.as_str()), Some("util_add"));

        // Case 2: Open full SDK root -> still ONLY indexes active Keil target closure (3 files, NOT 20 unrelated headers!)
        let storage2 = dir.path().join(".storage2");
        let (model2, cache2, _) = WorkspaceEngine::prepare_model(sdk, Some(&storage2), None, None);
        let (_, ready2) = WorkspaceEngine::build_from_model(model2, cache2, |_| {});
        assert_eq!(ready2.total_files, 3, "SDK root open must NOT scan 20 unrelated chip headers");

        // Warm open hits 100% cache
        let (model3, cache3, _) = WorkspaceEngine::prepare_model(sdk, Some(&storage2), None, None);
        let (_, ready3) = WorkspaceEngine::build_from_model(model3, cache3, |_| {});
        assert_eq!(ready3.cache_hit_count, ready3.total_files);
    }

    #[test]
    fn test_incremental_fast_patch_equivalence_and_async_cache() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("inc")).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();

        fs::write(
            root.join("inc/common.h"),
            r#"
#ifndef COMMON_H
#define COMMON_H
typedef struct { int x; int y; } point_t;
extern point_t g_pt;
void leaf_a(void);
void leaf_b(void);
#endif
"#,
        )
        .unwrap();

        fs::write(
            root.join("src/leaf.c"),
            r#"
#include "common.h"
point_t g_pt;
void leaf_a(void) { g_pt.x = 1; }
void leaf_b(void) { g_pt.y = 2; }
"#,
        )
        .unwrap();

        let app_c = root.join("src/app.c");
        let app_v1 = r#"
#include "common.h"
int main(void) {
    leaf_a();
    return 0;
}
"#;
        fs::write(&app_c, app_v1).unwrap();

        let storage = dir.path().join(".storage");
        let (model, cache_dir, _) =
            WorkspaceEngine::prepare_model(root, Some(&storage), None, None);
        let (mut engine, _) = WorkspaceEngine::build_from_model(model, cache_dir, |_| {});

        // 1. Repeated save with identical content -> instant no-op short-circuit
        engine.did_change_file(&app_c.to_string_lossy(), None).unwrap();
        assert!(engine.last_change_fast_patched());

        // 2. Edit function body only (switch leaf_a -> leaf_b, add local stack array) -> MUST hit fast-path!
        let app_v2 = r#"
#include "common.h"
int main(void) {
    unsigned char scratch[64];
    scratch[0] = 1;
    leaf_b();
    return scratch[0];
}
"#;
        fs::write(&app_c, app_v2).unwrap();
        engine.did_change_file(&app_c.to_string_lossy(), None).unwrap();
        assert!(
            engine.last_change_fast_patched(),
            "Body-only edit in .c must take O(1-file) fast-patch path!"
        );

        // Verify strict equivalence against fresh full SymbolGraph::build
        let full = SymbolGraph::build(&engine.model, &engine.summaries, &engine.su_stacks);
        assert_eq!(engine.graph.nodes.len(), full.nodes.len());
        for (id, full_node) in &full.nodes {
            let patched_node = engine.graph.nodes.get(id).expect("node id mismatch");
            assert_eq!(patched_node.stack_bytes, full_node.stack_bytes);
            assert_eq!(patched_node.line_start, full_node.line_start);
            assert_eq!(patched_node.line_end, full_node.line_end);
            assert_eq!(
                patched_node.unexpanded_incoming_count,
                full_node.unexpanded_incoming_count
            );
            assert_eq!(
                patched_node.unexpanded_outgoing_count,
                full_node.unexpanded_outgoing_count
            );
        }
        let edge_sig = |g: &SymbolGraph| -> HashSet<(String, String, Option<usize>)> {
            g.edges
                .values()
                .map(|e| (e.source.clone(), e.target.clone(), e.call_site_line))
                .collect()
        };
        assert_eq!(edge_sig(&engine.graph), edge_sig(&full));

        // 3. Edit global interface (add new function) -> MUST safely fall back to full rebuild
        let app_v3 = r#"
#include "common.h"
void extra_helper(void) { leaf_a(); }
int main(void) {
    extra_helper();
    leaf_b();
    return 0;
}
"#;
        fs::write(&app_c, app_v3).unwrap();
        engine.did_change_file(&app_c.to_string_lossy(), None).unwrap();
        assert!(
            !engine.last_change_fast_patched(),
            "Adding a new function must fall back to full SymbolGraph::build"
        );
        assert!(engine.graph.nodes.values().any(|n| n.name == "extra_helper"));

        // 4. Flush async cache writer and verify next warm open hits 100% cache with updated content
        engine.flush_cache();
        let (model_warm, cache_warm, _) =
            WorkspaceEngine::prepare_model(root, Some(&storage), None, None);
        let (engine_warm, ready_warm) =
            WorkspaceEngine::build_from_model(model_warm, cache_warm, |_| {});
        assert_eq!(ready_warm.cache_hit_count, ready_warm.total_files);
        assert!(engine_warm.graph.nodes.values().any(|n| n.name == "extra_helper"));
    }

    #[test]
    fn test_config_header_macro_conditional_include_survives_cold_warm_and_edit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("inc")).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();

        fs::write(
            root.join("inc/usb_conf.h"),
            "#ifndef USB_CONF_H\n#define USB_CONF_H\n#define USE_USB_OTG_FS 1\n#endif\n",
        )
        .unwrap();
        fs::write(
            root.join("inc/usb_fs.h"),
            "#ifndef USB_FS_H\n#define USB_FS_H\nvoid usb_fs_start(void);\n#endif\n",
        )
        .unwrap();
        let app_c = root.join("src/app.c");
        fs::write(
            &app_c,
            r#"#include "usb_conf.h"
#ifdef USE_USB_OTG_FS
#include "usb_fs.h"
#endif
void usb_fs_start(void) {}
int main(void) {
#ifdef USE_USB_OTG_FS
    usb_fs_start();
#endif
    return 0;
}
"#,
        )
        .unwrap();

        let cdb = serde_json::json!([{
            "directory": root.to_string_lossy(),
            "file": app_c.to_string_lossy(),
            "arguments": ["arm-none-eabi-gcc", "-DMH2420", "-Iinc", "-c", "src/app.c"]
        }]);
        fs::write(root.join("compile_commands.json"), cdb.to_string()).unwrap();

        let storage = dir.path().join("storage");
        let (model1, cache1, _) = WorkspaceEngine::prepare_model(root, Some(&storage), None, None);
        let (mut engine1, _) = WorkspaceEngine::build_from_model(model1, cache1, |_| {});
        assert!(
            engine1.summaries.keys().any(|k| k.ends_with("usb_fs.h")),
            "Cold start BFS must converge and index usb_fs.h unlocked by usb_conf.h"
        );
        let app_summary = engine1
            .summaries
            .get("src/app.c")
            .expect("src/app.c summary must exist");
        assert!(
            app_summary.includes.iter().any(|i| i == "usb_fs.h"),
            "Cached src/app.c summary.includes must retain usb_fs.h"
        );

        let (model2, cache2, _) = WorkspaceEngine::prepare_model(root, Some(&storage), None, None);
        let (engine2, ready2) = WorkspaceEngine::build_from_model(model2, cache2, |_| {});
        assert_eq!(ready2.cache_hit_count, ready2.total_files);
        assert!(
            engine2.summaries.keys().any(|k| k.ends_with("usb_fs.h")),
            "Warm start cache hit must still retain usb_fs.h"
        );

        let old_main_line = engine1
            .graph
            .entries
            .iter()
            .find(|e| e.name == "main")
            .unwrap()
            .line_start;
        fs::write(
            &app_c,
            r#"#include "usb_conf.h"
#ifdef USE_USB_OTG_FS
#include "usb_fs.h"
#endif
void usb_fs_start(void) {}


int main(void) {
#ifdef USE_USB_OTG_FS
    usb_fs_start();
#endif
    return 0;
}
"#,
        )
        .unwrap();
        engine1.did_change_file("src/app.c", None).unwrap();
        let new_main_line = engine1
            .graph
            .entries
            .iter()
            .find(|e| e.name == "main")
            .unwrap()
            .line_start;
        assert_eq!(new_main_line, old_main_line + 2, "fast-patch must refresh entry line_start");
        let main_node = engine1.graph.nodes.values().find(|n| n.name == "main").unwrap();
        let fs_node = engine1.graph.nodes.values().find(|n| n.name == "usb_fs_start").unwrap();
        assert!(
            engine1.graph.edges.values().any(|e| e.source == main_node.id && e.target == fs_node.id),
            "did_change_file must retain config-header macro USE_USB_OTG_FS"
        );
    }

    #[test]
    fn test_config_header_ifndef_default_and_custom_guard_not_self_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("inc")).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();

        let cfg_h = root.join("inc/freertos_config.h");
        fs::write(
            &cfg_h,
            r#"#ifndef FREERTOS_CONFIG_H_INCLUDED
#define FREERTOS_CONFIG_H_INCLUDED
#ifndef MY_CFG_VAL
#define MY_CFG_VAL 1
#endif
#define configTOTAL_HEAP_SIZE 10240
#define TEMP_OPT 1
#endif
"#,
        )
        .unwrap();
        let app_c = root.join("src/app.c");
        fs::write(
            &app_c,
            r#"#include "freertos_config.h"
int main(void) { return configTOTAL_HEAP_SIZE; }
"#,
        )
        .unwrap();

        let cdb = serde_json::json!([{
            "directory": root.to_string_lossy(),
            "file": app_c.to_string_lossy(),
            "arguments": ["arm-none-eabi-gcc", "-DMH2420", "-Iinc", "-c", "src/app.c"]
        }]);
        fs::write(root.join("compile_commands.json"), cdb.to_string()).unwrap();

        let storage = dir.path().join("storage");
        let (model1, cache1, _) = WorkspaceEngine::prepare_model(root, Some(&storage), None, None);
        let (mut engine1, _) = WorkspaceEngine::build_from_model(model1, cache1, |_| {});
        let cfg_sum = engine1
            .summaries
            .get("inc/freertos_config.h")
            .expect("inc/freertos_config.h must be indexed");
        assert!(
            cfg_sum.all_defines.iter().any(|(k, _)| k == "MY_CFG_VAL"),
            "Cold start must not self-prune `#ifndef MY_CFG_VAL` in config header"
        );
        assert!(
            cfg_sum.all_defines.iter().any(|(k, _)| k == "configTOTAL_HEAP_SIZE"),
            "Cold start must not self-prune body inside `#ifndef *_INCLUDED` guard"
        );

        let (model2, cache2, _) = WorkspaceEngine::prepare_model(root, Some(&storage), None, None);
        let (engine2, ready2) = WorkspaceEngine::build_from_model(model2, cache2, |_| {});
        assert_eq!(ready2.cache_hit_count, ready2.total_files);
        let cfg_warm = engine2
            .summaries
            .get("inc/freertos_config.h")
            .expect("warm config summary");
        assert!(cfg_warm.all_defines.iter().any(|(k, _)| k == "MY_CFG_VAL"));
        assert!(cfg_warm.all_defines.iter().any(|(k, _)| k == "configTOTAL_HEAP_SIZE"));

        fs::write(
            &cfg_h,
            r#"#ifndef FREERTOS_CONFIG_H_INCLUDED
#define FREERTOS_CONFIG_H_INCLUDED
#ifndef MY_CFG_VAL
#define MY_CFG_VAL 2
#endif
#define configTOTAL_HEAP_SIZE 20480
#endif
"#,
        )
        .unwrap();
        engine1.did_change_file("inc/freertos_config.h", None).unwrap();
        let cfg_edited = engine1
            .summaries
            .get("inc/freertos_config.h")
            .expect("edited config summary");
        assert!(
            cfg_edited
                .all_defines
                .iter()
                .any(|(k, v)| k == "MY_CFG_VAL" && v.as_deref() == Some("2")),
            "Editing config header must retain updated `#ifndef MY_CFG_VAL`"
        );
        assert!(
            !cfg_edited.all_defines.iter().any(|(k, _)| k == "TEMP_OPT"),
            "Editing config header must drop removed TEMP_OPT"
        );
    }
}
