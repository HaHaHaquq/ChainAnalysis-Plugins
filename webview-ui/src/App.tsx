import React, { useEffect, useState } from "react";
import "@xyflow/react/dist/style.css";
import { HostStatePayload, LspHintItem } from "./types";
import { postToHost } from "./vscodeApi";
import { LiveButterflyView } from "./components/relation/LiveButterflyView";

const INITIAL_STATE: HostStatePayload = {
  locked: false,
  canGoBack: false,
  canGoForward: false,
  includeBindEdges: true,
  enclosingSymbolId: null,
  matchedBy: "",
  expandedUpstreamIds: [],
  expandedDownstreamIds: [],
  butterfly: null,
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
        setState(msg.payload as HostStatePayload);
        setLspHints([]);
      } else if (msg.type === "LSP_HINTS") {
        if (Array.isArray(msg.lspOutgoingHints)) {
          setLspHints(msg.lspOutgoingHints as LspHintItem[]);
        }
      }
    };
    window.addEventListener("message", onMsg);
    postToHost({ type: "WEBVIEW_READY" });
    return () => window.removeEventListener("message", onMsg);
  }, []);

  return <LiveButterflyView state={state} lspHints={lspHints} />;
}

export default App;
