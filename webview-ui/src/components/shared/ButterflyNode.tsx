import React from "react";
import { Handle, Position } from "@xyflow/react";
import { AlertTriangle, Cpu, Plus, ShieldAlert, Zap } from "lucide-react";
import { ArchLayer, SymbolNodeDto } from "../../types";

export interface ButterflyNodeData extends Record<string, unknown> {
  symbol: SymbolNodeDto;
  role: "UPSTREAM" | "CENTER" | "DOWNSTREAM";
  showStack: boolean;
  isSelectedFocus?: boolean;
  isOnSelectedChain?: boolean;
  isDimmedBySelection?: boolean;
  onExpandNode?: (dir: "UPSTREAM" | "DOWNSTREAM", nodeId: string) => void;
  onSwitchCandidate?: (id: string) => void;
}

const LAYER_STRIPE: Record<ArchLayer, string> = {
  APP: "bg-indigo-400",
  CORE: "bg-teal-400",
  CALLBACK: "bg-amber-400",
  HAL: "bg-rose-400",
};

const LAYER_BADGE: Record<ArchLayer, { label: string; cls: string }> = {
  APP: { label: "APP", cls: "bg-[#859ce0]/20 text-[#b4c4f4] border-[#859ce0]/40" },
  CORE: { label: "CORE", cls: "bg-[#69ad99]/20 text-[#9cd4c4] border-[#69ad99]/40" },
  CALLBACK: { label: "CB", cls: "bg-[#d2a266]/20 text-[#ecc89a] border-[#d2a266]/40" },
  HAL: { label: "HAL", cls: "bg-[#c9858d]/20 text-[#e6b3ba] border-[#c9858d]/40" },
};

