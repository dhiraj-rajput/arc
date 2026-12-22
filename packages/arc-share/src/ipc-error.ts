import type { JsonValue } from "./ipc-types.js";

export type IpcErrorCode =
  | "CONNECTION_FAILED"
  | "TIMEOUT"
  | "LINE_TOO_LARGE"
  | "MALFORMED_JSON"
  | "RPC_ERROR"
  | "VERSION_MISMATCH"
  | "CLOSED";

export interface IpcErrorDetails {
  rpcCode?: number | undefined;
  data?: JsonValue | undefined;
  clientVersion?: string | undefined;
  daemonVersion?: string | undefined;
  offerRestart?: boolean | undefined;
  causeCode?: string | undefined;
}

export class IpcError extends Error {
  readonly code: IpcErrorCode;
  readonly details: IpcErrorDetails;

  constructor(code: IpcErrorCode, message: string, details: IpcErrorDetails = {}) {
    super(message);
    this.name = "IpcError";
    this.code = code;
    this.details = details;
  }
}
