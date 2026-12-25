import React, { useEffect, useMemo, useState } from "react";
import dagre from "@dagrejs/dagre";
import {
  Background,
  Controls,
  Edge,
  Node,
  ReactFlow,
  ReactFlowProvider,
} from "@xyflow/react";
import {
  ArrowLeft,
  ArrowRight,
  ChevronRight,
  CornerUpLeft,
  Cpu,
  Crosshair,
  ExternalLink,
  GitBranch,
  Lock,
  PanelBottom,
  PanelRight,
  RotateCcw,
  ShieldAlert,
  Table2,
  Unlock,
  X,
  Zap,
} from "lucide-react";
import {
  EntryPathDto,
  ExecDomainKind,
  HostStatePayload,
  LspHintItem,
  RelationEdgeDto,
  SymbolNodeDto,
} from "../../types";
import { postToHost } from "../../vscodeApi";
import { ButterflyNode, ButterflyNodeData } from "../shared/ButterflyNode";
import {
  GroupedEdgeItem,
  RelationEdge,
  RelationEdgeCustomData,
  groupCallSitesWithDetails,
} from "../shared/RelationEdge";

const nodeTypes = { butterflyNode: ButterflyNode };
const edgeTypes = { relationEdge: RelationEdge };

interface Props {
  state: HostStatePayload;
  lspHints: LspHintItem[];
}

type InspectorState =
  | { kind: "NONE" }
  | { kind: "EDGE"; group: GroupedEdgeItem; sourceNode?: SymbolNodeDto; targetNode?: SymbolNodeDto }
  | { kind: "NODE"; node: SymbolNodeDto };

function domainLabel(d: ExecDomainKind): string {
  switch (d) {
    case "ISR":
      return "⚡ ISR";
    case "RTOS_TASK":
      return "🧵 Task";
    case "MAIN":
      return "🚀 Main";
    case "INITCALL":
      return "📌 段注册";
    case "TABLE_REG":
      return "📋 表注册";
    case "DRIVER_OPS":
      return "🔌 Ops";
  }
}

function edgeKindLabel(k: RelationEdgeDto["kind"]): string {
  switch (k) {
    case "DIRECT":
      return "同步直接调用";
    case "OPS_TABLE":
      return "操作表 / 函数指针分发";
    case "ASYNC_CALLBACK":
      return "跨上下文异步触发 (切栈)";
    case "WEAK_OVERRIDE":
      return "__weak 强弱覆盖";
    case "VIRTUAL_DISPATCH":
      return "C++ 虚函数派发";
  }
}

