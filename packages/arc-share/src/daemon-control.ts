import { IpcError } from "./ipc-client.js";
import type { StatusResult } from "./ipc-types.js";
import type { IpcConnectionLike } from "./runtime.js";

const EXIT_WAIT_MS = 30_000;
const EXIT_POLL_MS = 50;

/** True only when nothing is listening, as opposed to a daemon that answered with an error. */
export function isDaemonNotRunning(err: unknown): boolean {
  if (!(err instanceof IpcError)) {
    return false;
  }
  const cause = err.details.causeCode;
  return cause === "ENOENT" || cause === "ECONNREFUSED";
}

function isProcessAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    return (err as NodeJS.ErrnoException).code === "EPERM";
  }
}

async function readDaemonPid(
  client: IpcConnectionLike,
  version: string,
): Promise<number | undefined> {
  try {
    await client.handshake(version);
  } catch (err) {
    // Even on VERSION_MISMATCH, try reading status.pid so we still wait for exit before replacing binaries.
    if (!(err instanceof IpcError && err.code === "VERSION_MISMATCH")) {
      return undefined;
    }
  }
  try {
    const status = await client.call<StatusResult>("status");
    return status.pid;
  } catch {
    return undefined;
  }
}

/**
 * Asks a connected daemon to shut down and waits for its process to exit, so that its lock,
 * socket and executable are free again when this returns.
 */
export async function stopDaemon(client: IpcConnectionLike, version: string): Promise<void> {
  const pid = await readDaemonPid(client, version);
  await client.call("shutdown", {});
  if (pid === undefined || pid === process.pid) {
    return;
  }
  const deadline = Date.now() + EXIT_WAIT_MS;
  while (isProcessAlive(pid)) {
    if (Date.now() > deadline) {
      throw new IpcError("TIMEOUT", `arcd (pid ${pid}) did not exit after being asked to stop.`);
    }
    await new Promise((resolve) => setTimeout(resolve, EXIT_POLL_MS));
  }
}
