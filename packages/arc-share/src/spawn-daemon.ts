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

function resolveLogDir(env: NodeJS.ProcessEnv = process.env): string {
  const dataDir = env.ARC_DATA_DIR?.trim();
  if (dataDir) {
    return path.join(dataDir, "logs");
  }
  const arcHome = env.ARC_HOME?.trim();
  if (arcHome) {
    return path.join(arcHome, "logs");
  }
  const xdgState = env.XDG_STATE_HOME?.trim();
  if (xdgState) {
    return path.join(xdgState, "arc", "logs");
  }
  if (process.platform === "win32" && env.LOCALAPPDATA?.trim()) {
    return path.join(env.LOCALAPPDATA.trim(), "arc", "logs");
  }
  return path.join(os.homedir(), ".arc", "logs");
}

/** One private log file per daemon endpoint, so `arc daemon logs` finds what `arc` started. */
export function daemonLogPath(endpoint: string, env: NodeJS.ProcessEnv = process.env): string {
  const id = createHash("sha256").update(endpoint).digest("hex").slice(0, 10);
  return path.join(resolveLogDir(env), `arcd-${id}.log`);
}

/** The log is kept between starts; past this size it starts over. */
const MAX_LOG_BYTES = 5_000_000;

function readTail(file: string, fromByte: number): string {
  let fd: number | undefined;
  try {
    fd = fs.openSync(file, "r");
    const size = fs.fstatSync(fd).size;
    if (size <= fromByte) {
      return "";
    }
    const start = Math.max(fromByte, size - LOG_TAIL_BYTES);
    const length = size - start;
    const buffer = Buffer.alloc(length);
    const read = fs.readSync(fd, buffer, 0, length, start);
    return buffer.subarray(0, read).toString("utf8").trim();
  } catch {
    return "";
  } finally {
    if (fd !== undefined) {
      try {
        fs.closeSync(fd);
      } catch {
        // Ignore close errors on cleanup.
      }
    }
  }
}

function openLogFile(logPath: string): { path: string; fd: number } {
  const candidates = [
    logPath,
    path.join(os.tmpdir(), `arc-logs-${process.getuid?.() ?? "user"}`, path.basename(logPath)),
  ];
  let lastErr: unknown;
  for (const candidate of candidates) {
    try {
      fs.mkdirSync(path.dirname(candidate), { recursive: true, mode: 0o700 });
      try {
        if (fs.statSync(candidate).size > MAX_LOG_BYTES) {
          fs.truncateSync(candidate);
        }
      } catch {
        // No log yet.
      }
      return { path: candidate, fd: fs.openSync(candidate, "a", 0o600) };
    } catch (err) {
      lastErr = err;
    }
  }
  throw lastErr;
}

/** Starts `arcd` detached, keeping its stderr in a private log file so startup errors can be shown. */
export function spawnDaemonProcess(
  binPath: string,
  args: string[],
  env: NodeJS.ProcessEnv,
  logPath: string,
): SpawnedDaemon {
  const { path: activeLogPath, fd: log } = openLogFile(logPath);
  let startedAt = 0;
  let failure: string | undefined;
  let child: ReturnType<typeof spawn>;
  try {
    startedAt = fs.fstatSync(log).size;
    child = spawn(path.resolve(binPath), args, {
      detached: true,
      stdio: ["ignore", "ignore", log],
      windowsHide: true,
      env,
      // Never keep the caller's folder busy for the lifetime of the daemon.
      cwd: os.homedir(),
    });
  } finally {
    fs.closeSync(log);
  }
  child.once("error", (err) => {
    failure = `could not start arcd: ${err.message}`;
  });
  child.once("exit", (code) => {
    const detail = readTail(activeLogPath, startedAt);
    failure = `arcd exited during startup (code ${code ?? "none"})${detail ? `: ${detail}` : ""}`;
  });
  child.unref();
  return { failure: () => failure };
}
