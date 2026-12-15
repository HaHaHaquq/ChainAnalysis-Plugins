import React from "react";
import { HostStatePayload } from "../../types";
import { LayeredFlowView } from "../flow/LayeredFlowView";

export const StudioView: React.FC<{ state: HostStatePayload }> = ({ state }) => {
  return <LayeredFlowView state={state} />;
};
