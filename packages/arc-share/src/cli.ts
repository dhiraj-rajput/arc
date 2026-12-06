import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { resolveDaemonBinary } from "./binary.js";
import { isDaemonNotRunning, stopDaemon } from "./daemon-control.js";
import { sanitizeTerminalText } from "./escape.js";
import { formatHelpText } from "./help.js";
import {
  type ConnectOrSpawnOptions,
  IpcClient,
  type IpcClientOptions,
  resolveIpcEndpoint,
} from "./ipc-client.js";
import type {
  DoctorCheck,
  DoctorParams,
  DoctorResult,
  GetParams,
  GetResult,
  HistoryParams,
  HistoryResult,
  RecvParams,
  RecvResult,
  SendParams,
  SendResult,
  StatusResult,
  TransferControlParams,
  TransferControlResult,
  VerifyParams,
  VerifyResult,
} from "./ipc-types.js";
import { assertNodeVersion } from "./node-check.js";
import {
  attachNotificationPrinter,
  colorize,
  emitError,
  emitUsageError,
  writeNdjson,
} from "./output.js";
import {
  runContactsCommand,
  runDaemonServiceCommand,
  runOffersCommand,
  runPairCommand,
  runUpdateSubcommand,
  runWhoamiCommand,
} from "./phase4-commands.js";
import { runReceiveLoop } from "./recv-loop.js";
import {
  askOnTerminal,
  type CliIo,
  EXIT_CODES,
  type ExitCode,
  type IpcConnectionLike,
  NO_TIMEOUT,
  readPackageVersion,
  shouldUseColor,
} from "./runtime.js";
import { maybePrintUpdateNotice } from "./update.js";

