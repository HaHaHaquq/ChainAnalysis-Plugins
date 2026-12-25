import * as vscode from "vscode";
import { DaemonClient } from "./daemonClient";
import { EditorSyncManager } from "./editorDecorations";
import { EntryTreeProvider } from "./entryTreeView";
import { RelationViewController } from "./cursorFollower";
import { FeatureEntryDto, IndexReadyPayload, SymbolNodeDto, WorkspaceInitSummary } from "./types";

export async function activate(context: vscode.ExtensionContext): Promise<void> {
  const daemon = new DaemonClient(context.extensionPath);
  const editorSync = new EditorSyncManager(daemon);
  const entryTree = new EntryTreeProvider();
  const relationController = new RelationViewController(context, daemon, editorSync);

  const statusBar = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 95);
  statusBar.command = "chainanalysis.toggleLiveRelation";
  statusBar.text = "$(type-hierarchy-sub) ChainAnalysis";
  statusBar.tooltip = "ChainAnalysis: Toggle Live Call & Callback Relation Graph (Alt+R)";
  statusBar.show();

  context.subscriptions.push(
    daemon,
    editorSync,
    relationController,
    statusBar,
    vscode.window.registerTreeDataProvider("chainanalysis.entriesView", entryTree),
    vscode.window.registerWebviewViewProvider("chainanalysis.bottomRelationView", relationController, {
      webviewOptions: { retainContextWhenHidden: true },
    }),
    vscode.languages.registerCodeLensProvider(
      [{ language: "c" }, { language: "cpp" }],
      editorSync
    )
  );

  let latestReady: IndexReadyPayload | null = null;

  daemon.onProgress((prog) => {
    statusBar.text = `$(sync~spin) ChainAnalysis ${prog.percent}%`;
    statusBar.tooltip = `${prog.stage} ${prog.detail}`;
  });

  daemon.onReady(async (ready) => {
    latestReady = ready;
    // Apply target changes before the pending cursor response can install its slice.
    relationController.setReadyInfo(ready, ready.targetChange);
    statusBar.text = `$(type-hierarchy-sub) ChainAnalysis (${ready.totalSymbols})`;
    statusBar.tooltip = `ChainAnalysis [${ready.domainProfile} · ${ready.sourceKind}] ${ready.totalSymbols} symbols, ${ready.totalEdges} edges (${ready.elapsedMs}ms)`;

    let entries: FeatureEntryDto[] = [];
    try {
      const res = await daemon.request<{ entries: FeatureEntryDto[] }>("entries/list", {}, 3000);
      entries = res?.entries ?? [];
    } catch { /* Keep the new target even when its entries are unavailable. */ }
    if (latestReady !== ready) return;
    entryTree.updateData(ready, entries);
    editorSync.refreshCodeLenses();
  });

  const initWorkspace = async (preferredTarget?: string) => {
    const folder = vscode.workspace.workspaceFolders?.[0];
    if (!folder) return;
    try {
      await daemon.request<{ summary: WorkspaceInitSummary }>(
        "workspace/initialize",
        {
          workspaceRoot: folder.uri.fsPath,
          storageDir: context.storageUri?.fsPath ?? "",
          preferredTarget,
        },
        10000
      );
    } catch (err) {
      statusBar.text = "$(warning) ChainAnalysis Offline";
      statusBar.tooltip = String(err);
    }
  };

  // A project edit can change the set of translation units as well as their flags.
  context.subscriptions.push(
    vscode.workspace.onDidSaveTextDocument(async (doc) => {
      if (/(?:^|\/)(?:compile_commands\.json|[^/]+\.uvprojx?)$/i.test(doc.uri.path)
          && vscode.workspace.getWorkspaceFolder(doc.uri) === vscode.workspace.workspaceFolders?.[0]) {
        await initWorkspace(latestReady?.activeTarget);
        return;
      }
      if (!["c", "cpp"].includes(doc.languageId)) return;
      try {
        await daemon.request("workspace/didChangeFile", { filePath: doc.uri.fsPath }, 3000);
        editorSync.refreshCodeLenses();
        if (latestReady) {
          const ready = latestReady;
          const res = await daemon.request<{ entries: FeatureEntryDto[] }>("entries/list", {}, 3000);
          if (latestReady !== ready) return;
          entryTree.updateData(ready, res?.entries ?? []);
          relationController.setReadyInfo(ready);
        }
      } catch {
        // ignore
      }
    })
  );

  // Register Commands
  context.subscriptions.push(
    vscode.commands.registerCommand("chainanalysis.toggleLiveRelation", () =>
      relationController.toggleLiveRelation()
    ),
    vscode.commands.registerCommand("chainanalysis.dockBottom", () =>
      relationController.dockBottom()
    ),
    vscode.commands.registerCommand("chainanalysis.toggleLock", () =>
      relationController.toggleLock()
    ),
    vscode.commands.registerCommand(
      "chainanalysis.openSymbolInGraph",
      async (symbolId: string) => {
        if (symbolId) {
          await relationController.openSymbol(symbolId, true);
        }
      }
    ),
    vscode.commands.registerCommand("chainanalysis.searchSymbol", async () => {
      const qp = vscode.window.createQuickPick<
        vscode.QuickPickItem & { symbol?: SymbolNodeDto }
      >();
      qp.placeholder = "输入 C/C++ 函数名或文件路径搜索调用链...";
      qp.matchOnDescription = true;
      qp.matchOnDetail = true;

      const fetchItems = async (q: string) => {
        try {
          const res = await daemon.request<{ symbols: SymbolNodeDto[] }>(
            "workspace/searchSymbols",
            { query: q, limit: 40 },
            2000
          );
          qp.items = (res?.symbols ?? []).map((s) => ({
            label: `$(symbol-function) ${s.name}()`,
            description: `${s.file}:${s.lineStart} · ~${s.stackBytes}B`,
            detail: s.brief,
            symbol: s,
          }));
        } catch {
          qp.items = [];
        }
      };

      void fetchItems("");
      qp.onDidChangeValue((val) => void fetchItems(val));
      qp.onDidAccept(async () => {
        const picked = qp.selectedItems[0]?.symbol;
        qp.hide();
        if (picked) {
          await editorSync.jumpAndFlash(picked.absPath, picked.lineStart);
          await relationController.openSymbol(picked.id, true);
        }
      });
      qp.show();
    }),
    vscode.commands.registerCommand("chainanalysis.switchTarget", async (directTarget?: string) => {
      const targets = latestReady?.availableTargets ?? [];
      if (targets.length === 0) {
        vscode.window.showInformationMessage("ChainAnalysis: 当前工程仅有一个默认构建目标。");
        return;
      }
      const picked =
        typeof directTarget === "string" && targets.includes(directTarget)
          ? directTarget
          : await vscode.window.showQuickPick(targets, {
              placeHolder: `当前 Target: ${latestReady?.activeTarget}`,
            });
      if (picked && picked !== latestReady?.activeTarget) {
        await daemon.request("workspace/switchTarget", { targetName: picked }, 15000);
      }
    }),
    vscode.commands.registerCommand("chainanalysis.synthesizeCdb", async () => {
      const folder = vscode.workspace.workspaceFolders?.[0];
      try {
        const res = await daemon.request<{ compileCommandsPath: string }>(
          "workspace/synthesizeCompileCommands",
          { outputDir: folder ? undefined : "" },
          5000
        );
        vscode.window.showInformationMessage(
          `ChainAnalysis: 已生成零污染虚拟 compile_commands.json: ${res.compileCommandsPath}`
        );
      } catch (err) {
        vscode.window.showErrorMessage(`生成失败: ${String(err)}`);
      }
    }),
    vscode.commands.registerCommand("chainanalysis.reindex", () => initWorkspace()),
    vscode.commands.registerCommand("chainanalysis.exportPortingBundle", () =>
      relationController.exportCurrentPortingBundle()
    )
  );

  // Start background incremental indexing immediately
  void initWorkspace();
}

export function deactivate(): void {
  // Disposed via context.subscriptions
}
