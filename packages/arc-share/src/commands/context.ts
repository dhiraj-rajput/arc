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

interface NetworkFlags {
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
  nodeVersion: string;
  io: CliIo;
  endpoint: string;
  network: NetworkFlags;
  /** Connects to the daemon, starting it if needed. */
  connect: () => Promise<IpcConnectionLike>;
  /** Connects only if a daemon is already running. */
  probe: () => Promise<IpcConnectionLike>;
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
