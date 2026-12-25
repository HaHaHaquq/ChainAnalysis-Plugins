//! On-demand Clang syntax trees via clangd's textDocument/ast extension.
//! One isolated process per active database. Never run build commands.
use crate::{
    project_db::{normalize_slash, read_text_auto},
    types::*,
    WorkspaceEngine,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc, Mutex},
    time::Duration,
};

#[derive(Default, Clone)]
pub(crate) struct Session(Arc<Mutex<State>>);
#[derive(Default)]
struct State {
    client: Option<Client>,
    cache: HashMap<String, Ast>,
    failed: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Method {
    pub range: CallRange,
    pub name: String,
    pub receiver_type: String,
    pub in_lambda: bool,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Ast {
    pub kind: String,
    pub methods: Vec<Method>,
    pub calls: usize,
    pub diagnostics: Vec<String>,
}
pub struct Job {
    session: Session,
    id: String,
    path: PathBuf,
    text: String,
    range: Value,
    cpp: bool,
    root: PathBuf,
    db: PathBuf,
    target: Option<BuildTarget>,
    name: String,
}

fn executable() -> Option<PathBuf> {
    let bin = if cfg!(windows) {
        "clangd.exe"
    } else {
        "clangd"
    };
    if let Some(path) = std::env::var_os("FLOWSIGHT_CLANGD").map(PathBuf::from) {
        return (path.is_absolute() && path.is_file()).then_some(path);
    }
    if let Some(path) = std::env::var_os("PATH").and_then(|v| {
        std::env::split_paths(&v)
            .filter(|d| d.is_absolute())
            .map(|d| d.join(bin))
            .find(|p| p.is_file())
    }) {
        return Some(path);
    }
    let root = if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?)
    } else {
        PathBuf::from(std::env::var_os("HOME")?).join(if cfg!(target_os = "macos") {
            "Library/Application Support"
        } else {
            ".config"
        })
    };
    let dir = root.join("Code/User/globalStorage/llvm-vs-code-extensions.vscode-clangd/install");
    walkdir::WalkDir::new(dir)
        .max_depth(5)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file() && e.file_name() == bin)
        .map(|e| e.into_path())
        .max()
}

fn uri(p: &Path) -> String {
    let s = normalize_slash(p);
    let mut out = if s.starts_with('/') {
        "file://".to_owned()
    } else {
        "file:///".to_owned()
    };
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_./:~".contains(&b) {
            out.push(b as char)
        } else {
            out.push_str(&format!("%{b:02X}"))
        }
    }
    out
}

// Reconstruct semantic flags only. Do not pass plugin, output or arbitrary driver flags.
fn command(ctx: &CompileContext) -> Value {
    let compiler = ctx.arguments.first().map(String::as_str).unwrap_or("clang");
    let lower = compiler.to_ascii_lowercase();
    let mut args = vec![compiler.to_string()];
    if let Some(t) = &ctx.toolchain_target {
        args.push(format!("--target={t}"))
    } else if lower.contains("mingw") {
        let arch = if lower.contains("i686") || lower.contains("mingw32_") {
            "i686"
        } else {
            "x86_64"
        };
        args.push(format!("--target={arch}-w64-windows-gnu"));
    } else if lower.contains("arm-none-eabi") {
        args.push("--target=arm-none-eabi".into());
    }
    if let Some(lang) = &ctx.language {
        args.extend(["-x".into(), lang.clone()]);
    }
    for a in &ctx.arguments {
        if a.starts_with("-std=")
            || a.starts_with("-mcpu=")
            || a.starts_with("-march=")
            || a.starts_with("-mfpu=")
            || a.starts_with("-mfloat-abi=")
            || matches!(
                a.as_str(),
                "-mthumb"
                    | "-m32"
                    | "-m64"
                    | "-fshort-enums"
                    | "-fshort-wchar"
                    | "-fms-extensions"
                    | "-nostdinc"
                    | "-nostdinc++"
            )
        {
            args.push(a.clone());
        }
    }
    if lower.contains("mingw")
        && ctx.source.extension().is_some_and(|s| s != "c")
        && !args.iter().any(|a| a.starts_with("-std="))
    {
        args.push("-std=gnu++17".into());
    }
    for (flag, dirs) in [
        ("-iquote", &ctx.quote_dirs),
        ("-I", &ctx.include_dirs),
        ("-isystem", &ctx.system_dirs),
    ] {
        for dir in dirs {
            args.extend([flag.into(), normalize_slash(dir)]);
        }
    }
    for (k, v) in &ctx.defines {
        args.push(
            v.as_ref()
                .map_or_else(|| format!("-D{k}"), |s| format!("-D{k}={s}")),
        );
    }
    for k in &ctx.undefines {
        args.push(format!("-U{k}"));
    }
    for f in &ctx.forced_includes {
        args.extend(["-include".into(), f.clone()]);
    }
    args.push(normalize_slash(&ctx.source));
    json!({"file":normalize_slash(&ctx.source),"directory":normalize_slash(&ctx.directory),"arguments":args})
}

