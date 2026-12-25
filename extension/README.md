# ChainAnalysis — 嵌入式 C/C++ 调用链、多重异步回调与移植边界工作台

专为**嵌入式 MCU / RTOS、Linux 内核驱动与通用 C/C++ 源码阅读/移植**打造的轻量 VS Code 扩展：融合 **Source Insight 风格的光标跟随实时双向调用关系图** 与 **ChainAnalysis 全景架构、最坏栈深（WCS）体检和一键移植打包工作台**，**0 编译配置即可离线秒开**。

## 核心能力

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
- **免编译多工程感知**：原生支持 `compile_commands.json`、Keil `.uvprojx`/`.uvproj`、IAR `.eww`/`.ewp`、静态 GCC `Makefile`、Linux `Kbuild + .config`、EIDE `eide.yml`、静态 `CMakeLists.txt`、`c_cpp_properties.json`；纯裸源码目录也可通过 `#include` 后缀反向推导 `-I` 路径。
- **隐式回调与多跳异步追踪**：
  - 静态结构体 `.ops` 表 / C++ 虚函数分发；
  - 4 级槽位不动点多跳异步回调传播（多层包装注册、配置结构体槽位拷贝、`request_irq` / `INIT_WORK` / `xTaskCreate` 等）；
  - 已修复实参内嵌 `#ifdef`（如 `USBD_Init(&dev, #ifdef USE_USB_OTG_HS ... #endif ...)`）断链与 `#undef` 宏污染问题。
- **全景工作台与全链路聚焦高亮**：
  - 功能导览 / 无界画布 / 四层架构泳道 / 时序生命线一键切换；
  - **单击画布任意节点自动高亮该节点的完整上下游链路**（无关分支淡化，单击空白处取消）；
  - 基于真实头文件 `struct / union / typedef` 推导的 WCS 最坏栈深热力图、递归环检测、`.su` 校准，以及一键导出 `port_<feature>_adapter.c` 与独立移植包。

## 轻量化与低 CPU 设计

- 内置 Rust 常驻守护进程（JSON-RPC 2.0 over `stdio`），`rayon` 限流并行（`cpus/2` 上限 6 核）+ `blake3` & `bincode` 增量缓存（存放在 VS Code 私有存储目录，零仓库污染），二次打开大工程 `< 50ms`，空闲 CPU `0%`。
- 调用层次提示复用 VS Code 已激活的 `clangd` / `cpptools` LSP（400ms 超时预算）。函数 AST 分析单独启动并复用本地 `clangd`。

## 快速开始

1. 用 VS Code 打开任意 C/C++ 工程（支持根目录、Keil / IAR / Makefile / CMake / Linux 源码）。
2. 左侧活动栏点击 **ChainAnalysis** 图标查看自动发现的功能入口与构建目标。
3. 在任意函数上按 `Alt+R` 打开函数上下文面板，按 `Alt+L` 锁定焦点，或通过命令面板打开 **全景架构与移植工作台**。

## 常用命令与快捷键

| 命令 | 快捷键 | 说明 |
| :--- | :---: | :--- |
| `ChainAnalysis: 切换函数上下文与调用图 (右侧分屏)` | `Alt+R` | 切换光标跟随的函数上下文面板 |
| `ChainAnalysis: 锁定 / 解锁焦点函数` | `Alt+L` | 锁定关系图焦点以便跨文件自由阅读代码 |
| `ChainAnalysis: 打开全景架构与移植工作台` | — | 打开故事导览 / 自由画布 / 四层泳道 / 时序图 |
| `ChainAnalysis: 搜索任意函数并追踪双向调用链` | — | 全库搜索任意符号并展开调用与被调用链 |
| `ChainAnalysis: 一键导出独立移植源码包` | — | 导出核心 `.c/.h` 闭包与 `port_adapter.c` |

## 配置项

- `chainanalysis.enableCodeLens`：在 C/C++ 函数上方显示调用计数、回调溯源与栈帧大小。
- `chainanalysis.enableLspEnrichment`：按需合并 VS Code 已激活 `clangd` / `cpptools` 的 Call Hierarchy 结果。
- `chainanalysis.followCursorDebounceMs`：光标跟随防抖时间（默认 `120ms`）。
- `chainanalysis.defaultDockMode`：实时关系图默认停靠位置（`beside` / `bottom`）。
