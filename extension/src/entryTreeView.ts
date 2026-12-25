import * as vscode from "vscode";
import { EntryCategory, FeatureEntryDto, IndexReadyPayload } from "./types";

type TreeNode =
  | { kind: "meta"; label: string; description: string; command?: vscode.Command }
  | { kind: "category"; category: EntryCategory; label: string; entries: FeatureEntryDto[] }
  | { kind: "entry"; entry: FeatureEntryDto };

const CATEGORY_ORDER: EntryCategory[] = [
  "ISR",
  "IRQ_WORK_TIMER",
  "RTOS_TASK",
  "MAIN_LOOP",
  "INITCALL",
  "CMD_TABLE",
  "DRIVER_OPS",
  "FILE_OPS",
  "EXPORT_API",
  "PUBLIC_API",
];

const CATEGORY_LABELS: Record<EntryCategory, string> = {
  ISR: "⚡ 硬件中断 / 向量表 (ISR)",
  IRQ_WORK_TIMER: "⚡ 中断 / Workqueue / 定时器",
  RTOS_TASK: "🧵 RTOS 任务线程",
  MAIN_LOOP: "🚀 启动与主入口 (Reset / main)",
  INITCALL: "📌 链接段注册 (Initcall / EXPORT)",
  CMD_TABLE: "📋 表驱动 / 命令分发表",
  DRIVER_OPS: "🔌 驱动操作表 (Driver Ops)",
  FILE_OPS: "📄 文件操作表 (file_operations)",
  EXPORT_API: "📦 导出符号 (EXPORT_SYMBOL)",
  PUBLIC_API: "📦 模块高频接口",
};

export class EntryTreeProvider implements vscode.TreeDataProvider<TreeNode> {
  private readonly _onDidChangeTreeData = new vscode.EventEmitter<TreeNode | void>();
  public readonly onDidChangeTreeData = this._onDidChangeTreeData.event;

  private readyInfo: IndexReadyPayload | null = null;
  private entries: FeatureEntryDto[] = [];

  public updateData(ready: IndexReadyPayload | null, entries: FeatureEntryDto[]): void {
    this.readyInfo = ready;
    this.entries = entries;
    this._onDidChangeTreeData.fire();
  }

  public getTreeItem(element: TreeNode): vscode.TreeItem {
    if (element.kind === "meta") {
      const item = new vscode.TreeItem(element.label, vscode.TreeItemCollapsibleState.None);
      item.description = element.description;
      item.command = element.command;
      item.iconPath = new vscode.ThemeIcon("settings-gear");
      return item;
    }
    if (element.kind === "category") {
      const item = new vscode.TreeItem(
        element.label,
        vscode.TreeItemCollapsibleState.Expanded
      );
      item.description = `${element.entries.length}`;
      return item;
    }
    const e = element.entry;
    const item = new vscode.TreeItem(e.displayName, vscode.TreeItemCollapsibleState.None);
    item.description = `${e.file}:${e.lineStart} · ${e.nodeCount} nodes`;
    item.tooltip = e.summary;
    item.iconPath = new vscode.ThemeIcon("symbol-function");
    item.command = {
      command: "chainanalysis.openSymbolInGraph",
      title: "Open in ChainAnalysis Butterfly",
      arguments: [e.entryNodeId],
    };
    return item;
  }

  public getChildren(element?: TreeNode): TreeNode[] {
    if (!element) {
      const roots: TreeNode[] = [];
      if (this.readyInfo) {
        roots.push({
          kind: "meta",
          label: `模式: ${this.readyInfo.domainProfile}`,
          description: `${this.readyInfo.sourceKind} · ${this.readyInfo.totalSymbols} 符号`,
        });
        roots.push({
          kind: "meta",
          label: `Target: ${this.readyInfo.activeTarget || "Default"}`,
          description:
            this.readyInfo.availableTargets.length > 1 ? "点击切换 Target" : `${this.readyInfo.elapsedMs}ms`,
          command: {
            command: "chainanalysis.switchTarget",
            title: "Switch Build Target",
          },
        });
      } else {
        roots.push({
          kind: "meta",
          label: "正在构建索引...",
          description: "ChainAnalysis Rust Daemon",
        });
      }

      const grouped = new Map<EntryCategory, FeatureEntryDto[]>();
      for (const e of this.entries) {
        const arr = grouped.get(e.category) ?? [];
        arr.push(e);
        grouped.set(e.category, arr);
      }

      for (const cat of CATEGORY_ORDER) {
        const list = grouped.get(cat);
        if (list && list.length > 0) {
          roots.push({
            kind: "category",
            category: cat,
            label: CATEGORY_LABELS[cat] ?? cat,
            entries: list,
          });
        }
      }
      return roots;
    }

    if (element.kind === "category") {
      return element.entries.map((entry) => ({ kind: "entry", entry }));
    }
    return [];
  }
}
