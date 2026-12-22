import { resolveDaemonBinary } from "../binary.js";
import { isDaemonNotRunning } from "../daemon-control.js";
import { sanitizeTerminalText } from "../escape.js";
import type { DoctorCheck, DoctorParams, DoctorResult } from "../ipc-types.js";
import { colorize, writeNdjson } from "../output.js";
import { EXIT_CODES, type ExitCode, errMessage } from "../runtime.js";
import { type Invocation, withProbe } from "./context.js";

/** `arc doctor`: local checks plus the daemon's own. */
export async function runDoctorCommand(run: Invocation): Promise<ExitCode> {
  const { stdout, env, version, jsonFlag, useColor, values, endpoint, io, nodeVersion } = run;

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
      detail: errMessage(err),
    });
  }

  checks.push({
    name: "ipc_endpoint",
    status: "ok",
    detail: endpoint,
  });

  try {
    const daemonDoctor = await withProbe(run, async (client) => {
      await client.handshake(version);
      const doctorParams: DoctorParams | undefined =
        typeof values.peer === "string" ? { peer: values.peer } : undefined;
      return doctorParams !== undefined
        ? client.call<DoctorResult, DoctorParams>("doctor", doctorParams)
        : client.call<DoctorResult>("doctor");
    });
    checks.push(...daemonDoctor.checks);
  } catch (err) {
    if (isDaemonNotRunning(err)) {
      checks.push({
        name: "daemon_ipc",
        status: "warn",
        detail: "Daemon not running (will auto-start on send/get/recv)",
      });
    } else {
      checks.push({
        name: "daemon_ipc",
        status: "fail",
        detail: `Daemon RPC failed: ${errMessage(err)}`,
      });
    }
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
