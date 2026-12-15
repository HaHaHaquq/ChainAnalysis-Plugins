import React, { useCallback, useEffect, useMemo, useState } from "react";
import dagre from "@dagrejs/dagre";
import {
  Background,
  BaseEdge,
  Controls,
  Edge,
  EdgeLabelRenderer,
  EdgeProps,
  getBezierPath,
  Handle,
  Node,
  Position,
  ReactFlow,
  ReactFlowProvider,
} from "@xyflow/react";
import { ArrowLeft, RefreshCw, ScanSearch, Zap } from "lucide-react";
import {
  ArchitectureOverviewResponse,
  FocusedFlowResponse,
  HostStatePayload,
  ModuleBridgeEdgeDto,
  ModuleNodeDto,
  RelationEdgeDto,
  SymbolNodeDto,
} from "../../types";
import { postToHost } from "../../vscodeApi";
import { useChainStore } from "../../chain/store/useChainStore";
import { RelationEdge, RelationEdgeCustomData } from "../shared/RelationEdge";
import { FunctionXRayDrawer } from "../studio/FunctionXRayDrawer";

const MODULE_COLORS: Record<string, string> = {
  APP: "#b79ced",
  GATT: "#7cc4fa",
  ATT: "#5eead4",
  L2CAP: "#f0ba75",
  HCI: "#e28894",
  CORE: "#7cc4fa",
  CALLBACK: "#f0ba75",
  HAL: "#e28894",
};

interface ModuleCardNodeData extends Record<string, unknown> {
  mod: ModuleNodeDto;
  onOpenFeature: (symbolId: string) => void;
}

const ModuleCardNode: React.FC<{ data: ModuleCardNodeData }> = ({ data }) => {
  const { mod, onOpenFeature } = data;
  const accent = MODULE_COLORS[mod.colorKey] || "#7cc4fa";

  return (
    <div
      style={{ borderLeftColor: accent }}
      className="w-[196px] rounded-lg border border-slate-300/18 border-l-[3px] bg-[#161e2a] px-2.5 py-2 shadow-[0_4px_16px_rgba(0,0,0,0.28)] transition-colors hover:border-slate-300/35 hover:bg-[#1c2737]"
    >
      <Handle type="target" position={Position.Left} className="!h-2 !w-2 !bg-slate-500 !border-none" />
      <div className="mb-1.5 flex items-center justify-between gap-2">
        <span style={{ color: accent }} className="truncate font-mono text-[11.5px] font-bold">
          {mod.label}
        </span>
        <span className="shrink-0 text-[10px] text-slate-500">{mod.subtitle}</span>
      </div>
      <div className="flex flex-col gap-1">
        {mod.features.map((feat) => (
          <button
            key={feat.symbolId}
            type="button"
            onClick={(ev) => {
              ev.stopPropagation();
              onOpenFeature(feat.symbolId);
            }}
            title={`${feat.file}:${feat.lineStart}`}
            className="nodrag flex w-full items-center justify-between gap-1.5 rounded border border-slate-300/12 bg-[#0d1117]/70 px-2 py-1 text-left font-mono text-[10.5px] text-slate-200 transition-colors hover:border-[#7cc4fa] hover:bg-[#7cc4fa]/12 hover:text-white cursor-pointer"
          >
            <span className="truncate">{feat.label}</span>
            <span className="shrink-0 text-[10px] text-[#7cc4fa]/80">→</span>
          </button>
        ))}
      </div>
      <Handle type="source" position={Position.Right} className="!h-2 !w-2 !bg-slate-500 !border-none" />
    </div>
  );
};

interface BridgeEdgeData extends Record<string, unknown> {
  bridge: ModuleBridgeEdgeDto;
  onOpenBridge: (b: ModuleBridgeEdgeDto) => void;
}