fn receive(r: &mut impl BufRead) -> Option<Value> {
    let mut size = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if line.trim().is_empty() {
            break;
        }
        if let Some(v) = line.strip_prefix("Content-Length:") {
            size = v.trim().parse::<usize>().ok();
        }
    }
    let mut bytes = vec![0; size.filter(|s| *s <= 32 * 1024 * 1024)?];
    r.read_exact(&mut bytes).ok()?;
    serde_json::from_slice(&bytes).ok()
}

struct Client {
    child: Child,
    rx: mpsc::Receiver<Value>,
    opened: VecDeque<String>,
    errors: HashMap<String, Vec<String>>,
    seq: u64,
}
impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Client {
    fn start(root: &Path, db: &Path, target: &BuildTarget) -> Result<Self, String> {
        let exe = executable().ok_or("clangd unavailable")?;
        fs::create_dir_all(db).map_err(|e| e.to_string())?;
        let commands: Vec<_> = target.compile_contexts.iter().map(command).collect();
        fs::write(
            db.join("compile_commands.json"),
            serde_json::to_vec(&commands).unwrap(),
        )
        .map_err(|e| e.to_string())?;
        let mut cmd = Command::new(exe);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let mut child = cmd
            .arg(format!("--compile-commands-dir={}", normalize_slash(db)))
            .args([
                "--background-index=0",
                "--pch-storage=memory",
                "--enable-config=false",
                "--clang-tidy=0",
                "--log=error",
                "-j=2",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut r = BufReader::new(child.stdout.take().unwrap());
        let (tx, rx) = mpsc::sync_channel(16);
        std::thread::spawn(move || {
            while let Some(msg) = receive(&mut r) {
                if tx.send(msg).is_err() {
                    break;
                }
            }
        });
        let mut c = Client {
            child,
            rx,
            opened: VecDeque::new(),
            errors: HashMap::new(),
            seq: 0,
        };
        c.request(
            "initialize",
            json!({"processId":std::process::id(),"rootUri":uri(root),"capabilities":{}}),
        )?;
        c.send(json!({"jsonrpc":"2.0","method":"initialized","params":{}}))?;
        Ok(c)
    }
    fn send(&mut self, msg: Value) -> Result<(), String> {
        let buf = serde_json::to_vec(&msg).unwrap();
        let w = self.child.stdin.as_mut().ok_or("clangd stdin closed")?;
        write!(w, "Content-Length: {}\r\n\r\n", buf.len())
            .and_then(|_| w.write_all(&buf))
            .and_then(|_| w.flush())
            .map_err(|e| e.to_string())
    }
    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.seq += 1;
        self.send(json!({"jsonrpc":"2.0","id":self.seq,"method":method,"params":params}))?;
        let until = std::time::Instant::now() + Duration::from_secs(18);
        loop {
            let mut msg = self
                .rx
                .recv_timeout(until.saturating_duration_since(std::time::Instant::now()))
                .map_err(|e| format!("clangd: {e}"))?;
            if msg["method"] == "textDocument/publishDiagnostics" {
                let p = &msg["params"];
                let errors = p["diagnostics"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|v| v["severity"] == 1)
                    .filter_map(|v| v["message"].as_str())
                    .take(3)
                    .map(String::from)
                    .collect();
                self.errors
                    .insert(p["uri"].as_str().unwrap_or("").into(), errors);
            }
            if msg["id"].as_u64() == Some(self.seq) {
                if msg.get("error").is_some() {
                    return Err(msg["error"].to_string());
                }
                return Ok(msg["result"].take());
            }
        }
    }
    fn ast(&mut self, job: &Job) -> Result<Ast, String> {
        let key = uri(&job.path);
        if !self.opened.contains(&key) {
            if self.opened.len() >= 3 {
                let old = self.opened.pop_front().unwrap();
                self.send(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":old}}}))?;
                self.errors.remove(&old);
            }
            self.send(
                json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{
                "uri":key,"languageId":if job.cpp {"cpp"}else{"c"},"version":1,"text":job.text}}}),
            )?;
            self.opened.push_back(key.clone());
        }
        let tree = self.request(
            "textDocument/ast",
            json!({"textDocument":{"uri":key},"range":job.range}),
        )?;
        let decl = find_decl(&tree, &job.name).ok_or("no matching Clang function declaration")?;
        let mut ast = Ast {
            kind: decl["kind"].as_str().unwrap_or_default().into(),
            methods: Vec::new(),
            calls: 0,
            diagnostics: self.errors.get(&key).cloned().unwrap_or_default(),
        };
        visit(decl, false, &mut ast);
        Ok(ast)
    }
}

