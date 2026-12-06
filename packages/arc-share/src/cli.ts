import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseCliArgs } from "./args.js";
import { runCompleteHelper, runCompletionsCommand } from "./commands/completions.js";
import { runConfigCommand } from "./commands/config.js";
import { runContactsCommand } from "./commands/contacts.js";
import { type Invocation, usageErrorFor, withDaemon } from "./commands/context.js";
import { runDaemonCommand } from "./commands/daemon.js";
import { runDoctorCommand } from "./commands/doctor.js";
import { runGamesCommand } from "./commands/games.js";
import { runControlCommand, runHistoryCommand, runVerifyCommand } from "./commands/history.js";
import { runPairCommand, runWhoamiCommand } from "./commands/identity.js";
import { runOffersCommand } from "./commands/offers.js";
import { runGetCommand, runRecvCommand, runSendCommand } from "./commands/transfer.js";
import { runUpdateSubcommand } from "./commands/update.js";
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
  readPackageVersion,
  shouldUseColor,
} from "./runtime.js";

type ProbeIpc = (options?: IpcClientOptions) => Promise<IpcConnectionLike>;

export async function runCli(argv: string[], io: CliIo = {}): Promise<ExitCode> {
  const stdout = io.stdout ?? process.stdout;
  const stderr = io.stderr ?? process.stderr;
  const env = io.env ?? process.env;
  const isTTY = io.isTTY ?? Boolean(process.stdout.isTTY);
  const nodeVersion = io.nodeVersion ?? process.versions.node;
  const jsonFlagRaw = argv.includes("--json");
  const noColorRaw = argv.includes("--no-color");
  const useColor = shouldUseColor({
    isTTY,
    env,
    noColorFlag: noColorRaw,
    jsonFlag: jsonFlagRaw,
  });

  try {
    assertNodeVersion(nodeVersion);
  } catch (err) {
    return emitError(stderr, stdout, "startup", err, jsonFlagRaw, useColor);
  }

  let parsed: ReturnType<typeof parseCliArgs>;
  try {
    parsed = parseCliArgs(argv);
  } catch (err) {
    const msg = sanitizeTerminalText(err instanceof Error ? err.message : String(err));
    if (jsonFlagRaw) {
      writeNdjson(stdout, { type: "error", command: "cli", ok: false, exitCode: 2, message: msg });
    } else {
      stderr.write(`${colorize("usage error:", "31", useColor)} ${msg}\n`);
    }
    return EXIT_CODES.USAGE;
  }

  const values = parsed.values;
  const positionals = parsed.positionals;
  const jsonFlag = Boolean(values.json);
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

  // With no command, a person at a terminal gets the interface; scripts get the usage error.
  const wantsTui = !positionals[0] && isTTY && !jsonFlag && !env.CI && !values["no-tui"];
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

  const connectIpc =
    io.connectIpc ?? ((options?: ConnectOrSpawnOptions) => IpcClient.connectOrSpawn(options));
  const probeIpc = io.probeIpc ?? ((options?: IpcClientOptions) => IpcClient.connect(options));
  const endpoint = resolveIpcEndpoint(env, io.platformInfo?.platform);

  const lanOnlyFlag = Boolean(values["lan-only"]);
  const forceRelayFlag = Boolean(values["force-relay"]);
  const relayUrlFlag =
    typeof values["relay-url"] === "string" ? values["relay-url"].trim() : undefined;

  if (lanOnlyFlag && forceRelayFlag) {
    return emitUsageError(
      stderr,
      stdout,
      command,
      "--lan-only and --force-relay cannot be combined.",
      jsonFlag,
      useColor,
    );
  }
  if (
    relayUrlFlag !== undefined &&
    !relayUrlFlag.startsWith("https://") &&
    !relayUrlFlag.startsWith("http://")
  ) {
    return emitUsageError(
      stderr,
      stdout,
      command,
      "--relay-url must start with https:// or http://.",
      jsonFlag,
      useColor,
    );
  }

  const portFlag = typeof values.port === "string" ? values.port.trim() : undefined;
  if (
    portFlag !== undefined &&
    !(/^[1-9][0-9]{0,4}$/.test(portFlag) && Number(portFlag) <= 65535)
  ) {
    return emitUsageError(
      stderr,
      stdout,
      command,
      "--port must be a UDP port between 1 and 65535.",
      jsonFlag,
      useColor,
    );
  }

  const daemonArgs: string[] = [];
  if (portFlag) {
    daemonArgs.push("--port", portFlag);
  }
  if (lanOnlyFlag) {
    daemonArgs.push("--lan-only");
  }
  if (forceRelayFlag) {
    daemonArgs.push("--force-relay");
  }
  if (relayUrlFlag) {
    daemonArgs.push("--relay-url", relayUrlFlag);
  }
  let activeClient: IpcConnectionLike | undefined;
  const track = async (pending: Promise<IpcConnectionLike>) => {
    activeClient = await pending;
    return activeClient;
  };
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
    nodeVersion,
    io,
    endpoint,
    network: { lanOnly: lanOnlyFlag, forceRelay: forceRelayFlag, relayUrl: relayUrlFlag },
    connect: () =>
      track(connectIpc({ endpoint, env, ...(daemonArgs.length > 0 ? { daemonArgs } : {}) })),
    probe: () => track(probeIpc({ endpoint, env })),
    usageError: usageErrorFor({ command, stdout, stderr, jsonFlag, useColor }),
  };
  const signalCleanup = io.registerSignals
    ? watchSignals({
        io,
        command,
        jsonFlag,
        stdout,
        stderr,
        interrupt: () => activeClient?.close(),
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

async function dispatch(run: Invocation, probeIpc: ProbeIpc): Promise<ExitCode> {
  const { command, positionals, values, io } = run;
  switch (command) {
    case "update":
      return (await runUpdateSubcommand({
        stdout: run.stdout,
        env: run.env,
        version: run.version,
        jsonFlag: run.jsonFlag,
        checkOnly: Boolean(values.check),
        dryRun: Boolean(values["dry-run"]),
        registryUrl: typeof values.registry === "string" ? values.registry : undefined,
        endpoint: run.endpoint,
        probeIpc,
        fetchImpl: io.fetchImpl,
        runInstaller: io.runInstaller,
        writeNdjson,
      })) as ExitCode;
    case "whoami":
      return withDaemon(run, (ctx) => runWhoamiCommand(ctx));
    case "pair":
      return withDaemon(run, (ctx) =>
        runPairCommand(ctx, positionals, {
          peer: values.peer,
          "peer-addr": values["peer-addr"],
          yes: values.yes,
          reject: values.reject,
        }),
      );
    case "contacts":
      return withDaemon(run, (ctx) =>
        runContactsCommand(ctx, positionals, {
          ask: values.ask,
          "auto-accept": values["auto-accept"],
          block: values.block,
          "max-bytes": values["max-bytes"],
          out: values.out,
          "fully-trusted": values["fully-trusted"],
          device: values.device,
        }),
      );
    case "offers":
      return withDaemon(run, (ctx) =>
        runOffersCommand(ctx, positionals, { out: values.out, reason: values.reason }),
      );
    case "config":
      return withDaemon(run, (ctx) => runConfigCommand(ctx, positionals));
    case "games":
      return runGamesCommand(run);
    case "completions":
      return runCompletionsCommand(run);
    case "__complete":
      return runCompleteHelper(run);
    case "tui":
      return runTuiCommand(run);
    case "doctor":
      return runDoctorCommand(run);
    case "daemon":
      return runDaemonCommand(run);
    case "send":
      return runSendCommand(run);
    case "get":
      return runGetCommand(run);
    case "recv":
      return runRecvCommand(run);
    case "verify":
      return runVerifyCommand(run);
    case "history":
      return runHistoryCommand(run);
    case "pause":
    case "resume":
    case "cancel":
      return runControlCommand(run);
    default: {
      // `arc ./photos` at a terminal opens the interface ready to share those paths.
      const interactive = run.isTTY && !run.jsonFlag && !run.env.CI && !values["no-tui"];
      if (interactive && positionals.every((target) => fs.existsSync(target))) {
        return runTuiCommand(
          run,
          positionals.map((target) => path.resolve(target)),
        );
      }
      return emitUsageError(
        run.stderr,
        run.stdout,
        sanitizeTerminalText(command),
        `Unknown command "${sanitizeTerminalText(command)}". Run with --help for usage.`,
        run.jsonFlag,
        run.useColor,
      );
    }
  }
}

async function runTuiCommand(run: Invocation, sharePaths: string[] = []): Promise<ExitCode> {
  if (!run.isTTY || run.jsonFlag) {
    return run.usageError("The interface needs a terminal. Use a command, or run `arc --help`.");
  }
  return withDaemon(run, async (ctx) => {
    // Loaded here so that ordinary commands do not pay for React and Ink.
    const { runTui } = await import("./tui/run.js");
    await runTui(ctx.client, ctx.version, sharePaths);
    return EXIT_CODES.OK;
  });
}

function isMainModule(): boolean {
  const entry = process.argv[1];
  if (!entry) {
    return false;
  }
  try {
    return fs.realpathSync(fileURLToPath(import.meta.url)) === fs.realpathSync(entry);
  } catch {
    return false;
  }
}

if (isMainModule()) {
  const code = await runCli(process.argv.slice(2), { registerSignals: true });
  process.exitCode = code;
}
