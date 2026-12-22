import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import { resolveDaemonBinary } from "./binary.js";
import { isObjectRecord, resolveIpcEndpoint, versionsCompatible } from "./ipc-endpoint.js";
import { IpcError } from "./ipc-error.js";
import { LineFramer, MAX_IPC_LINE_BYTES } from "./ipc-framing.js";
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

export { resolveIpcEndpoint } from "./ipc-endpoint.js";
export { IpcError } from "./ipc-error.js";
export { MAX_IPC_LINE_BYTES } from "./ipc-framing.js";

const DEFAULT_CONNECT_TIMEOUT_MS = 5_000;
const WIN_PIPE_RETRIES = 6;
const WIN_PIPE_RETRY_MS = 40;
/** Printed by `arcd` when another instance already holds the data directory. */
const DAEMON_LOCKED_MESSAGE = "daemon already running";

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
  connectTimeoutMs?: number | undefined;
  onNotification?: ((notification: JsonRpcNotification) => void) | undefined;
  onProtocolError?: ((err: IpcError) => void) | undefined;
}

export interface ConnectOrSpawnOptions extends IpcClientOptions {
  daemonBin?: string | undefined;
  daemonArgs?: string[] | undefined;
  spawnTimeoutMs?: number | undefined;
  spawnDaemon?: ((binPath: string, args: string[], env: NodeJS.ProcessEnv) => void) | undefined;
}

function parseRpcError(raw: unknown): JsonRpcError | null {
  if (!isObjectRecord(raw) || typeof raw.code !== "number" || typeof raw.message !== "string") {
    return null;
  }
  return {
    code: raw.code,
    message: raw.message,
    ...(raw.data !== undefined ? { data: raw.data as JsonValue } : {}),
  };
}

function connectSocketOnce(
  endpoint: string,
  connectTimeoutMs: number,
  options: IpcClientOptions,
): Promise<IpcClient> {
  return new Promise<IpcClient>((resolve, reject) => {
    const socket = net.createConnection(endpoint);
    let settled = false;
    const timer =
      connectTimeoutMs > 0
        ? setTimeout(() => {
            if (settled) {
              return;
            }
            settled = true;
            socket.removeListener("connect", onConnect);
            socket.removeListener("error", onError);
            socket.destroy();
            reject(
              new IpcError(
                "TIMEOUT",
                `Timed out connecting to IPC at ${endpoint} after ${connectTimeoutMs}ms.`,
              ),
            );
          }, connectTimeoutMs)
        : undefined;

    const cleanup = () => {
      if (timer) {
        clearTimeout(timer);
      }
      socket.removeListener("connect", onConnect);
      socket.removeListener("error", onError);
    };

    const onError = (err: NodeJS.ErrnoException) => {
      if (settled) {
        return;
      }
      settled = true;
      cleanup();
      socket.destroy();
      reject(
        new IpcError(
          "CONNECTION_FAILED",
          `Failed to connect to IPC at ${endpoint}: ${err.message}`,
          { causeCode: err.code },
        ),
      );
    };

    const onConnect = () => {
      if (settled) {
        return;
      }
      settled = true;
      cleanup();
      resolve(IpcClient.fromSocket(socket, options));
    };

    socket.once("error", onError);
    socket.once("connect", onConnect);
  });
}

export class IpcClient {
  private readonly socket: net.Socket;
  private readonly maxLineBytes: number;
  private readonly defaultTimeoutMs: number;
  private readonly framer: LineFramer;
  private readonly pending = new Map<JsonRpcId, PendingCall>();
  private readonly notificationListeners = new Set<(notification: JsonRpcNotification) => void>();
  private readonly protocolErrorListeners = new Set<(err: IpcError) => void>();

  private nextId = 1;
  private closed = false;

  /** @internal */
  static fromSocket(socket: net.Socket, options: IpcClientOptions = {}): IpcClient {
    return new IpcClient(socket, options);
  }