const BridgeEdge: React.FC<EdgeProps> = ({
  id,
  sourceX,
  sourceY,
  targetX,
  targetY,
  sourcePosition,
  targetPosition,
  data,
}) => {
  const edgeData = data as BridgeEdgeData | undefined;
  const [edgePath, labelX, labelY] = getBezierPath({
    sourceX,
    sourceY,
    sourcePosition,
    targetX,
    targetY,
    targetPosition,
  });

  const bridge = edgeData?.bridge;
  const stroke = bridge?.hasTable
    ? "#5eead4"
    : bridge?.hasCallback
    ? "#f0ba75"
    : "#5b738f";

  return (
    <>
      <BaseEdge
        id={id}
        path={edgePath}
        style={{
          stroke,
          strokeWidth: 2,
          strokeDasharray: bridge?.hasTable || bridge?.hasCallback ? "6 4" : undefined,
        }}
      />
      {bridge && (
        <EdgeLabelRenderer>
          <button
            type="button"
            onClick={(ev) => {
              ev.stopPropagation();
              edgeData?.onOpenBridge(bridge);
            }}
            style={{
              position: "absolute",
              transform: `translate(-50%, -50%) translate(${labelX}px,${labelY}px)`,
              pointerEvents: "all",
            }}
            className="nodrag nopan rounded-full border border-[#7cc4fa]/35 bg-[#121c29]/95 px-2.5 py-0.5 text-[10.5px] text-slate-200 shadow-sm transition-all hover:border-[#5eead4] hover:text-[#5eead4] cursor-pointer"
            title="点击展开该跨层交互链路"
          >
            {bridge.label}
          </button>
        </EdgeLabelRenderer>
      )}
    </>
  );
};

interface FlowFnNodeData extends Record<string, unknown> {
  symbol: SymbolNodeDto;
  isCenter: boolean;
  isSelected: boolean;
  isDimmed: boolean;
  expandCount: number;
  isExpanded: boolean;
  onExpand: (symbolId: string) => void;
  onOpenXRay: (symbolId: string) => void;
}

const FlowFnNode: React.FC<{ data: FlowFnNodeData }> = ({ data }) => {
  const { symbol, isCenter, isSelected, isDimmed, expandCount, isExpanded, onExpand, onOpenXRay } =
    data;
  const accent = MODULE_COLORS[symbol.layer] || "#7cc4fa";
  const shortFile = symbol.file ? symbol.file.split("/").pop() : "external";

  return (
    <div
      style={{ borderLeftColor: accent, opacity: isDimmed ? 0.2 : 1 }}
      className={`relative w-[224px] rounded-lg border border-l-[3px] bg-[#161e2a] px-2.5 py-2 transition-all duration-150 ${
        isSelected
          ? "border-[#7cc4fa] ring-2 ring-[#7cc4fa]/30 bg-[#1a2536]"
          : isCenter
          ? "border-[#7cc4fa]/80 shadow-[0_0_16px_rgba(124,196,250,0.22)]"
          : "border-slate-300/18 hover:border-slate-300/38 hover:bg-[#1c2737]"
      }`}
    >
      <Handle type="target" position={Position.Left} className="!h-2 !w-2 !bg-slate-500 !border-none" />
      <div className="flex items-center justify-between gap-1.5">
        <span
          style={{ color: accent }}
          className="rounded bg-white/5 px-1.5 py-0.5 font-mono text-[9.5px] font-bold"
        >
          {symbol.layer}
        </span>
        {!symbol.isExternal && symbol.absPath && (
          <button
            type="button"
            onClick={(ev) => {
              ev.stopPropagation();
              onOpenXRay(symbol.id);
            }}
            className="nodrag inline-flex items-center gap-0.5 rounded border border-[#7cc4fa]/38 bg-[#7cc4fa]/10 px-1.5 py-0.5 text-[10px] font-semibold text-[#7cc4fa] hover:bg-[#7cc4fa]/24 cursor-pointer"
            title="函数内部逻辑透视 (X-Ray)"
          >
            <ScanSearch className="h-2.5 w-2.5" />
            透视
          </button>
        )}
      </div>

      <div
        className="mt-1 truncate font-mono text-[12px] font-bold text-slate-100"
        title={symbol.signature || symbol.name}
      >
        {symbol.name}()
      </div>
      <div className="mt-0.5 truncate font-mono text-[10px] text-slate-500">
        {shortFile}:{symbol.lineStart}
      </div>

      {(expandCount > 0 || isExpanded) && (
        <button
          type="button"
          onClick={(ev) => {
            ev.stopPropagation();
            onExpand(symbol.id);
          }}
          title={isExpanded ? "收起已展开节点" : `展开下游 +${expandCount}`}
          className={`nodrag absolute top-1/2 -right-3 z-10 flex h-5 w-5 -translate-y-1/2 items-center justify-center rounded-full border font-mono text-[11px] font-bold transition-transform hover:scale-110 cursor-pointer ${
            isExpanded
              ? "border-slate-500 bg-[#131922] text-slate-300"
              : "border-[#5eead4]/65 bg-[#102024] text-[#5eead4] hover:bg-[#5eead4] hover:text-[#081214]"
          }`}
        >
          {isExpanded ? "−" : "+"}
        </button>
      )}
      <Handle type="source" position={Position.Right} className="!h-2 !w-2 !bg-slate-500 !border-none" />
    </div>
  );
};

