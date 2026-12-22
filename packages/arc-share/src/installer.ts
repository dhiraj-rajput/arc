import { execFileSync } from "node:child_process";
import { parseSemver } from "./semver.js";

export interface InstallCommand {
  manager: "npm" | "bun" | "pnpm" | "yarn";
  bin: string;
  args: string[];
  displayCommand: string;
}

interface InstallerOptions {
  jsonFlag?: boolean | undefined;
}

export type RunInstallerFn = (
  bin: string,
  args: string[],
  env: NodeJS.ProcessEnv,
  options?: InstallerOptions,
) => void;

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

/** Characters that npm package specifiers and flags need; anything else is refused. */
const SAFE_INSTALLER_ARG = /^[\w@./:+=-]+$/;

export const defaultRunInstaller: RunInstallerFn = (bin, args, env, options) => {
  // npm, pnpm and yarn are `.cmd` shims on Windows, which only run through a shell.
  const useShell = process.platform === "win32";
  if (useShell && ![bin, ...args].every((part) => SAFE_INSTALLER_ARG.test(part))) {
    throw new Error("Refusing to run the installer: unexpected characters in its arguments.");
  }
  if (options?.jsonFlag) {
    // Keep installer chatter off stdout so `--json` NDJSON remains valid.
    const out = execFileSync(bin, args, {
      env,
      stdio: ["ignore", "pipe", "inherit"],
      shell: useShell,
    });
    if (out.length > 0) {
      process.stderr.write(out);
    }
    return;
  }
  execFileSync(bin, args, { env, stdio: "inherit", shell: useShell });
};
