# ChainAnalysis-Plugins

> **面向嵌入式 C/C++、RTOS 与 Linux 驱动的 VS Code 全景调用链、隐式回调、函数上下文 与移植边界工作台**

`ChainAnalysis-Plugins` 将 **ChainAnalysis 的全景可视化工作台**（四层架构泳道、智能功能卡、功能导览、四生命线时序图、函数上下文、WCS 栈深热力图与一键移植打包）与 **Rust 常驻增量静态分析守护进程 (`flowsightd`)** 深度整合进 VS Code，**无需编译环境（Zero-Build）即可开箱即用**。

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

### 2. 函数上下文与调用图（`Alt+R`）
- 在 C/C++ 函数上按 `Alt+R` 查看**函数上下文**。业务归属分为框架归属、当前业务、其他关联业务和修改影响范围。展开阶段查看调用链，点击函数查看该层的源码步骤，点击步骤跳转源码。
- 从根目录、`build/**`、`out/**` 等位置发现 `compile_commands.json`，读取 `.clangd` 中的 `CompileFlags.CompilationDatabase`。按光标所在文件选择编译目标，头文件参考配置、同目录源文件和包含路径。不同目标的符号图和缓存隔离。
- 选中函数后先返回结构索引结果。对于有编译上下文的文件，后台用本地 clangd 的 `textDocument/ast` 查询函数范围，按接收对象类型校正 C++ 成员调用。clangd 会解析相关翻译单元和依赖头文件。编译参数适配与缓存均写入插件存储目录，工程的原始编译数据库保持不变。
- 选中 C++ 调用点会保留当前调用者和源码位置。引擎沿参数、局部别名、工厂返回值及构造函数成员绑定传递分支条件。直接选中共享函数定义时，保留不同调用者可能使用的实现。无法确定唯一虚调用目标时，光标停在调用者，图中保留候选。
- Qt 的 `SLOT(...)` 和 `&类名::方法名` 注册支持按方法名定位。注册行为与实际调用分开记录。
- 可通过 `FLOWSIGHT_CLANGD` 指定 clangd 可执行文件的绝对路径。默认查找 PATH 和 VS Code 的 clangd 扩展安装目录。没有可用 clangd 或请求失败时保留结构索引结果。
- Qt 工程可从常见的 `connect` 绑定反查槽和业务入口。条件、工厂分支及虚调用均为静态证据，动态对象和多设备组合可能产生多个候选。
- 建立工程基础索引后，按选中的函数反查调用者、表项和调度位置。框架归属依据源码中的对象、字段、实参和调用点推断，无需配置测试框架或固定命名。
- 支持静态操作表、按字段比较的命令表、按下标调用的函数指针数组、回调转发与前后置钩子、持久回调槽的注册和触发，以及各分支独立调用处理函数的简单 `switch`。表项支持指定字段和位置初始化。
- 当前业务按可求值的静态筛选条件标记。运行时输入未知时保留关联条目，只找到绑定时不补造调度路径。修改影响范围按关联条目去重，同一条目的多个阶段只计一次。
- 每个条目按阶段展示一条代表路径。步骤按源码排列，条件可能互斥。返回值的后续引用按变量名匹配，不能证明实际执行或完整数据流。切到**调用图**查看上下游关系，按 `Alt+L` 锁定焦点。
- 支持 **`Alt+L` 锁定焦点**、前进/后退历史栈、函数头 `CodeLens` 摘要，以及按需借用 VS Code 已激活的 `clangd` / `cpptools` LSP 补全调用边。

### 3. 免编译多工程感知与高精度静态分析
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
        APP["App.tsx"]
        BF["LiveButterflyView\n(光标跟随实时蝴蝶图)"]
        ST["StudioView\n(功能导览 / 无界画布 / 四层泳道 / 时序图)"]
        CTX["FunctionContextView\n(业务归属 / 到达路径 / 前后步骤)"]
    end

    subgraph RUST["Rust 常驻守护进程 (crates/)"]
        RPC["flowsightd\n(rpc_handlers.rs)"]
        DB["project_db.rs + cache_store.rs\n(免编译工程发现 + blake3 增量缓存)"]
        AST["preprocessor.rs + ast_parser.rs\n(宏分支裁剪 + tree-sitter-c/cpp)"]
        GRAPH["symbol_graph.rs + callback_solver.rs\n(四级作用域链接 + 异步回调缝合)"]
        PORT["stack_porting.rs\n(WCS 栈深 + 移植边界闭包)"]
        BIZ["business_context.rs\n(注册表与业务路径)"]
    end

    WEB <-->|"postMessage"| CF
    CF <--> DC
    EXT --> DC
    DC <-->|"JSON-RPC 2.0"| RPC
    RPC --> DB
    RPC --> AST
    RPC --> GRAPH
    RPC --> PORT
    GRAPH --> BIZ
    BF --> CTX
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
│   │       ├── business_context.rs # 注册表与业务路径
│   │       ├── cache_store.rs   # blake3 + bincode 增量缓存
│   │       └── engine.rs        # WorkspaceEngine 调度与增量单文件重解析
│   └── flowsightd/              # JSON-RPC 2.0 over stdio 常驻守护进程
├── extension/                   # VS Code 扩展宿主 (TypeScript)
│   ├── package.json             # 命令、视图、配置项定义 (chainanalysis.*)
│   └── src/                     # daemonClient / cursorFollower / entryTreeView / lspEnricher
├── webview-ui/                  # React + Vite + React Flow 前端
│   └── src/
│       └── components/
│           ├── relation/        # FunctionContextView 与 LiveButterflyView
│           └── flow/            # LayeredFlowView (模块总览与分层调用图)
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
| `ChainAnalysis: 切换函数上下文与调用图 (右侧分屏)` | `Alt+R` | 切换光标跟随的函数上下文面板 |
| `ChainAnalysis: 锁定 / 解锁焦点函数` | `Alt+L` | 锁定焦点以便跨文件自由阅读代码 |
| `ChainAnalysis: 打开全景架构与移植工作台` | — | 打开功能导览 / 无界画布 / 四层泳道 / 时序生命线 |
| `ChainAnalysis: 搜索任意函数并追踪双向调用链` | — | 全库搜索任意符号并展开调用与被调用链 |
| `ChainAnalysis: 一键导出独立移植源码包` | — | 导出核心 `.c/.h` 闭包与 `port_adapter.c` |

## License

MIT
