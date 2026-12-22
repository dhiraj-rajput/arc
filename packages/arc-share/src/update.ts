import { detectInstallCommand, type InstallCommand } from "./installer.js";
import { isUpdateAvailable, parseSemver } from "./semver.js";
import { readCachedCheck, resolveUpdateCachePath, writeCachedCheck } from "./update-cache.js";

export {
  defaultRunInstaller,
  detectInstallCommand,
  type RunInstallerFn,
} from "./installer.js";
export { compareSemver, isUpdateAvailable, parseSemver } from "./semver.js";
export { resolveUpdateCachePath } from "./update-cache.js";

const DEFAULT_REGISTRY_URL = "https://registry.npmjs.org/arc-share/latest";
const UPDATE_CHECK_TTL_SECS = 86_400;
const PASSIVE_TIMEOUT_MS = 2_500;
const EXPLICIT_TIMEOUT_MS = 10_000;
const SKIP_PASSIVE_COMMANDS = new Set(["update", "tui", "games", "completions", "__complete"]);

interface UpdateCheckResult {
  currentVersion: string;
  latestVersion: string;
  updateAvailable: boolean;
  installCommand: InstallCommand;
  fromCache: boolean;
}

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

export function validateRegistryUrl(rawUrl: string): string {
  const url = new URL(rawUrl);
  if (url.protocol === "https:") {
    return url.toString();
  }
  if (
    url.protocol === "http:" &&
    (url.hostname === "127.0.0.1" || url.hostname === "localhost" || url.hostname === "[::1]")
  ) {
    return url.toString();
  }
  throw new Error(`Refusing insecure update registry URL '${rawUrl}' (must use https://)`);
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
  if (opts.jsonFlag || SKIP_PASSIVE_COMMANDS.has(opts.command)) {
    return;
  }
  const ci = opts.env.CI?.trim().toLowerCase();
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