export {
  type CliIo,
  EXIT_CODES,
  type ExitCode,
  type IpcConnectionLike,
  readPackageVersion,
  shouldUseColor,
} from "./runtime.js";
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

  let parsed: ReturnType<typeof parseArgs>;
  try {
    parsed = parseArgs({
      args: argv,
      options: {
        version: { type: "boolean", short: "v" },
        help: { type: "boolean", short: "h" },
        to: { type: "string" },
        note: { type: "string" },
        "lan-only": { type: "boolean" },
        "force-relay": { type: "boolean" },
        "relay-url": { type: "string" },
        peer: { type: "string" },
        out: { type: "string" },
        auto: { type: "boolean" },
        limit: { type: "string" },
        json: { type: "boolean" },
        "no-color": { type: "boolean" },
        "no-tui": { type: "boolean" },
        "peer-addr": { type: "string" },
        yes: { type: "boolean", short: "y" },
        reject: { type: "boolean" },
        ask: { type: "boolean" },
        "auto-accept": { type: "boolean" },
        block: { type: "boolean" },
        "max-bytes": { type: "string" },
        "fully-trusted": { type: "boolean" },
        device: { type: "string" },
        reason: { type: "string" },
        "config-root": { type: "string" },
        "dry-run": { type: "boolean" },
        check: { type: "boolean" },
        registry: { type: "string" },
        approve: { type: "boolean" },
      },
      allowPositionals: true,
      strict: true,
    });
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

  const command = positionals[0];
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

  const daemonArgs: string[] = [];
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
  let signalCleanup: (() => void) | undefined;

  if (io.registerSignals) {
    const handleSignal = (signal: "SIGINT" | "SIGTERM" | "SIGBREAK") => {
      activeClient?.close();
      const exitCode: ExitCode = signal === "SIGTERM" ? EXIT_CODES.CANCELLED : EXIT_CODES.SIGINT;
      if (jsonFlag) {
        writeNdjson(stdout, {
          type: "interrupted",
          command,
          ok: false,
          signal,
          exitCode,
        });
      } else {
        stderr.write(`\nInterrupted (${signal}); daemon transfers continue unless cancelled.\n`);
      }
      if (io.onExit) {
        io.onExit(exitCode);
      } else {
        process.exit(exitCode);
      }
    };

    const onSigint = () => handleSignal("SIGINT");
    const onSigterm = () => handleSignal("SIGTERM");
    const onSigbreak = () => handleSignal("SIGBREAK");
    process.once("SIGINT", onSigint);
    process.once("SIGTERM", onSigterm);
    if (process.platform === "win32") {
      process.once("SIGBREAK", onSigbreak);
    }
    signalCleanup = () => {
      process.removeListener("SIGINT", onSigint);
      process.removeListener("SIGTERM", onSigterm);
      if (process.platform === "win32") {
        process.removeListener("SIGBREAK", onSigbreak);
      }
    };
  }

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

    if (command === "update") {
      const code = await runUpdateSubcommand({
        stdout,
        env,
        version,
        jsonFlag,
        checkOnly: Boolean(values.check),
        dryRun: Boolean(values["dry-run"]),
        registryUrl: typeof values.registry === "string" ? values.registry : undefined,
        endpoint,
        probeIpc,
        fetchImpl: io.fetchImpl,
        runInstaller: io.runInstaller,
        writeNdjson,
      });
      return code as ExitCode;
    }

    if (
      command === "whoami" ||
      command === "pair" ||
      command === "contacts" ||
      command === "offers"
    ) {
      const client = await connectIpc({
        endpoint,
        env,
        ...(daemonArgs.length > 0 ? { daemonArgs } : {}),
      });
      activeClient = client;
      try {
        await client.handshake(version);
        const ctx = { stdout, stderr, env, version, jsonFlag, client, writeNdjson };
        let code = 0;
        if (command === "whoami") {
          code = await runWhoamiCommand(ctx);
        } else if (command === "pair") {
          code = await runPairCommand(ctx, positionals, {
            peer: values.peer,
            "peer-addr": values["peer-addr"],
            yes: values.yes,
            reject: values.reject,
          });
        } else if (command === "contacts") {
          code = await runContactsCommand(ctx, positionals, {
            ask: values.ask,
            "auto-accept": values["auto-accept"],
            block: values.block,
            "max-bytes": values["max-bytes"],
            out: values.out,
            "fully-trusted": values["fully-trusted"],
            device: values.device,
          });
        } else {
          code = await runOffersCommand(ctx, positionals, {
            out: values.out,
            reason: values.reason,
          });
        }
        return code as ExitCode;
      } finally {
        client.close();
        activeClient = undefined;
      }
    }

    if (command === "doctor") {
      const checks: DoctorCheck[] = [];
      checks.push({
        name: "node",
        status: "ok",
        detail: `Node.js ${nodeVersion} (>= 22 required)`,
      });

      try {
        const binPath = resolveDaemonBinary(env, io.platformInfo);
        checks.push({
          name: "daemon_binary",
          status: "ok",
          detail: binPath,
        });
      } catch (err) {
        checks.push({
          name: "daemon_binary",
          status: "warn",
          detail: err instanceof Error ? err.message : String(err),
        });
      }

      checks.push({
        name: "ipc_endpoint",
        status: "ok",
        detail: endpoint,
      });

      try {
        const client = await probeIpc({ endpoint, env });
        activeClient = client;
        await client.handshake(version);
        const doctorParams: DoctorParams | undefined =
          typeof values.peer === "string" ? { peer: values.peer } : undefined;
        const daemonDoctor =
          doctorParams !== undefined
            ? await client.call<DoctorResult, DoctorParams>("doctor", doctorParams)
            : await client.call<DoctorResult>("doctor");
        checks.push(...daemonDoctor.checks);
        client.close();
        activeClient = undefined;
      } catch {
        checks.push({
          name: "daemon_ipc",
          status: "warn",
          detail: "Daemon not running (will auto-start on send/get/recv)",
        });
      }

      const ok = checks.every((c) => c.status !== "fail");
      if (jsonFlag) {
        writeNdjson(stdout, { type: "doctor", command: "doctor", ok, checks });
      } else {
        for (const check of checks) {
          const badge =
            check.status === "ok"
              ? colorize("OK", "32", useColor)
              : check.status === "warn"
                ? colorize("WARN", "33", useColor)
                : colorize("FAIL", "31", useColor);
          stdout.write(
            `[${badge}] ${sanitizeTerminalText(check.name)}: ${sanitizeTerminalText(check.detail)}\n`,
          );
        }
      }
      return ok ? EXIT_CODES.OK : EXIT_CODES.GENERIC;
    }

    if (command === "daemon") {
      const action = positionals[1];
      if (
        action !== "start" &&
        action !== "stop" &&
        action !== "status" &&
        action !== "install" &&
        action !== "uninstall"
      ) {
        const msg =
          'daemon requires an action: "start", "stop", "status", "install", or "uninstall".';
        if (jsonFlag) {
          writeNdjson(stdout, {
            type: "error",
            command: "daemon",
            ok: false,
            exitCode: EXIT_CODES.USAGE,
            message: msg,
          });
        } else {
          stderr.write(`${colorize("usage error:", "31", useColor)} ${msg}\n`);
        }
        return EXIT_CODES.USAGE;
      }

      if (action === "install" || action === "uninstall") {
        // The daemon writes the definition. If it was only started for that, stop it again.
        const startedHere = await probeIpc({ endpoint, env }).then(
          (probe) => {
            probe.close();
            return false;
          },
          (err: unknown) => isDaemonNotRunning(err),
        );
        const client = await connectIpc({
          endpoint,
          env,
          ...(daemonArgs.length > 0 ? { daemonArgs } : {}),
        });
        activeClient = client;
        try {
          await client.handshake(version);
          const code = await runDaemonServiceCommand(
            { stdout, stderr, env, version, jsonFlag, client, writeNdjson },
            action,
            {
              "config-root": values["config-root"],
              "dry-run": values["dry-run"],
            },
          );
          if (startedHere) {
            await stopDaemon(client, version);
          }
          return code as ExitCode;
        } finally {
          client.close();
          activeClient = undefined;
        }
      }

      if (action === "status") {
        try {
          const client = await probeIpc({ endpoint, env });
          activeClient = client;
          await client.handshake(version);
          const status = await client.call<StatusResult>("status");
          client.close();
          activeClient = undefined;
          if (jsonFlag) {
            writeNdjson(stdout, { type: "status", command: "daemon", ok: true, ...status });
          } else {
            const modePart = status.networkMode
              ? `, mode=${sanitizeTerminalText(status.networkMode)}`
              : "";
            stdout.write(
              `arcd running (pid=${status.pid ?? "?"}, version=${sanitizeTerminalText(status.version)}${modePart}, active=${status.activeTransfers})\n`,
            );
          }
          return EXIT_CODES.OK;
        } catch (err) {
          if (!isDaemonNotRunning(err)) {
            throw err;
          }
          if (jsonFlag) {
            writeNdjson(stdout, {
              type: "status",
              command: "daemon",
              ok: true,
              running: false,
              version,
              uptimeSecs: 0,
              activeTransfers: 0,
            });
          } else {
            stdout.write("arcd is not running\n");
          }
          return EXIT_CODES.OK;
        }
      }

      if (action === "start") {
        const client = await connectIpc({
          endpoint,
          env,
          ...(daemonArgs.length > 0 ? { daemonArgs } : {}),
        });
        activeClient = client;
        const handshake = await client.handshake(version);
        client.close();
        activeClient = undefined;
        if (jsonFlag) {
          writeNdjson(stdout, {
            type: "daemon",
            command: "daemon",
            action: "start",
            ok: true,
            daemonVersion: handshake.daemonVersion,
            endpoint,
          });
        } else {
          stdout.write(
            `arcd ready (version=${sanitizeTerminalText(handshake.daemonVersion)}, endpoint=${sanitizeTerminalText(endpoint)})\n`,
          );
        }
        return EXIT_CODES.OK;
      }

      // action === "stop"
      try {
        const client = await probeIpc({ endpoint, env });
        activeClient = client;
        await stopDaemon(client, version);
        client.close();
        activeClient = undefined;
        if (jsonFlag) {
          writeNdjson(stdout, { type: "daemon", command: "daemon", action: "stop", ok: true });
        } else {
          stdout.write("arcd stopped\n");
        }
        return EXIT_CODES.OK;
      } catch (err) {
        if (!isDaemonNotRunning(err)) {
          throw err;
        }
        if (jsonFlag) {
          writeNdjson(stdout, {
            type: "daemon",
            command: "daemon",
            action: "stop",
            ok: true,
            alreadyStopped: true,
          });
        } else {
          stdout.write("arcd is already stopped\n");
        }
        return EXIT_CODES.OK;
      }
    }

    if (command === "send") {
      const targets = positionals.slice(1);
      if (targets.length === 0) {
        const msg = "send requires a <path> argument.";
        if (jsonFlag) {
          writeNdjson(stdout, {
            type: "error",
            command: "send",
            ok: false,
            exitCode: EXIT_CODES.USAGE,
            message: msg,
          });
        } else {
          stderr.write(`${colorize("usage error:", "31", useColor)} ${msg}\n`);
        }
        return EXIT_CODES.USAGE;
      }

      const params: SendParams = {
        paths: targets.map((target) => path.resolve(target)),
        ...(typeof values.to === "string" ? { to: values.to } : {}),
        ...(typeof values.note === "string" ? { note: values.note } : {}),
        ...(values.approve ? { approve: true } : {}),
        ...(lanOnlyFlag ? { lanOnly: true } : {}),
        ...(forceRelayFlag ? { forceRelay: true } : {}),
        ...(relayUrlFlag ? { relayUrl: relayUrlFlag } : {}),
      };

      const client = await connectIpc({
        endpoint,
        env,
        ...(daemonArgs.length > 0 ? { daemonArgs } : {}),
      });
      activeClient = client;
      const detach = attachNotificationPrinter(client, stdout, "send", jsonFlag);
      try {
        await client.handshake(version);
        const result = await client.call<SendResult, SendParams>("send", params, NO_TIMEOUT);
        if (jsonFlag) {
          writeNdjson(stdout, { type: "result", command: "send", ok: true, ...result });
        } else {
          const safeId = sanitizeTerminalText(result.transferId);
          const safeTicket = result.ticket ? sanitizeTerminalText(result.ticket) : undefined;
          stdout.write(
            safeTicket
              ? `Transfer ${safeId} (${result.state}) ticket=${safeTicket}\n`
              : `Transfer ${safeId} (${result.state})\n`,
          );
          if (result.state === "deferred") {
            stdout.write("The peer is offline; the offer is saved and will be retried.\n");
          }
        }
        return result.state === "declined" ? EXIT_CODES.DECLINED : EXIT_CODES.OK;
      } finally {
        detach();
        client.close();
        activeClient = undefined;
      }
    }

    if (command === "get") {
      const ticket = positionals[1];
      if (!ticket) {
        const msg = "get requires a <ticket> argument.";
        if (jsonFlag) {
          writeNdjson(stdout, {
            type: "error",
            command: "get",
            ok: false,
            exitCode: EXIT_CODES.USAGE,
            message: msg,
          });
        } else {
          stderr.write(`${colorize("usage error:", "31", useColor)} ${msg}\n`);
        }
        return EXIT_CODES.USAGE;
      }

      const params: GetParams = {
        ticket,
        ...(typeof values.out === "string" ? { outDir: path.resolve(values.out) } : {}),
        ...(lanOnlyFlag ? { lanOnly: true } : {}),
        ...(forceRelayFlag ? { forceRelay: true } : {}),
        ...(relayUrlFlag ? { relayUrl: relayUrlFlag } : {}),
      };

      const client = await connectIpc({
        endpoint,
        env,
        ...(daemonArgs.length > 0 ? { daemonArgs } : {}),
      });
      activeClient = client;
      const detach = attachNotificationPrinter(client, stdout, "get", jsonFlag);
      try {
        await client.handshake(version);
        const result = await client.call<GetResult, GetParams>("get", params, NO_TIMEOUT);
        if (jsonFlag) {
          writeNdjson(stdout, { type: "result", command: "get", ok: true, ...result });
        } else {
          stdout.write(
            `Received ${result.filesReceived} file(s) (${result.bytesReceived} bytes) into ${sanitizeTerminalText(result.outDir)}\n`,
          );
        }
        return EXIT_CODES.OK;
      } finally {
        detach();
        client.close();
        activeClient = undefined;
      }
    }

    if (command === "recv") {
      const params: RecvParams = {
        ...(typeof values.out === "string" ? { outDir: path.resolve(values.out) } : {}),
        ...(values.auto ? { auto: true } : {}),
      };

      const client = await connectIpc({
        endpoint,
        env,
        ...(daemonArgs.length > 0 ? { daemonArgs } : {}),
      });
      activeClient = client;
      const detach = attachNotificationPrinter(client, stdout, "recv", jsonFlag);
      try {
        await client.handshake(version);
        // With someone at the terminal, stay open and ask about each offer.
        if (isTTY && !jsonFlag && (io.ask || process.stdin.isTTY)) {
          await runReceiveLoop({
            client,
            stdout,
            ask: io.ask ?? askOnTerminal,
            outDir: params.outDir,
            auto: Boolean(values.auto),
          });
          return EXIT_CODES.OK;
        }
        const result = await client.call<RecvResult, RecvParams>("recv", params, NO_TIMEOUT);
        if (jsonFlag) {
          writeNdjson(stdout, { type: "result", command: "recv", ok: true, ...result });
        } else {
          stdout.write(
            `Receive loop finished (completed=${result.transfersCompleted}, active=${result.active})\n`,
          );
        }
        return EXIT_CODES.OK;
      } finally {
        detach();
        client.close();
        activeClient = undefined;
      }
    }

    if (command === "verify") {
      const targetPath = positionals[1];
      if (!targetPath) {
        return emitUsageError(
          stderr,
          stdout,
          "verify",
          "verify requires a <path> argument.",
          jsonFlag,
          useColor,
        );
      }

      const client = await connectIpc({
        endpoint,
        env,
        ...(daemonArgs.length > 0 ? { daemonArgs } : {}),
      });
      activeClient = client;
      try {
        await client.handshake(version);
        const result = await client.call<VerifyResult, VerifyParams>(
          "verify",
          { path: path.resolve(targetPath) },
          NO_TIMEOUT,
        );
        if (jsonFlag) {
          writeNdjson(stdout, { type: "result", command: "verify", ...result });
        } else if (result.ok) {
          stdout.write(
            `${colorize("OK", "32", useColor)}: ${sanitizeTerminalText(result.path)} (${result.bytes} bytes, blake3=${sanitizeTerminalText(result.actualHash)})\n`,
          );
        } else {
          stderr.write(
            `${colorize("FAIL", "31", useColor)}: ${sanitizeTerminalText(result.path)}: ${sanitizeTerminalText(result.message)}\n`,
          );
        }
        return result.ok ? EXIT_CODES.OK : EXIT_CODES.INTEGRITY;
      } finally {
        client.close();
        activeClient = undefined;
      }
    }

    if (command === "history") {
      let limit: number | undefined;
      if (typeof values.limit === "string") {
        const rawLimit = values.limit.trim();
        if (!/^\d+$/.test(rawLimit)) {
          return emitUsageError(
            stderr,
            stdout,
            "history",
            "--limit must be a non-negative integer.",
            jsonFlag,
            useColor,
          );
        }
        const parsedLimit = Number.parseInt(rawLimit, 10);
        if (!Number.isSafeInteger(parsedLimit) || parsedLimit > 0xffff_ffff) {
          return emitUsageError(
            stderr,
            stdout,
            "history",
            "--limit must fit within an unsigned 32-bit integer.",
            jsonFlag,
            useColor,
          );
        }
        limit = parsedLimit;
      }

      const params: HistoryParams = limit !== undefined ? { limit } : {};
      const client = await connectIpc({
        endpoint,
        env,
        ...(daemonArgs.length > 0 ? { daemonArgs } : {}),
      });
      activeClient = client;
      try {
        await client.handshake(version);
        const result = await client.call<HistoryResult, HistoryParams>("history", params);
        if (jsonFlag) {
          writeNdjson(stdout, {
            type: "result",
            command: "history",
            ok: true,
            entries: result.entries,
          });
        } else if (result.entries.length === 0) {
          stdout.write("No transfer history.\n");
        } else {
          for (const entry of result.entries) {
            stdout.write(
              `[${sanitizeTerminalText(entry.status)}] ${sanitizeTerminalText(entry.transferId)} (${sanitizeTerminalText(entry.direction)}) ${entry.totalBytes} bytes -> ${sanitizeTerminalText(entry.destPath)}\n`,
            );
          }
        }
        return EXIT_CODES.OK;
      } finally {
        client.close();
        activeClient = undefined;
      }
    }

    if (command === "pause" || command === "resume" || command === "cancel") {
      const transferId = positionals[1];
      if (!transferId) {
        return emitUsageError(
          stderr,
          stdout,
          command,
          `${command} requires a <transfer-id> argument.`,
          jsonFlag,
          useColor,
        );
      }

      const client = await connectIpc({
        endpoint,
        env,
        ...(daemonArgs.length > 0 ? { daemonArgs } : {}),
      });
      activeClient = client;
      try {
        await client.handshake(version);
        const result = await client.call<TransferControlResult, TransferControlParams>(command, {
          transferId,
        });
        if (jsonFlag) {
          writeNdjson(stdout, { type: "result", command, ok: true, ...result });
        } else {
          stdout.write(
            `Transfer ${sanitizeTerminalText(result.transferId)} (${sanitizeTerminalText(result.state)})\n`,
          );
        }
        return EXIT_CODES.OK;
      } finally {
        client.close();
        activeClient = undefined;
      }
    }

    const unknownMsg = `Unknown command "${sanitizeTerminalText(command)}". Run with --help for usage.`;
    if (jsonFlag) {
      writeNdjson(stdout, {
        type: "error",
        command: sanitizeTerminalText(command),
        ok: false,
        exitCode: EXIT_CODES.USAGE,
        message: unknownMsg,
      });
    } else {
      stderr.write(`${colorize("usage error:", "31", useColor)} ${unknownMsg}\n`);
    }
    return EXIT_CODES.USAGE;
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
    return fs.realpathSync(fileURLToPath(import.meta.url)) === fs.realpathSync(entry);
  } catch {
    return false;
  }
}

if (isMainModule()) {
  const code = await runCli(process.argv.slice(2), { registerSignals: true });
  process.exitCode = code;
}