  private constructor(socket: net.Socket, options: IpcClientOptions = {}) {
    this.socket = socket;
    this.maxLineBytes = options.maxLineBytes ?? MAX_IPC_LINE_BYTES;
    this.defaultTimeoutMs = options.requestTimeoutMs ?? 15_000;
    this.framer = new LineFramer(this.maxLineBytes);

    if (options.onNotification) {
      this.notificationListeners.add(options.onNotification);
    }
    if (options.onProtocolError) {
      this.protocolErrorListeners.add(options.onProtocolError);
    }

    this.socket.on("data", (chunk: Buffer) => {
      const frameErr = this.framer.push(chunk, (line) => this.handleLine(line));
      if (frameErr) {
        this.handleFatalProtocolError(frameErr);
      }
    });
    this.socket.on("error", (err: NodeJS.ErrnoException) => {
      this.closed = true;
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

  static async connect(options: IpcClientOptions = {}): Promise<IpcClient> {
    const platform = options.platform ?? process.platform;
    const endpoint = options.endpoint ?? resolveIpcEndpoint(options.env, platform);
    const connectTimeoutMs = options.connectTimeoutMs ?? DEFAULT_CONNECT_TIMEOUT_MS;
    const attempts = platform === "win32" ? WIN_PIPE_RETRIES : 1;

    for (let attempt = 1; ; attempt += 1) {
      try {
        return await connectSocketOnce(endpoint, connectTimeoutMs, options);
      } catch (err) {
        const code = err instanceof IpcError ? err.details.causeCode : undefined;
        const transientPipe = platform === "win32" && (code === "EBUSY" || code === "EPIPE");
        if (!transientPipe || attempt >= attempts) {
          throw err;
        }
        await new Promise((resolve) => setTimeout(resolve, WIN_PIPE_RETRY_MS * attempt));
      }
    }
  }

  static async connectOrSpawn(options: ConnectOrSpawnOptions = {}): Promise<IpcClient> {
    const env = options.env ?? process.env;
    const platform = options.platform ?? process.platform;
    const endpoint = options.endpoint ?? resolveIpcEndpoint(env, platform);

    try {
      return await IpcClient.connect({ ...options, endpoint, platform });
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

      const binPath = options.daemonBin ?? resolveDaemonBinary(env, { platform });
      const daemonArgs = options.daemonArgs ?? [];
      let spawned: SpawnedDaemon | undefined;
      if (options.spawnDaemon) {
        options.spawnDaemon(binPath, daemonArgs, env);
      } else {
        spawned = spawnDaemonProcess(binPath, daemonArgs, env, daemonLogPath(endpoint, env));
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
          return await IpcClient.connect({ ...options, endpoint, platform });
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

  close(): void {
    this.closed = true;
    this.framer.reset();
    this.failAllPending(new IpcError("CLOSED", "IPC client closed."));
    if (!this.socket.destroyed) {
      this.socket.end();
      this.socket.destroy();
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
        try {
          listener(notification);
        } catch {
          // Isolate listener errors so other subscribers and pending calls still receive frames.
        }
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
        const rpcErr = parseRpcError(response.error);
        if (!rpcErr) {
          this.handleFatalProtocolError(
            new IpcError("MALFORMED_JSON", "Invalid JSON-RPC error object."),
          );
          return;
        }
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
      const rpcErr = parseRpcError(response.error);
      if (!rpcErr) {
        pendingCall.reject(new IpcError("MALFORMED_JSON", "Invalid JSON-RPC error object."));
        return;
      }
      pendingCall.reject(
        new IpcError("RPC_ERROR", rpcErr.message, {
          rpcCode: rpcErr.code,
          data: rpcErr.data,
        }),
      );
      return;
    }

    pendingCall.resolve(response.result);
  }

  private handleFatalProtocolError(err: IpcError): void {
    this.closed = true;
    this.framer.reset();
    for (const listener of this.protocolErrorListeners) {
      try {
        listener(err);
      } catch {
        // Isolate listener errors during fatal teardown.
      }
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