const overviewNodeTypes = { moduleNode: ModuleCardNode };
const overviewEdgeTypes = { bridgeEdge: BridgeEdge };
const flowNodeTypes = { flowFnNode: FlowFnNode };
const flowEdgeTypes = { relationEdge: RelationEdge };

function layoutOverview(
  overview: ArchitectureOverviewResponse,
  onOpenFeature: (symbolId: string) => void,
  onOpenBridge: (b: ModuleBridgeEdgeDto) => void
): { nodes: Node<ModuleCardNodeData>[]; edges: Edge<BridgeEdgeData>[] } {
  const g = new dagre.graphlib.Graph();
  g.setGraph({ rankdir: "LR", nodesep: 34, ranksep: 130, marginx: 32, marginy: 32 });
  g.setDefaultEdgeLabel(() => ({}));

  for (const mod of overview.modules) {
    const h = 46 + Math.max(1, mod.features.length) * 28;
    g.setNode(mod.id, { width: 196, height: h });
  }
  for (const b of overview.bridges) {
    g.setEdge(b.sourceModuleId, b.targetModuleId);
  }
  dagre.layout(g);

  const nodes: Node<ModuleCardNodeData>[] = overview.modules.map((mod) => {
    const pos = g.node(mod.id) ?? { x: mod.rank * 280, y: 120, height: 102 };
    return {
      id: mod.id,
      type: "moduleNode",
      position: { x: pos.x - 98, y: pos.y - (pos.height ?? 102) / 2 },
      data: { mod, onOpenFeature },
    };
  });

  const edges: Edge<BridgeEdgeData>[] = overview.bridges.map((b) => ({
    id: b.id,
    source: b.sourceModuleId,
    target: b.targetModuleId,
    type: "bridgeEdge",
    data: { bridge: b, onOpenBridge },
  }));

  return { nodes, edges };
}

function computeConnectedSet(edges: RelationEdgeDto[], selectedId: string | null): Set<string> | null {
  if (!selectedId) return null;
  const set = new Set<string>([selectedId]);
  let changed = true;
  while (changed) {
    changed = false;
    for (const e of edges) {
      if (set.has(e.source) && !set.has(e.target)) {
        set.add(e.target);
        changed = true;
      }
      if (set.has(e.target) && !set.has(e.source)) {
        set.add(e.source);
        changed = true;
      }
    }
  }
  return set;
}

