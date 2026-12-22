import type { ParsedValues } from "../args.js";
import { emitUsageError, writeNdjson } from "../output.js";
import type { CliIo, ExitCode, IpcConnectionLike } from "../runtime.js";

export interface StreamTarget {
  write: (chunk: string) => unknown;
}

/** What a command that already holds a daemon connection needs. */
export interface DaemonCommandContext {
  stdout: StreamTarget;
  stderr: StreamTarget;
  env: NodeJS.ProcessEnv;
  version: string;
  jsonFlag: boolean;
  client: IpcConnectionLike;
  writeNdjson: (stream: StreamTarget, payload: Record<string, unknown>) => void;
}

export interface NetworkFlags {
  lanOnly: boolean;
  forceRelay: boolean;
  relayUrl: string | undefined;
}

/** One parsed `arc` invocation. */
export interface Invocation {
  command: string;
  positionals: string[];
  values: ParsedValues;
  stdout: StreamTarget;
  stderr: StreamTarget;
  env: NodeJS.ProcessEnv;
  version: string;
  jsonFlag: boolean;
  useColor: boolean;
  isTTY: boolean;
  /** True only when both stdin and stdout can run full-screen interactive modes. */
  isInteractive: boolean;
  nodeVersion: string;
  io: CliIo;
  endpoint: string;
  network: NetworkFlags;
  /** Connects to the daemon, starting it if needed. */
  connect: () => Promise<IpcConnectionLike>;
  /** Connects only if a daemon is already running. */
  probe: () => Promise<IpcConnectionLike>;
  /** Registers a clean Ctrl-C handler that suppresses abrupt signal exit. */
  onInterrupt: (handler: () => void) => () => void;
  usageError: (message: string) => ExitCode;
}

export function usageErrorFor(
  run: Pick<Invocation, "command" | "stdout" | "stderr" | "jsonFlag" | "useColor">,
): (message: string) => ExitCode {
  return (message) =>
    emitUsageError(run.stderr, run.stdout, run.command, message, run.jsonFlag, run.useColor);
}

/** Connects, shakes hands, runs `body`, and always closes the connection. */
export async function withDaemon(
  run: Invocation,
  body: (context: DaemonCommandContext) => Promise<number>,
): Promise<ExitCode> {
  const { stdout, stderr, env, version, jsonFlag } = run;
  const client = await run.connect();
  try {
    await client.handshake(version);
    const code = await body({ stdout, stderr, env, version, jsonFlag, client, writeNdjson });
    return code as ExitCode;
  } finally {
    client.close();
  }
}

/** Probes an already-running daemon without starting one, always closing the socket. */
export async function withProbe<T>(
  run: Invocation,
  body: (client: IpcConnectionLike) => Promise<T>,
): Promise<T> {
  const client = await run.probe();
  try {
    return await body(client);
  } finally {
    client.close();
  }
}

/**
 * Probes and handshakes an already-running daemon if present, or passes `undefined` when no
 * daemon is available; always closes the socket on return.
 */
export async function withOptionalDaemon<T>(
  run: Invocation,
  body: (client: IpcConnectionLike | undefined) => Promise<T>,
): Promise<T> {
  let client: IpcConnectionLike | undefined;
  try {
    const probed = await run.probe();
    try {
      await probed.handshake(run.version);
      client = probed;
    } catch {
      probed.close();
    }
  } catch {
    // Daemon not running or unreachable; carry on without it.
  }
  try {
    return await body(client);
  } finally {
    client?.close();
  }
}