fn children(v: &Value) -> impl Iterator<Item = &Value> {
    v["children"].as_array().into_iter().flatten()
}
fn find_decl<'a>(v: &'a Value, name: &str) -> Option<&'a Value> {
    if v["role"] == "declaration" && v["detail"] == name {
        return Some(v);
    }
    children(v).find_map(|node| find_decl(node, name))
}
fn visit(node: &Value, lambda: bool, ast: &mut Ast) {
    let kind = node["kind"].as_str().unwrap_or("");
    let nested = lambda || kind == "Lambda";
    if matches!(kind, "Call" | "CXXMemberCall" | "CXXOperatorCall") {
        ast.calls += 1;
    }
    if kind == "CXXMemberCall" {
        if let Some(m) = children(node).next().filter(|m| m["kind"] == "Member") {
            let r = &node["range"];
            let ty = children(m)
                .next()
                .and_then(|v| v["arcana"].as_str())
                .and_then(|s| s.split('\'').nth(1));
            if let (Some(ty), Some(name), Some(l), Some(c), Some(el), Some(ec)) = (
                ty,
                m["detail"].as_str(),
                r["start"]["line"].as_u64(),
                r["start"]["character"].as_u64(),
                r["end"]["line"].as_u64(),
                r["end"]["character"].as_u64(),
            ) {
                let range = CallRange {
                    line: l as usize + 1,
                    column: c as usize,
                    end_line: el as usize + 1,
                    end_column: ec as usize,
                };
                ast.methods.push(Method {
                    range,
                    name: name.into(),
                    receiver_type: ty.to_owned(),
                    in_lambda: nested,
                });
            }
        }
    }
    for child in children(node) {
        visit(child, nested, ast);
    }
}

impl WorkspaceEngine {
    pub fn clang_job(&self, id: &str) -> Option<Job> {
        let f = self.graph.func_meta.get(id)?;
        let summary = self.summaries.get(&f.file_key)?;
        let target = self.model.active_target()?;
        if target.compile_contexts.is_empty() {
            return None;
        }
        let path = summary.abs_path.clone();
        let text = self
            .overlays
            .get(&path)
            .cloned()
            .or_else(|| read_text_auto(&path))?;
        let end = text.lines().nth(f.line_end.checked_sub(1)?)?;
        let col = end
            .rfind('}')
            .map(|p| end[..=p].encode_utf16().count())
            .unwrap_or_else(|| end.encode_utf16().count());
        let range = json!({"start":{"line":f.name_line-1,"character":f.name_col},"end":{"line":f.line_end-1,"character":col}});
        let start = self
            .clang
            .0
            .try_lock()
            .map(|s| s.client.is_none() && s.failed.is_none())
            .unwrap_or(true);
        Some(Job {
            session: self.clang.clone(),
            id: id.into(),
            path,
            text,
            range,
            cpp: summary.is_cpp,
            root: self.model.root_dir.clone(),
            db: self.cache_dir.join("clang-ast"),
            target: start.then(|| target.clone()),
            name: f.name.clone(),
        })
    }
    pub fn matches_clang_job(&self, job: &Job) -> bool {
        Arc::ptr_eq(&self.clang.0, &job.session.0)
    }
}
impl Job {
    pub fn run(&self) -> Result<Ast, String> {
        let mut state = self.session.0.lock().map_err(|_| "clangd unavailable")?;
        if Arc::strong_count(&self.session.0) == 1 {
            return Err("target no longer active".into());
        }
        if let Some(r) = state.cache.get(&self.id) {
            return Ok(r.clone());
        }
        if let Some(err) = &state.failed {
            return Err(err.clone());
        }
        if state.client.is_none() {
            match Client::start(
                &self.root,
                &self.db,
                self.target.as_ref().ok_or("target changed")?,
            ) {
                Ok(c) => state.client = Some(c),
                Err(err) => {
                    state.failed = Some(err.clone());
                    return Err(err);
                }
            }
        }
        let result = state.client.as_mut().unwrap().ast(self);
        if let Ok(ast) = &result {
            if state.cache.len() >= 128 {
                state.cache.clear();
            }
            state.cache.insert(self.id.clone(), ast.clone());
        } else if result.as_ref().is_err_and(|e| e.starts_with("clangd:")) {
            state.client = None;
        }
        result
    }
}
