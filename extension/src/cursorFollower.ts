import * as fs from "node:fs";
import * as path from "node:path";
import * as vscode from "vscode";
import { DaemonClient } from "./daemonClient";
import { EditorSyncManager } from "./editorDecorations";
import { queryActiveLspCalls } from "./lspEnricher";
import {
  ButterflySliceResponse,
  CursorResolveResponse,
  IndexReadyPayload,
  PortingBundleResponse,
} from "./types";

export class RelationViewController implements vscode.WebviewViewProvider, vscode.Disposable {
  private sidePanel: vscode.WebviewPanel | null = null;
  private bottomView: vscode.WebviewView | null = null;

  private locked = false;
  private history: string[] = [];
  private historyIdx = -1;

  private currentFocusId: string | null = null;
  private currentOrigin?: string;
  private currentEnclosingId: string | null = null;
  private currentMatchedBy = "";
  private currentSlice: ButterflySliceResponse | null = null;
  private clangPending: Promise<void> = Promise.resolve();
  private upstreamDepth = 1;
  private downstreamDepth = 2;
  private expandedUpstreamIds: string[] = [];
  private expandedDownstreamIds: string[] = [];
  private includeBindEdges = true;

  private readyInfo: IndexReadyPayload | null = null;
  private previewLocation?: { file: string; line: number };
  private debounceTimer: NodeJS.Timeout | null = null;
  private disposables: vscode.Disposable[] = [];

  constructor(
    private readonly context: vscode.ExtensionContext,
    private readonly daemon: DaemonClient,
    private readonly editorSync: EditorSyncManager
  ) {
    this.disposables.push(
      vscode.window.onDidChangeTextEditorSelection((ev) => {
        this.onSelectionChanged(ev);
      })
    );
  }

  public setReadyInfo(info: IndexReadyPayload, change?: IndexReadyPayload["targetChange"]): void {
    const switched = this.readyInfo && this.readyInfo.activeTarget !== info.activeTarget;
    this.readyInfo = info;
    if (switched) {
      this.currentSlice = null;
      this.currentFocusId = null;
      this.currentOrigin = undefined;
      this.currentEnclosingId = null;
      this.expandedUpstreamIds = [];
      this.expandedDownstreamIds = [];
    }
    this.postState();
    // A cursor-triggered switch already has a resolveAtCursor response in flight.
    if (change === "cursor") return;
    if (change === "manual" && this.debounceTimer) {
      clearTimeout(this.debounceTimer);
      this.debounceTimer = null;
    }
    const active = vscode.window.activeTextEditor;
    if (active && this.isCppDoc(active.document) && !this.locked) {
      void this.resolveEditorCursor(active, true, change === "manual");
    } else if (this.currentFocusId) {
      void this.focusSymbol(this.currentFocusId, false);
    }
  }

  public async openSideSplit(): Promise<void> {
    if (this.sidePanel) {
      this.sidePanel.reveal(vscode.ViewColumn.Beside, true);
    } else {
      const panel = vscode.window.createWebviewPanel(
        "chainanalysis.liveRelation",
        "ChainAnalysis — 调用链蝴蝶图",
        { viewColumn: vscode.ViewColumn.Beside, preserveFocus: true },
        {
          enableScripts: true,
          retainContextWhenHidden: true,
          localResourceRoots: [vscode.Uri.file(path.join(this.context.extensionPath, "media"))],
        }
      );
      panel.iconPath = vscode.Uri.file(
        path.join(this.context.extensionPath, "resources", "chainanalysis-icon.svg")
      );
      panel.webview.html = this.getWebviewHtml(panel.webview);
      panel.webview.onDidReceiveMessage((msg) => void this.handleWebviewMessage(msg));
      panel.onDidDispose(() => {
        this.sidePanel = null;
      });
      this.sidePanel = panel;
    }

    const active = vscode.window.activeTextEditor;
    if (active && this.isCppDoc(active.document) && !this.currentFocusId) {
      await this.resolveEditorCursor(active);
    } else {
      this.postState();
    }
  }

  public async dockBottom(): Promise<void> {
    if (this.sidePanel) {
      this.sidePanel.dispose();
      this.sidePanel = null;
    }
    await vscode.commands.executeCommand("chainanalysis.bottomRelationView.focus");
    this.postState();
  }

