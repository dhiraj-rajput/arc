import fs from "node:fs";
import { fileURLToPath } from "node:url";
import { parseCliArgs } from "./args.js";
import { isCiEnv, parseDaemonFlags } from "./cli-flags.js";
import { type Invocation, usageErrorFor } from "./commands/context.js";
import { dispatch } from "./dispatch.js";
import { sanitizeTerminalText } from "./escape.js";
import { formatHelpText } from "./help.js";
import {
  type ConnectOrSpawnOptions,
  IpcClient,
  type IpcClientOptions,
  resolveIpcEndpoint,
} from "./ipc-client.js";
import { assertNodeVersion } from "./node-check.js";
import { colorize, emitError, emitUsageError, writeNdjson } from "./output.js";
import {
  type CliIo,
  EXIT_CODES,
  type ExitCode,
  errMessage,
  type IpcConnectionLike,
  readPackageVersion,
  shouldUseColor,
} from "./runtime.js";
import { watchSignals } from "./signals.js";
import { maybePrintUpdateNotice } from "./update.js";

export {
  type CliIo,
  EXIT_CODES,
  type ExitCode,
  type IpcConnectionLike,
  shouldUseColor,
} from "./runtime.js";

export async function runCli(argv: string[], io: CliIo = {}): Promise<ExitCode> {
  const stdout = io.stdout ?? process.stdout;
  const stderr = io.stderr ?? process.stderr;
  const env = io.env ?? process.env;
  const isTTY = io.isTTY ?? Boolean(process.stdout.isTTY);
  const isInteractive = io.isTTY ?? Boolean(process.stdin.isTTY && process.stdout.isTTY);
  const nodeVersion = io.nodeVersion ?? process.versions.node;
  const jsonFlagRaw = argv.includes("--json");
  const preParseColor = shouldUseColor({
    isTTY,
    env,
    noColorFlag: argv.includes("--no-color"),
    jsonFlag: jsonFlagRaw,
  });

  try {
    assertNodeVersion(nodeVersion);
  } catch (err) {
    return emitError(stderr, stdout, "startup", err, jsonFlagRaw, preParseColor);
  }

  let parsed: ReturnType<typeof parseCliArgs>;
  try {
    parsed = parseCliArgs(argv);
  } catch (err) {
    const msg = sanitizeTerminalText(errMessage(err));
    if (jsonFlagRaw) {
      writeNdjson(stdout, { type: "error", command: "cli", ok: false, exitCode: 2, message: msg });
    } else {
      stderr.write(`${colorize("usage error:", "31", preParseColor)} ${msg}\n`);
    }
    return EXIT_CODES.USAGE;
  }

  const values = parsed.values;
  const positionals = parsed.positionals;
  const jsonFlag = Boolean(values.json);
  const useColor = shouldUseColor({
    isTTY,
    env,
    noColorFlag: Boolean(values["no-color"]),
    jsonFlag,
  });
  const version = readPackageVersion();

  if (values.version) {
    if (jsonFlag) {
      writeNdjson(stdout, { type: "version", ok: true, name: "arc-share", version });
    } else {
      stdout.write(`arc-share ${version}\n`);
    }
    return EXIT_CODES.OK;
  }

  if (values.help) {
    if (jsonFlag) {
      writeNdjson(stdout, { type: "help", ok: true, usage: formatHelpText() });
    } else {
      stdout.write(`${formatHelpText()}\n`);
    }
    return EXIT_CODES.OK;
  }

  // With no command, a person at an interactive terminal gets the interface; scripts get the usage error.
  const wantsTui =
    !positionals[0] && isInteractive && !jsonFlag && !isCiEnv(env) && !values["no-tui"];
  const command = positionals[0] ?? (wantsTui ? "tui" : undefined);
  if (!command) {
    const help = formatHelpText();
    if (jsonFlag) {
      writeNdjson(stdout, {
        type: "error",
        command: "cli",
        ok: false,
        exitCode: EXIT_CODES.USAGE,
        message: "Missing subcommand. Run with --help for usage.",
      });
    } else {
      stderr.write(`${help}\n`);
    }
    return EXIT_CODES.USAGE;
  }

  const daemonFlags = parseDaemonFlags(values);
  if (!daemonFlags.ok) {
    return emitUsageError(stderr, stdout, command, daemonFlags.message, jsonFlag, useColor);
  }

  const connectIpc =
    io.connectIpc ?? ((options?: ConnectOrSpawnOptions) => IpcClient.connectOrSpawn(options));
  const probeIpc = io.probeIpc ?? ((options?: IpcClientOptions) => IpcClient.connect(options));
  const endpoint = resolveIpcEndpoint(env, io.platformInfo?.platform);

  let activeClient: IpcConnectionLike | undefined;
  let customInterrupt: (() => void) | undefined;
  const track = async (pending: Promise<IpcConnectionLike>) => {
    activeClient = await pending;
    return activeClient;
  };
  const { daemonArgs, network } = daemonFlags;
  const run: Invocation = {
    command,
    positionals,
    values,
    stdout,
    stderr,
    env,
    version,
    jsonFlag,
    useColor,
    isTTY,
    isInteractive,
    nodeVersion,
    io,
    endpoint,
    network,
    connect: () =>
      track(connectIpc({ endpoint, env, ...(daemonArgs.length > 0 ? { daemonArgs } : {}) })),
    probe: () => track(probeIpc({ endpoint, env })),
    onInterrupt: (handler) => {
      customInterrupt = handler;
      return () => {
        if (customInterrupt === handler) {
          customInterrupt = undefined;
        }
      };
    },
    usageError: usageErrorFor({ command, stdout, stderr, jsonFlag, useColor }),
  };

  const signalCleanup = io.registerSignals
    ? watchSignals({
        io,
        command,
        jsonFlag,
        stdout,
        stderr,
        interrupt: (signal) => {
          if (signal === "SIGINT" && customInterrupt) {
            customInterrupt();
            return true;
          }
          activeClient?.close();
          return false;
        },
      })
    : undefined;

  try {
    await maybePrintUpdateNotice({
      currentVersion: version,
      command,
      jsonFlag,
      isTTY: Boolean(io.isTTY ?? process.stderr.isTTY),
      env,
      stderr,
      fetchImpl: io.fetchImpl,
    });

    return await dispatch(run, probeIpc);
  } catch (err) {
    return emitError(stderr, stdout, command, err, jsonFlag, useColor);
  } finally {
    signalCleanup?.();
  }
}

function isMainModule(): boolean {
  const entry = process.argv[1];
  if (!entry) {
    return false;
  }
  try {
    const selfPath = fs.realpathSync.native(fileURLToPath(import.meta.url));
    const entryPath = fs.realpathSync.native(entry);
    return process.platform === "win32"
      ? selfPath.toLowerCase() === entryPath.toLowerCase()
      : selfPath === entryPath;
  } catch {
    return false;
  }
}

if (isMainModule()) {
  const code = await runCli(process.argv.slice(2), { registerSignals: true });
  process.exitCode = code;
}
