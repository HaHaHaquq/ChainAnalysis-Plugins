import { create } from "zustand";
import { postToHost } from "../../vscodeApi";
import { FunctionXRayResponse } from "../../types";

interface ChainWebviewStore {
  xraySymbolId: string | null;
  xrayData: FunctionXRayResponse | null;
  xrayLoading: boolean;
  xrayError: string | null;

  openFunctionXRay: (symbolId: string) => void;
  setFunctionXRayResult: (
    data: FunctionXRayResponse | null,
    error: string | null,
    requestedSymbolId?: string
  ) => void;
  closeFunctionXRay: () => void;
}

export const useChainStore = create<ChainWebviewStore>((set) => ({
  xraySymbolId: null,
  xrayData: null,
  xrayLoading: false,
  xrayError: null,

  openFunctionXRay: (symbolId) => {
    set({
      xraySymbolId: symbolId,
      xrayLoading: true,
      xrayError: null,
    });
    postToHost({ type: "LOAD_FUNCTION_XRAY", symbolId });
  },

  setFunctionXRayResult: (data, error, requestedSymbolId) =>
    set((s) => {
      if (!s.xraySymbolId) return s;
      const respId = requestedSymbolId || data?.symbolId;
      if (respId && respId !== s.xraySymbolId) return s;
      return {
        xrayData: data,
        xrayLoading: false,
        xrayError: error,
      };
    }),

  closeFunctionXRay: () =>
    set({
      xraySymbolId: null,
      xrayData: null,
      xrayLoading: false,
      xrayError: null,
    }),
}));
