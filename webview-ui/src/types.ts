export type DomainProfile = "EMBEDDED_MCU" | "LINUX_KERNEL" | "GENERAL_CCPP";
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

export type ExecDomainKind =
  | "MAIN"
  | "ISR"
  | "RTOS_TASK"
  | "INITCALL"
  | "TABLE_REG"
  | "DRIVER_OPS";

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

export interface DispatchContextDto {
  receiver: string;
  allocatedTypes: string[];
  predicates: string[];
  conditions: string[];
}

export interface RelationEdgeDto {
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
  dispatchContexts?: DispatchContextDto[];
}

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

export interface IndexReadyPayload {
  domainProfile: DomainProfile;
  sourceKind: string;
  totalFiles: number;
  totalSymbols: number;
  totalEdges: number;
  cacheHitCount: number;
  elapsedMs: number;
  activeTarget: string;
  availableTargets: string[];
  suCalibratedCount: number;
}

export interface HostStatePayload {
  locked: boolean;
  canGoBack: boolean;
  canGoForward: boolean;
  includeBindEdges: boolean;
  enclosingSymbolId: string | null;
  matchedBy: string;
  expandedUpstreamIds: string[];
  expandedDownstreamIds: string[];
  butterfly: ButterflySliceResponse | null;
  readyInfo: IndexReadyPayload | null;
  isBottomDocked: boolean;
}

export interface LspHintItem {
  name: string;
  filePath: string;
  line1Based: number;
}
