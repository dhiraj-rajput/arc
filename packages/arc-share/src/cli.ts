import fs from "node:fs";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { type PlatformInfo, resolveDaemonBinary } from "./binary.js";
import { sanitizeTerminalText } from "./escape.js";
import {
  type ConnectOrSpawnOptions,
  IpcClient,
  type IpcClientOptions,
  IpcError,
  resolveIpcEndpoint,
} from "./ipc-client.js";
import type {
  DoctorCheck,
  DoctorParams,
  DoctorResult,
  GetParams,
  GetResult,
  Handshake,
  HistoryParams,
  HistoryResult,
  JsonRpcNotification,
  RecvParams,
  RecvResult,
  RouteChangedEvent,
  SendParams,
  SendResult,
  StatusResult,
  TransferControlParams,
  TransferControlResult,
  TransferProgressEvent,
  VerifyParams,
  VerifyResult,
} from "./ipc-types.js";
import { assertNodeVersion } from "./node-check.js";
import {
  runContactsCommand,
  runDaemonServiceCommand,
  runOffersCommand,
  runPairCommand,
  runUpdateSubcommand,
  runWhoamiCommand,
  UsageError,
} from "./phase4-commands.js";
import { maybePrintUpdateNotice, type RunInstallerFn } from "./update.js";

export const EXIT_CODES = {
  OK: 0,
  GENERIC: 1,
  USAGE: 2,
  DECLINED: 3,
  UNREACHABLE: 4,
  INTEGRITY: 5,
  CANCELLED: 6,
  DISK_FULL: 7,
  PERMISSION: 8,
  SIGINT: 130,
} as const;

export type ExitCode = (typeof EXIT_CODES)[keyof typeof EXIT_CODES];

export interface IpcConnectionLike {
  handshake(clientVersion: string): Promise<Handshake>;
  call<TResult = unknown, TParams = unknown>(method: string, params?: TParams): Promise<TResult>;
  onNotification(listener: (notification: JsonRpcNotification) => void): () => void;
  close(): void;
}

export interface CliIo {
  stdout?: { write: (chunk: string) => unknown } | undefined;
  stderr?: { write: (chunk: string) => unknown } | undefined;
  isTTY?: boolean | undefined;
  env?: NodeJS.ProcessEnv | undefined;
  nodeVersion?: string | undefined;
  connectIpc?: ((options?: ConnectOrSpawnOptions) => Promise<IpcConnectionLike>) | undefined;
  probeIpc?: ((options?: IpcClientOptions) => Promise<IpcConnectionLike>) | undefined;
  platformInfo?: Partial<PlatformInfo> | undefined;
  registerSignals?: boolean | undefined;
  onExit?: ((code: ExitCode) => void) | undefined;
  fetchImpl?: typeof fetch | undefined;
  runInstaller?: RunInstallerFn | undefined;
}

interface ColorDecisionInput {
  isTTY: boolean;
  env: NodeJS.ProcessEnv;
  noColorFlag: boolean;
  jsonFlag: boolean;
}

export function shouldUseColor(input: ColorDecisionInput): boolean {
  if (input.jsonFlag || input.noColorFlag || !input.isTTY) {
    return false;
  }
  if (input.env.NO_COLOR !== undefined && input.env.NO_COLOR !== "") {
    return false;
  }
  if (input.env.TERM === "dumb") {
    return false;
  }
  return true;
}

export function readPackageVersion(): string {
  try {
    const pkgPath = new URL("../package.json", import.meta.url);
    const raw = fs.readFileSync(pkgPath, "utf8");
    const parsed = JSON.parse(raw) as { version?: unknown };
    if (typeof parsed.version === "string" && parsed.version.length > 0) {
      return parsed.version;
    }
  } catch {
    // Fall back to embedded baseline version if package.json cannot be read.
  }
  return "0.1.0";
}

function formatHelpText(): string {
  return [
    "arc — Fast, secure peer-to-peer file sharing over QUIC",
    "",
    "Usage:",
    "  arc send <path> [--to <peer>] [--approve] [--note <text>] [--lan-only | --force-relay] [--relay-url <url>] [--json] [--no-color]",
    "  arc get <ticket> [--out <dir>] [--lan-only | --force-relay] [--relay-url <url>] [--json] [--no-color]",
    "  arc recv [--out <dir>] [--auto] [--json] [--no-color]",
    "  arc whoami [--json] [--no-color]",
    "  arc pair [<code> | confirm <session-id>] [--peer <endpoint-id>] [--peer-addr <addr>] [-y|--yes] [--reject] [--json]",
    "  arc contacts [ls | trust <peer> [--ask | --auto-accept] [--max-bytes <n>] [--out <dir>] [--fully-trusted] | rm <peer> [--block] [--device <id>]] [--json]",
    "  arc offers [ls | accept <offer-id> [--out <dir>] | decline <offer-id> [--reason <text>]] [--json]",
    "  arc verify <path> [--json] [--no-color]",
    "  arc history [--limit <N>] [--json] [--no-color]",
    "  arc pause | resume | cancel <transfer-id> [--json] [--no-color]",
    "  arc doctor [--peer <id>] [--json] [--no-color]",
    "  arc daemon <start|stop|status|install|uninstall> [--lan-only | --force-relay] [--relay-url <url>] [--config-root <dir>] [--dry-run] [--json] [--no-color]",
    "  arc update [--check] [--dry-run] [--registry <url>] [--json] [--no-color]",
    "  arc --version | --help",
    "",
    "Exit codes:",
    "  0 ok, 1 failure, 2 usage, 3 declined, 4 unreachable, 5 integrity,",
    "  6 cancelled, 7 disk full, 8 permission, 130 SIGINT",
  ].join("\n");
}

