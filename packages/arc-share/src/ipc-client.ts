import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { resolveDaemonBinary } from "./binary.js";
import {
  type Handshake,
  type HandshakeParams,
  IPC_PROTOCOL_VERSION,
  type JsonRpcError,
  type JsonRpcId,
  type JsonRpcNotification,
  type JsonRpcRequest,
  type JsonRpcResponse,
  type JsonValue,
} from "./ipc-types.js";
import { daemonLogPath, type SpawnedDaemon, spawnDaemonProcess } from "./spawn-daemon.js";

export const MAX_IPC_LINE_BYTES = 1_048_576;

type IpcErrorCode =
  | "CONNECTION_FAILED"
  | "TIMEOUT"
  | "LINE_TOO_LARGE"
  | "MALFORMED_JSON"
  | "RPC_ERROR"
  | "VERSION_MISMATCH"
  | "CLOSED";

interface IpcErrorDetails {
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

export function resolveIpcEndpoint(
  env: NodeJS.ProcessEnv = process.env,
  platform: string = process.platform,
): string {
  const explicit = env.ARC_IPC_PATH?.trim();
  if (explicit && explicit.length > 0) {
    return explicit;
  }

  if (platform === "win32") {
    const rawUser = env.USERNAME || env.USER || "default";
    const safeUser = rawUser.replace(/[^A-Za-z0-9._-]/g, "_") || "default";
    return `\\\\.\\pipe\\arc-arcd-${safeUser}`;
  }

  const xdgRuntime = env.XDG_RUNTIME_DIR?.trim();
  if (xdgRuntime && xdgRuntime.length > 0) {
    return path.join(xdgRuntime, "arc", "arcd.sock");
  }

  const tmpBase = env.TMPDIR?.trim() || os.tmpdir();
  const uid = typeof process.getuid === "function" ? process.getuid() : 0;
  return path.join(tmpBase, `arc-${uid}`, "arcd.sock");
}

function isObjectRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function parseSemverPair(version: string): [number, number] | null {
  const match = /^v?(\d+)\.(\d+)/.exec(version.trim());
  if (!match || match[1] === undefined || match[2] === undefined) {
    return null;
  }
  return [Number.parseInt(match[1], 10), Number.parseInt(match[2], 10)];
}

function versionsCompatible(clientVersion: string, daemonVersion: string): boolean {
  const client = parseSemverPair(clientVersion);
  const daemon = parseSemverPair(daemonVersion);
  if (!client || !daemon) {
    return clientVersion.trim() === daemonVersion.trim();
  }
  if (client[0] !== daemon[0]) {
    return false;
  }
  if (client[0] === 0 && client[1] !== daemon[1]) {
    return false;
  }
  return true;
}

interface PendingCall {
  resolve: (value: unknown) => void;
  reject: (err: Error) => void;
  timer: NodeJS.Timeout | undefined;
}

export interface IpcClientOptions {
  endpoint?: string | undefined;
  env?: NodeJS.ProcessEnv | undefined;
  platform?: string | undefined;
  maxLineBytes?: number | undefined;
  requestTimeoutMs?: number | undefined;
  onNotification?: ((notification: JsonRpcNotification) => void) | undefined;
  onProtocolError?: ((err: IpcError) => void) | undefined;
}

export interface ConnectOrSpawnOptions extends IpcClientOptions {
  daemonBin?: string | undefined;
  daemonArgs?: string[] | undefined;
  spawnTimeoutMs?: number | undefined;
  spawnDaemon?: ((binPath: string, args: string[], env: NodeJS.ProcessEnv) => void) | undefined;
}

/** Printed by `arcd` when another instance already holds the data directory. */
const DAEMON_LOCKED_MESSAGE = "daemon already running";

export class IpcClient {
  private readonly socket: net.Socket;
  private readonly maxLineBytes: number;
  private readonly defaultTimeoutMs: number;
  private readonly pending = new Map<JsonRpcId, PendingCall>();
  private readonly notificationListeners = new Set<(notification: JsonRpcNotification) => void>();
  private readonly protocolErrorListeners = new Set<(err: IpcError) => void>();