function layoutFocusedFlow(
  flow: FocusedFlowResponse,
  selectedNodeId: string | null,
  expandedIds: Set<string>,
  onExpand: (symbolId: string) => void,
  onOpenXRay: (symbolId: string) => void
): { nodes: Node<FlowFnNodeData>[]; edges: Edge<RelationEdgeCustomData>[] } {
  const g = new dagre.graphlib.Graph();
  g.setGraph({ rankdir: "LR", nodesep: 30, ranksep: 125, marginx: 32, marginy: 32 });
  g.setDefaultEdgeLabel(() => ({}));

  for (const n of flow.nodes) {
    g.setNode(n.id, { width: 224, height: 74 });
  }
  for (const e of flow.edges) {
    if (g.hasNode(e.source) && g.hasNode(e.target)) {
      g.setEdge(e.source, e.target);
    }
  }
  dagre.layout(g);

  const hlSet = computeConnectedSet(flow.edges, selectedNodeId);

  const nodes: Node<FlowFnNodeData>[] = flow.nodes.map((sym) => {
    const pos = g.node(sym.id) ?? { x: 0, y: 0 };
    const isDimmed = Boolean(hlSet && !hlSet.has(sym.id));
    return {
      id: sym.id,
      type: "flowFnNode",
      position: { x: pos.x - 112, y: pos.y - 37 },
      data: {
        symbol: sym,
        isCenter: flow.centerSymbolId === sym.id,
        isSelected: selectedNodeId === sym.id,
        isDimmed,
        expandCount: flow.expandableDownstream[sym.id] ?? 0,
        isExpanded: expandedIds.has(sym.id),
        onExpand,
        onOpenXRay,
      },
    };
  });

  const edges: Edge<RelationEdgeCustomData>[] = flow.edges.map((e) => {
    const onHl = Boolean(hlSet && hlSet.has(e.source) && hlSet.has(e.target));
    const dimmed = Boolean(hlSet && !onHl);
    return {
      id: e.id,
      source: e.source,
      target: e.target,
      type: "relationEdge",
      data: {
        kind: e.kind,
        relationType: e.relationType,
        label: e.label ?? undefined,
        registeredAt: e.registeredAt ?? undefined,
        conditions: e.conditions,
        isHighlightedChain: onHl,
        dimmed,
      },
    };
  });

  return { nodes, edges };
}