function sanitizeJsonValue(value: unknown): unknown {
  if (typeof value === "string") {
    return sanitizeTerminalText(value);
  }
  if (Array.isArray(value)) {
    return value.map((item) => sanitizeJsonValue(item));
  }
  if (typeof value === "object" && value !== null) {
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(value)) {
      out[k] = sanitizeJsonValue(v);
    }
    return out;
  }
  return value;
}

function writeNdjson(
  stream: { write: (chunk: string) => unknown },
  payload: Record<string, unknown>,
): void {
  const sanitized = sanitizeJsonValue(payload);
  stream.write(`${JSON.stringify(sanitized)}\n`);
}

function colorize(text: string, code: string, useColor: boolean): string {
  if (!useColor) {
    return text;
  }
  return `\x1b[${code}m${text}\x1b[0m`;
}

function mapErrorToExitCode(err: unknown): ExitCode {
  if (err instanceof IpcError) {
    if (err.details.rpcCode !== undefined) {
      switch (err.details.rpcCode) {
        case 3:
          return EXIT_CODES.DECLINED;
        case 4:
          return EXIT_CODES.UNREACHABLE;
        case 5:
          return EXIT_CODES.INTEGRITY;
        case 6:
          return EXIT_CODES.CANCELLED;
        case 7:
          return EXIT_CODES.DISK_FULL;
        case 8:
          return EXIT_CODES.PERMISSION;
        default:
          break;
      }
    }
    if (err.code === "CONNECTION_FAILED") {
      return EXIT_CODES.UNREACHABLE;
    }
    if (err.details.causeCode === "ENOSPC") {
      return EXIT_CODES.DISK_FULL;
    }
    if (err.details.causeCode === "EACCES" || err.details.causeCode === "EPERM") {
      return EXIT_CODES.PERMISSION;
    }
  }

  if (err instanceof UsageError) {
    return EXIT_CODES.USAGE;
  }

  const msg = err instanceof Error ? err.message : String(err);
  if (/declined/i.test(msg)) {
    return EXIT_CODES.DECLINED;
  }
  if (/unreachable|offline|econnrefused/i.test(msg)) {
    return EXIT_CODES.UNREACHABLE;
  }
  if (/integrity|hash mismatch|corrupt/i.test(msg)) {
    return EXIT_CODES.INTEGRITY;
  }
  if (/cancel/i.test(msg)) {
    return EXIT_CODES.CANCELLED;
  }
  if (/disk full|no space|enospc/i.test(msg)) {
    return EXIT_CODES.DISK_FULL;
  }
  if (/permission|eacces|eperm/i.test(msg)) {
    return EXIT_CODES.PERMISSION;
  }
  return EXIT_CODES.GENERIC;
}

function emitUsageError(
  stderr: { write: (chunk: string) => unknown },
  stdout: { write: (chunk: string) => unknown },
  command: string,
  message: string,
  jsonFlag: boolean,
  useColor: boolean,
): ExitCode {
  if (jsonFlag) {
    writeNdjson(stdout, {
      type: "error",
      command,
      ok: false,
      exitCode: EXIT_CODES.USAGE,
      message,
    });
  } else {
    stderr.write(`${colorize("usage error:", "31", useColor)} ${message}\n`);
  }
  return EXIT_CODES.USAGE;
}

function emitError(
  stderr: { write: (chunk: string) => unknown },
  stdout: { write: (chunk: string) => unknown },
  command: string,
  err: unknown,
  jsonFlag: boolean,
  useColor: boolean,
): ExitCode {
  const message = sanitizeTerminalText(err instanceof Error ? err.message : String(err));
  const code = mapErrorToExitCode(err);
  if (jsonFlag) {
    writeNdjson(stdout, { type: "error", command, ok: false, exitCode: code, message });
  } else {
    const label = colorize("error:", "31", useColor);
    stderr.write(`${label} ${message}\n`);
  }
  return code;
}