  private pendingChunks: Buffer[] = [];
  private pendingByteLen = 0;
  private nextId = 1;
  private closed = false;

  private constructor(socket: net.Socket, options: IpcClientOptions = {}) {
    this.socket = socket;
    this.maxLineBytes = options.maxLineBytes ?? MAX_IPC_LINE_BYTES;
    this.defaultTimeoutMs = options.requestTimeoutMs ?? 15_000;

    if (options.onNotification) {
      this.notificationListeners.add(options.onNotification);
    }
    if (options.onProtocolError) {
      this.protocolErrorListeners.add(options.onProtocolError);
    }

    this.socket.on("data", (chunk: Buffer) => {
      this.handleData(chunk);
    });
    this.socket.on("error", (err: NodeJS.ErrnoException) => {
      this.failAllPending(
        new IpcError("CONNECTION_FAILED", `IPC socket error: ${err.message}`, {
          causeCode: err.code,
        }),
      );
    });
    this.socket.on("close", () => {
      this.closed = true;
      this.failAllPending(new IpcError("CLOSED", "IPC connection closed."));
    });
  }

  static connect(options: IpcClientOptions = {}): Promise<IpcClient> {
    const endpoint = options.endpoint ?? resolveIpcEndpoint(options.env, options.platform);
    return new Promise<IpcClient>((resolve, reject) => {
      const socket = net.createConnection(endpoint);
      let settled = false;

      const onError = (err: NodeJS.ErrnoException) => {
        if (settled) {
          return;
        }
        settled = true;
        socket.removeListener("connect", onConnect);
        socket.destroy();
        reject(
          new IpcError(
            "CONNECTION_FAILED",
            `Failed to connect to IPC at ${endpoint}: ${err.message}`,
            {
              causeCode: err.code,
            },
          ),
        );
      };

      const onConnect = () => {
        if (settled) {
          return;
        }
        settled = true;
        socket.removeListener("error", onError);
        resolve(new IpcClient(socket, options));
      };

      socket.once("error", onError);
      socket.once("connect", onConnect);
    });
  }

  static async connectOrSpawn(options: ConnectOrSpawnOptions = {}): Promise<IpcClient> {
    const env = options.env ?? process.env;
    const platform = options.platform ?? process.platform;
    const endpoint = options.endpoint ?? resolveIpcEndpoint(env, platform);

    try {
      return await IpcClient.connect({ ...options, endpoint });
    } catch (err) {
      const causeCode = err instanceof IpcError ? err.details.causeCode : undefined;
      if (causeCode !== "ENOENT" && causeCode !== "ECONNREFUSED") {
        throw err;
      }

      if (platform !== "win32") {
        fs.mkdirSync(path.dirname(endpoint), { recursive: true, mode: 0o700 });
        if (causeCode === "ECONNREFUSED" && fs.existsSync(endpoint)) {
          fs.unlinkSync(endpoint);
        }
      }

      const binPath = options.daemonBin ?? resolveDaemonBinary(env);
      const daemonArgs = options.daemonArgs ?? [];
      let spawned: SpawnedDaemon | undefined;
      if (options.spawnDaemon) {
        options.spawnDaemon(binPath, daemonArgs, env);
      } else {
        spawned = spawnDaemonProcess(binPath, daemonArgs, env, daemonLogPath(endpoint));
      }

      // The first start creates the device identity, which is deliberately slow.
      const timeoutMs = options.spawnTimeoutMs ?? 30_000;
      const deadline = Date.now() + timeoutMs;
      let delayMs = 25;
      let lastError: unknown = err;

      while (Date.now() < deadline) {
        await new Promise((r) => setTimeout(r, delayMs));
        delayMs = Math.min(delayMs * 2, 200);
        try {
          return await IpcClient.connect({ ...options, endpoint });
        } catch (retryErr) {
          lastError = retryErr;
        }
        // Losing the instance lock means another daemon is still starting: keep waiting for it.
        const failure = spawned?.failure();
        if (failure && !failure.includes(DAEMON_LOCKED_MESSAGE)) {
          throw new IpcError("CONNECTION_FAILED", failure);
        }
      }

      if (lastError instanceof IpcError) {
        throw lastError;
      }
      throw new IpcError("CONNECTION_FAILED", `Timed out waiting for daemon at ${endpoint}.`);
    }
  }

