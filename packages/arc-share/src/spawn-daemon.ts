import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const LOG_TAIL_BYTES = 2_000;

export interface SpawnedDaemon {
  /** Describes why the process died or never started; undefined while it is running. */
  failure: () => string | undefined;
}

function readTail(file: string): string {
  try {
    return fs.readFileSync(file, "utf8").slice(-LOG_TAIL_BYTES).trim();
  } catch {
    return "";
  }
}

/** Starts `arcd` detached, keeping its stderr in a log file so startup errors can be shown. */
export function spawnDaemonProcess(
  binPath: string,
  args: string[],
  env: NodeJS.ProcessEnv,
): SpawnedDaemon {
  const logPath = path.join(os.tmpdir(), `arcd-${process.pid}-${Date.now()}.log`);
  const log = fs.openSync(logPath, "a", 0o600);
  let failure: string | undefined;
  const child = spawn(path.resolve(binPath), args, {
    detached: true,
    stdio: ["ignore", "ignore", log],
    windowsHide: true,
    env,
    // Never keep the caller's folder busy for the lifetime of the daemon.
    cwd: os.homedir(),
  });
  fs.closeSync(log);
  child.once("error", (err) => {
    failure = `could not start arcd: ${err.message}`;
  });
  child.once("exit", (code) => {
    const detail = readTail(logPath);
    failure = `arcd exited during startup (code ${code ?? "none"})${detail ? `: ${detail}` : ""}`;
  });
  child.unref();
  return { failure: () => failure };
}