function formatThroughput(bytesPerSec: number): string {
  if (!Number.isFinite(bytesPerSec) || bytesPerSec <= 0) {
    return "0 B/s";
  }
  if (bytesPerSec < 1024) {
    return `${Math.round(bytesPerSec)} B/s`;
  }
  if (bytesPerSec < 1024 * 1024) {
    return `${(bytesPerSec / 1024).toFixed(1)} KB/s`;
  }
  if (bytesPerSec < 1024 * 1024 * 1024) {
    return `${(bytesPerSec / (1024 * 1024)).toFixed(1)} MB/s`;
  }
  return `${(bytesPerSec / (1024 * 1024 * 1024)).toFixed(2)} GB/s`;
}

function attachNotificationPrinter(
  client: IpcConnectionLike,
  stdout: { write: (chunk: string) => unknown },
  command: string,
  jsonFlag: boolean,
): () => void {
  return client.onNotification((notification) => {
    if (jsonFlag) {
      writeNdjson(stdout, {
        type: "event",
        command,
        method: notification.method,
        ...(notification.seq !== undefined ? { seq: notification.seq } : {}),
        ...(notification.params !== undefined ? { params: notification.params } : {}),
      });
    } else if (notification.method === "transfer.progress") {
      const params = notification.params as Partial<TransferProgressEvent> | undefined;
      const transferId = typeof params?.transferId === "string" ? params.transferId : "";
      const state = typeof params?.state === "string" ? params.state : "progress";
      const safeId = sanitizeTerminalText(transferId);
      const safeState = sanitizeTerminalText(state);
      const parts: string[] = [`[${safeId}] ${safeState}`];

      if (
        typeof params?.bytesTransferred === "number" &&
        typeof params?.totalBytes === "number" &&
        Number.isFinite(params.bytesTransferred) &&
        Number.isFinite(params.totalBytes) &&
        params.totalBytes > 0
      ) {
        const pct = Math.min(
          100,
          Math.max(0, Math.floor((params.bytesTransferred / params.totalBytes) * 100)),
        );
        parts.push(`${pct}%`);
      }
      if (typeof params?.route === "string" && params.route.length > 0) {
        parts.push(`route=${sanitizeTerminalText(params.route)}`);
      }
      if (
        typeof params?.throughputBytesPerSec === "number" &&
        Number.isFinite(params.throughputBytesPerSec)
      ) {
        parts.push(formatThroughput(params.throughputBytesPerSec));
      }
      if (params?.stalled === true) {
        parts.push("stalled");
      } else if (typeof params?.etaSecs === "number" && Number.isFinite(params.etaSecs)) {
        parts.push(`eta=${Math.max(0, Math.floor(params.etaSecs))}s`);
      }

      stdout.write(`${parts.join(" ")}\n`);
    } else if (notification.method === "route.changed") {
      const params = notification.params as Partial<RouteChangedEvent> | undefined;
      const toRoute =
        typeof params?.toRoute === "string" ? sanitizeTerminalText(params.toRoute) : "unknown";
      const fromRoute =
        typeof params?.fromRoute === "string" ? sanitizeTerminalText(params.fromRoute) : undefined;
      const peerId =
        typeof params?.peerId === "string"
          ? sanitizeTerminalText(params.peerId.slice(0, 12))
          : "peer";
      const rtt =
        typeof params?.rttMs === "number" && Number.isFinite(params.rttMs)
          ? ` (${Math.max(0, Math.round(params.rttMs))}ms)`
          : "";
      if (params?.upgraded && fromRoute) {
        stdout.write(`[${peerId}] route upgraded: ${fromRoute} -> ${toRoute}${rtt}\n`);
      } else {
        stdout.write(`[${peerId}] route=${toRoute}${rtt}\n`);
      }
    }
  });
}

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
        } catch {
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
        await client.handshake(version);
        await client.call("shutdown");
        client.close();
        activeClient = undefined;
        if (jsonFlag) {
          writeNdjson(stdout, { type: "daemon", command: "daemon", action: "stop", ok: true });
        } else {
          stdout.write("arcd stopped\n");
        }
        return EXIT_CODES.OK;
      } catch {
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
      const targetPath = positionals[1];
      if (!targetPath) {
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
        paths: [targetPath],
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
        const result = await client.call<SendResult, SendParams>("send", params);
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
        ...(typeof values.out === "string" ? { outDir: values.out } : {}),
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
        const result = await client.call<GetResult, GetParams>("get", params);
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
        ...(typeof values.out === "string" ? { outDir: values.out } : {}),
        ...(values.auto ? { auto: true } : {}),
      };

      const client = await connectIpc({ endpoint, env });
      activeClient = client;
      const detach = attachNotificationPrinter(client, stdout, "recv", jsonFlag);
      try {
        await client.handshake(version);
        const result = await client.call<RecvResult, RecvParams>("recv", params);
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

      const client = await connectIpc({ endpoint, env });
      activeClient = client;
      try {
        await client.handshake(version);
        const result = await client.call<VerifyResult, VerifyParams>("verify", {
          path: targetPath,
        });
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
      const client = await connectIpc({ endpoint, env });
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

    if (command === "pause" || command === "resume") {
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

      const client = await connectIpc({ endpoint, env });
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