  onNotification(listener: (notification: JsonRpcNotification) => void): () => void {
    this.notificationListeners.add(listener);
    return () => {
      this.notificationListeners.delete(listener);
    };
  }

  async handshake(
    clientVersion: string,
    protocolVersion: number = IPC_PROTOCOL_VERSION,
  ): Promise<Handshake> {
    const params: HandshakeParams = { clientVersion, protocolVersion };
    const result = await this.call<Handshake>("handshake", params);
    if (
      !isObjectRecord(result) ||
      typeof result.daemonVersion !== "string" ||
      typeof result.protocolVersion !== "number" ||
      !Array.isArray(result.capabilities)
    ) {
      throw new IpcError("MALFORMED_JSON", "Invalid handshake response from daemon.");
    }

    if (
      result.protocolVersion !== protocolVersion ||
      !versionsCompatible(clientVersion, result.daemonVersion)
    ) {
      throw new IpcError(
        "VERSION_MISMATCH",
        `Version mismatch: client=${clientVersion} (proto v${protocolVersion}), daemon=${result.daemonVersion} (proto v${result.protocolVersion}). Restart daemon to match.`,
        {
          clientVersion,
          daemonVersion: result.daemonVersion,
          offerRestart: true,
        },
      );
    }

    return result;
  }

  call<TResult = JsonValue, TParams = unknown>(
    method: string,
    params?: TParams,
    timeoutMs: number = this.defaultTimeoutMs,
  ): Promise<TResult> {
    if (this.closed || this.socket.destroyed) {
      return Promise.reject(new IpcError("CLOSED", "Cannot send request on closed IPC socket."));
    }

    const id = this.nextId;
    this.nextId += 1;

    const payload: JsonRpcRequest<TParams> =
      params === undefined
        ? { jsonrpc: "2.0", id, method }
        : { jsonrpc: "2.0", id, method, params };
    const line = `${JSON.stringify(payload)}\n`;

    if (Buffer.byteLength(line, "utf8") > this.maxLineBytes) {
      return Promise.reject(
        new IpcError(
          "LINE_TOO_LARGE",
          `Outgoing IPC message exceeds ${this.maxLineBytes} byte limit.`,
        ),
      );
    }

    return new Promise<TResult>((resolve, reject) => {
      const timer =
        timeoutMs > 0
          ? setTimeout(() => {
              this.pending.delete(id);
              reject(
                new IpcError("TIMEOUT", `IPC call "${method}" timed out after ${timeoutMs}ms.`),
              );
            }, timeoutMs)
          : undefined;

      this.pending.set(id, {
        resolve: (value) => resolve(value as TResult),
        reject,
        timer,
      });

      this.socket.write(line, "utf8", (err) => {
        if (err) {
          const entry = this.pending.get(id);
          if (entry) {
            this.pending.delete(id);
            if (entry.timer) {
              clearTimeout(entry.timer);
            }
            entry.reject(
              new IpcError("CONNECTION_FAILED", `Failed to write IPC request: ${err.message}`),
            );
          }
        }
      });
    });
  }

  notify<TParams = unknown>(method: string, params?: TParams): void {
    if (this.closed || this.socket.destroyed) {
      return;
    }
    const payload =
      params === undefined ? { jsonrpc: "2.0", method } : { jsonrpc: "2.0", method, params };
    const line = `${JSON.stringify(payload)}\n`;
    if (Buffer.byteLength(line, "utf8") <= this.maxLineBytes) {
      this.socket.write(line, "utf8");
    }
  }

  close(): void {
    this.closed = true;
    this.pendingChunks = [];
    this.pendingByteLen = 0;
    this.failAllPending(new IpcError("CLOSED", "IPC client closed."));
    if (!this.socket.destroyed) {
      this.socket.end();
      this.socket.destroy();
    }
  }

