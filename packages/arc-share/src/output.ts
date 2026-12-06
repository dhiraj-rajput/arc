import { sanitizeTerminalText } from "./escape.js";
import { IpcError } from "./ipc-client.js";
import { EXIT_CODES, type ExitCode, UsageError } from "./runtime.js";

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
