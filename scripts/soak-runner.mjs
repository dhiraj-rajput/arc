#!/usr/bin/env node
/**
 * Arc Soak Test Runner (Phase 10 — 24h long-running reliability & memory-leak check).
 *
 * Usage:
 *   node scripts/soak-runner.mjs [--arcd <path>] [--duration-secs 86400] [--interval-secs 5] [--size-kb 256] [--out <json>]
 *
 * CI smoke example (15s):
 *   node scripts/soak-runner.mjs --arcd target/debug/arcd --duration-secs 15 --interval-secs 1 --size-kb 128
 */

import { spawn } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

function parseArgs(argv) {
  const opts = {
    arcd: process.env.ARC_DAEMON_BIN || resolve("target/debug/arcd"),
    cli: resolve("packages/arc-share/dist/cli.js"),
    durationSecs: 86400,
    intervalSecs: 5,
    sizeKb: 256,
    maxRssGrowthMb: 128,
    out: "",
  };
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    const next = argv[i + 1];
    if (a === "--arcd" && next) {
      opts.arcd = resolve(next);
      i += 1;
    } else if (a === "--cli" && next) {
      opts.cli = resolve(next);
      i += 1;
    } else if (a === "--duration-secs" && next) {
      opts.durationSecs = Math.max(5, Number(next));
      i += 1;
    } else if (a === "--interval-secs" && next) {
      opts.intervalSecs = Math.max(0, Number(next));
      i += 1;
    } else if (a === "--size-kb" && next) {
      opts.sizeKb = Math.max(4, Number(next));
      i += 1;
    } else if (a === "--max-rss-growth-mb" && next) {
      opts.maxRssGrowthMb = Math.max(16, Number(next));
      i += 1;
    } else if (a === "--out" && next) {
      opts.out = resolve(next);
      i += 1;
    }
  }
  return opts;
}

function readRssKb(pid) {
  if (process.platform !== "linux" || !pid) return null;
  try {
    const status = readFileSync(`/proc/${pid}/status`, "utf8");
    const match = status.match(/^VmRSS:\s+(\d+)\s+kB$/m);
    return match ? Number(match[1]) : null;
  } catch {
    return null;
  }
}

function runCli(cliPath, args, env, timeoutMs = 60_000) {
  return new Promise((resolvePromise, reject) => {
    const child = spawn(process.execPath, [cliPath, ...args, "--json"], {
      env: { ...process.env, ...env },
      stdio: ["ignore", "pipe", "pipe"],
    });
    let stdout = "";
    let stderr = "";
    const timer = setTimeout(() => {
      child.kill("SIGKILL");
      reject(new Error(`CLI timed out after ${timeoutMs}ms: arc ${args.join(" ")}`));
    }, timeoutMs);

    child.stdout.on("data", (d) => {
      stdout += d.toString("utf8");
    });
    child.stderr.on("data", (d) => {
      stderr += d.toString("utf8");
    });
    child.on("error", (err) => {
      clearTimeout(timer);
      reject(err);
    });
    child.on("close", (code) => {
      clearTimeout(timer);
      const lines = stdout
        .trim()
        .split("\n")
        .filter(Boolean)
        .flatMap((line) => {
          try {
            return [JSON.parse(line)];
          } catch {
            return [];
          }
        });
      const result = lines.findLast((l) => l.type !== "event") ?? {};
      resolvePromise({ code: code ?? 1, stdout, stderr, lines, result });
    });
  });
}

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

function sha256File(filePath) {
  return createHash("sha256").update(readFileSync(filePath)).digest("hex");
}

