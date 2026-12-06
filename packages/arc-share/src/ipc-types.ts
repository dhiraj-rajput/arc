export const IPC_PROTOCOL_VERSION = 1;

type JsonPrimitive = string | number | boolean | null;
export type JsonValue = JsonPrimitive | JsonValue[] | { [key: string]: JsonValue };
export type JsonRpcId = string | number;

export interface JsonRpcRequest<TParams = JsonValue> {
  jsonrpc: "2.0";
  id: JsonRpcId;
  method: string;
  params?: TParams | undefined;
}

export interface JsonRpcError {
  code: number;
  message: string;
  data?: JsonValue | undefined;
}

interface JsonRpcSuccessResponse<TResult = JsonValue> {
  jsonrpc: "2.0";
  id: JsonRpcId;
  result: TResult;
}

interface JsonRpcErrorResponse {
  jsonrpc: "2.0";
  id: JsonRpcId | null;
  error: JsonRpcError;
}

export type JsonRpcResponse<TResult = JsonValue> =
  | JsonRpcSuccessResponse<TResult>
  | JsonRpcErrorResponse;

export interface JsonRpcNotification<TParams = JsonValue> {
  jsonrpc: "2.0";
  method: string;
  seq?: number | undefined;
  params?: TParams | undefined;
}

export interface HandshakeParams {
  clientVersion: string;
  protocolVersion: number;
}

export interface Handshake {
  daemonVersion: string;
  protocolVersion: number;
  capabilities: string[];
}

export interface SendParams {
  paths: string[];
  to?: string | undefined;
  note?: string | undefined;
  lanOnly?: boolean | undefined;
  forceRelay?: boolean | undefined;
  relayUrl?: string | undefined;
  approve?: boolean | undefined;
}

export interface SendResult {
  transferId: string;
  ticket?: string | undefined;
  state: "completed" | "queued" | "declined" | "deferred";
}

export interface GetParams {
  ticket: string;
  outDir?: string | undefined;
  lanOnly?: boolean | undefined;
  forceRelay?: boolean | undefined;
  relayUrl?: string | undefined;
}

export interface GetResult {
  transferId: string;
  outDir: string;
  filesReceived: number;
  bytesReceived: number;
}

export interface RecvParams {
  outDir?: string | undefined;
  auto?: boolean | undefined;
}

export interface RecvResult {
  active: boolean;
  transfersCompleted: number;
}

export interface DoctorCheck {
  name: string;
  status: "ok" | "warn" | "fail";
  detail: string;
}

export interface DoctorParams {
  peer?: string | undefined;
  probeRelay?: boolean | undefined;
}

export interface DoctorResult {
  ok: boolean;
  checks: DoctorCheck[];
}

export interface StatusResult {
  running: boolean;
  pid?: number | undefined;
  version: string;
  uptimeSecs: number;
  activeTransfers: number;
  networkMode?: string | undefined;
}

export interface TransferProgressEvent {
  transferId: string;
  state: string;
  bytesTransferred: number;
  totalBytes: number;
  filesDone: number;
  filesTotal: number;
  route?: string | undefined;
  rttMs?: number | undefined;
  throughputBytesPerSec?: number | undefined;
  etaSecs?: number | undefined;
  stalled?: boolean | undefined;
  chunksVerified?: number | undefined;
}

export interface RouteChangedEvent {
  transferId?: string | undefined;
  peerId: string;
  fromRoute?: string | undefined;
  toRoute: string;
  rttMs?: number | undefined;
  upgraded: boolean;
}

export interface VerifyParams {
  path: string;
}

export interface VerifyResult {
  path: string;
  ok: boolean;
  expectedHash: string;
  actualHash: string;
  bytes: number;
  message: string;
}

export interface HistoryParams {
  limit?: number | undefined;
}

export interface HistoryEntry {
  transferId: string;
  direction: string;
  peerOrTicket: string;
  rootHash: string;
  files: number;
  totalBytes: number;
  destPath: string;
  completedAtUnix: number;
  status: string;
}

export interface HistoryResult {
  entries: HistoryEntry[];
}

export interface TransferControlParams {
  transferId: string;
}

export interface TransferControlResult {
  transferId: string;
  state: string;
}

export interface WhoamiResult {
  identityFingerprint: string;
  shortTag: string;
  handle: string;
  displayName: string;
  deviceName: string;
  endpointId: string;
  listenAddrs: string[];
  contactCount: number;
}

export interface PairStartParams {
  displayName?: string | undefined;
  autoConfirmSas?: boolean | undefined;
}

export interface PairStatusResult {
  status: "idle" | "waiting" | "awaiting_peer" | "awaiting_sas" | "paired";
  sessionId?: string | undefined;
  peerHandle?: string | undefined;
  peerFingerprint?: string | undefined;
  sasWords: string[];
}

export interface PairStartResult {
  code: string;
  uri: string;
  endpointId: string;
  listenAddrs: string[];
  expiresAtUnix: number;
}

export interface PairJoinParams {
  code: string;
  peerEndpointId: string;
  peerAddr?: string | undefined;
  autoConfirmSas?: boolean | undefined;
}

export interface PairJoinResult {
  sessionId: string;
  peerHandle: string;
  peerFingerprint: string;
  sasWords: string[];
  status: string;
}

export interface PairConfirmParams {
  sessionId: string;
  accept: boolean;
}

export interface PairConfirmResult {
  saved: boolean;
  peerHandle?: string | undefined;
}

export interface ContactSummary {
  handle: string;
  fingerprint: string;
  displayName: string;
  previousDisplayNames: string[];
  trustMode: string;
  fullyTrusted: boolean;
  deviceCount: number;
  deviceEndpoints: string[];
}

export interface ContactsListResult {
  contacts: ContactSummary[];
}

export interface ContactTrustParams {
  target: string;
  mode: string;
  maxBytes?: number | undefined;
  destDir?: string | undefined;
  allowedExtensions?: string[] | undefined;
  fullyTrusted?: boolean | undefined;
}

export interface ContactRevokeParams {
  target: string;
  devicePub?: string | undefined;
}

export interface ContactRevokeResult {
  revoked: boolean;
  abortedTransfers: number;
}

export interface OfferItem {
  offerId: string;
  fromLabel: string;
  fromEndpoint: string;
  fileCount: number;
  totalBytes: number;
  topNames: string[];
  note?: string | undefined;
  state: string;
  expiresAtUnix: number;
}

export interface OffersListResult {
  offers: OfferItem[];
}

export interface OfferRespondParams {
  offerId: string;
  outDir?: string | undefined;
  selection?: number[] | undefined;
  reason?: string | undefined;
}

export interface DaemonServiceParams {
  configRoot?: string | undefined;
  dryRun?: boolean | undefined;
}

export interface DaemonServiceResult {
  action: string;
  servicePath: string;
  installed: boolean;
  detail: string;
}
