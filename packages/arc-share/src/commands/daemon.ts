import path from "node:path";
import { isDaemonNotRunning, stopDaemon } from "../daemon-control.js";
import { sanitizeTerminalText } from "../escape.js";
import type { DaemonServiceParams, DaemonServiceResult, StatusResult } from "../ipc-types.js";
import { writeNdjson } from "../output.js";
import { EXIT_CODES, type ExitCode } from "../runtime.js";
import { type DaemonCommandContext, type Invocation, withDaemon, withProbe } from "./context.js";
import { runDaemonLogs } from "./daemon-logs.js";

/** `arc daemon start|stop|status|install|uninstall|logs`. */
export async function runDaemonCommand(run: Invocation): Promise<ExitCode> {
  const { stdout, version, jsonFlag, values, positionals, endpoint } = run;

  const action = positionals[1];
  if (
    action !== "start" &&
    action !== "stop" &&
    action !== "status" &&
    action !== "install" &&
    action !== "uninstall" &&
    action !== "logs"
  ) {
    return run.usageError(
      'daemon requires an action: "start", "stop", "status", "install", "uninstall", or "logs".',
    );
  }

  if (action === "logs") {
    return runDaemonLogs(run);
  }

  if (action === "install" || action === "uninstall") {
    // The daemon writes the definition. If it was only started for that, stop it again.
    const startedHere = await withProbe(run, async () => false).catch((err: unknown) =>
      isDaemonNotRunning(err),
    );
    return withDaemon(run, async (ctx) => {
      try {
        return await runDaemonServiceCommand(ctx, action, {
          "config-root": values["config-root"],
          "dry-run": values["dry-run"],
        });
      } finally {
        if (startedHere) {
          await stopDaemon(ctx.client, version).catch(() => undefined);
        }
      }
    });
  }

  if (action === "status") {
    try {
      const status = await withProbe(run, async (client) => {
        await client.handshake(version);
        return client.call<StatusResult>("status");
      });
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
    const client = await run.connect();
    try {
      const handshake = await client.handshake(version);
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
    } finally {
      client.close();
    }
  }

  // action === "stop"
  try {
    await withProbe(run, (client) => stopDaemon(client, version));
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

async function runDaemonServiceCommand(
  ctx: DaemonCommandContext,
  action: "install" | "uninstall",
  values: { "config-root"?: unknown; "dry-run"?: unknown },
): Promise<number> {
  const method = action === "install" ? "daemon.install" : "daemon.uninstall";
  const params: DaemonServiceParams = {
    ...(typeof values["config-root"] === "string"
      ? { configRoot: path.resolve(values["config-root"]) }
      : {}),
    ...(values["dry-run"] ? { dryRun: true } : {}),
  };
  const res = await ctx.client.call<DaemonServiceResult, DaemonServiceParams>(method, params);
  if (ctx.jsonFlag) {
    ctx.writeNdjson(ctx.stdout, {
      type: "daemon",
      command: "daemon",
      ok: true,
      ...res,
    });
  } else {
    ctx.stdout.write(`${sanitizeTerminalText(res.action)}: ${sanitizeTerminalText(res.detail)}\n`);
  }
  return 0;
}