function countArcTmpFiles(dir) {
  if (!existsSync(dir)) return 0;
  let count = 0;
  for (const entry of readdirSync(dir)) {
    if (entry.includes(".arc-tmp")) count += 1;
  }
  return count;
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  if (!existsSync(opts.arcd)) {
    throw new Error(`arcd binary not found at ${opts.arcd}`);
  }
  if (!existsSync(opts.cli)) {
    throw new Error(`CLI dist not found at ${opts.cli} (run 'bun run build' first)`);
  }

  const root = mkdtempSync(join(tmpdir(), "arc-soak-"));
  const dirA = join(root, "node-a");
  const dirB = join(root, "node-b");
  const ipcA =
    process.platform === "win32" ? `\\\\.\\pipe\\arc-soak-a-${process.pid}` : join(root, "a.sock");
  const ipcB =
    process.platform === "win32" ? `\\\\.\\pipe\\arc-soak-b-${process.pid}` : join(root, "b.sock");
  const baseEnv = {
    ARC_DAEMON_BIN: opts.arcd,
    ARC_INSECURE_DEV_KEY: "1",
    ARC_NO_UPDATE_CHECK: "1",
  };
  const envA = { ...baseEnv, ARC_IPC_PATH: ipcA, ARC_DATA_DIR: dirA };
  const envB = { ...baseEnv, ARC_IPC_PATH: ipcB, ARC_DATA_DIR: dirB };

  const startedAt = Date.now();
  const deadline = startedAt + opts.durationSecs * 1000;
  const rssSamples = [];
  let cycles = 0;
  let totalBytes = 0;

  try {
    const startA = await runCli(opts.cli, ["daemon", "start", "--lan-only"], envA);
    if (startA.code !== 0) {
      throw new Error(`Sender daemon start failed (${startA.code}): ${startA.stderr}`);
    }
    const startB = await runCli(opts.cli, ["daemon", "start", "--lan-only"], envB);
    if (startB.code !== 0) {
      throw new Error(`Receiver daemon start failed (${startB.code}): ${startB.stderr}`);
    }

    const stA = await runCli(opts.cli, ["daemon", "status"], envA);
    const stB = await runCli(opts.cli, ["daemon", "status"], envB);
    const pidA = stA.result.pid;
    const pidB = stB.result.pid;
    const baselineRssA = readRssKb(pidA);
    const baselineRssB = readRssKb(pidB);

    while (Date.now() < deadline || cycles === 0) {
      cycles += 1;
      const srcFile = join(root, `payload-${cycles}.bin`);
      const outDir = join(root, `out-${cycles}`);
      const payload = randomBytes(opts.sizeKb * 1024);
      writeFileSync(srcFile, payload);
      const expectedSha = sha256File(srcFile);

      const sendRes = await runCli(opts.cli, ["send", srcFile, "--lan-only"], envA);
      if (sendRes.code !== 0 || typeof sendRes.result.ticket !== "string") {
        throw new Error(
          `Cycle ${cycles} send failed (${sendRes.code}): ${sendRes.result.message ?? sendRes.stderr}`,
        );
      }

      const getRes = await runCli(opts.cli, ["get", sendRes.result.ticket, "--out", outDir], envB);
      if (getRes.code !== 0) {
        throw new Error(
          `Cycle ${cycles} get failed (${getRes.code}): ${getRes.result.message ?? getRes.stderr}`,
        );
      }

      const receivedFile = join(outDir, `payload-${cycles}.bin`);
      const actualSha = sha256File(receivedFile);
      if (actualSha !== expectedSha) {
        throw new Error(`Cycle ${cycles} SHA-256 mismatch: ${actualSha} != ${expectedSha}`);
      }
      const leakedTmp = countArcTmpFiles(outDir);
      if (leakedTmp > 0) {
        throw new Error(`Cycle ${cycles} leaked ${leakedTmp} .arc-tmp file(s) in ${outDir}`);
      }

      totalBytes += payload.length;
      rmSync(srcFile, { force: true });
      rmSync(outDir, { recursive: true, force: true });

      const rssA = readRssKb(pidA);
      const rssB = readRssKb(pidB);
      rssSamples.push({
        cycle: cycles,
        elapsedSecs: Number(((Date.now() - startedAt) / 1000).toFixed(1)),
        rssKbA: rssA,
        rssKbB: rssB,
      });

      if (baselineRssA !== null && rssA !== null) {
        const growthMb = (rssA - baselineRssA) / 1024;
        if (growthMb > opts.maxRssGrowthMb) {
          throw new Error(
            `Sender daemon RSS grew by ${growthMb.toFixed(1)} MiB (cap ${opts.maxRssGrowthMb} MiB)`,
          );
        }
      }
      if (baselineRssB !== null && rssB !== null) {
        const growthMb = (rssB - baselineRssB) / 1024;
        if (growthMb > opts.maxRssGrowthMb) {
          throw new Error(
            `Receiver daemon RSS grew by ${growthMb.toFixed(1)} MiB (cap ${opts.maxRssGrowthMb} MiB)`,
          );
        }
      }

      if (Date.now() < deadline && opts.intervalSecs > 0) {
        await sleep(opts.intervalSecs * 1000);
      }
    }

    const summary = {
      ok: true,
      cycles,
      totalBytes,
      elapsedSecs: Number(((Date.now() - startedAt) / 1000).toFixed(2)),
      peakRssKbA: Math.max(0, ...rssSamples.map((s) => s.rssKbA ?? 0)),
      peakRssKbB: Math.max(0, ...rssSamples.map((s) => s.rssKbB ?? 0)),
      samples: rssSamples.slice(-10),
    };
    if (opts.out) {
      writeFileSync(opts.out, `${JSON.stringify(summary, null, 2)}\n`);
    }
    console.log(JSON.stringify(summary));
  } finally {
    await runCli(opts.cli, ["daemon", "stop"], envA, 15_000).catch(() => {});
    await runCli(opts.cli, ["daemon", "stop"], envB, 15_000).catch(() => {});
    rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  }
}

main().catch((err) => {
  console.error(err instanceof Error ? err.message : String(err));
  process.exit(1);
});
