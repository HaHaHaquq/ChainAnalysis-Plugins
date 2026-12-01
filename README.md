# ChainAnalysis-Plugins

> **面向嵌入式 C/C++、RTOS 与 Linux 驱动的 VS Code 全景调用链、隐式回调、函数逻辑透视 (X-Ray) 与移植边界工作台**

`ChainAnalysis-Plugins` 将 **ChainAnalysis 的全景可视化工作台**（四层架构泳道、智能功能卡、功能导览、四生命线时序图、单函数逻辑透视、WCS 栈深热力图与一键移植打包）与 **Rust 常驻增量静态分析守护进程 (`flowsightd`)** 深度整合进 VS Code，**无需编译环境（Zero-Build）即可开箱即用**。

---

## 一、 核心能力

### 1. 全景调用链与移植工作台（Studio View）
- **四大核心视图一键切换**：
  - **功能导览（`STORY`）**：按阶段梳理核心执行故事、全局数据接力棒与文件概览；
  - **无界画布（`CANVAS`）**：智能功能卡（栈帧字节数、大栈告警、读写全局变量、内嵌代码切片、`+N` 子树折叠）+ **单击任意卡片双向全链路聚焦高亮**；
  - **四层架构泳道（`SWIMLANE`）**：`APP` / `CORE` / `CALLBACK` / `HAL` 四层真实泳道，支持**直接拖拽函数卡片跨泳道重新分层**并同步更新移植边界；
  - **时序生命线（`SEQUENCE`）**：4 条架构生命线跨层时序调用视图。
- **交互式避障连线与条件透视**：区分直接调用、函数指针绑定、异步回调流光动画、`__weak` 强弱符号覆写；点击任意连线查看**触发前置条件**、**回调注册溯源**并一键跳转到 VS Code 对应源码行。
- **WCS 最坏栈深体检 & 移植边界导出**：自动估算静态栈深并检测递归环、支持粘贴 GCC `-fstack-usage` (`.su`) 真实栈深校准、在编辑器生成 `port_<feature>_adapter.c` 骨架、一键导出独立移植源码包及 AI 深度移植 Prompt。

### 2. 独立「函数逻辑透视 (Function X-Ray)」
点击任意函数卡片右上角的 **`透视`** 按钮（或顶部栏「逻辑透视」），在右侧打开独立抽屉（不改变现有调用链层级），毫秒级看懂单个复杂函数的内部逻辑：
- **执行流程图 / 状态流转图（自适应）**：
  - **状态机函数**（如 `switch (ctx->machine)`）：自动提取前置门控、绘制交互式 **FSM 状态流转图**（带连线转移条件标签、双向边错开、右侧独立 `ERROR` 异常汇流总线与跨 `goto` 标签状态解析）；
  - **普通无 `switch` 函数**：自动识别 `while(1)` 主循环调度、多级早退守卫流水线（红标签侧挂不打断主干）、顺序步骤与 `for` 循环块。
- **逻辑骨架**：将数百行长函数压缩为粗粒度阶段大纲，支持开关**核心变量名**与**源码关键注释**，点击任意条目直跳源码行。
- **核心变量与出口**：自动过滤临时噪声变量，提炼驱动逻辑的核心读写变量画像以及所有 `return` / `goto` 统一出口。

### 3. 实时双向蝴蝶图（`Alt+R`）
- 光标停留在 C/C++ 函数定义、调用行或结构体函数指针成员上，右侧分屏（或底部面板）`< 5ms` 实时展示上游 `Called By / Ops Bound / Triggered By` 与下游 `Calls / Dispatches To`。
- 支持 **`Alt+L` 锁定焦点**、前进/后退历史栈、函数头 `CodeLens` 摘要，以及按需借用 VS Code 已激活的 `clangd` / `cpptools` LSP 补全调用边。

### 4. 免编译多工程感知与高精度静态分析
- 原生支持 `compile_commands.json`、Keil `.uvprojx`/`.uvproj`、IAR `.eww`/`.ewp`、GCC `Makefile`、Linux `Kbuild + .config`、EIDE `eide.yml`、静态 `CMakeLists.txt`、`c_cpp_properties.json` 及纯裸源码目录 `#include` 反向路径推导。
- 内置预处理条件分支裁剪（支持实参内嵌 `#ifdef` 保留行号与 `#undef`）+ `tree-sitter-c/cpp` 容错 AST 解析 + 4 级槽位不动点多跳异步回调缝合 + `blake3` / `bincode` 磁盘增量缓存。

---

## 二、 整体架构

