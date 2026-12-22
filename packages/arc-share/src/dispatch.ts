import fs from "node:fs";
import path from "node:path";
import { isCiEnv } from "./cli-flags.js";
import { runApprovalsCommand } from "./commands/approvals.js";
import { runBenchmarkCommand } from "./commands/benchmark.js";
import { runCompleteHelper, runCompletionsCommand } from "./commands/completions.js";
import { runConfigCommand } from "./commands/config.js";
import { runContactsCommand } from "./commands/contacts.js";
import { type Invocation, withDaemon } from "./commands/context.js";
import { runDaemonCommand } from "./commands/daemon.js";
import { runDoctorCommand } from "./commands/doctor.js";
import { runGamesCommand } from "./commands/games.js";
import { runControlCommand, runHistoryCommand, runVerifyCommand } from "./commands/history.js";
import { runPairCommand, runWhoamiCommand } from "./commands/identity.js";
import { runOffersCommand } from "./commands/offers.js";
import { runGetCommand, runRecvCommand, runSendCommand } from "./commands/transfer.js";
import { runUpdateSubcommand } from "./commands/update.js";
import { runWatchCommand } from "./commands/watch.js";
import { sanitizeTerminalText } from "./escape.js";
import type { IpcClientOptions } from "./ipc-client.js";
import { emitUsageError, writeNdjson } from "./output.js";
import { EXIT_CODES, type ExitCode, type IpcConnectionLike } from "./runtime.js";

export type ProbeIpc = (options?: IpcClientOptions) => Promise<IpcConnectionLike>;

async function runTuiCommand(run: Invocation, sharePaths: string[] = []): Promise<ExitCode> {
  if (!run.isInteractive || run.jsonFlag) {
    return run.usageError("The interface needs a terminal. Use a command, or run `arc --help`.");
  }
  return withDaemon(run, async (ctx) => {
    // Loaded here so that ordinary commands do not pay for React and Ink.
    const { runTui } = await import("./tui/run.js");
    await runTui(ctx.client, ctx.version, sharePaths, {
      reconnect: async () => {
        const next = await run.connect();
        try {
          await next.handshake(ctx.version);
          return next;
        } catch (err) {
          next.close();
          throw err;
        }
      },
    });
    return EXIT_CODES.OK;
  });
}

export async function dispatch(run: Invocation, probeIpc: ProbeIpc): Promise<ExitCode> {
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
        runOffersCommand(ctx, positionals, {
          out: values.out,
          reason: values.reason,
          select: values.select,
        }),
      );
    case "approvals":
      return withDaemon(run, (ctx) => runApprovalsCommand(ctx, positionals));
    case "watch":
      return runWatchCommand(run);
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
    case "benchmark":
      return runBenchmarkCommand(run);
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
      if (positionals.length > 0 && positionals.every((target) => fs.existsSync(target))) {
        // `arc ./photo.jpg --to @bob-1234` sends directly without requiring `send`.
        if (typeof values.to === "string" && values.to.trim().length > 0) {
          return runSendCommand({
            ...run,
            command: "send",
            positionals: ["send", ...positionals],
          });
        }
        // `arc ./photos` at a terminal opens the interface ready to share those paths.
        const interactive =
          run.isInteractive && !run.jsonFlag && !isCiEnv(run.env) && !values["no-tui"];
        if (interactive) {
          return runTuiCommand(
            run,
            positionals.map((target) => path.resolve(target)),
          );
        }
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