  public resolveWebviewView(webviewView: vscode.WebviewView): void {
    this.bottomView = webviewView;
    webviewView.webview.options = {
      enableScripts: true,
      localResourceRoots: [vscode.Uri.file(path.join(this.context.extensionPath, "media"))],
    };
    webviewView.webview.html = this.getWebviewHtml(webviewView.webview);
    webviewView.webview.onDidReceiveMessage((msg) => void this.handleWebviewMessage(msg));
    webviewView.onDidDispose(() => {
      this.bottomView = null;
    });
    this.postState();
  }

  public async toggleLiveRelation(): Promise<void> {
    if (this.sidePanel) {
      this.sidePanel.dispose();
      this.sidePanel = null;
      return;
    }
    const dockMode = vscode.workspace
      .getConfiguration("chainanalysis")
      .get<string>("defaultDockMode", "beside");
    if (dockMode === "bottom") {
      await this.dockBottom();
    } else {
      await this.openSideSplit();
    }
  }

  public toggleLock(): void {
    this.locked = !this.locked;
    this.postState();
    vscode.window.setStatusBarMessage(
      this.locked ? "ChainAnalysis: 已锁定当前调用链焦点 🔒" : "ChainAnalysis: 已恢复光标实时跟随 🔓",
      2500
    );
  }

  public async openSymbol(symbolId: string, pushHistory = true): Promise<void> {
    if (!this.sidePanel && !this.bottomView) {
      await this.openSideSplit();
    }
    this.currentOrigin = undefined;
    this.currentEnclosingId = null;
    this.upstreamDepth = 1;
    this.downstreamDepth = 2;
    this.expandedUpstreamIds = [];
    this.expandedDownstreamIds = [];
    await this.focusSymbol(symbolId, pushHistory);
  }

  public async exportCurrentPortingBundle(): Promise<void> {
    const rootId = this.currentFocusId;
    if (!rootId) {
      vscode.window.showWarningMessage("ChainAnalysis: 请先在蝴蝶图或代码里选中一个目标函数。");
      return;
    }
    const picked = await vscode.window.showOpenDialog({
      canSelectFiles: false,
      canSelectFolders: true,
      canSelectMany: false,
      openLabel: "选择导出独立移植包目录",
    });
    if (!picked || picked.length === 0) return;

    try {
      const res = await this.daemon.request<PortingBundleResponse>("porting/generateBundle", {
        rootSymbolId: rootId,
        layerOverrides: {},
        exportDir: picked[0].fsPath,
      });
      vscode.window.showInformationMessage(
        `ChainAnalysis: 已导出 ${res.copiedFiles.length} 个移植文件至 ${res.exportedDir}`
      );
    } catch (err) {
      vscode.window.showErrorMessage(`ChainAnalysis 导出失败: ${String(err)}`);
    }
  }

  private isCppDoc(doc: vscode.TextDocument): boolean {
    return doc.languageId === "c" || doc.languageId === "cpp";
  }

  private onSelectionChanged(ev: vscode.TextEditorSelectionChangeEvent): void {
    if (
      this.previewLocation &&
      ev.kind !== vscode.TextEditorSelectionChangeKind.Mouse &&
      ev.kind !== vscode.TextEditorSelectionChangeKind.Keyboard &&
      ev.textEditor.document.uri.fsPath === this.previewLocation.file &&
      ev.selections[0]?.active.line === this.previewLocation.line - 1
    ) {
      this.previewLocation = undefined;
      return;
    }
    this.previewLocation = undefined;
    if (this.locked) {
      return;
    }
    if (!this.sidePanel && !this.bottomView) {
      return;
    }
    if (!this.isCppDoc(ev.textEditor.document)) {
      return;
    }

    const debounceMs = vscode.workspace
      .getConfiguration("chainanalysis")
      .get<number>("followCursorDebounceMs", 120);

    if (this.debounceTimer) {
      clearTimeout(this.debounceTimer);
    }
    this.debounceTimer = setTimeout(() => {
      void this.resolveEditorCursor(ev.textEditor);
    }, debounceMs);
  }

