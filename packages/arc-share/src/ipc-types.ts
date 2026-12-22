import type * as generated from "./generated/ipc.js";

export { IPC_PROTOCOL_VERSION } from "./generated/ipc.js";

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

/** Lets callers pass `undefined` for optional fields under `exactOptionalPropertyTypes`. */
type Loose<T> = {
  [K in keyof T]: Record<never, never> extends Pick<T, K> ? T[K] | undefined : T[K];
};

// Payload types come from the Rust schema (`crates/arc-ipc`); `cargo test` regenerates them.
export type ApprovalItem = Loose<generated.ApprovalItem>;
export type ApprovalRespondParams = Loose<generated.ApprovalRespondParams>;
export type ApprovalRespondResult = Loose<generated.ApprovalRespondResult>;
export type ApprovalsListResult = Loose<generated.ApprovalsListResult>;
export type BenchmarkParams = Loose<generated.BenchmarkParams>;
export type BenchmarkResult = Loose<generated.BenchmarkResult>;
export type BenchmarkRunMetrics = Loose<generated.BenchmarkRunMetrics>;
export type ConfigGetParams = Loose<generated.ConfigGetParams>;
export type ConfigGetResult = Loose<generated.ConfigGetResult>;
export type ConfigSetParams = Loose<generated.ConfigSetParams>;
export type ConfigSetResult = Loose<generated.ConfigSetResult>;
export type ContactPresence = Loose<generated.ContactPresence>;
export type ContactRevokeParams = Loose<generated.ContactRevokeParams>;
export type ContactRevokeResult = Loose<generated.ContactRevokeResult>;
export type ContactSummary = Loose<generated.ContactSummary>;
export type ContactTrustParams = Loose<generated.ContactTrustParams>;
export type ContactsListResult = Loose<generated.ContactsListResult>;
export type ContactsPresenceParams = Loose<generated.ContactsPresenceParams>;
export type ContactsPresenceResult = Loose<generated.ContactsPresenceResult>;
export type DaemonServiceParams = Loose<generated.DaemonServiceParams>;
export type DaemonServiceResult = Loose<generated.DaemonServiceResult>;
export type DoctorCheck = Loose<generated.DoctorCheck>;
export type DoctorCheckStatus = generated.DoctorCheckStatus;
export type DoctorParams = Loose<generated.DoctorParams>;
export type DoctorResult = Loose<generated.DoctorResult>;
export type EventsReplayParams = Loose<generated.EventsReplayParams>;
export type EventsReplayResult = Loose<generated.EventsReplayResult>;
export type GetParams = Loose<generated.GetParams>;
export type GetResult = Loose<generated.GetResult>;
export type Handshake = Loose<generated.Handshake>;
export type HandshakeParams = Loose<generated.HandshakeParams>;
export type HistoryEntry = Loose<generated.HistoryEntry>;
export type HistoryParams = Loose<generated.HistoryParams>;
export type HistoryResult = Loose<generated.HistoryResult>;
export type OfferChangedEvent = Loose<generated.OfferChangedEvent>;
export type OfferItem = Loose<generated.OfferItem>;
export type OfferManifestParams = Loose<generated.OfferManifestParams>;
export type OfferManifestResult = Loose<generated.OfferManifestResult>;
export type OfferRespondParams = Loose<generated.OfferRespondParams>;
export type OffersListResult = Loose<generated.OffersListResult>;
export type PairChangedEvent = Loose<generated.PairChangedEvent>;
export type PairConfirmParams = Loose<generated.PairConfirmParams>;
export type PairConfirmResult = Loose<generated.PairConfirmResult>;
export type PairJoinParams = Loose<generated.PairJoinParams>;
export type PairJoinResult = Loose<generated.PairJoinResult>;
export type PairStartParams = Loose<generated.PairStartParams>;
export type PairStartResult = Loose<generated.PairStartResult>;
export type PairStatusResult = Loose<generated.PairStatusResult>;
export type RecvParams = Loose<generated.RecvParams>;
export type RecvResult = Loose<generated.RecvResult>;
export type RouteChangedEvent = Loose<generated.RouteChangedEvent>;
export type SendParams = Loose<generated.SendParams>;
export type SendResult = Loose<generated.SendResult>;
export type SendState = generated.SendState;
export type ShutdownResult = Loose<generated.ShutdownResult>;
export type StatusResult = Loose<generated.StatusResult>;
export type TransferControlParams = Loose<generated.TransferControlParams>;
export type TransferControlResult = Loose<generated.TransferControlResult>;
export type TransferDoneEvent = Loose<generated.TransferDoneEvent>;
export type TransferListItem = Loose<generated.TransferListItem>;
export type TransferProgressEvent = Loose<generated.TransferProgressEvent>;
export type TransfersListResult = Loose<generated.TransfersListResult>;
export type VerifyParams = Loose<generated.VerifyParams>;
export type VerifyResult = Loose<generated.VerifyResult>;
export type WhoamiResult = Loose<generated.WhoamiResult>;
