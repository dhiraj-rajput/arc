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
  if (process.platform !== "linux") return null;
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
    const child = spawn(process.execPath, [cliPath, ...args], {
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
      resolvePromise({ code: code ?? 1, stdout, stderr });
    });
  });
}

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

function startDaemon(arcdBin, dataDir, ipcPath) {
  const child = spawn(arcdBin, ["--mode", "lan-only", "--data-dir", dataDir, "--ipc", ipcPath], {
    env: { ...process.env, ARC_INSECURE_DEV_KEY: "1", RUST_LOG: "warn" },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let stderr = "";
  child.stderr.on("data", (d) => {
    stderr += d.toString("utf8");
  });
  return { child, getStderr: () => stderr };
}

async function waitForReady(cliPath, env) {
  for (let attempt = 0; attempt < 60; attempt += 1) {
    const res = await runCli(cliPath, ["status", "--json"], env, 5_000);
    if (res.code === 0) return;
    await sleep(250);
  }
  throw new Error(`Daemon did not become ready on ${env.ARC_IPC_PATH}`);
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
  const envA = { ARC_IPC_PATH: ipcA, ARC_DATA_DIR: dirA, ARC_INSECURE_DEV_KEY: "1" };
  const envB = { ARC_IPC_PATH: ipcB, ARC_DATA_DIR: dirB, ARC_INSECURE_DEV_KEY: "1" };

  const daemonA = startDaemon(opts.arcd, dirA, ipcA);
  const daemonB = startDaemon(opts.arcd, dirB, ipcB);

  const startedAt = Date.now();
  const deadline = startedAt + opts.durationSecs * 1000;
  const rssSamples = [];
  let cycles = 0;
  let totalBytes = 0;

  try {
    await Promise.all([waitForReady(opts.cli, envA), waitForReady(opts.cli, envB)]);
    const baselineRssA = readRssKb(daemonA.child.pid);
    const baselineRssB = readRssKb(daemonB.child.pid);

    while (Date.now() < deadline || cycles === 0) {
      cycles += 1;
      const srcFile = join(root, `payload-${cycles}.bin`);
      const outDir = join(root, `out-${cycles}`);
      const payload = randomBytes(opts.sizeKb * 1024);
      writeFileSync(srcFile, payload);
      const expectedSha = sha256File(srcFile);

      const sendRes = await runCli(opts.cli, ["send", srcFile, "--lan-only", "--json"], envA);
      if (sendRes.code !== 0) {
        throw new Error(`Cycle ${cycles} send failed (${sendRes.code}): ${sendRes.stderr}`);
      }
      const sendLines = sendRes.stdout
        .trim()
        .split("\n")
        .filter(Boolean)
        .map((l) => JSON.parse(l));
      const ticketObj = sendLines.find((o) => typeof o.ticket === "string");
      if (!ticketObj?.ticket) {
        throw new Error(`Cycle ${cycles}: no ticket in send output: ${sendRes.stdout}`);
      }

      const getRes = await runCli(
        opts.cli,
        ["get", ticketObj.ticket, "--out", outDir, "--lan-only", "--json"],
        envB,
      );
      if (getRes.code !== 0) {
        throw new Error(`Cycle ${cycles} get failed (${getRes.code}): ${getRes.stderr}`);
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

      const rssA = readRssKb(daemonA.child.pid);
      const rssB = readRssKb(daemonB.child.pid);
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
    daemonA.child.kill("SIGTERM");
    daemonB.child.kill("SIGTERM");
    await sleep(300);
    daemonA.child.kill("SIGKILL");
    daemonB.child.kill("SIGKILL");
    rmSync(root, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(err instanceof Error ? err.message : String(err));
  process.exit(1);
});
