import fs from "node:fs";
import { createInterface } from "node:readline/promises";
import type { PlatformInfo } from "./binary.js";
import type { ConnectOrSpawnOptions, IpcClientOptions } from "./ipc-client.js";
import type { Handshake, JsonRpcNotification } from "./ipc-types.js";
import type { RunInstallerFn } from "./update.js";

/** For calls whose duration grows with file size: wait as long as the daemon needs. */
export const NO_TIMEOUT = 0;

const TERMINAL_TRANSFER_STATES = new Set(["complete", "completed", "failed", "cancelled"]);
const ACTIVE_TRANSFER_STATES = new Set(["queued", "transferring", "paused", "verifying"]);

export function isTransferTerminal(state: string): boolean {
  return TERMINAL_TRANSFER_STATES.has(state);
}

export function isTransferActive(state: string): boolean {
  return ACTIVE_TRANSFER_STATES.has(state);
}

export function errMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export class UsageError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "UsageError";
  }
}

export const EXIT_CODES = {
  OK: 0,
  GENERIC: 1,
  USAGE: 2,
  DECLINED: 3,
  UNREACHABLE: 4,
  INTEGRITY: 5,
  CANCELLED: 6,
  DISK_FULL: 7,
  PERMISSION: 8,
  SIGINT: 130,
} as const;

export type ExitCode = (typeof EXIT_CODES)[keyof typeof EXIT_CODES];

export interface IpcConnectionLike {
  handshake(clientVersion: string): Promise<Handshake>;
  call<TResult = unknown, TParams = unknown>(
    method: string,
    params?: TParams,
    timeoutMs?: number,
  ): Promise<TResult>;
  onNotification(listener: (notification: JsonRpcNotification) => void): () => void;
  close(): void;
}

export interface CliIo {
  stdout?: { write: (chunk: string) => unknown } | undefined;
  stderr?: { write: (chunk: string) => unknown } | undefined;
  isTTY?: boolean | undefined;
  env?: NodeJS.ProcessEnv | undefined;
  nodeVersion?: string | undefined;
  connectIpc?: ((options?: ConnectOrSpawnOptions) => Promise<IpcConnectionLike>) | undefined;
  probeIpc?: ((options?: IpcClientOptions) => Promise<IpcConnectionLike>) | undefined;
  platformInfo?: Partial<PlatformInfo> | undefined;
  registerSignals?: boolean | undefined;
  onExit?: ((code: ExitCode) => void) | undefined;
  fetchImpl?: typeof fetch | undefined;
  runInstaller?: RunInstallerFn | undefined;
  /** Answers interactive questions; defaults to reading from the terminal. */
  ask?: ((question: string) => Promise<string>) | undefined;
  /** Optional clipboard overrides for deterministic tests. */
  readClipboard?: (() => string) | undefined;
  writeClipboard?: ((text: string) => void) | undefined;
}

export async function askOnTerminal(question: string): Promise<string> {
  const prompt = createInterface({ input: process.stdin, output: process.stdout });
  try {
    return await prompt.question(question);
  } catch (err) {
    // Ctrl+D closes stdin while waiting for a reply.
    if ((err as NodeJS.ErrnoException | undefined)?.code === "ERR_USE_AFTER_CLOSE") {
      return "q";
    }
    throw err;
  } finally {
    prompt.close();
  }
}

interface ColorDecisionInput {
  isTTY: boolean;
  env: NodeJS.ProcessEnv;
  noColorFlag: boolean;
  jsonFlag: boolean;
}

export function shouldUseColor(input: ColorDecisionInput): boolean {
  if (input.jsonFlag || input.noColorFlag || !input.isTTY) {
    return false;
  }
  if (input.env.NO_COLOR !== undefined && input.env.NO_COLOR !== "") {
    return false;
  }
  if (input.env.TERM === "dumb") {
    return false;
  }
  return true;
}

export function readPackageVersion(): string {
  try {
    const pkgPath = new URL("../package.json", import.meta.url);
    const raw = fs.readFileSync(pkgPath, "utf8");
    const parsed = JSON.parse(raw) as { version?: unknown };
    if (typeof parsed.version === "string" && parsed.version.length > 0) {
      return parsed.version;
    }
  } catch {
    // Fall back to embedded baseline version if package.json cannot be read.
  }
  return "0.1.0";
}