export const LiveButterflyView: React.FC<Props> = ({ state, lspHints }) => {
  const [showStack, setShowStack] = useState(true);
  const [activeEntryIdx, setActiveEntryIdx] = useState<number | null>(null);
  const [inspector, setInspector] = useState<InspectorState>({ kind: "NONE" });

  const slice = state.butterfly;
  const ctx = slice?.callContext;
  const centerId = slice?.center.id ?? "";

  // Reset inspector & selected entry path when center symbol changes
  useEffect(() => {
    setInspector({ kind: "NONE" });
    setActiveEntryIdx(null);
  }, [centerId]);

  // Esc closes inspector or clears entry highlight
  useEffect(() => {
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        if (inspector.kind !== "NONE") setInspector({ kind: "NONE" });
        else if (activeEntryIdx !== null) setActiveEntryIdx(null);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [inspector.kind, activeEntryIdx]);

  const allNodesById = useMemo(() => {
    const map = new Map<string, SymbolNodeDto>();
    if (!slice) return map;
    map.set(slice.center.id, slice.center);
    for (const n of slice.upstreamNodes) map.set(n.id, n);
    for (const n of slice.downstreamNodes) map.set(n.id, n);
    return map;
  }, [slice]);

  const groupedEdges = useMemo(() => {
    if (!slice) return [];
    return groupCallSitesWithDetails(slice.edges);
  }, [slice]);

  const activeEntryPath: EntryPathDto | null = useMemo(() => {
    if (activeEntryIdx === null || !ctx?.entryPaths.length) return null;
    return ctx.entryPaths[activeEntryIdx] ?? null;
  }, [activeEntryIdx, ctx]);

  // Compute highlighted node/edge sets from active entry path or selected edge/node
  const highlightSet = useMemo(() => {
    const nodeIds = new Set<string>();
    const edgeKeys = new Set<string>();
    if (activeEntryPath) {
      for (const id of activeEntryPath.pathNodeIds) nodeIds.add(id);
      for (let i = 0; i + 1 < activeEntryPath.pathNodeIds.length; i++) {
        edgeKeys.add(`${activeEntryPath.pathNodeIds[i]}->${activeEntryPath.pathNodeIds[i + 1]}`);
      }
      return { active: true, nodeIds, edgeKeys };
    }
    if (inspector.kind === "EDGE") {
      nodeIds.add(inspector.group.edge.source);
      nodeIds.add(inspector.group.edge.target);
      edgeKeys.add(`${inspector.group.edge.source}->${inspector.group.edge.target}`);
      return { active: true, nodeIds, edgeKeys };
    }
    return { active: false, nodeIds, edgeKeys };
  }, [activeEntryPath, inspector]);

  const { nodes, edges } = useMemo(() => {
    if (!slice) {
      return { nodes: [] as Node<ButterflyNodeData>[], edges: [] as Edge<RelationEdgeCustomData>[] };
    }

    const g = new dagre.graphlib.Graph();
    g.setGraph({ rankdir: "LR", nodesep: 28, ranksep: 118, marginx: 24, marginy: 24 });
    g.setDefaultEdgeLabel(() => ({}));

    const allSymbols: Array<{ sym: SymbolNodeDto; role: "UPSTREAM" | "CENTER" | "DOWNSTREAM" }> = [
      ...slice.upstreamNodes.map((sym) => ({ sym, role: "UPSTREAM" as const })),
      { sym: slice.center, role: "CENTER" as const },
      ...slice.downstreamNodes.map((sym) => ({ sym, role: "DOWNSTREAM" as const })),
    ];

    const seenIds = new Set<string>();
    const uniqueSymbols = allSymbols.filter(({ sym }) => {
      if (seenIds.has(sym.id)) return false;
      seenIds.add(sym.id);
      return true;
    });

    for (const { sym, role } of uniqueSymbols) {
      g.setNode(sym.id, { width: role === "CENTER" ? 280 : 246, height: 64 });
    }

    const visibleGroups = groupedEdges.filter(
      (gr) => seenIds.has(gr.edge.source) && seenIds.has(gr.edge.target)
    );
    for (const gr of visibleGroups) {
      g.setEdge(gr.edge.source, gr.edge.target);
    }

    dagre.layout(g);

    const rfNodes: Node<ButterflyNodeData>[] = uniqueSymbols.map(({ sym, role }) => {
      const pos = g.node(sym.id) ?? { x: 0, y: 0 };
      const w = role === "CENTER" ? 280 : 246;
      const isSelectedNode = inspector.kind === "NODE" && inspector.node.id === sym.id;
      const onChain = highlightSet.active && highlightSet.nodeIds.has(sym.id);
      const dimmed = highlightSet.active && !onChain;
      return {
        id: sym.id,
        type: "butterflyNode",
        position: { x: pos.x - w / 2, y: pos.y - 32 },
        data: {
          symbol: sym,
          role,
          showStack,
          isSelectedFocus: isSelectedNode,
          isOnSelectedChain: onChain,
          isDimmedBySelection: dimmed,
          onExpandNode: (dir, nodeId) =>
            postToHost({ type: "EXPAND_NODE", direction: dir, nodeId }),
          onSwitchCandidate: (id) => postToHost({ type: "FOCUS_SYMBOL", symbolId: id }),
        },
      };
    });

    const rfEdges: Edge<RelationEdgeCustomData>[] = visibleGroups.map((gr) => {
      const e = gr.edge;
      const pairKey = `${e.source}->${e.target}`;
      const isSelectedEdge =
        inspector.kind === "EDGE" && inspector.group.edge.id === e.id;
      const onChain = highlightSet.active && highlightSet.edgeKeys.has(pairKey);
      const dimmed = highlightSet.active && !onChain && !isSelectedEdge;
      return {
        id: e.id,
        source: e.source,
        target: e.target,
        type: "relationEdge",
        data: {
          kind: e.kind,
          relationType: e.relationType,
          label: e.label,
          registeredAt: e.registeredAt,
          conditions: e.conditions,
          isHighlightedChain: onChain,
          isSelectedEdge,
          dimmed,
        },
      };
    });

    return { nodes: rfNodes, edges: rfEdges };
  }, [slice, groupedEdges, showStack, highlightSet, inspector]);

  const hasCustomExpansions =
    state.expandedUpstreamIds.length > 0 || state.expandedDownstreamIds.length > 0;
  const ready = state.readyInfo;
  const defaultEntry = activeEntryPath ?? ctx?.entryPaths[0] ?? null;

  return (
    <div className="flex h-full w-full flex-col bg-[var(--fs-bg)] text-[var(--fs-fg)]">
      {/* ================================================================= */}
      {/* LAYER 1: Compact Control + Embedded Execution Context Header       */}
      {/* ================================================================= */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--fs-border)] bg-[var(--fs-panel)] px-3 py-1.5">
        <div className="flex items-center gap-1.5 min-w-0">
          <button
            type="button"
            disabled={!state.canGoBack}
            onClick={() => postToHost({ type: "HISTORY_BACK" })}
            className="rounded border border-[var(--fs-border)] p-1 hover:border-cyan-400 disabled:opacity-35"
            title="后退"
          >
            <ArrowLeft className="h-3.5 w-3.5" />
          </button>
          <button
            type="button"
            disabled={!state.canGoForward}
            onClick={() => postToHost({ type: "HISTORY_FORWARD" })}
            className="rounded border border-[var(--fs-border)] p-1 hover:border-cyan-400 disabled:opacity-35"
            title="前进"
          >
            <ArrowRight className="h-3.5 w-3.5" />
          </button>

          <button
            type="button"
            onClick={() => postToHost({ type: "TOGGLE_LOCK" })}
            className={`flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] font-medium ${
              state.locked
                ? "border-amber-400/70 bg-amber-500/20 text-amber-200"
                : "border-[var(--fs-border)] hover:border-cyan-400"
            }`}
            title="锁定/解锁光标自动跟随 (Alt+L)"
          >
            {state.locked ? <Lock className="h-3 w-3" /> : <Unlock className="h-3 w-3" />}
            {state.locked ? "已锁定" : "跟随"}
          </button>

          {ready && (
            <button
              type="button"
              onClick={() => postToHost({ type: "SWITCH_TARGET" })}
              className="flex items-center gap-1 rounded border border-cyan-500/35 bg-cyan-500/10 px-2 py-0.5 font-mono text-[10px] text-cyan-200 hover:bg-cyan-500/20 max-w-[200px] truncate"
              title={`当前编译目标: ${ready.activeTarget || "Default"} (${ready.sourceKind})\n点击切换 Target`}
            >
              <Cpu className="h-3 w-3 shrink-0 text-cyan-300" />
              <span className="truncate">{ready.activeTarget || "Default"}</span>
            </button>
          )}

          {state.enclosingSymbolId && state.matchedBy === "CALL_SITE" && (
            <button
              type="button"
              onClick={() => postToHost({ type: "SWITCH_TO_ENCLOSING" })}
              className="flex items-center gap-1 rounded border border-sky-400/40 bg-sky-500/10 px-2 py-0.5 text-[10px] text-sky-200 hover:bg-sky-500/20"
              title="切换回外层调用者函数"
            >
              <CornerUpLeft className="h-3 w-3" />
              返回调用方
            </button>
          )}
        </div>

        <div className="flex items-center gap-1.5">
          {hasCustomExpansions && (
            <button
              type="button"
              onClick={() => postToHost({ type: "RESET_EXPANSIONS" })}
              className="flex items-center gap-1 rounded border border-amber-400/40 bg-amber-500/10 px-2 py-0.5 text-[10px] text-amber-200 hover:bg-amber-500/20"
              title="收起所有手动展开的分支"
            >
              <RotateCcw className="h-3 w-3" />
              收起分支
            </button>
          )}

          <button
            type="button"
            onClick={() => postToHost({ type: "TOGGLE_BIND_EDGES" })}
            className={`rounded border px-2 py-0.5 text-[10px] ${
              state.includeBindEdges
                ? "border-cyan-400/50 bg-cyan-500/15 text-cyan-200"
                : "border-[var(--fs-border)] text-[var(--fs-muted)]"
            }`}
            title="显示或隐藏回调/任务注册绑定边"
          >
            注册边
          </button>

          <button
            type="button"
            onClick={() => setShowStack((v) => !v)}
            className={`rounded border px-2 py-0.5 text-[10px] ${
              showStack
                ? "border-purple-400/50 bg-purple-500/15 text-purple-200"
                : "border-[var(--fs-border)] text-[var(--fs-muted)]"
            }`}
            title="显示/隐藏节点栈帧估算"
          >
            栈帧
          </button>

          <button
            type="button"
            onClick={() =>
              postToHost({
                type: "DOCK_LOCATION",
                location: state.isBottomDocked ? "beside" : "bottom",
              })
            }
            className="flex items-center gap-1 rounded border border-[var(--fs-border)] px-2 py-0.5 text-[10px] hover:border-cyan-400"
            title="切换右侧分屏 / 底部面板停靠"
          >
            {state.isBottomDocked ? (
              <>
                <PanelRight className="h-3 w-3" /> 右侧
              </>
            ) : (
              <>
                <PanelBottom className="h-3 w-3" /> 底部
              </>
            )}
          </button>
        </div>
      </div>

      {/* Row 2 of Layer 1: Execution Domain Badges + Entry Chain Breadcrumb */}
      {slice && ctx && (
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--fs-border)] bg-slate-950/45 px-3 py-1.5 text-[11px]">
          <div className="flex flex-wrap items-center gap-1.5 min-w-0">
            <button
              type="button"
              onClick={() => setInspector({ kind: "NODE", node: slice.center })}
              className="font-mono font-semibold text-cyan-300 hover:underline"
              title="点击查看当前中心函数的完整上下文详情"
            >
              ★ {slice.center.name}()
            </button>
            <span className="text-[10px] text-[var(--fs-muted)]">
              上游 {slice.totalIncoming} / 下游 {slice.totalOutgoing}
            </span>

            {ctx.isrReachable && (
              <span
                className="inline-flex items-center gap-1 rounded border border-amber-400/45 bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-medium text-amber-200"
                title={`同步中断可达: ${ctx.isrEntries.join(", ")}`}
              >
                <Zap className="h-3 w-3 text-amber-400" />
                ISR可达: {ctx.isrEntries[0]}
                {ctx.isrEntries.length > 1 ? ` +${ctx.isrEntries.length - 1}` : ""}
              </span>
            )}

            {ctx.taskReachable && (
              <span
                className="inline-flex items-center gap-1 rounded border border-sky-400/35 bg-sky-500/12 px-1.5 py-0.5 text-[10px] text-sky-200"
                title={`任务/主线程可达: ${ctx.taskEntries.join(", ")}`}
              >
                🧵 {ctx.taskEntries[0]}
                {ctx.taskEntries.length > 1 ? ` +${ctx.taskEntries.length - 1}` : ""}
              </span>
            )}

            {ctx.tableRegistrations.length > 0 && (
              <button
                type="button"
                onClick={() => setInspector({ kind: "NODE", node: slice.center })}
                className="inline-flex items-center gap-1 rounded border border-teal-400/40 bg-teal-500/15 px-1.5 py-0.5 text-[10px] text-teal-200 hover:bg-teal-500/25"
                title={ctx.tableRegistrations.join("\n")}
              >
                <Table2 className="h-3 w-3" />
                表/向量注册 ({ctx.tableRegistrations.length})
              </button>
            )}

            {ctx.raceGlobalNames.length > 0 && (
              <button
                type="button"
                onClick={() => setInspector({ kind: "NODE", node: slice.center })}
                className="inline-flex items-center gap-1 rounded border border-rose-400/55 bg-rose-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-rose-200 hover:bg-rose-500/30"
                title={`ISR ↔ Task 共享读写风险: ${ctx.raceGlobalNames.join(", ")}`}
              >
                <ShieldAlert className="h-3 w-3 text-rose-300" />
                竞态: {ctx.raceGlobalNames.slice(0, 2).join(", ")}
                {ctx.raceGlobalNames.length > 2 ? ` +${ctx.raceGlobalNames.length - 2}` : ""}
              </button>
            )}
          </div>

          {ctx.maxSyncStackBytes > 0 && (
            <span
              className="shrink-0 font-mono text-[10px] text-[var(--fs-muted)]"
              title="从最近执行上下文入口到当前函数的最大累计同步栈估算"
            >
              路径同步栈 ~{ctx.maxSyncStackBytes}B
            </span>
          )}
        </div>
      )}

      {/* Entry chain selector & interactive breadcrumb */}
      {slice && ctx && ctx.entryPaths.length > 0 && (
        <div className="flex items-center gap-2 overflow-x-auto border-b border-[var(--fs-border)] bg-[var(--fs-bg)] px-3 py-1 text-[10px]">
          <span className="shrink-0 flex items-center gap-1 font-semibold text-[var(--fs-muted)]">
            <GitBranch className="h-3 w-3 text-cyan-400" />
            入口链:
          </span>

          {ctx.entryPaths.length > 1 && (
            <select
              value={activeEntryIdx === null ? "" : String(activeEntryIdx)}
              onChange={(e) => {
                const v = e.target.value;
                setActiveEntryIdx(v === "" ? null : Number(v));
              }}
              className="shrink-0 rounded border border-[var(--fs-border)] bg-[var(--fs-input-bg)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--fs-fg)]"
              title="切换不同顶层入口以高亮该链路"
            >
              <option value="">全部入口 ({ctx.entryPaths.length})</option>
              {ctx.entryPaths.map((p, idx) => (
                <option key={p.entryId + idx} value={idx}>
                  {domainLabel(p.domain)} {p.entryName} ({p.pathNodeNames.length}跳 · ~{p.syncStackBytes}B)
                </option>
              ))}
            </select>
          )}

          {defaultEntry && (
            <div className="flex items-center gap-1 min-w-0 font-mono">
              <span className="shrink-0 rounded bg-white/10 px-1 py-0.5 text-[9px] text-amber-200">
                {defaultEntry.tag}
              </span>
              {defaultEntry.crossesAsync && (
                <span
                  className="shrink-0 rounded border border-amber-400/40 bg-amber-500/15 px-1 py-0.5 text-[9px] text-amber-200"
                  title="该路径经过异步边界（IPC队列/任务创建/中断触发），栈上下文已切换"
                >
                  ⚡跨上下文
                </span>
              )}
              {defaultEntry.pathNodeIds.map((nid, idx) => {
                const nm = defaultEntry.pathNodeNames[idx] ?? nid;
                const isLast = idx === defaultEntry.pathNodeIds.length - 1;
                return (
                  <React.Fragment key={nid + idx}>
                    {idx > 0 && <ChevronRight className="h-3 w-3 shrink-0 text-slate-500" />}
                    <button
                      type="button"
                      onClick={() => {
                        if (!isLast) {
                          postToHost({ type: "FOCUS_SYMBOL", symbolId: nid });
                        }
                      }}
                      className={`shrink-0 rounded px-1 py-0.5 ${
                        isLast
                          ? "font-semibold text-cyan-300"
                          : "text-slate-300 hover:bg-white/10 hover:text-cyan-200"
                      }`}
                      title={isLast ? "当前焦点" : `点击将 ${nm}() 设为中心`}
                    >
                      {nm}
                    </button>
                  </React.Fragment>
                );
              })}
              {activeEntryIdx !== null && (
                <button
                  type="button"
                  onClick={() => setActiveEntryIdx(null)}
                  className="ml-1 shrink-0 rounded border border-[var(--fs-border)] px-1 py-0.5 text-[9px] text-[var(--fs-muted)] hover:text-white"
                >
                  取消高亮
                </button>
              )}
            </div>
          )}
        </div>
      )}

      {/* Optional LSP active call hints */}
      {lspHints.length > 0 && (
        <div className="flex items-center gap-1.5 overflow-x-auto border-b border-[var(--fs-border)] bg-emerald-500/10 px-3 py-1 text-[10px] text-emerald-200">
          <span className="shrink-0 font-semibold">LSP 补充下游:</span>
          {lspHints.slice(0, 6).map((h, i) => (
            <button
              key={i}
              type="button"
              onClick={() =>
                postToHost({
                  type: "JUMP_TO_SOURCE",
                  absPath: h.filePath,
                  line: h.line1Based,
                  keepContext: true,
                })
              }
              className="shrink-0 rounded border border-emerald-400/40 px-1.5 py-0.5 font-mono hover:bg-emerald-500/20"
            >
              {h.name}()
            </button>
          ))}
        </div>
      )}

      {/* ================================================================= */}
      {/* LAYER 2: Pure Multi-Hop Butterfly Call Graph Canvas                */}
      {/* ================================================================= */}
      <div className="relative flex-1 min-h-0 w-full">
        {!slice ? (
          <div className="flex h-full flex-col items-center justify-center gap-2 p-6 text-center text-xs text-[var(--fs-muted)]">
            <p className="text-sm font-semibold text-[var(--fs-fg)]">底软调用链蝴蝶图</p>
            <p>
              将光标停在 C / C++ 函数或调用处，或从左侧「底软执行入口」选择中断 / RTOS 任务 / 命令表入口。
            </p>
          </div>
        ) : (
          <ReactFlowProvider>
            <ReactFlow
              nodes={nodes}
              edges={edges}
              nodeTypes={nodeTypes}
              edgeTypes={edgeTypes}
              fitView
              fitViewOptions={{ padding: 0.2 }}
              minZoom={0.2}
              maxZoom={2}
              onPaneClick={() => {
                setInspector({ kind: "NONE" });
              }}
              onNodeClick={(_, node) => {
                const sym = (node.data as ButterflyNodeData).symbol;
                setInspector({ kind: "NODE", node: sym });
                if (sym.absPath) {
                  postToHost({
                    type: "JUMP_TO_SOURCE",
                    absPath: sym.absPath,
                    line: sym.lineStart,
                    keepContext: true,
                  });
                }
              }}
              onNodeDoubleClick={(_, node) => {
                postToHost({ type: "FOCUS_SYMBOL", symbolId: node.id });
              }}
              onEdgeClick={(_, edge) => {
                const group = groupedEdges.find((gr) => gr.edge.id === edge.id);
                if (!group) return;
                setInspector({
                  kind: "EDGE",
                  group,
                  sourceNode: allNodesById.get(group.edge.source),
                  targetNode: allNodesById.get(group.edge.target),
                });
              }}
            >
              <Background gap={20} size={1} color="rgba(148,163,184,0.14)" />
              <Controls showInteractive={false} />
            </ReactFlow>
          </ReactFlowProvider>
        )}
      </div>

      {/* ================================================================= */}
      {/* LAYER 3: On-Demand Bottom Evidence Inspector Strip (No Overlay)    */}
      {/* ================================================================= */}
      {inspector.kind === "EDGE" && (
        <div className="max-h-[190px] overflow-y-auto border-t border-cyan-500/40 bg-[var(--fs-panel)] px-3 py-2 text-[11px]">
          <div className="flex items-center justify-between gap-2 pb-1.5 border-b border-[var(--fs-border)]">
            <div className="flex flex-wrap items-center gap-1.5 font-mono">
              <span className="font-semibold text-cyan-300">
                {inspector.sourceNode?.name ?? inspector.group.edge.source}()
              </span>
              <span className="text-[var(--fs-muted)]">──▶</span>
              <span className="font-semibold text-amber-300">
                {inspector.targetNode?.name ?? inspector.group.edge.target}()
              </span>
              <span className="rounded bg-white/10 px-1.5 py-0.5 text-[10px] text-slate-200">
                {edgeKindLabel(inspector.group.edge.kind)}
              </span>
              <span className="text-[10px] text-[var(--fs-muted)]">
                ({inspector.group.allEdges.length} 处调用点)
              </span>
            </div>
            <button
              type="button"
              onClick={() => setInspector({ kind: "NONE" })}
              className="rounded p-0.5 text-[var(--fs-muted)] hover:bg-white/10 hover:text-white"
              title="关闭证据检视条 (Esc)"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>

          <div className="mt-1.5 space-y-1">
            {/* Call sites list */}
            {inspector.group.allEdges.map((ce, idx) => {
              const absPath = inspector.sourceNode?.absPath ?? "";
              const line = ce.callSiteRange?.line ?? ce.callSiteLine ?? 1;
              const col = ce.callSiteRange?.column ?? 0;
              return (
                <div
                  key={ce.id + idx}
                  className="flex items-center justify-between gap-2 rounded bg-black/25 px-2 py-1 font-mono text-[10px]"
                >
                  <div className="flex flex-wrap items-center gap-1.5 min-w-0">
                    <span className="shrink-0 text-cyan-300">
                      {ce.callSiteFile || inspector.sourceNode?.file || "?"}:L{line}
                    </span>
                    {ce.conditions.length > 0 && (
                      <span className="rounded border border-amber-400/35 bg-amber-500/10 px-1 text-[9px] text-amber-200">
                        {ce.conditions.join(" && ")}
                      </span>
                    )}
                    {ce.callSiteExpr && (
                      <code className="truncate text-slate-200">{ce.callSiteExpr}</code>
                    )}
                  </div>
                  {absPath && (
                    <button
                      type="button"
                      onClick={() =>
                        postToHost({
                          type: "JUMP_TO_SOURCE",
                          absPath,
                          line,
                          column: col,
                          keepContext: true,
                          conditionHint: ce.conditions.join(" && ") || ce.label || undefined,
                        })
                      }
                      className="shrink-0 flex items-center gap-0.5 rounded border border-cyan-500/40 bg-cyan-500/10 px-1.5 py-0.5 text-[9px] text-cyan-200 hover:bg-cyan-500/25"
                    >
                      <ExternalLink className="h-2.5 w-2.5" />
                      跳调用行
                    </button>
                  )}
                </div>
              );
            })}

            {/* Registration / Dispatch provenance */}
            {inspector.group.edge.registeredAt && (
              <div className="flex items-center justify-between gap-2 rounded border border-teal-500/30 bg-teal-500/10 px-2 py-1 font-mono text-[10px] text-teal-200">
                <span className="truncate">
                  绑定溯源: {inspector.group.edge.registeredAt}
                </span>
                {inspector.group.edge.registeredAbsPath && inspector.group.edge.registeredLine && (
                  <button
                    type="button"
                    onClick={() =>
                      postToHost({
                        type: "JUMP_TO_SOURCE",
                        absPath: inspector.group.edge.registeredAbsPath,
                        line: inspector.group.edge.registeredLine,
                        keepContext: true,
                        conditionHint: inspector.group.edge.label || "注册溯源位置",
                      })
                    }
                    className="shrink-0 flex items-center gap-0.5 rounded border border-teal-400/50 bg-teal-500/20 px-1.5 py-0.5 text-[9px] text-teal-100 hover:bg-teal-500/35"
                  >
                    <ExternalLink className="h-2.5 w-2.5" />
                    跳注册行
                  </button>
                )}
              </div>
            )}

            {/* Instance-flow disambiguation contexts */}
            {inspector.group.edge.dispatchContexts &&
              inspector.group.edge.dispatchContexts.length > 0 && (
                <div className="rounded border border-sky-500/30 bg-sky-500/10 px-2 py-1 font-mono text-[10px] text-sky-200">
                  实例限定:{" "}
                  {inspector.group.edge.dispatchContexts
                    .map(
                      (dc) =>
                        `${dc.receiver} ∈ {${dc.allocatedTypes.join(", ") || "?"}}${
                          dc.predicates.length ? ` [${dc.predicates.join(" && ")}]` : ""
                        }`
                    )
                    .join("  |  ")}
                </div>
              )}
          </div>
        </div>
      )}

      {inspector.kind === "NODE" && slice && (
        <div className="max-h-[195px] overflow-y-auto border-t border-cyan-500/40 bg-[var(--fs-panel)] px-3 py-2 text-[11px]">
          <div className="flex items-center justify-between gap-2 pb-1.5 border-b border-[var(--fs-border)]">
            <div className="flex flex-wrap items-center gap-2 font-mono min-w-0">
              <span className="font-semibold text-cyan-300">{inspector.node.name}()</span>
              <span className="text-[10px] text-[var(--fs-muted)] truncate">
                {inspector.node.file}:{inspector.node.lineStart}-{inspector.node.lineEnd}
              </span>
              {!inspector.node.isExternal && (
                <span className="rounded bg-white/10 px-1.5 py-0.5 text-[10px] text-slate-200">
                  单帧 ~{inspector.node.stackBytes}B (+{inspector.node.frameOverheadBytes}B)
                </span>
              )}
            </div>

            <div className="flex items-center gap-1.5 shrink-0">
              {inspector.node.absPath && (
                <button
                  type="button"
                  onClick={() =>
                    postToHost({
                      type: "JUMP_TO_SOURCE",
                      absPath: inspector.node.absPath,
                      line: inspector.node.lineStart,
                      keepContext: true,
                    })
                  }
                  className="flex items-center gap-0.5 rounded border border-[var(--fs-border)] px-1.5 py-0.5 text-[10px] hover:border-cyan-400"
                >
                  <ExternalLink className="h-2.5 w-2.5" /> 跳定义
                </button>
              )}
              {inspector.node.id !== slice.center.id && (
                <button
                  type="button"
                  onClick={() => postToHost({ type: "FOCUS_SYMBOL", symbolId: inspector.node.id })}
                  className="flex items-center gap-0.5 rounded border border-cyan-400/50 bg-cyan-500/15 px-1.5 py-0.5 text-[10px] text-cyan-200 hover:bg-cyan-500/25"
                >
                  <Crosshair className="h-2.5 w-2.5" /> 设为中心
                </button>
              )}
              <button
                type="button"
                onClick={() => setInspector({ kind: "NONE" })}
                className="rounded p-0.5 text-[var(--fs-muted)] hover:bg-white/10 hover:text-white"
                title="关闭检视条 (Esc)"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          </div>

          <div className="mt-1.5 grid grid-cols-1 gap-1.5 md:grid-cols-2 text-[10px]">
            {/* Left column: Shared globals & race risks */}
            <div className="space-y-1">
              <div className="font-semibold text-[var(--fs-muted)]">全局变量 / 硬件共享状态</div>
              {inspector.node.id === slice.center.id && ctx && ctx.sharedGlobals.length > 0 ? (
                <div className="space-y-1">
                  {ctx.sharedGlobals.slice(0, 6).map((g) => (
                    <div
                      key={g.name}
                      className={`rounded px-2 py-1 font-mono ${
                        g.isRaceRisk
                          ? "border border-rose-400/50 bg-rose-500/15 text-rose-100"
                          : "bg-black/25 text-slate-300"
                      }`}
                    >
                      <div className="flex items-center justify-between gap-1">
                        <span>
                          {g.isRaceRisk && "⚠ "}
                          <strong>{g.name}</strong> ({g.centerAccess})
                        </span>
                        <span className="text-[9px] text-[var(--fs-muted)]">
                          {g.typeStr}
                          {g.file ? ` · ${g.file}:${g.line}` : ""}
                        </span>
                      </div>
                      {g.isRaceRisk && (
                        <div className="mt-0.5 text-[9px] text-rose-200">
                          ISR: {g.isrAccessors.join(", ")} | Task: {g.taskAccessors.join(", ")}
                        </div>
                      )}
                    </div>
                  ))}
                </div>
              ) : inspector.node.readsGlobals.length > 0 || inspector.node.writesGlobals.length > 0 ? (
                <div className="flex flex-wrap gap-1 font-mono">
                  {inspector.node.writesGlobals.map((g) => (
                    <span
                      key={"w_" + g}
                      className="rounded border border-amber-400/35 bg-amber-500/10 px-1.5 py-0.5 text-amber-200"
                    >
                      W: {g}
                    </span>
                  ))}
                  {inspector.node.readsGlobals
                    .filter((g) => !inspector.node.writesGlobals.includes(g))
                    .map((g) => (
                      <span
                        key={"r_" + g}
                        className="rounded border border-slate-500/35 bg-white/5 px-1.5 py-0.5 text-slate-300"
                      >
                        R: {g}
                      </span>
                    ))}
                </div>
              ) : (
                <div className="text-[var(--fs-muted)]">未检测到全局变量读写。</div>
              )}
            </div>

            {/* Right column: Table registrations, stack warnings & entry paths */}
            <div className="space-y-1">
              <div className="font-semibold text-[var(--fs-muted)]">注册溯源 & 栈帧告警</div>
              {inspector.node.id === slice.center.id &&
                ctx &&
                ctx.tableRegistrations.length > 0 && (
                  <div className="space-y-0.5 font-mono">
                    {ctx.tableRegistrations.map((reg, i) => (
                      <div
                        key={i}
                        className="rounded border border-teal-500/30 bg-teal-500/10 px-2 py-0.5 text-teal-200"
                      >
                        {reg}
                      </div>
                    ))}
                  </div>
                )}

              {inspector.node.stackWarnings.length > 0 && (
                <div className="rounded border border-red-400/40 bg-red-500/15 px-2 py-1 font-mono text-red-200">
                  {inspector.node.stackWarnings.join(" · ")}
                </div>
              )}

              {inspector.node.id === slice.center.id && ctx && ctx.entryPaths.length > 0 ? (
                <div className="flex flex-wrap gap-1 pt-0.5">
                  {ctx.entryPaths.map((p, idx) => (
                    <button
                      key={p.entryId + idx}
                      type="button"
                      onClick={() => setActiveEntryIdx(activeEntryIdx === idx ? null : idx)}
                      className={`rounded border px-1.5 py-0.5 font-mono text-[9px] ${
                        activeEntryIdx === idx
                          ? "border-cyan-400 bg-cyan-500/20 text-cyan-200"
                          : "border-[var(--fs-border)] bg-black/25 text-slate-300 hover:border-cyan-400/50"
                      }`}
                    >
                      {domainLabel(p.domain)} {p.entryName} (~{p.syncStackBytes}B)
                    </button>
                  ))}
                </div>
              ) : (
                inspector.node.stackWarnings.length === 0 && (
                  <div className="font-mono text-[var(--fs-muted)] truncate">
                    {inspector.node.signature || "无额外栈告警"}
                  </div>
                )
              )}
            </div>
          </div>
        </div>
      )}

      {/* Minimal Legend Footer */}
      <div className="flex flex-wrap items-center gap-3 border-t border-[var(--fs-border)] bg-[var(--fs-panel)] px-3 py-1 text-[10px] text-[var(--fs-muted)]">
        <span>单击节点/边: 查看上下文证据</span>
        <span>双击节点: 设为中心</span>
        <span className="text-slate-300">━━ 同步调用</span>
        <span className="text-cyan-300">╌╌ .ops/表驱动</span>
        <span className="text-amber-300">━·━ 跨上下文异步(ISR/Task/IPC)</span>
        <span className="text-purple-300">┄┄ __weak覆盖</span>
        <span className="text-emerald-300">╌╌ C++虚派发</span>
      </div>
    </div>
  );
};