export const LayeredFlowView: React.FC<{ state: HostStatePayload }> = ({ state }) => {
  const overview = state.overview;
  const focusedFlow = state.focusedFlow;

  const [includeIndirect, setIncludeIndirect] = useState(true);
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  const [expandedIds, setExpandedIds] = useState<string[]>([]);
  const [toast, setToast] = useState<string>("点模块功能或跨层连线展开 · 单击节点高亮并跳源码");

  const xraySymbolId = useChainStore((s) => s.xraySymbolId);
  const openFunctionXRay = useChainStore((s) => s.openFunctionXRay);
  const closeFunctionXRay = useChainStore((s) => s.closeFunctionXRay);

  // Request overview on mount if not preloaded yet
  useEffect(() => {
    if (!overview) {
      postToHost({ type: "LOAD_OVERVIEW" });
    }
  }, [overview]);

  // Reset local selection/expansion when switching focused flow target
  const flowSignature = focusedFlow
    ? `${focusedFlow.kind}:${focusedFlow.centerSymbolId ?? ""}:${focusedFlow.sourceModuleId ?? ""}:${focusedFlow.targetModuleId ?? ""}`
    : "L0";
  useEffect(() => {
    setSelectedNodeId(null);
    setExpandedIds([]);
  }, [flowSignature]);

  // Close X-Ray drawer on Escape
  useEffect(() => {
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape" && xraySymbolId) {
        closeFunctionXRay();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [xraySymbolId, closeFunctionXRay]);

  const handleOpenFeature = useCallback(
    (symbolId: string) => {
      setExpandedIds([]);
      postToHost({
        type: "LOAD_FOCUSED_FLOW",
        kind: "FEATURE",
        symbolId,
        expandedIds: [],
        includeIndirect,
      });
    },
    [includeIndirect]
  );

  const handleOpenBridge = useCallback(
    (bridge: ModuleBridgeEdgeDto) => {
      setExpandedIds([]);
      postToHost({
        type: "LOAD_FOCUSED_FLOW",
        kind: "BRIDGE",
        sourceModuleId: bridge.sourceModuleId,
        targetModuleId: bridge.targetModuleId,
        expandedIds: [],
        includeIndirect,
      });
    },
    [includeIndirect]
  );

  const handleExpandNode = useCallback(
    (symbolId: string) => {
      if (!focusedFlow) return;
      const next = expandedIds.includes(symbolId)
        ? expandedIds.filter((id) => id !== symbolId)
        : [...expandedIds, symbolId];
      setExpandedIds(next);
      postToHost({
        type: "LOAD_FOCUSED_FLOW",
        kind: focusedFlow.kind,
        symbolId: focusedFlow.centerSymbolId ?? undefined,
        sourceModuleId: focusedFlow.sourceModuleId ?? undefined,
        targetModuleId: focusedFlow.targetModuleId ?? undefined,
        expandedIds: next,
        includeIndirect,
      });
    },
    [focusedFlow, expandedIds, includeIndirect]
  );

  const handleToggleIndirect = useCallback(() => {
    const next = !includeIndirect;
    setIncludeIndirect(next);
    if (focusedFlow) {
      postToHost({
        type: "LOAD_FOCUSED_FLOW",
        kind: focusedFlow.kind,
        symbolId: focusedFlow.centerSymbolId ?? undefined,
        sourceModuleId: focusedFlow.sourceModuleId ?? undefined,
        targetModuleId: focusedFlow.targetModuleId ?? undefined,
        expandedIds,
        includeIndirect: next,
      });
    }
  }, [includeIndirect, focusedFlow, expandedIds]);

  const overviewGraph = useMemo(() => {
    if (!overview) return { nodes: [], edges: [] };
    return layoutOverview(overview, handleOpenFeature, handleOpenBridge);
  }, [overview, handleOpenFeature, handleOpenBridge]);

  const expandedSet = useMemo(() => new Set(expandedIds), [expandedIds]);
  const flowGraph = useMemo(() => {
    if (!focusedFlow) return { nodes: [], edges: [] };
    return layoutFocusedFlow(
      focusedFlow,
      selectedNodeId,
      expandedSet,
      handleExpandNode,
      openFunctionXRay
    );
  }, [focusedFlow, selectedNodeId, expandedSet, handleExpandNode, openFunctionXRay]);

  return (
    <div className="flex h-full w-full flex-col bg-[#0d1117] text-[#e6edf3]">
      {/* Slim 38px Top Bar */}
      <div className="flex h-[38px] shrink-0 items-center justify-between gap-2 border-b border-slate-300/14 bg-[#131922] px-3 text-xs">
        <div className="flex min-w-0 items-center gap-1.5">
          <button
            type="button"
            onClick={() => postToHost({ type: "SET_UI_MODE", mode: "LIVE_BUTTERFLY" })}
            className="flex shrink-0 items-center gap-1 rounded border border-[#7cc4fa]/40 bg-[#7cc4fa]/12 px-2 py-0.5 text-[11px] font-semibold text-[#b8e1ff] hover:bg-[#7cc4fa]/22 cursor-pointer"
            title="切回光标实时跟随蝴蝶图"
          >
            <Zap className="h-3 w-3" /> 光标蝴蝶图
          </button>

          <span className="text-slate-600">|</span>

          {focusedFlow ? (
            <>
              <button
                type="button"
                onClick={() => {
                  closeFunctionXRay();
                  postToHost({ type: "CLEAR_FOCUSED_FLOW" });
                }}
                className="flex shrink-0 items-center gap-1 rounded px-1.5 py-0.5 text-[11.5px] font-semibold text-[#7cc4fa] hover:bg-[#7cc4fa]/12 cursor-pointer"
              >
                <ArrowLeft className="h-3 w-3" /> 总览
              </button>
              <span className="text-slate-600">/</span>
              <span className="truncate font-mono text-[12px] font-semibold text-slate-100">
                {focusedFlow.title}
              </span>
            </>
          ) : (
            <span className="truncate font-semibold text-slate-100">
              {overview?.projectName || "工程"} · 模块总览
            </span>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-1.5">
          <button
            type="button"
            onClick={handleToggleIndirect}
            className={`rounded border px-2 py-0.5 text-[11px] cursor-pointer ${
              includeIndirect
                ? "border-[#5eead4]/50 bg-[#5eead4]/10 text-[#5eead4]"
                : "border-slate-300/16 bg-[#0d1117] text-slate-400"
            }`}
            title="显示或隐藏表驱动与回调注册边"
          >
            表驱动/回调: {includeIndirect ? "开" : "关"}
          </button>
          <button
            type="button"
            onClick={() => postToHost({ type: "LOAD_OVERVIEW" })}
            className="flex items-center gap-1 rounded border border-slate-300/16 bg-[#0d1117] px-2 py-0.5 text-[11px] text-slate-400 hover:border-slate-300/35 hover:text-slate-100 cursor-pointer"
            title="刷新模块总览"
          >
            <RefreshCw className="h-3 w-3" />
          </button>
        </div>
      </div>

      {/* Interactive Canvas + Optional L2 X-Ray Drawer */}
      <div className="relative flex flex-1 min-h-0 overflow-hidden">
        <div className="relative flex-1 min-w-0 h-full">
          {focusedFlow ? (
            <ReactFlowProvider key={`l1-${flowSignature}`}>
              <ReactFlow
                nodes={flowGraph.nodes}
                edges={flowGraph.edges}
                nodeTypes={flowNodeTypes}
                edgeTypes={flowEdgeTypes}
                fitView
                fitViewOptions={{ padding: 0.2 }}
                minZoom={0.25}
                maxZoom={2}
                proOptions={{ hideAttribution: true }}
                onPaneClick={() => setSelectedNodeId(null)}
                onNodeClick={(_, node) => {
                  const sym = (node.data as FlowFnNodeData).symbol;
                  setSelectedNodeId((prev) => (prev === node.id ? null : node.id));
                  if (sym.absPath) {
                    setToast(`→ ${sym.file}:${sym.lineStart} · ${sym.name}()`);
                    postToHost({
                      type: "JUMP_TO_SOURCE",
                      absPath: sym.absPath,
                      line: sym.lineStart,
                    });
                  }
                }}
                onNodeDoubleClick={(_, node) => {
                  handleOpenFeature(node.id);
                }}
                onEdgeClick={(_, edge) => {
                  const found = focusedFlow.edges.find((x) => x.id === edge.id);
                  const srcNode = focusedFlow.nodes.find((n) => n.id === edge.source);
                  const hint = found?.registeredAt
                    ? `绑定: ${found.registeredAt}`
                    : found?.label || "直接调用";
                  setToast(`→ ${hint}`);
                  if (srcNode?.absPath && found?.callSiteLine) {
                    postToHost({
                      type: "JUMP_TO_SOURCE",
                      absPath: srcNode.absPath,
                      line: found.callSiteLine,
                      conditionHint: hint,
                    });
                  }
                }}
              >
                <Background gap={22} size={1} color="rgba(148,163,184,0.14)" />
                <Controls showInteractive={false} />
              </ReactFlow>
            </ReactFlowProvider>
          ) : overview && overview.modules.length > 0 ? (
            <ReactFlowProvider key={`l0-${overview.modules.length}-${overview.bridges.length}`}>
              <ReactFlow
                nodes={overviewGraph.nodes}
                edges={overviewGraph.edges}
                nodeTypes={overviewNodeTypes}
                edgeTypes={overviewEdgeTypes}
                fitView
                fitViewOptions={{ padding: 0.2 }}
                minZoom={0.25}
                maxZoom={1.8}
                proOptions={{ hideAttribution: true }}
              >
                <Background gap={22} size={1} color="rgba(148,163,184,0.14)" />
                <Controls showInteractive={false} />
              </ReactFlow>
            </ReactFlowProvider>
          ) : (
            <div className="flex h-full flex-col items-center justify-center gap-2 text-xs text-slate-400">
              <span>正在聚合工程模块总览...</span>
            </div>
          )}
        </div>

        {xraySymbolId && <FunctionXRayDrawer />}
      </div>

      {/* Single-line Compact Footer Legend & Status Toast */}
      <div className="flex h-[28px] shrink-0 items-center justify-between gap-4 border-t border-slate-300/14 bg-[#131922] px-3 text-[11px] text-slate-500">
        <div className="flex shrink-0 items-center gap-3">
          <span className="inline-flex items-center gap-1.5 whitespace-nowrap">
            <span className="h-0.5 w-3.5 bg-[#64748b]" /> 直接调用
          </span>
          <span className="inline-flex items-center gap-1.5 whitespace-nowrap text-[#f6cfa0]">
            <span className="w-3.5 border-t-2 border-dashed border-[#f0ba75]" /> 回调注册
          </span>
          <span className="inline-flex items-center gap-1.5 whitespace-nowrap text-[#9cf5e7]">
            <span className="w-3.5 border-t-2 border-dashed border-[#5eead4]" /> 表驱动 / ops表
          </span>
        </div>
        <span className="truncate font-mono text-[10.5px] text-[#7cc4fa]">{toast}</span>
      </div>
    </div>
  );
};
