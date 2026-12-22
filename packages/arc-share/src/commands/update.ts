import { isDaemonNotRunning, stopDaemon } from "../daemon-control.js";
import type { IpcConnectionLike } from "../runtime.js";
import { checkForUpdate, defaultRunInstaller, type RunInstallerFn } from "../update.js";
import type { StreamTarget } from "./context.js";

export async function runUpdateSubcommand(options: {
  stdout: StreamTarget;
  env: NodeJS.ProcessEnv;
  version: string;
  jsonFlag: boolean;
  checkOnly: boolean;
  dryRun: boolean;
  registryUrl?: string | undefined;
  endpoint: string;
  probeIpc: (opts?: { endpoint?: string; env?: NodeJS.ProcessEnv }) => Promise<IpcConnectionLike>;
  fetchImpl?: typeof fetch | undefined;
  runInstaller?: RunInstallerFn | undefined;
  writeNdjson: (stream: StreamTarget, payload: Record<string, unknown>) => void;
}): Promise<number> {
  const check = await checkForUpdate({
    currentVersion: options.version,
    registryUrl: options.registryUrl,
    bypassCache: true,
    env: options.env,
    fetchImpl: options.fetchImpl,
  });

  if (!check.updateAvailable || options.checkOnly) {
    if (options.jsonFlag) {
      options.writeNdjson(options.stdout, {
        type: "update",
        command: "update",
        ok: true,
        currentVersion: check.currentVersion,
        latestVersion: check.latestVersion,
        updateAvailable: check.updateAvailable,
        updateCommand: check.installCommand.displayCommand,
        updated: false,
      });
    } else if (check.updateAvailable) {
      options.stdout.write(
        `Update available: ${check.currentVersion} -> ${check.latestVersion}\n` +
          `Run: ${check.installCommand.displayCommand}\n`,
      );
    } else {
      options.stdout.write(`arc-share ${check.currentVersion} is up to date.\n`);
    }
    return 0;
  }

  let drainedDaemon = false;
  if (!options.dryRun) {
    try {
      const client = await options.probeIpc({
        endpoint: options.endpoint,
        env: options.env,
      });
      try {
        await stopDaemon(client, options.version);
        drainedDaemon = true;
      } finally {
        client.close();
      }
    } catch (err) {
      // Replacing the binary under a live daemon would fail, so only "not running" is safe.
      if (!isDaemonNotRunning(err)) {
        throw err;
      }
    }

    const runner = options.runInstaller ?? defaultRunInstaller;
    if (options.runInstaller) {
      runner(check.installCommand.bin, check.installCommand.args, options.env);
    } else {
      runner(check.installCommand.bin, check.installCommand.args, options.env, {
        jsonFlag: options.jsonFlag,
      });
    }
  }

  if (options.jsonFlag) {
    options.writeNdjson(options.stdout, {
      type: "update",
      command: "update",
      ok: true,
      currentVersion: check.currentVersion,
      latestVersion: check.latestVersion,
      updateAvailable: true,
      updateCommand: check.installCommand.displayCommand,
      drainedDaemon,
      dryRun: options.dryRun,
      updated: !options.dryRun,
    });
  } else {
    options.stdout.write(
      options.dryRun
        ? `Dry-run: would run \`${check.installCommand.displayCommand}\`\n`
        : `Updated arc-share ${check.currentVersion} -> ${check.latestVersion}\n`,
    );
  }
  return 0;
}