  private handleData(chunk: Buffer): void {
    let offset = 0;

    while (offset < chunk.length) {
      const nlIndex = chunk.indexOf(0x0a, offset);
      if (nlIndex === -1) {
        const remaining = chunk.length - offset;
        if (this.pendingByteLen + remaining > this.maxLineBytes) {
          this.handleFatalProtocolError(
            new IpcError(
              "LINE_TOO_LARGE",
              `Incoming IPC line exceeded ${this.maxLineBytes} byte limit.`,
            ),
          );
          return;
        }
        this.pendingChunks.push(offset === 0 ? chunk : chunk.subarray(offset));
        this.pendingByteLen += remaining;
        return;
      }

      const segmentLen = nlIndex - offset;
      if (this.pendingByteLen + segmentLen > this.maxLineBytes) {
        this.handleFatalProtocolError(
          new IpcError(
            "LINE_TOO_LARGE",
            `Incoming IPC line exceeded ${this.maxLineBytes} byte limit.`,
          ),
        );
        return;
      }

      const segment = chunk.subarray(offset, nlIndex);
      const lineBuffer =
        this.pendingChunks.length === 0
          ? segment
          : Buffer.concat([...this.pendingChunks, segment], this.pendingByteLen + segmentLen);

      this.pendingChunks = [];
      this.pendingByteLen = 0;
      offset = nlIndex + 1;

      const line = lineBuffer.toString("utf8").replace(/\r$/, "");
      if (line.length > 0) {
        this.handleLine(line);
      }
    }
  }

  private handleLine(line: string): void {
    let parsed: unknown;
    try {
      parsed = JSON.parse(line);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      this.handleFatalProtocolError(
        new IpcError("MALFORMED_JSON", `Malformed JSON-RPC message: ${msg}`),
      );
      return;
    }

    if (!isObjectRecord(parsed) || parsed.jsonrpc !== "2.0") {
      this.handleFatalProtocolError(
        new IpcError("MALFORMED_JSON", "Invalid JSON-RPC 2.0 envelope."),
      );
      return;
    }

    if (typeof parsed.method === "string" && parsed.id === undefined) {
      const notification: JsonRpcNotification = {
        jsonrpc: "2.0",
        method: parsed.method,
        ...(typeof parsed.seq === "number" ? { seq: parsed.seq } : {}),
        ...(parsed.params !== undefined ? { params: parsed.params as JsonValue } : {}),
      };
      for (const listener of this.notificationListeners) {
        listener(notification);
      }
      return;
    }

    const response = parsed as unknown as JsonRpcResponse;
    if (response.id === undefined) {
      this.handleFatalProtocolError(
        new IpcError("MALFORMED_JSON", "JSON-RPC message missing id and method."),
      );
      return;
    }

    if (response.id === null) {
      if ("error" in response) {
        const rpcErr: JsonRpcError = response.error;
        this.handleFatalProtocolError(
          new IpcError("RPC_ERROR", rpcErr.message, {
            rpcCode: rpcErr.code,
            data: rpcErr.data,
          }),
        );
      }
      return;
    }

    const pendingCall = this.pending.get(response.id);
    if (!pendingCall) {
      return;
    }
    this.pending.delete(response.id);
    if (pendingCall.timer) {
      clearTimeout(pendingCall.timer);
    }

    if ("error" in response) {
      pendingCall.reject(
        new IpcError("RPC_ERROR", response.error.message, {
          rpcCode: response.error.code,
          data: response.error.data,
        }),
      );
      return;
    }

    pendingCall.resolve(response.result);
  }

  private handleFatalProtocolError(err: IpcError): void {
    this.closed = true;
    this.pendingChunks = [];
    this.pendingByteLen = 0;
    for (const listener of this.protocolErrorListeners) {
      listener(err);
    }
    this.failAllPending(err);
    if (!this.socket.destroyed) {
      this.socket.destroy();
    }
  }

  private failAllPending(err: Error): void {
    for (const [id, entry] of this.pending.entries()) {
      this.pending.delete(id);
      if (entry.timer) {
        clearTimeout(entry.timer);
      }
      entry.reject(err);
    }
  }
}