  private async resolveEditorCursor(
    editor: vscode.TextEditor,
    refresh = false,
    useCurrentTarget = false
  ): Promise<void> {
    const pos = editor.selection.active;
    try {
      const res = await this.daemon.request<CursorResolveResponse>(
        "graph/resolveAtCursor",
        {
          filePath: editor.document.uri.fsPath,
          useCurrentTarget,
          line1Based: pos.line + 1,
          column0Based: pos.character,
        },
        10000
      );
      if (res?.buildTarget && this.readyInfo && res.buildTarget !== this.readyInfo.activeTarget) {
        return;
      }
      if (res?.focusSymbol) {
        const changedSite = this.currentOrigin !== res.originEdgeId;
        this.currentOrigin = res.originEdgeId;
        this.currentEnclosingId = res.enclosingSymbol?.id ?? null;
        this.currentMatchedBy = res.matchedBy;
        if (res.focusSymbol.id !== this.currentFocusId) {
          this.upstreamDepth = 1;
          this.downstreamDepth = 2;
          this.expandedUpstreamIds = [];
          this.expandedDownstreamIds = [];
          await this.focusSymbol(res.focusSymbol.id, true);
        } else if (refresh || changedSite) {
          await this.focusSymbol(res.focusSymbol.id, false);
        } else {
          this.postState();
        }
      }
    } catch {
      // ignore transient resolution errors while indexing
    }
  }

  private async focusSymbol(symbolId: string, pushHistory: boolean): Promise<void> {
    try {
      const originEdgeId = this.currentOrigin;
      const expandedUp = [...this.expandedUpstreamIds];
      const expandedDown = [...this.expandedDownstreamIds];
      const slice = await this.daemon.request<ButterflySliceResponse>(
        "graph/getButterflySlice",
        {
          centerSymbolId: symbolId,
          originEdgeId,
          clangAst: false,
          upstreamDepth: this.upstreamDepth,
          downstreamDepth: this.downstreamDepth,
          maxNodesPerSide: 28,
          includeBindEdges: this.includeBindEdges,
          expandedUpstreamIds: expandedUp,
          expandedDownstreamIds: expandedDown,
        },
        3000
      );
      if (!slice || this.currentOrigin !== originEdgeId) return;
      if (slice.buildTarget && this.readyInfo && slice.buildTarget !== this.readyInfo.activeTarget) {
        return;
      }

      this.currentFocusId = symbolId;
      this.currentSlice = slice;

      if (pushHistory) {
        if (this.history[this.historyIdx] !== symbolId) {
          this.history = this.history.slice(0, this.historyIdx + 1);
          this.history.push(symbolId);
          if (this.history.length > 50) {
            this.history.shift();
          }
          this.historyIdx = this.history.length - 1;
        }
      }

      this.postState();

      // Optional non-blocking clangd AST refinement pass
      setTimeout(() => {
        if (this.currentSlice !== slice) return;
        this.clangPending = this.clangPending
          .then(async () => {
            if (this.currentSlice !== slice) return;
            const refined = await this.daemon.request<
              ButterflySliceResponse & { clangAst?: unknown }
            >(
              "graph/getButterflySlice",
              {
                centerSymbolId: symbolId,
                originEdgeId,
                clangAst: true,
                upstreamDepth: this.upstreamDepth,
                downstreamDepth: this.downstreamDepth,
                maxNodesPerSide: 28,
                includeBindEdges: this.includeBindEdges,
                expandedUpstreamIds: expandedUp,
                expandedDownstreamIds: expandedDown,
              },
              40000
            );
            if (refined?.clangAst && this.currentSlice === slice) {
              this.currentSlice = refined;
              this.postState();
            }
          })
          .catch(() => {
            /* optional semantic pass */
          });
      }, 280);

      void this.tryEnrichWithLsp(slice);
    } catch {
      // ignore missing symbol
    }
  }

