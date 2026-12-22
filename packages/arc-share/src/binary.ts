import fs from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";

export type LinuxLibc = "gnu" | "musl";

export type TargetTriple =
  | "darwin-arm64"
  | "darwin-x64"
  | "linux-x64-gnu"
  | "linux-x64-musl"
  | "linux-arm64-gnu"
  | "linux-arm64-musl"
  | "win32-x64-msvc"
  | "win32-arm64-msvc";

export interface PlatformInfo {
  platform: string;
  arch: string;
  libc?: LinuxLibc | undefined;
  resolvePackageJson?: ((pkgName: string) => string) | undefined;
  existsSync?: ((filePath: string) => boolean) | undefined;
  getReport?: (() => unknown) | undefined;
  readdirSync?: ((dirPath: string) => string[]) | undefined;
}

interface TargetSpec {
  triple: TargetTriple;
  packageName: string;
  binaryRelPath: string;
}

const TARGET_MAP: Readonly<Record<TargetTriple, TargetSpec>> = {
  "darwin-arm64": {
    triple: "darwin-arm64",
    packageName: "@arc-share/arcd-darwin-arm64",
    binaryRelPath: path.join("bin", "arcd"),
  },
  "darwin-x64": {
    triple: "darwin-x64",
    packageName: "@arc-share/arcd-darwin-x64",
    binaryRelPath: path.join("bin", "arcd"),
  },
  "linux-x64-gnu": {
    triple: "linux-x64-gnu",
    packageName: "@arc-share/arcd-linux-x64-gnu",
    binaryRelPath: path.join("bin", "arcd"),
  },
  "linux-x64-musl": {
    triple: "linux-x64-musl",
    packageName: "@arc-share/arcd-linux-x64-musl",
    binaryRelPath: path.join("bin", "arcd"),
  },
  "linux-arm64-gnu": {
    triple: "linux-arm64-gnu",
    packageName: "@arc-share/arcd-linux-arm64-gnu",
    binaryRelPath: path.join("bin", "arcd"),
  },
  "linux-arm64-musl": {
    triple: "linux-arm64-musl",
    packageName: "@arc-share/arcd-linux-arm64-musl",
    binaryRelPath: path.join("bin", "arcd"),
  },
  "win32-x64-msvc": {
    triple: "win32-x64-msvc",
    packageName: "@arc-share/arcd-win32-x64-msvc",
    binaryRelPath: path.join("bin", "arcd.exe"),
  },
  "win32-arm64-msvc": {
    triple: "win32-arm64-msvc",
    packageName: "@arc-share/arcd-win32-arm64-msvc",
    binaryRelPath: path.join("bin", "arcd.exe"),
  },
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

export function detectLinuxLibc(
  options?: Pick<PlatformInfo, "libc" | "getReport" | "readdirSync">,
): LinuxLibc {
  if (options?.libc) {
    return options.libc;
  }

  try {
    const getReport = options?.getReport ?? (() => process.report?.getReport?.());
    const report = getReport();
    if (isRecord(report)) {
      const header = report.header;
      if (
        isRecord(header) &&
        typeof header.glibcVersionRuntime === "string" &&
        header.glibcVersionRuntime.length > 0
      ) {
        return "gnu";
      }
      if (Array.isArray(report.sharedObjects)) {
        for (const entry of report.sharedObjects) {
          if (typeof entry === "string" && /ld-musl-|libc\.musl/.test(entry)) {
            return "musl";
          }
        }
      }
    }
  } catch {
    // Fall through to filesystem ld-musl check.
  }

  try {
    const readdir = options?.readdirSync ?? ((dir: string) => fs.readdirSync(dir));
    const entries = readdir("/lib");
    if (entries.some((name) => name.startsWith("ld-musl-"))) {
      return "musl";
    }
  } catch {
    // /lib unreadable or absent; fall back to gnu.
  }

  return "gnu";
}

export function resolveTargetTriple(platformInfo?: Partial<PlatformInfo>): TargetTriple {
  const platform = platformInfo?.platform ?? process.platform;
  const arch = platformInfo?.arch ?? process.arch;

  if (platform === "darwin") {
    if (arch === "arm64" || arch === "x64") {
      return `darwin-${arch}`;
    }
  } else if (platform === "linux") {
    if (arch === "x64" || arch === "arm64") {
      const libc = detectLinuxLibc(platformInfo);
      return `linux-${arch}-${libc}`;
    }
  } else if (platform === "win32") {
    if (arch === "x64" || arch === "arm64") {
      return `win32-${arch}-msvc`;
    }
  }

  throw new Error(
    `Unsupported platform/architecture "${platform}-${arch}". Supported targets: ${Object.keys(TARGET_MAP).join(", ")}. You may provide a custom binary via ARC_DAEMON_BIN.`,
  );
}

export function resolveDaemonBinary(
  env: NodeJS.ProcessEnv = process.env,
  platformInfo?: Partial<PlatformInfo>,
): string {
  const existsSync = platformInfo?.existsSync;
  const isRegularFile = (filePath: string): boolean => {
    if (existsSync) {
      return existsSync(filePath);
    }
    try {
      return fs.statSync(filePath).isFile();
    } catch {
      return false;
    }
  };
  const override = env.ARC_DAEMON_BIN?.trim();
  if (override && override.length > 0) {
    if (!isRegularFile(override)) {
      throw new Error(`ARC_DAEMON_BIN points to a missing binary: "${override}".`);
    }
    return override;
  }

  const triple = resolveTargetTriple(platformInfo);
  const spec = TARGET_MAP[triple];

  const resolvePackageJson =
    platformInfo?.resolvePackageJson ??
    ((pkgName: string) => {
      const req = createRequire(import.meta.url);
      return req.resolve(`${pkgName}/package.json`);
    });

  let pkgJsonPath: string;
  try {
    pkgJsonPath = resolvePackageJson(spec.packageName);
  } catch {
    throw new Error(
      `Arc platform binary missing: optional dependency "${spec.packageName}" for ${triple} is not installed. ` +
        `This commonly happens when installing with "--omit=optional" or "--no-optional". ` +
        `Reinstall without "--omit=optional" (e.g. "npm install -g arc-share") or set ARC_DAEMON_BIN=/path/to/arcd.`,
    );
  }

  const binPath = path.join(path.dirname(pkgJsonPath), spec.binaryRelPath);
  if (!isRegularFile(binPath)) {
    throw new Error(
      `Arc platform binary missing at "${binPath}" inside "${spec.packageName}". ` +
        `If installed with "--omit=optional" or corrupted, reinstall "arc-share" without "--omit=optional" or set ARC_DAEMON_BIN=/path/to/arcd.`,
    );
  }

  return binPath;
}