export const ButterflyNode: React.FC<{ data: ButterflyNodeData; selected?: boolean }> = ({
  data,
  selected,
}) => {
  const {
    symbol,
    role,
    showStack,
    isSelectedFocus,
    isOnSelectedChain,
    isDimmedBySelection,
  } = data;

  const badge = LAYER_BADGE[symbol.layer] ?? LAYER_BADGE.CORE;
  const stripe = LAYER_STRIPE[symbol.layer] ?? LAYER_STRIPE.CORE;
  const isCenter = role === "CENTER";
  const hasStackWarn = symbol.stackWarnings.length > 0 || symbol.stackBytes >= 256;
  const isIsr = symbol.isIsr;
  const isIsrReach = !symbol.isIsr && Boolean(symbol.isIsrReachable);
  const hasRace = Boolean(symbol.hasRaceRisk);

  const borderCls = isSelectedFocus
    ? "border-cyan-300 ring-2 ring-cyan-400/35 shadow-[0_6px_22px_rgba(56,189,248,0.28)]"
    : isCenter
    ? "border-[#7cc4fa] shadow-[0_0_16px_rgba(124,196,250,0.3)]"
    : isOnSelectedChain
    ? "border-cyan-400/75 shadow-[0_4px_16px_rgba(56,189,248,0.18)]"
    : selected
    ? "border-sky-400"
    : "border-[var(--fs-border)]";

  return (
    <div
      style={{ opacity: isDimmedBySelection ? 0.22 : 1 }}
      className={`group relative overflow-hidden rounded-lg border bg-[var(--fs-panel)] pl-3 pr-2.5 py-2 text-left transition-all duration-150 ${borderCls} ${
        isCenter ? "min-w-[260px] max-w-[300px]" : "min-w-[225px] max-w-[268px]"
      }`}
    >
      <div className={`absolute inset-y-0 left-0 w-1 ${stripe}`} />
      <Handle type="target" position={Position.Left} className="!h-2 !w-2 !bg-cyan-400" />
      <Handle type="source" position={Position.Right} className="!h-2 !w-2 !bg-amber-400" />

      {/* Row 1: Exec domain icons + name + compact hardware badges */}
      <div className="flex items-center justify-between gap-1.5">
        <div className="flex items-center gap-1 min-w-0">
          {isIsr && (
            <span title="硬件中断入口 (ISR)">
              <Zap className="h-3.5 w-3.5 shrink-0 text-amber-400" />
            </span>
          )}
          {isIsrReach && (
            <span title="ISR 中断上下文同步可达">
              <Zap className="h-3 w-3 shrink-0 text-amber-300/70" />
            </span>
          )}
          {symbol.isExternal && (
            <span title="外部底层边界 API">
              <Cpu className="h-3.5 w-3.5 shrink-0 text-rose-400" />
            </span>
          )}
          <span
            className={`truncate font-mono text-xs font-semibold ${
              isCenter ? "text-cyan-300" : "text-[var(--fs-fg)]"
            }`}
            title={symbol.qualifiedName || symbol.name}
          >
            {symbol.name}()
          </span>
          {symbol.isWeak && (
            <span
              className="shrink-0 rounded bg-purple-500/20 px-1 text-[8px] font-mono text-purple-200 border border-purple-400/35"
              title="__weak 弱符号定义"
            >
              weak
            </span>
          )}
        </div>

        <div className="flex items-center gap-1 shrink-0">
          {hasRace && (
            <span
              className="rounded border border-rose-400/50 bg-rose-500/20 px-1 py-0.5 text-[9px] font-semibold text-rose-200"
              title="访问了 ISR 与 Task 共享的全局变量（潜在并发竞态）"
            >
              <ShieldAlert className="inline h-2.5 w-2.5 mr-0.5" />
              竞态
            </span>
          )}
          {showStack && !symbol.isExternal && (
            <span
              className={`rounded px-1 py-0.5 font-mono text-[9px] font-semibold ${
                hasStackWarn
                  ? "bg-red-500/20 text-red-300 border border-red-400/40"
                  : "bg-white/10 text-[var(--fs-muted)]"
              }`}
              title={symbol.stackWarnings.join("; ") || `单帧栈约 ${symbol.stackBytes} Bytes`}
            >
              {hasStackWarn && <AlertTriangle className="inline h-2.5 w-2.5 mr-0.5" />}
              {symbol.stackBytes}B
            </span>
          )}
          <span className={`rounded border px-1 py-0.5 text-[9px] font-bold ${badge.cls}`}>
            {badge.label}
          </span>
        </div>
      </div>

      {/* Row 2: Source file:line + per-node incremental +N expansion handles */}
      <div className="mt-1 flex items-center justify-between gap-2 text-[10px] text-[var(--fs-muted)]">
        <span className="truncate font-mono" title={`${symbol.file}:${symbol.lineStart}`}>
          {symbol.file || "external"}:{symbol.lineStart}
        </span>

        <div className="flex items-center gap-1 shrink-0">
          {(role === "UPSTREAM" || role === "CENTER") &&
            symbol.unexpandedIncomingCount > 0 &&
            data.onExpandNode && (
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  data.onExpandNode?.("UPSTREAM", symbol.id);
                }}
                className="flex items-center rounded bg-sky-500/20 px-1.5 py-0.5 text-[9px] font-semibold text-sky-300 hover:bg-sky-500/35"
                title={`仅展开 ${symbol.name}() 的 ${symbol.unexpandedIncomingCount} 个上游调用者`}
              >
                <Plus className="h-2.5 w-2.5" />
                {symbol.unexpandedIncomingCount}
              </button>
            )}
          {(role === "DOWNSTREAM" || role === "CENTER") &&
            symbol.unexpandedOutgoingCount > 0 &&
            data.onExpandNode && (
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  data.onExpandNode?.("DOWNSTREAM", symbol.id);
                }}
                className="flex items-center rounded bg-amber-500/20 px-1.5 py-0.5 text-[9px] font-semibold text-amber-300 hover:bg-amber-500/35"
                title={`仅展开 ${symbol.name}() 的 ${symbol.unexpandedOutgoingCount} 个下游被调函数`}
              >
                <Plus className="h-2.5 w-2.5" />
                {symbol.unexpandedOutgoingCount}
              </button>
            )}
        </div>
      </div>

      {symbol.candidates && symbol.candidates.length > 1 && data.onSwitchCandidate && (
        <div className="mt-1.5" onClick={(e) => e.stopPropagation()}>
          <select
            value={symbol.id}
            onChange={(e) => data.onSwitchCandidate?.(e.target.value)}
            className="w-full rounded border border-[var(--fs-border)] bg-[var(--fs-input-bg)] px-1.5 py-0.5 text-[9px] text-[var(--fs-fg)]"
            title="检测到多个同名实现，可切换查看"
          >
            {symbol.candidates.map((cid) => (
              <option key={cid} value={cid}>
                实现: {cid.split("#")[1] ?? cid}
              </option>
            ))}
          </select>
        </div>
      )}
    </div>
  );
};