  private async tryEnrichWithLsp(slice: ButterflySliceResponse): Promise<void> {
    const lspCalls = await queryActiveLspCalls(slice.center, "outgoing");
    if (lspCalls.length === 0 || this.currentFocusId !== slice.center.id) {
      return;
    }
    const existingNames = new Set(slice.downstreamNodes.map((n) => n.name));
    const additions = lspCalls.filter((c) => !existingNames.has(c.name));
    if (additions.length > 0) {
      this.postMessage({
        type: "LSP_HINTS",
        centerSymbolId: slice.center.id,
        lspOutgoingHints: additions,
      });
    }
  }

  private async handleWebviewMessage(msg: Record<string, unknown>): Promise<void> {
    const type = msg.type;
    if (type === "WEBVIEW_READY") {
      this.postState();
      return;
    }
    if (type === "JUMP_TO_SOURCE") {
      const absPath = String(msg.absPath || "");
      const line = Number(msg.line || 1);
      const column = typeof msg.column === "number" ? msg.column : undefined;
      const cond = typeof msg.conditionHint === "string" ? msg.conditionHint : undefined;
      const locations = Array.isArray(msg.locations) ? msg.locations : [];
      const items = locations
        .filter((loc) => Number.isInteger(loc?.line) && Number.isInteger(loc?.column))
        .map((loc) => ({
          label: "第 " + loc.line + " 行，第 " + (loc.column + 1) + " 列",
          description: String(loc.expression ?? ""),
          detail: String(loc.condition ?? ""),
          line: Number(loc.line),
          column: Number(loc.column),
        }));
      const picked =
        items.length > 1
          ? await vscode.window.showQuickPick(items, { placeHolder: "选择要跳转的调用位置" })
          : items[0];
      if (items.length && !picked) return;
      if (msg.keepContext) {
        if (this.debounceTimer) clearTimeout(this.debounceTimer);
        this.previewLocation = { file: vscode.Uri.file(absPath).fsPath, line: picked?.line ?? line };
      }
      await this.editorSync.jumpAndFlash(
        absPath,
        picked?.line ?? line,
        picked?.detail || cond,
        picked?.column ?? column
      );
      return;
    }
    if (type === "FOCUS_SYMBOL") {
      const sid = String(msg.symbolId || "");
      if (sid) {
        this.currentOrigin = undefined;
        this.currentEnclosingId = null;
        this.upstreamDepth = 1;
        this.downstreamDepth = 2;
        this.expandedUpstreamIds = [];
        this.expandedDownstreamIds = [];
        await this.focusSymbol(sid, true);
      }
      return;
    }
    if (type === "SWITCH_TO_ENCLOSING") {
      if (this.currentEnclosingId) {
        const enclosing = this.currentEnclosingId;
        this.currentOrigin = undefined;
        this.currentEnclosingId = null;
        this.expandedUpstreamIds = [];
        this.expandedDownstreamIds = [];
        await this.focusSymbol(enclosing, true);
      }
      return;
    }
    if (type === "EXPAND_NODE") {
      const dir = msg.direction;
      const nodeId = String(msg.nodeId || "");
      if (nodeId) {
        if (dir === "UPSTREAM" && !this.expandedUpstreamIds.includes(nodeId)) {
          this.expandedUpstreamIds.push(nodeId);
        }
        if (dir === "DOWNSTREAM" && !this.expandedDownstreamIds.includes(nodeId)) {
          this.expandedDownstreamIds.push(nodeId);
        }
        if (this.currentFocusId) {
          await this.focusSymbol(this.currentFocusId, false);
        }
      }
      return;
    }
    if (type === "EXPAND_DIRECTION") {
      const dir = msg.direction;
      if (dir === "UPSTREAM") this.upstreamDepth = Math.min(5, this.upstreamDepth + 1);
      if (dir === "DOWNSTREAM") this.downstreamDepth = Math.min(6, this.downstreamDepth + 1);
      if (this.currentFocusId) {
        await this.focusSymbol(this.currentFocusId, false);
      }
      return;
    }
    if (type === "RESET_EXPANSIONS") {
      this.upstreamDepth = 1;
      this.downstreamDepth = 2;
      this.expandedUpstreamIds = [];
      this.expandedDownstreamIds = [];
      if (this.currentFocusId) {
        await this.focusSymbol(this.currentFocusId, false);
      }
      return;
    }
    if (type === "SWITCH_TARGET") {
      const targetName = typeof msg.targetName === "string" ? msg.targetName : undefined;
      await vscode.commands.executeCommand("chainanalysis.switchTarget", targetName);
      return;
    }
    if (type === "TOGGLE_LOCK") {
      this.toggleLock();
      return;
    }
    if (type === "TOGGLE_BIND_EDGES") {
      this.includeBindEdges = !this.includeBindEdges;
      if (this.currentFocusId) {
        await this.focusSymbol(this.currentFocusId, false);
      }
      return;
    }
    if (type === "HISTORY_BACK") {
      if (this.historyIdx > 0) {
        this.currentOrigin = undefined;
        this.currentEnclosingId = null;
        this.expandedUpstreamIds = [];
        this.expandedDownstreamIds = [];
        this.historyIdx--;
        await this.focusSymbol(this.history[this.historyIdx], false);
      }
      return;
    }
    if (type === "HISTORY_FORWARD") {
      if (this.historyIdx + 1 < this.history.length) {
        this.currentOrigin = undefined;
        this.currentEnclosingId = null;
        this.expandedUpstreamIds = [];
        this.expandedDownstreamIds = [];
        this.historyIdx++;
        await this.focusSymbol(this.history[this.historyIdx], false);
      }
      return;
    }
    if (type === "DOCK_LOCATION") {
      if (msg.location === "bottom") {
        await this.dockBottom();
      } else {
        await this.openSideSplit();
      }
      return;
    }
  }

