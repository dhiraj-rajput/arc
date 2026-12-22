import { sanitizeTerminalText } from "../escape.js";
import type { BenchmarkParams, BenchmarkResult } from "../ipc-types.js";
import { colorize, writeNdjson } from "../output.js";
import { EXIT_CODES, type ExitCode } from "../runtime.js";
import { type Invocation, withDaemon } from "./context.js";

const VALID_WORKLOADS = new Set(["large", "small", "mixed"]);
const VALID_CCS = new Set(["cubic", "bbr"]);

function parsePositiveInt(raw: string, flag: string, max: number): number | string {
  if (!/^\d+$/.test(raw.trim())) {
    return `${flag} must be a positive integer between 1 and ${max}.`;
  }
  const n = Number(raw.trim());
  if (!Number.isSafeInteger(n) || n < 1 || n > max) {
    return `${flag} must be between 1 and ${max}.`;
  }
  return n;
}

/** `arc benchmark [--workload large|small|mixed] [--size-mb N] [--small-count N] [--runs N] [--cc cubic|bbr]`. */
export async function runBenchmarkCommand(run: Invocation): Promise<ExitCode> {
  const { stdout, jsonFlag, useColor, values } = run;

  const params: BenchmarkParams = {};
  if (typeof values.workload === "string") {
    const w = values.workload.trim().toLowerCase();
    if (!VALID_WORKLOADS.has(w)) {
      return run.usageError(
        `Invalid --workload "${values.workload}". Expected large, small, or mixed.`,
      );
    }
    params.workload = w;
  }
  if (typeof values["size-mb"] === "string") {
    const parsed = parsePositiveInt(values["size-mb"], "--size-mb", 256);
    if (typeof parsed === "string") {
      return run.usageError(parsed);
    }
    params.sizeMb = parsed;
  }
  if (typeof values["small-count"] === "string") {
    const parsed = parsePositiveInt(values["small-count"], "--small-count", 2000);
    if (typeof parsed === "string") {
      return run.usageError(parsed);
    }
    params.smallCount = parsed;
  }
  if (typeof values.runs === "string") {
    const parsed = parsePositiveInt(values.runs, "--runs", 10);
    if (typeof parsed === "string") {
      return run.usageError(parsed);
    }
    params.runs = parsed;
  }
  if (typeof values.cc === "string") {
    const cc = values.cc.trim().toLowerCase();
    if (!VALID_CCS.has(cc)) {
      return run.usageError(`Invalid --cc "${values.cc}". Expected cubic or bbr.`);
    }
    params.cc = cc;
  }

  return withDaemon(run, async ({ client }) => {
    const result = await client.call<BenchmarkResult, BenchmarkParams>("benchmark.run", params);
    if (jsonFlag) {
      writeNdjson(stdout, { type: "benchmark", command: "benchmark", ok: true, ...result });
      return EXIT_CODES.OK;
    }

    const mib = (result.bytesPerRun / (1024 * 1024)).toFixed(2);
    stdout.write(
      `${colorize("Arc Benchmark", "36", useColor)} — workload=${sanitizeTerminalText(result.workload)}, cc=${sanitizeTerminalText(result.cc)}, files=${result.filesPerRun}, payload=${mib} MiB, runs=${result.runs.length}\n`,
    );
    for (const r of result.runs) {
      stdout.write(
        `  run ${r.runIndex}/${result.runs.length}: stage=${r.stageMs}ms transfer=${r.transferMs}ms (${r.transferMbS.toFixed(1)} MB/s) total=${r.totalMs}ms (e2e ${r.e2eMbS.toFixed(1)} MB/s)\n`,
      );
    }
    stdout.write(
      `  summary: transfer median=${result.medianTransferMbS.toFixed(1)} MB/s (p95=${result.p95TransferMbS.toFixed(1)} MB/s) | e2e median=${result.medianE2eMbS.toFixed(1)} MB/s (p95=${result.p95E2eMbS.toFixed(1)} MB/s)\n`,
    );
    return EXIT_CODES.OK;
  });
}
