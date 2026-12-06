import { sanitizeTerminalText } from "./escape.js";
import { IpcError } from "./ipc-client.js";
import type { RouteChangedEvent, TransferProgressEvent } from "./ipc-types.js";
import { EXIT_CODES, type ExitCode, type IpcConnectionLike, UsageError } from "./runtime.js";

function sanitizeJsonValue(value: unknown): unknown {
  if (typeof value === "string") {
    return sanitizeTerminalText(value);
  }
  if (Array.isArray(value)) {
    return value.map((item) => sanitizeJsonValue(item));
  }
  if (typeof value === "object" && value !== null) {
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(value)) {
      out[k] = sanitizeJsonValue(v);
    }
    return out;
  }
  return value;
}

export function writeNdjson(
  stream: { write: (chunk: string) => unknown },
  payload: Record<string, unknown>,
): void {
  const sanitized = sanitizeJsonValue(payload);
  stream.write(`${JSON.stringify(sanitized)}\n`);
}

export function colorize(text: string, code: string, useColor: boolean): string {
  if (!useColor) {
    return text;
  }
  return `\x1b[${code}m${text}\x1b[0m`;
}

/** Application error codes sent by the daemon (`arc-ipc` `RPC_*` constants). */
const RPC_EXIT_CODES: Readonly<Record<number, ExitCode>> = {
  3: EXIT_CODES.DECLINED,
  4: EXIT_CODES.UNREACHABLE,
  5: EXIT_CODES.INTEGRITY,
  6: EXIT_CODES.CANCELLED,
  7: EXIT_CODES.DISK_FULL,
  8: EXIT_CODES.PERMISSION,
};

function mapIpcError(err: IpcError): ExitCode {
  const { rpcCode, causeCode } = err.details;
  if (rpcCode !== undefined) {
    return RPC_EXIT_CODES[rpcCode] ?? EXIT_CODES.GENERIC;
  }
  if (err.code === "CONNECTION_FAILED") {
    return EXIT_CODES.UNREACHABLE;
  }
  return mapSystemCode(causeCode);
}

function mapSystemCode(code: string | undefined): ExitCode {
  if (code === "ENOSPC") {
    return EXIT_CODES.DISK_FULL;
  }
  if (code === "EACCES" || code === "EPERM") {
    return EXIT_CODES.PERMISSION;
  }
  return EXIT_CODES.GENERIC;
}

function mapErrorToExitCode(err: unknown): ExitCode {
  if (err instanceof IpcError) {
    return mapIpcError(err);
  }
  if (err instanceof UsageError) {
    return EXIT_CODES.USAGE;
  }
  return mapSystemCode((err as NodeJS.ErrnoException | undefined)?.code);
}

export function emitUsageError(
  stderr: { write: (chunk: string) => unknown },
  stdout: { write: (chunk: string) => unknown },
  command: string,
  message: string,
  jsonFlag: boolean,
  useColor: boolean,
): ExitCode {
  if (jsonFlag) {
    writeNdjson(stdout, {
      type: "error",
      command,
      ok: false,
      exitCode: EXIT_CODES.USAGE,
      message,
    });
  } else {
    stderr.write(`${colorize("usage error:", "31", useColor)} ${message}\n`);
  }
  return EXIT_CODES.USAGE;
}

export function emitError(
  stderr: { write: (chunk: string) => unknown },
  stdout: { write: (chunk: string) => unknown },
  command: string,
  err: unknown,
  jsonFlag: boolean,
  useColor: boolean,
): ExitCode {
  const message = sanitizeTerminalText(err instanceof Error ? err.message : String(err));
  const code = mapErrorToExitCode(err);
  if (jsonFlag) {
    writeNdjson(stdout, { type: "error", command, ok: false, exitCode: code, message });
  } else {
    const label = colorize("error:", "31", useColor);
    stderr.write(`${label} ${message}\n`);
  }
  return code;
}

function formatThroughput(bytesPerSec: number): string {
  if (!Number.isFinite(bytesPerSec) || bytesPerSec <= 0) {
    return "0 B/s";
  }
  if (bytesPerSec < 1024) {
    return `${Math.round(bytesPerSec)} B/s`;
  }
  if (bytesPerSec < 1024 * 1024) {
    return `${(bytesPerSec / 1024).toFixed(1)} KB/s`;
  }
  if (bytesPerSec < 1024 * 1024 * 1024) {
    return `${(bytesPerSec / (1024 * 1024)).toFixed(1)} MB/s`;
  }
  return `${(bytesPerSec / (1024 * 1024 * 1024)).toFixed(2)} GB/s`;
}

export function attachNotificationPrinter(
  client: IpcConnectionLike,
  stdout: { write: (chunk: string) => unknown },
  command: string,
  jsonFlag: boolean,
): () => void {
  return client.onNotification((notification) => {
    if (jsonFlag) {
      writeNdjson(stdout, {
        type: "event",
        command,
        method: notification.method,
        ...(notification.seq !== undefined ? { seq: notification.seq } : {}),
        ...(notification.params !== undefined ? { params: notification.params } : {}),
      });
    } else if (notification.method === "transfer.progress") {
      const params = notification.params as Partial<TransferProgressEvent> | undefined;
      const transferId = typeof params?.transferId === "string" ? params.transferId : "";
      const state = typeof params?.state === "string" ? params.state : "progress";
      const safeId = sanitizeTerminalText(transferId);
      const safeState = sanitizeTerminalText(state);
      const parts: string[] = [`[${safeId}] ${safeState}`];

      if (
        typeof params?.bytesTransferred === "number" &&
        typeof params?.totalBytes === "number" &&
        Number.isFinite(params.bytesTransferred) &&
        Number.isFinite(params.totalBytes) &&
        params.totalBytes > 0
      ) {
        const pct = Math.min(
          100,
          Math.max(0, Math.floor((params.bytesTransferred / params.totalBytes) * 100)),
        );
        parts.push(`${pct}%`);
      }
      if (typeof params?.route === "string" && params.route.length > 0) {
        parts.push(`route=${sanitizeTerminalText(params.route)}`);
      }
      if (
        typeof params?.throughputBytesPerSec === "number" &&
        Number.isFinite(params.throughputBytesPerSec)
      ) {
        parts.push(formatThroughput(params.throughputBytesPerSec));
      }
      if (params?.stalled === true) {
        parts.push("stalled");
      } else if (typeof params?.etaSecs === "number" && Number.isFinite(params.etaSecs)) {
        parts.push(`eta=${Math.max(0, Math.floor(params.etaSecs))}s`);
      }

      stdout.write(`${parts.join(" ")}\n`);
    } else if (notification.method === "route.changed") {
      const params = notification.params as Partial<RouteChangedEvent> | undefined;
      const toRoute =
        typeof params?.toRoute === "string" ? sanitizeTerminalText(params.toRoute) : "unknown";
      const fromRoute =
        typeof params?.fromRoute === "string" ? sanitizeTerminalText(params.fromRoute) : undefined;
      const peerId =
        typeof params?.peerId === "string"
          ? sanitizeTerminalText(params.peerId.slice(0, 12))
          : "peer";
      const rtt =
        typeof params?.rttMs === "number" && Number.isFinite(params.rttMs)
          ? ` (${Math.max(0, Math.round(params.rttMs))}ms)`
          : "";
      if (params?.upgraded && fromRoute) {
        stdout.write(`[${peerId}] route upgraded: ${fromRoute} -> ${toRoute}${rtt}\n`);
      } else {
        stdout.write(`[${peerId}] route=${toRoute}${rtt}\n`);
      }
    }
  });
}
