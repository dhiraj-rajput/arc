import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const LOG_TAIL_BYTES = 2_000;

export interface SpawnedDaemon {
  /** Describes why the process died or never started; undefined while it is running. */
  failure: () => string | undefined;
}

/** One log file per daemon endpoint, so `arc daemon logs` finds what `arc` started. */
export function daemonLogPath(endpoint: string): string {
  const id = createHash("sha256").update(endpoint).digest("hex").slice(0, 10);
  return path.join(os.tmpdir(), `arcd-${id}.log`);
}

/** The log is kept between starts; past this size it starts over. */
const MAX_LOG_BYTES = 5_000_000;

function readTail(file: string, from: number): string {
  try {
    return fs.readFileSync(file, "utf8").slice(from).slice(-LOG_TAIL_BYTES).trim();
  } catch {
    return "";
  }
}

/** Starts `arcd` detached, keeping its stderr in a log file so startup errors can be shown. */
export function spawnDaemonProcess(
  binPath: string,
  args: string[],
  env: NodeJS.ProcessEnv,
  logPath: string,
): SpawnedDaemon {
  try {
    if (fs.statSync(logPath).size > MAX_LOG_BYTES) {
      fs.truncateSync(logPath);
    }
  } catch {
    // No log yet.
  }
  const log = fs.openSync(logPath, "a", 0o600);
  const startedAt = fs.fstatSync(log).size;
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
    const detail = readTail(logPath, startedAt);
    failure = `arcd exited during startup (code ${code ?? "none"})${detail ? `: ${detail}` : ""}`;
  });
  child.unref();
  return { failure: () => failure };
}
