export type DomainProfile = "EMBEDDED_MCU" | "LINUX_KERNEL" | "GENERAL_CCPP";

export type ProjectSourceKind =
  | "COMPILE_COMMANDS"
  | "LINUX_KBUILD"
  | "CMAKE_STATIC"
  | "KEIL_UVPROJX"
  | "IAR_EWP"
  | "EIDE_YML"
  | "MAKEFILE_STATIC"
  | "CPP_PROPERTIES"
  | "INCLUDE_INFERRED";

export type ArchLayer = "APP" | "CORE" | "CALLBACK" | "HAL";

export type EdgeKind =
  | "DIRECT"
  | "OPS_TABLE"
  | "ASYNC_CALLBACK"
  | "WEAK_OVERRIDE"
  | "VIRTUAL_DISPATCH";

export type EdgeRelationType =
  | "CALL"
  | "BIND"
  | "INVOKE_CB"
  | "WEAK_HOOK"
  | "VIRTUAL_CALL";

export type EntryCategory =
  | "ISR"
  | "RTOS_TASK"
  | "MAIN_LOOP"
  | "PUBLIC_API"
  | "CMD_TABLE"
  | "INITCALL"
  | "DRIVER_OPS"
  | "FILE_OPS"
  | "IRQ_WORK_TIMER"
  | "EXPORT_API";

export interface LocalVarDto {
  name: string;
  typeStr: string;
  bytes: number;
  isArray: boolean;
  isVla: boolean;
  isLarge: boolean;
}

export interface SymbolNodeDto {
  id: string;
  name: string;
  qualifiedName: string;
  signature: string;
  file: string;
  absPath: string;
  lineStart: number;
  lineEnd: number;
  nameLine: number;
  nameCol: number;
  layer: ArchLayer;
  isExternal: boolean;
  isStatic: boolean;
  isWeak: boolean;
  isCallback: boolean;
  isIsr: boolean;
  isIsrReachable?: boolean;
  hasRaceRisk?: boolean;
  hasStateMachine: boolean;
  stackBytes: number;
  frameOverheadBytes: number;
  localVars: LocalVarDto[];
  stackWarnings: string[];
  readsGlobals: string[];
  writesGlobals: string[];
  callsHeap: boolean;
  heapApis: string[];
  snippet: string;
  brief: string;
  candidates: string[];
  unexpandedIncomingCount: number;
  unexpandedOutgoingCount: number;
}

export interface RelationEdgeDto {
  dispatchContexts?: {
    receiver: string;
    allocatedTypes: string[];
    predicates: string[];
    conditions: string[];
  }[];
  id: string;
  source: string;
  target: string;
  kind: EdgeKind;
  relationType: EdgeRelationType;
  label?: string | null;
  registeredAt?: string | null;
  registeredAbsPath?: string | null;
  registeredLine?: number | null;
  callSiteLine?: number | null;
  callSiteRange?: { line: number; column: number; endLine: number; endColumn: number } | null;
  callSiteFile?: string | null;
  callSiteExpr?: string | null;
  conditions: string[];
}

export type ExecDomainKind =
  | "MAIN"
  | "ISR"
  | "RTOS_TASK"
  | "INITCALL"
  | "TABLE_REG"
  | "DRIVER_OPS";

export interface EntryPathDto {
  entryId: string;
  entryName: string;
  domain: ExecDomainKind;
  file: string;
  lineStart: number;
  tag: string;
  crossesAsync: boolean;
  pathNodeIds: string[];
  pathNodeNames: string[];
  pathEdgeIds: string[];
  syncStackBytes: number;
}

export interface SharedGlobalRiskDto {
  name: string;
  typeStr: string;
  file: string;
  line: number;
  isrAccessors: string[];
  taskAccessors: string[];
  isRaceRisk: boolean;
  centerAccess: string;
}

export interface CallChainContextDto {
  isrReachable: boolean;
  taskReachable: boolean;
  isrEntries: string[];
  taskEntries: string[];
  tableRegistrations: string[];
  entryPaths: EntryPathDto[];
  sharedGlobals: SharedGlobalRiskDto[];
  raceGlobalNames: string[];
  maxSyncStackBytes: number;
}

export interface ButterflySliceResponse {
  buildTarget?: string;
  center: SymbolNodeDto;
  upstreamNodes: SymbolNodeDto[];
  downstreamNodes: SymbolNodeDto[];
  edges: RelationEdgeDto[];
  totalIncoming: number;
  totalOutgoing: number;
  callContext: CallChainContextDto;
}