```mermaid
flowchart LR
    subgraph VSC["VS Code Extension Host (extension/)"]
        EXT["extension.ts / entryTreeView.ts"]
        CF["cursorFollower.ts\n(Webview 双向消息桥 + LSP 增强)"]
        DC["daemonClient.ts\n(JSON-RPC 2.0 over stdio)"]
        ED["editorDecorations.ts\n(CodeLens / 跳转高亮)"]
    end

    subgraph WEB["React + React Flow Webview (webview-ui/)"]
        APP["App.tsx + useChainStore.ts"]
        BF["LiveButterflyView\n(光标跟随实时蝴蝶图)"]
        ST["StudioView\n(功能导览 / 无界画布 / 四层泳道 / 时序图)"]
        XR["FunctionXRayDrawer\n(独立函数逻辑透视: FSM / 步骤流 / 骨架 / 变量)"]
    end

    subgraph RUST["Rust 常驻守护进程 (crates/)"]
        RPC["flowsightd\n(rpc_handlers.rs)"]
        DB["project_db.rs + cache_store.rs\n(免编译工程发现 + blake3 增量缓存)"]
        AST["preprocessor.rs + ast_parser.rs\n(宏分支裁剪 + tree-sitter-c/cpp)"]
        GRAPH["symbol_graph.rs + callback_solver.rs\n(四级作用域链接 + 异步回调缝合)"]
        PORT["stack_porting.rs\n(WCS 栈深 + 移植边界闭包)"]
        XRAY["function_xray.rs\n(按需单函数 FSM / 骨架 / 变量透视)"]
    end

    WEB <-->|"postMessage"| CF
    CF <--> DC
    EXT --> DC
    DC <-->|"JSON-RPC 2.0"| RPC
    RPC --> DB
    RPC --> AST
    RPC --> GRAPH
    RPC --> PORT
    RPC --> XRAY
```

---

## 三、 目录结构

```text
ChainAnalysis-Plugins/
├── crates/
│   ├── flowsight-core/          # Rust 核心静态分析库
│   │   └── src/
│   │       ├── project_db.rs    # 多格式免编译工程发现 & #include 反向寻路
│   │       ├── preprocessor.rs  # 条件宏裁剪 & 实参内嵌 #ifdef 安全剥离
│   │       ├── ast_parser.rs    # tree-sitter-c/cpp 并行 AST 解析
│   │       ├── callback_solver.rs # 函数指针表 / 异步回调不动点求解
│   │       ├── symbol_graph.rs  # 四级作用域符号图 & 蝴蝶切片
│   │       ├── stack_porting.rs # WCS 栈深计算、.su 校准与移植闭包生成
│   │       ├── function_xray.rs # 单函数逻辑透视 (FSM / 步骤流 / 骨架 / 核心变量)
│   │       ├── cache_store.rs   # blake3 + bincode 增量缓存
│   │       └── engine.rs        # WorkspaceEngine 调度与增量单文件重解析
│   └── flowsightd/              # JSON-RPC 2.0 over stdio 常驻守护进程
├── extension/                   # VS Code 扩展宿主 (TypeScript)
│   ├── package.json             # 命令、视图、配置项定义 (chainanalysis.*)
│   └── src/                     # daemonClient / cursorFollower / entryTreeView / lspEnricher
├── webview-ui/                  # React + Vite + React Flow 前端
│   └── src/
│       ├── chain/               # ChainAnalysis 核心组件 (Swimlane / SmartFunctionNode / StoryGuide / Sequence)
│       └── components/
│           ├── relation/        # LiveButterflyView (实时双向蝴蝶图)
│           └── studio/          # StudioView & FunctionXRayDrawer (全景工作台 + 函数透视)
└── scripts/                     # VSIX 构建与校验脚本
```

---

## 四、 本地构建与打包

### 环境依赖
- Rust Toolchain (`cargo` >= 1.75)
- Node.js (>= 18) & `npm`

### Windows (PowerShell) 一键构建 VSIX
```powershell
# 1. 编译 Release 版 Rust 守护进程并放入扩展 bin 目录
cargo build --release -p flowsightd
New-Item -ItemType Directory -Force extension\bin\win32-x64 | Out-Null
Copy-Item -Force target\release\flowsightd.exe extension\bin\win32-x64\flowsightd.exe

# 2. 构建 Webview 前端 (输出到 extension/media)
npm --prefix webview-ui install
npm --prefix webview-ui run build

# 3. 编译 VS Code 扩展并打包 .vsix
npm --prefix extension install
npm --prefix extension run compile
Set-Location extension
npx vsce package --target win32-x64 --no-dependencies --out ..\chain-analysis-0.8.0-win32-x64.vsix
```

### 运行单元测试
```powershell
cargo test -p flowsight-core --lib
```

---

## 五、 常用快捷键与配置

| 命令 | 快捷键 | 说明 |
| :--- | :---: | :--- |
| `ChainAnalysis: 切换实时调用关系图 (右侧分屏)` | `Alt+R` | 开启/关闭光标跟随实时双向蝴蝶图 |
| `ChainAnalysis: 锁定 / 解锁焦点函数` | `Alt+L` | 锁定焦点以便跨文件自由阅读代码 |
| `ChainAnalysis: 打开全景架构与移植工作台` | — | 打开功能导览 / 无界画布 / 四层泳道 / 时序生命线 |
| `ChainAnalysis: 搜索任意函数并追踪双向调用链` | — | 全库搜索任意符号并展开调用与被调用链 |
| `ChainAnalysis: 一键导出独立移植源码包` | — | 导出核心 `.c/.h` 闭包与 `port_adapter.c` |

## License

MIT
