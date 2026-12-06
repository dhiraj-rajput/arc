import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const DEFAULT_REGISTRY_URL = "https://registry.npmjs.org/arc-share/latest";
const UPDATE_CHECK_TTL_SECS = 86_400;
const PASSIVE_TIMEOUT_MS = 2_500;
const EXPLICIT_TIMEOUT_MS = 10_000;
const SEMVER_RE = /^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$/;

interface ParsedSemver {
  major: number;
  minor: number;
  patch: number;
  prerelease: string[];
  raw: string;
}

interface InstallCommand {
  manager: "npm" | "bun" | "pnpm" | "yarn";
  bin: string;
  args: string[];
  displayCommand: string;
}

interface UpdateCacheEntry {
  checkedAtUnix: number;
  latestVersion: string;
}

interface UpdateCheckResult {
  currentVersion: string;
  latestVersion: string;
  updateAvailable: boolean;
  installCommand: InstallCommand;
  fromCache: boolean;
}

export type RunInstallerFn = (bin: string, args: string[], env: NodeJS.ProcessEnv) => void;

interface PassiveNoticeOptions {
  currentVersion: string;
  command: string;
  jsonFlag: boolean;
  isTTY: boolean;
  env: NodeJS.ProcessEnv;
  stderr: { write: (chunk: string) => unknown };
  fetchImpl?: typeof fetch | undefined;
  nowUnix?: (() => number) | undefined;
}

export function parseSemver(version: string): ParsedSemver | null {
  const trimmed = version.trim().replace(/^v/, "");
  const match = SEMVER_RE.exec(trimmed);
  if (!match) {
    return null;
  }
  const major = Number(match[1]);
  const minor = Number(match[2]);
  const patch = Number(match[3]);
  if (
    !Number.isSafeInteger(major) ||
    !Number.isSafeInteger(minor) ||
    !Number.isSafeInteger(patch)
  ) {
    return null;
  }
  const preRaw = match[4];
  const prerelease = preRaw ? preRaw.split(".") : [];
  return { major, minor, patch, prerelease, raw: trimmed };
}

export function compareSemver(a: string, b: string): number {
  const pa = parseSemver(a);
  const pb = parseSemver(b);
  if (!pa || !pb) {
    throw new Error(`Invalid semantic version comparison: '${a}' vs '${b}'`);
  }

  if (pa.major !== pb.major) {
    return pa.major - pb.major;
  }
  if (pa.minor !== pb.minor) {
    return pa.minor - pb.minor;
  }
  if (pa.patch !== pb.patch) {
    return pa.patch - pb.patch;
  }

  if (pa.prerelease.length === 0 && pb.prerelease.length === 0) {
    return 0;
  }
  if (pa.prerelease.length === 0) {
    return 1;
  }
  if (pb.prerelease.length === 0) {
    return -1;
  }

  const maxLen = Math.max(pa.prerelease.length, pb.prerelease.length);
  for (let i = 0; i < maxLen; i += 1) {
    const ai = pa.prerelease[i];
    const bi = pb.prerelease[i];
    if (ai === undefined) {
      return -1;
    }
    if (bi === undefined) {
      return 1;
    }
    const aNum = /^\d+$/.test(ai);
    const bNum = /^\d+$/.test(bi);
    if (aNum && bNum) {
      const diff = Number(ai) - Number(bi);
      if (diff !== 0) {
        return diff;
      }
    } else if (aNum !== bNum) {
      return aNum ? -1 : 1;
    } else if (ai !== bi) {
      return ai < bi ? -1 : 1;
    }
  }
  return 0;
}

export function isUpdateAvailable(currentVersion: string, latestVersion: string): boolean {
  const cur = parseSemver(currentVersion);
  const latest = parseSemver(latestVersion);
  if (!cur || !latest) {
    return false;
  }
  return compareSemver(latest.raw, cur.raw) > 0;
}

export function validateRegistryUrl(rawUrl: string): string {
  const url = new URL(rawUrl);
  if (url.protocol === "https:") {
    return url.toString();
  }
  if (
    url.protocol === "http:" &&
    (url.hostname === "127.0.0.1" || url.hostname === "localhost" || url.hostname === "::1")
  ) {
    return url.toString();
  }
  throw new Error(`Refusing insecure update registry URL '${rawUrl}' (must use https://)`);
}