  private postState(): void {
    this.postMessage({
      type: "STATE_SYNC",
      payload: {
        locked: this.locked,
        canGoBack: this.historyIdx > 0,
        canGoForward: this.historyIdx + 1 < this.history.length,
        includeBindEdges: this.includeBindEdges,
        enclosingSymbolId: this.currentEnclosingId,
        matchedBy: this.currentMatchedBy,
        expandedUpstreamIds: this.expandedUpstreamIds,
        expandedDownstreamIds: this.expandedDownstreamIds,
        butterfly: this.currentSlice,
        readyInfo: this.readyInfo,
        isBottomDocked: Boolean(this.bottomView && !this.sidePanel),
      },
    });
  }

  private postMessage(data: unknown): void {
    void this.sidePanel?.webview.postMessage(data);
    void this.bottomView?.webview.postMessage(data);
  }

  private getWebviewHtml(webview: vscode.Webview): string {
    const mediaDir = path.join(this.context.extensionPath, "media");
    const indexJs = path.join(mediaDir, "assets", "index.js");
    const indexCss = path.join(mediaDir, "assets", "index.css");

    if (!fs.existsSync(indexJs)) {
      return `<!DOCTYPE html>
      <html><body style="background:#111;color:#ddd;font-family:sans-serif;padding:24px">
        <h3>ChainAnalysis Webview Assets Not Built</h3>
        <p>Run <code>npm run build:webview</code> to bundle webview-ui into <code>extension/media</code>.</p>
      </body></html>`;
    }

    const scriptUri = webview.asWebviewUri(vscode.Uri.file(indexJs));
    const styleUri = fs.existsSync(indexCss)
      ? webview.asWebviewUri(vscode.Uri.file(indexCss))
      : null;

    const nonce = getNonce();

    return `<!DOCTYPE html>
<html lang="zh-CN">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src ${webview.cspSource} 'unsafe-inline'; script-src 'nonce-${nonce}'; font-src ${webview.cspSource}; img-src ${webview.cspSource} data:;" />
  ${styleUri ? `<link rel="stylesheet" href="${styleUri}" />` : ""}
  <title>ChainAnalysis</title>
</head>
<body>
  <div id="root"></div>
  <script type="module" nonce="${nonce}" src="${scriptUri}"></script>
</body>
</html>`;
  }

  public dispose(): void {
    if (this.debounceTimer) clearTimeout(this.debounceTimer);
    this.sidePanel?.dispose();
    for (const d of this.disposables) d.dispose();
  }
}

function getNonce(): string {
  const chars = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
  let out = "";
  for (let i = 0; i < 32; i++) {
    out += chars.charAt(Math.floor(Math.random() * chars.length));
  }
  return out;
}
