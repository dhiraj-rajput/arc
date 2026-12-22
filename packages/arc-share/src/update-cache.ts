import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { parseSemver } from "./semver.js";

export interface UpdateCacheEntry {
  checkedAtUnix: number;
  latestVersion: string;
}

export function resolveUpdateCachePath(env: NodeJS.ProcessEnv = process.env): string {
  const arcHome = env.ARC_HOME?.trim();
  if (arcHome) {
    return path.join(arcHome, "update-check.json");
  }
  const xdgState = env.XDG_STATE_HOME?.trim();
  if (xdgState) {
    return path.join(xdgState, "arc", "update-check.json");
  }
  const xdgData = env.XDG_DATA_HOME?.trim();
  if (xdgData) {
    return path.join(xdgData, "arc", "update-check.json");
  }
  return path.join(os.homedir(), ".arc", "update-check.json");
}

export function readCachedCheck(cachePath: string): UpdateCacheEntry | null {
  try {
    const raw = fs.readFileSync(cachePath, "utf8");
    const parsed = JSON.parse(raw) as Partial<UpdateCacheEntry>;
    if (
      typeof parsed.checkedAtUnix === "number" &&
      typeof parsed.latestVersion === "string" &&
      parseSemver(parsed.latestVersion) !== null
    ) {
      return {
        checkedAtUnix: parsed.checkedAtUnix,
        latestVersion: parsed.latestVersion,
      };
    }
  } catch {
    // Corrupt or missing cache is non-fatal.
  }
  return null;
}

export function writeCachedCheck(cachePath: string, entry: UpdateCacheEntry): void {
  try {
    fs.mkdirSync(path.dirname(cachePath), { recursive: true, mode: 0o700 });
    fs.writeFileSync(cachePath, `${JSON.stringify(entry)}\n`, {
      encoding: "utf8",
      mode: 0o600,
    });
  } catch {
    // Non-fatal if home/cache dir is read-only (`I13`).
  }
}
