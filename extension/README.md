# ChainAnalysis — 嵌入式 C/C++ 调用链、多重异步回调与移植边界工作台

专为**嵌入式 MCU / RTOS、Linux 内核驱动与通用 C/C++ 源码阅读/移植**打造的轻量 VS Code 扩展：融合 **Source Insight 风格的光标跟随实时双向调用关系图** 与 **ChainAnalysis 全景架构、最坏栈深（WCS）体检和一键移植打包工作台**，**0 编译配置即可离线秒开**。

## 核心能力

- **实时双向蝴蝶图（`Alt+R`）**：光标停在任意函数定义、调用行或结构体函数指针成员上，右侧分屏（或底部面板）`< 5ms` 展示上游 `Called By / Ops Bound / Triggered By` 与下游 `Calls / Dispatches To`，支持 `Alt+L` 锁定焦点与函数头 `CodeLens`。
- **免编译多工程感知**：原生支持 `compile_commands.json`、Keil `.uvprojx`/`.uvproj`、IAR `.eww`/`.ewp`、静态 GCC `Makefile`、Linux `Kbuild + .config`、EIDE `eide.yml`、静态 `CMakeLists.txt`、`c_cpp_properties.json`；纯裸源码目录也可通过 `#include` 后缀反向推导 `-I` 路径。
- **隐式回调与多跳异步追踪**：
  - 静态结构体 `.ops` 表 / C++ 虚函数分发；
  - 4 级槽位不动点多跳异步回调传播（多层包装注册、配置结构体槽位拷贝、`request_irq` / `INIT_WORK` / `xTaskCreate` 等）；
  - 已修复实参内嵌 `#ifdef`（如 `USBD_Init(&dev, #ifdef USE_USB_OTG_HS ... #endif ...)`）断链与 `#undef` 宏污染问题。
- **全景工作台与全链路聚焦高亮**：
  - 功能导览 / 无界画布 / 四层架构泳道 / 时序生命线一键切换；
  - **单击画布任意节点自动高亮该节点的完整上下游链路**（无关分支淡化，单击空白处取消）；
  - **独立「函数逻辑透视 (Function X-Ray)」**：点击函数卡片右上角「透视」即可快速看懂函数内部逻辑（状态机自动绘制带条件标签与 `ERROR` 汇流总线的 FSM 流转图，普通函数自动绘制步骤/循环/守卫流程图、逻辑骨架与核心变量出口）；
  - 基于真实头文件 `struct / union / typedef` 推导的 WCS 最坏栈深热力图、递归环检测、`.su` 校准，以及一键导出 `port_<feature>_adapter.c` 与独立移植包。

## 轻量化与低 CPU 设计

- 内置 Rust 常驻守护进程（JSON-RPC 2.0 over `stdio`），`rayon` 限流并行（`cpus/2` 上限 6 核）+ `blake3` & `bincode` 增量缓存（存放在 VS Code 私有存储目录，零仓库污染），二次打开大工程 `< 50ms`，空闲 CPU `0%`。
- 按需复用 VS Code 原生已激活的 `clangd` / `cpptools` LSP（400ms 超时预算），不冷启动额外 `clangd` 进程。

## 快速开始

1. 用 VS Code 打开任意 C/C++ 工程（支持根目录、Keil / IAR / Makefile / CMake / Linux 源码）。
2. 左侧活动栏点击 **ChainAnalysis** 图标查看自动发现的功能入口与构建目标。
3. 在任意函数上按 `Alt+R` 打开实时双向调用图，按 `Alt+L` 锁定焦点，或通过命令面板打开 **全景架构与移植工作台**。

## 常用命令与快捷键

| 命令 | 快捷键 | 说明 |
| :--- | :---: | :--- |
| `ChainAnalysis: 切换实时调用关系图 (右侧分屏)` | `Alt+R` | 开启/关闭光标跟随实时双向关系图 |
| `ChainAnalysis: 锁定 / 解锁焦点函数` | `Alt+L` | 锁定关系图焦点以便跨文件自由阅读代码 |
| `ChainAnalysis: 打开全景架构与移植工作台` | — | 打开故事导览 / 自由画布 / 四层泳道 / 时序图 |
| `ChainAnalysis: 搜索任意函数并追踪双向调用链` | — | 全库搜索任意符号并展开调用与被调用链 |
| `ChainAnalysis: 一键导出独立移植源码包` | — | 导出核心 `.c/.h` 闭包与 `port_adapter.c` |

## 配置项

- `chainanalysis.enableCodeLens`：在 C/C++ 函数上方显示调用计数、回调溯源与栈帧大小。
- `chainanalysis.enableLspEnrichment`：按需合并 VS Code 已激活 `clangd` / `cpptools` 的 Call Hierarchy 结果。
- `chainanalysis.followCursorDebounceMs`：光标跟随防抖时间（默认 `120ms`）。
- `chainanalysis.defaultDockMode`：实时关系图默认停靠位置（`beside` / `bottom`）。
