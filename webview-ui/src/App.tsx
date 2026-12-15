import React, { useEffect, useState } from "react";
import "@xyflow/react/dist/style.css";
import {
  ArchitectureOverviewResponse,
  FunctionXRayResponse,
  HostStatePayload,
  LspHintItem,
} from "./types";
import { postToHost } from "./vscodeApi";
import { useChainStore } from "./chain/store/useChainStore";
import { LiveButterflyView } from "./components/relation/LiveButterflyView";
import { LayeredFlowView } from "./components/flow/LayeredFlowView";

const INITIAL_STATE: HostStatePayload = {
  uiMode: "LIVE_BUTTERFLY",
  locked: false,
  canGoBack: false,
  canGoForward: false,
  includeBindEdges: true,
  enclosingSymbolId: null,
  matchedBy: "",
  butterfly: null,
  studio: null,
  overview: null,
  focusedFlow: null,
  readyInfo: null,
  isBottomDocked: false,
};

export function App() {
  const [state, setState] = useState<HostStatePayload>(INITIAL_STATE);
  const [lspHints, setLspHints] = useState<LspHintItem[]>([]);

  useEffect(() => {
    const onMsg = (ev: MessageEvent) => {
      const msg = ev.data;
      if (!msg || typeof msg !== "object") return;
      if (msg.type === "STATE_SYNC" && msg.payload) {
        const incoming = msg.payload as HostStatePayload;
        setState((prev) => ({
          ...incoming,
          overview: incoming.overview ?? prev.overview,
        }));
        setLspHints([]);
      } else if (msg.type === "OVERVIEW_DATA" && msg.payload) {
        setState((prev) => ({
          ...prev,
          overview: msg.payload as ArchitectureOverviewResponse,
        }));
      } else if (msg.type === "LSP_HINTS") {
        if (Array.isArray(msg.lspOutgoingHints)) {
          setLspHints(msg.lspOutgoingHints as LspHintItem[]);
        }
      } else if (msg.type === "FUNCTION_XRAY_DATA") {
        useChainStore
          .getState()
          .setFunctionXRayResult(
            (msg.payload as FunctionXRayResponse | null) ?? null,
            typeof msg.error === "string" ? msg.error : null,
            typeof msg.symbolId === "string" ? msg.symbolId : undefined
          );
      }
    };
    window.addEventListener("message", onMsg);
    postToHost({ type: "WEBVIEW_READY" });
    return () => window.removeEventListener("message", onMsg);
  }, []);

  if (state.uiMode === "STUDIO") {
    return <LayeredFlowView state={state} />;
  }

  return <LiveButterflyView state={state} lspHints={lspHints} />;
}

export default App;
