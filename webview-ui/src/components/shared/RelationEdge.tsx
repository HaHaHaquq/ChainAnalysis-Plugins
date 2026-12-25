import React from "react";
import {
  BaseEdge,
  EdgeLabelRenderer,
  EdgeProps,
  getBezierPath,
} from "@xyflow/react";
import { EdgeKind, EdgeRelationType, RelationEdgeDto } from "../../types";

export interface GroupedEdgeItem {
  edge: RelationEdgeDto;
  allEdges: RelationEdgeDto[];
}

// Collapse parallel call sites between the same pair for clean drawing,
// while preserving every individual call site for the evidence inspector.
export function groupCallSitesWithDetails(edges: RelationEdgeDto[]): GroupedEdgeItem[] {
  const groups = new Map<string, RelationEdgeDto[]>();
  for (const edge of edges) {
    const key = JSON.stringify([edge.source, edge.target, edge.kind, edge.relationType]);
    const group = groups.get(key);
    if (group) group.push(edge);
    else groups.set(key, [edge]);
  }
  return Array.from(groups.values(), (list) => {
    const sorted = [...list].sort((a, b) => (a.callSiteLine ?? 0) - (b.callSiteLine ?? 0));
    const first = sorted[0];
    if (sorted.length === 1) {
      let label = first.label ?? null;
      if (!label && first.conditions.length > 0) {
        label = first.conditions[first.conditions.length - 1];
      }
      return { edge: { ...first, label }, allEdges: sorted };
    }
    const baseLabel = first.label ? `${first.label} ×${sorted.length}` : `×${sorted.length} 处调用`;
    return {
      edge: { ...first, label: baseLabel },
      allEdges: sorted,
    };
  });
}

export interface RelationEdgeCustomData extends Record<string, unknown> {
  kind: EdgeKind;
  relationType: EdgeRelationType;
  label?: string | null;
  registeredAt?: string | null;
  conditions?: string[];
  isHighlightedChain?: boolean;
  isSelectedEdge?: boolean;
  dimmed?: boolean;
}

export const RelationEdge: React.FC<EdgeProps> = ({
  source,
  target,
  sourceX,
  sourceY,
  targetX,
  targetY,
  sourcePosition,
  targetPosition,
  data,
  selected,
}) => {
  const edgeData = data as RelationEdgeCustomData | undefined;
  let [edgePath, labelX, labelY] = getBezierPath({
    sourceX,
    sourceY,
    sourcePosition,
    targetX,
    targetY,
    targetPosition,
  });

  if (source === target) {
    const y = Math.min(sourceY, targetY) - 68;
    edgePath = `M ${sourceX} ${sourceY} C ${sourceX + 70} ${y}, ${targetX - 70} ${y}, ${targetX} ${targetY}`;
    labelX = (sourceX + targetX) / 2;
    labelY = y + 17;
  }

  const kind = edgeData?.kind ?? "DIRECT";
  const isRec = source === target;
  const isHighlighted = Boolean(edgeData?.isHighlightedChain || edgeData?.isSelectedEdge || selected);
  const dimmed = Boolean(edgeData?.dimmed);

  let stroke = "#64748b";
  let dash: string | undefined;
  let animated = false;

  if (kind === "ASYNC_CALLBACK") {
    stroke = isHighlighted ? "#fbbf24" : "#d97706";
    dash = "8 4 2 4"; // Distinct dash-dot for cross-context / stack-switch async edges
    animated = !dimmed;
  } else if (kind === "OPS_TABLE") {
    stroke = isHighlighted ? "#38bdf8" : "#0891b2";
    dash = "6 4";
    animated = !dimmed;
  } else if (kind === "WEAK_OVERRIDE") {
    stroke = isHighlighted ? "#d8b4fe" : "#a855f7";
    dash = "4 4";
  } else if (kind === "VIRTUAL_DISPATCH") {
    stroke = isHighlighted ? "#6ee7b7" : "#10b981";
    dash = "6 3";
  } else if (isRec) {
    stroke = "#c084fc";
    dash = "5 4";
  } else if (isHighlighted) {
    stroke = "#7cc4fa";
  }

  const labelText = edgeData?.label || (source === target ? "递归" : undefined);

  return (
    <>
      <BaseEdge
        path={edgePath}
        style={{
          stroke,
          strokeWidth: isHighlighted ? 2.6 : 1.6,
          strokeDasharray: dash,
          opacity: dimmed ? 0.14 : 1,
          animation: animated ? "dashdraw 0.9s linear infinite" : undefined,
        }}
      />
      {labelText && (
        <EdgeLabelRenderer>
          <div
            style={{
              position: "absolute",
              transform: `translate(-50%, -50%) translate(${labelX}px,${labelY}px)`,
              pointerEvents: "all",
              opacity: dimmed ? 0.18 : 1,
            }}
            title={
              [
                edgeData?.registeredAt ? `溯源: ${edgeData.registeredAt}` : "",
                edgeData?.conditions?.length ? `条件: ${edgeData.conditions.join(" && ")}` : "",
              ]
                .filter(Boolean)
                .join("\n") || labelText
            }
            className={`nodrag nopan max-w-[175px] truncate rounded border px-1.5 py-0.5 font-mono text-[9px] shadow ${
              isHighlighted
                ? "border-cyan-400/70 bg-slate-900/95 text-cyan-200"
                : "border-[var(--fs-border)] bg-[var(--fs-panel)]/95 text-[var(--fs-fg)]"
            }`}
          >
            {labelText}
          </div>
        </EdgeLabelRenderer>
      )}
    </>
  );
};