export interface CursorResolveResponse {
  originEdgeId?: string;
  buildTarget?: string;
  focusSymbol: SymbolNodeDto | null;
  enclosingSymbol?: SymbolNodeDto | null;
  matchedBy: string;
}

export interface FeatureEntryDto {
  id: string;
  name: string;
  displayName: string;
  category: EntryCategory;
  entryNodeId: string;
  summary: string;
  file: string;
  lineStart: number;
  rtosAllocatedStackBytes?: number | null;
  nodeCount: number;
}

export interface FlowStepDto {
  id: string;
  stage: string;
  title: string;
  nodeId: string;
  detail: string;
  tag: string;
}

export interface GlobalVarDto {
  name: string;
  typeStr: string;
  bytes: number;
  file: string;
  line: number;
  isStatic: boolean;
  section: string;
  readers: string[];
  writers: string[];
  isCrossContext: boolean;
}

export interface StateMachineStepDto {
  stateName: string;
  line: number;
  triggeredNodeIds: string[];
}

export interface StateMachineTimelineDto {
  ownerFnId: string;
  ownerFnName: string;
  switchExpr: string;
  steps: StateMachineStepDto[];
}

export interface StackMetricsDto {
  maxStackBytes: number;
  maxDepth: number;
  criticalPathNodeIds: string[];
  criticalPathEdgeIds: string[];
  largeStackNodeIds: string[];
  recursionNodeIds: string[];
  recursionEdgeIds: string[];
  hasRecursion: boolean;
  runtimeReq: string;
  osApisUsed: string[];
  stackKind: string;
  budgetStackBytes: number;
  budgetSourceLabel: string;
  budgetUsagePercent: number;
  overflowRisk: string;
  suCalibratedCount: number;
}

export interface CoreFileItemDto {
  file: string;
  absPath: string;
  role: string;
  functionCount: number;
}

export interface HalInterfaceItemDto {
  node: SymbolNodeDto;
  calledBy: string[];
  viaKind: EdgeKind;
}

export interface ConfigMacroDto {
  name: string;
  defaultVal: string;
  file: string;
  purpose: string;
}

export interface PortingBoundaryDto {
  coreFilesToCopy: CoreFileItemDto[];
  halInterfacesToReplace: HalInterfaceItemDto[];
  globalsUsed: GlobalVarDto[];
  totalStaticRamBytes: number;
  heapCallNodeIds: string[];
  configMacros: ConfigMacroDto[];
}

export interface FeatureChainResponse {
  domainProfile: DomainProfile;
  rootSymbolId: string;
  entryName: string;
  summary: string;
  nodes: SymbolNodeDto[];
  edges: RelationEdgeDto[];
  stackMetrics: StackMetricsDto;
  portingBoundary: PortingBoundaryDto;
  staticFlowOutline: FlowStepDto[];
  stateMachines: StateMachineTimelineDto[];
  dataRelays: GlobalVarDto[];
}

export interface PortingBundleResponse {
  ok: boolean;
  adapterFileName: string;
  adapterCode: string;
  portingChecklistMd: string;
  aiPromptText: string;
  exportedDir?: string | null;
  copiedFiles: string[];
}

export interface CodeLensItemDto {
  symbolId: string;
  name: string;
  line1Based: number;
  incomingCallCount: number;
  outgoingCallCount: number;
  callbackTriggerSources: string[];
  selfStackBytes: number;
  stackWarning?: string | null;
}

export interface WorkspaceInitSummary {
  workspaceRoot: string;
  domainProfile: DomainProfile;
  sourceKind: ProjectSourceKind;
  activeTarget: string;
  availableTargets: string[];
  totalSources: number;
  totalHeaders: number;
  includeDirsCount: number;
  definesCount: number;
  archBits: number;
}

export interface IndexReadyPayload {
  targetChange?: "cursor" | "manual";
  domainProfile: DomainProfile;
  sourceKind: ProjectSourceKind;
  totalFiles: number;
  totalSymbols: number;
  totalEdges: number;
  cacheHitCount: number;
  elapsedMs: number;
  activeTarget: string;
  availableTargets: string[];
  suCalibratedCount: number;
}

export interface IndexProgressPayload {
  percent: number;
  stage: string;
  detail: string;
  indexedFiles: number;
  totalFiles: number;
}