export function detectInstallCommand(
  targetVersion: string,
  env: NodeJS.ProcessEnv = process.env,
  execArgv = process.argv[1] ?? "",
): InstallCommand {
  const safeVer = parseSemver(targetVersion)?.raw;
  if (!safeVer) {
    throw new Error(`Invalid target version '${targetVersion}'`);
  }
  const spec = `arc-share@${safeVer}`;
  const ua = (env.npm_config_user_agent ?? "").toLowerCase();
  const execPath = (env.npm_execpath ?? "").toLowerCase();
  const scriptPath = execArgv.toLowerCase();

  if (ua.startsWith("bun/") || execPath.includes("bun")) {
    return {
      manager: "bun",
      bin: "bun",
      args: ["add", "-g", spec],
      displayCommand: `bun add -g ${spec}`,
    };
  }
  if (ua.startsWith("pnpm/") || execPath.includes("pnpm")) {
    return {
      manager: "pnpm",
      bin: "pnpm",
      args: ["add", "-g", spec],
      displayCommand: `pnpm add -g ${spec}`,
    };
  }
  if (ua.startsWith("yarn/") || execPath.includes("yarn")) {
    return {
      manager: "yarn",
      bin: "yarn",
      args: ["global", "add", spec],
      displayCommand: `yarn global add ${spec}`,
    };
  }
  if (!ua && !execPath && scriptPath.includes(".bun")) {
    return {
      manager: "bun",
      bin: "bun",
      args: ["add", "-g", spec],
      displayCommand: `bun add -g ${spec}`,
    };
  }

  return {
    manager: "npm",
    bin: "npm",
    args: ["install", "-g", spec],
    displayCommand: `npm install -g ${spec}`,
  };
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

function readCachedCheck(cachePath: string): UpdateCacheEntry | null {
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

function writeCachedCheck(cachePath: string, entry: UpdateCacheEntry): void {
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

async function fetchLatestVersion(
  registryUrl: string,
  timeoutMs: number,
  fetchImpl: typeof fetch = fetch,
): Promise<string> {
  const validated = validateRegistryUrl(registryUrl);
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const resp = await fetchImpl(validated, {
      headers: { accept: "application/json" },
      signal: controller.signal,
    });
    if (!resp.ok) {
      throw new Error(`Registry returned HTTP ${resp.status}`);
    }
    const data = (await resp.json()) as { version?: unknown };
    if (typeof data.version !== "string") {
      throw new Error("Registry response missing 'version' string");
    }
    const parsed = parseSemver(data.version);
    if (!parsed) {
      throw new Error(`Registry returned invalid semver '${data.version}'`);
    }
    return parsed.raw;
  } finally {
    clearTimeout(timer);
  }
}

export async function checkForUpdate(options: {
  currentVersion: string;
  registryUrl?: string | undefined;
  bypassCache?: boolean | undefined;
  timeoutMs?: number | undefined;
  env?: NodeJS.ProcessEnv | undefined;
  fetchImpl?: typeof fetch | undefined;
  nowUnix?: (() => number) | undefined;
}): Promise<UpdateCheckResult> {
  const env = options.env ?? process.env;
  const nowSec = (options.nowUnix ?? (() => Math.floor(Date.now() / 1000)))();
  const cachePath = resolveUpdateCachePath(env);
  const bypass = options.bypassCache === true;

  if (!bypass) {
    const cached = readCachedCheck(cachePath);
    if (cached && nowSec - cached.checkedAtUnix < UPDATE_CHECK_TTL_SECS) {
      return {
        currentVersion: options.currentVersion,
        latestVersion: cached.latestVersion,
        updateAvailable: isUpdateAvailable(options.currentVersion, cached.latestVersion),
        installCommand: detectInstallCommand(cached.latestVersion, env),
        fromCache: true,
      };
    }
  }

  const registry = options.registryUrl ?? env.ARC_UPDATE_REGISTRY ?? DEFAULT_REGISTRY_URL;
  const latestVersion = await fetchLatestVersion(
    registry,
    options.timeoutMs ?? EXPLICIT_TIMEOUT_MS,
    options.fetchImpl ?? fetch,
  );
  writeCachedCheck(cachePath, { checkedAtUnix: nowSec, latestVersion });

  return {
    currentVersion: options.currentVersion,
    latestVersion,
    updateAvailable: isUpdateAvailable(options.currentVersion, latestVersion),
    installCommand: detectInstallCommand(latestVersion, env),
    fromCache: false,
  };
}

export async function maybePrintUpdateNotice(opts: PassiveNoticeOptions): Promise<void> {
  if (opts.jsonFlag || opts.command === "update") {
    return;
  }
  const ci = opts.env.CI?.toLowerCase();
  if (ci === "1" || ci === "true" || opts.env.ARC_NO_UPDATE_CHECK === "1") {
    return;
  }
  const forceNotice = opts.env.ARC_FORCE_UPDATE_NOTICE === "1";
  if (!opts.isTTY && !forceNotice) {
    return;
  }

  try {
    const res = await checkForUpdate({
      currentVersion: opts.currentVersion,
      timeoutMs: PASSIVE_TIMEOUT_MS,
      env: opts.env,
      fetchImpl: opts.fetchImpl,
      nowUnix: opts.nowUnix,
    });
    if (!res.updateAvailable) {
      return;
    }
    opts.stderr.write(
      `Update available for arc-share: ${res.currentVersion} -> ${res.latestVersion}\n` +
        `Run \`arc update\` (or \`${res.installCommand.displayCommand}\`) to update.\n`,
    );
  } catch {
    // Passive update check must never slow down or break offline workflows.
  }
}

/** Characters that npm package specifiers and flags need; anything else is refused. */
const SAFE_INSTALLER_ARG = /^[\w@./:+=-]+$/;

export const defaultRunInstaller: RunInstallerFn = (bin, args, env) => {
  // npm, pnpm and yarn are `.cmd` shims on Windows, which only run through a shell.
  const useShell = process.platform === "win32";
  if (useShell && ![bin, ...args].every((part) => SAFE_INSTALLER_ARG.test(part))) {
    throw new Error("Refusing to run the installer: unexpected characters in its arguments.");
  }
  execFileSync(bin, args, { env, stdio: "inherit", shell: useShell });
};
