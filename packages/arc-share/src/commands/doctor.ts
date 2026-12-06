import { resolveDaemonBinary } from "../binary.js";
import { sanitizeTerminalText } from "../escape.js";
import type { DoctorCheck, DoctorParams, DoctorResult } from "../ipc-types.js";
import { colorize, writeNdjson } from "../output.js";
import { EXIT_CODES, type ExitCode } from "../runtime.js";
import type { Invocation } from "./context.js";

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
      detail: err instanceof Error ? err.message : String(err),
    });
  }

  checks.push({
    name: "ipc_endpoint",
    status: "ok",
    detail: endpoint,
  });

  try {
    const client = await run.probe();
    await client.handshake(version);
    const doctorParams: DoctorParams | undefined =
      typeof values.peer === "string" ? { peer: values.peer } : undefined;
    const daemonDoctor =
      doctorParams !== undefined
        ? await client.call<DoctorResult, DoctorParams>("doctor", doctorParams)
        : await client.call<DoctorResult>("doctor");
    checks.push(...daemonDoctor.checks);
    client.close();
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
