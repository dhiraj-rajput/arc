import os from "node:os";
import path from "node:path";

export function resolveIpcEndpoint(
  env: NodeJS.ProcessEnv = process.env,
  platform: string = process.platform,
): string {
  const explicit = env.ARC_IPC_PATH?.trim();
  if (explicit && explicit.length > 0) {
    return explicit;
  }

  if (platform === "win32") {
    const rawUser = env.USERNAME || env.USER || "default";
    const safeUser = rawUser.replace(/[^A-Za-z0-9._-]/g, "_") || "default";
    return `\\\\.\\pipe\\arc-arcd-${safeUser}`;
  }

  const xdgRuntime = env.XDG_RUNTIME_DIR?.trim();
  if (xdgRuntime && xdgRuntime.length > 0) {
    return path.join(xdgRuntime, "arc", "arcd.sock");
  }

  const tmpBase = env.TMPDIR?.trim() || os.tmpdir();
  const uid = typeof process.getuid === "function" ? process.getuid() : 0;
  return path.join(tmpBase, `arc-${uid}`, "arcd.sock");
}

export function isObjectRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function parseSemverPair(version: string): [number, number] | null {
  const match = /^v?(\d+)\.(\d+)/.exec(version.trim());
  if (!match || match[1] === undefined || match[2] === undefined) {
    return null;
  }
  return [Number.parseInt(match[1], 10), Number.parseInt(match[2], 10)];
}

export function versionsCompatible(clientVersion: string, daemonVersion: string): boolean {
  const client = parseSemverPair(clientVersion);
  const daemon = parseSemverPair(daemonVersion);
  if (!client || !daemon) {
    return clientVersion.trim() === daemonVersion.trim();
  }
  if (client[0] !== daemon[0]) {
    return false;
  }
  if (client[0] === 0 && client[1] !== daemon[1]) {
    return false;
  }
  return true;
}
