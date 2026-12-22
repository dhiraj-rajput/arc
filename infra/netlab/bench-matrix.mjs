#!/usr/bin/env node
// Comparative Docker Network Lab benchmark matrix: Arc (BBRv3 & CUBIC) vs iperf3 vs rsync
// across LAN, Transatlantic WAN, Intercontinental WAN, and Lossy Wi-Fi / Mobile profiles.
//
// Usage:
//   node infra/netlab/bench-matrix.mjs [--bin-dir target/release] [--lan-mib 64] [--json-out results.json] [--md-out report.md]

import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";
import {
  arcCmd,
  composeEnv,
  dockerCompose,
  execIn,
  REPO_ROOT,
  startDaemon,
  stopDaemon,
} from "./lib/docker.mjs";

const { values: opts } = parseArgs({
  options: {
    "bin-dir": { type: "string", default: path.join(REPO_ROOT, "target", "release") },
    "lan-mib": { type: "string", default: "64" },
    "wan-mib": { type: "string", default: "16" },
    "hard-wan-mib": { type: "string", default: "8" },
    "small-count": { type: "string", default: "500" },
    runs: { type: "string", default: "3" },
    "wan-runs": { type: "string", default: "2" },
    "json-out": { type: "string" },
    "md-out": { type: "string" },
  },
});

const binDir = path.resolve(opts["bin-dir"]);
const lanMib = Number(opts["lan-mib"]);
const wanMib = Number(opts["wan-mib"]);
const hardWanMib = Number(opts["hard-wan-mib"]);
const smallCount = Number(opts["small-count"]);
const lanRuns = Number(opts.runs);
const wanRuns = Number(opts["wan-runs"]);
const env = composeEnv(binDir, REPO_ROOT);
const RELAY_V4_URL = "http://198.51.100.10:3340";

function assert(cond, msg) {
  if (!cond) {
    throw new Error(msg);
  }
}

async function sleep(ms) {
  await new Promise((r) => setTimeout(r, ms));
}

function median(values) {
  if (values.length === 0) return 0;
  const sorted = [...values].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 1 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
}

function ifaceForIp(service, ip) {
  const out = execIn(
    service,
    `ip -o addr show | awk '$4 ~ /^${ip.replace(/\./g, "\\.")}\\// {print $2; exit}'`,
    env,
  ).stdout.trim();
  assert(out.length > 0, `could not find interface for ${ip} in ${service}`);
  return out;
}

function configureConeNat() {
  const natAWan = ifaceForIp("nat-a", "198.51.100.2");
  const natBWan = ifaceForIp("nat-b", "198.51.100.3");
  for (const [router, wanIf] of [
    ["nat-a", natAWan],
    ["nat-b", natBWan],
  ]) {
    execIn(
      router,
      [
        "nft flush ruleset",
        "nft add table ip nat",
        "nft 'add chain ip nat postrouting { type nat hook postrouting priority 100 ; }'",
        `nft add rule ip nat postrouting oifname "${wanIf}" masquerade`,
      ].join(" && "),
      env,
    );
  }
}

function resetShaping() {
  for (const svc of ["nat-a", "nat-b", "peer-a", "peer-b", "wan-peer"]) {
    execIn(
      svc,
      "for dev in $(ip -o link show | awk -F': ' '{print $2}' | cut -d@ -f1); do tc qdisc del dev \"$dev\" root 2>/dev/null || true; done",
      env,
      { allowFail: true },
    );
  }
}

function applyWanShaping({ halfRttMs, lossPct, rateMbit }) {
  resetShaping();
  const natAWan = ifaceForIp("nat-a", "198.51.100.2");
  const wanPeerIf = ifaceForIp("wan-peer", "198.51.100.20");
  const rateClause = rateMbit ? ` rate ${rateMbit}mbit` : "";
  const netem = `delay ${halfRttMs}ms loss ${lossPct}%${rateClause}`;
  execIn("nat-a", `tc qdisc replace dev ${natAWan} root netem ${netem}`, env);
  execIn("wan-peer", `tc qdisc replace dev ${wanPeerIf} root netem ${netem}`, env);
}

function setupTopology() {
  dockerCompose(["down", "-v", "--remove-orphans"], env, { capture: true });
  dockerCompose(["up", "-d", "--build"], env, { capture: false, timeoutMs: 300_000 });
  configureConeNat();

  const lanIfA = ifaceForIp("peer-a", "10.90.0.10");
  const lanIfB = ifaceForIp("peer-b", "10.90.0.20");
  execIn(
    "peer-a",
    `ip route replace 198.51.100.0/24 via 10.10.0.2 && ip route replace 224.0.0.0/4 dev ${lanIfA}`,
    env,
  );
  execIn(
    "peer-b",
    `ip route replace 198.51.100.0/24 via 10.20.0.2 && ip route replace 224.0.0.0/4 dev ${lanIfB}`,
    env,
  );
  execIn(
    "peer-a",
    `for i in $(seq 1 30); do curl -sS -o /dev/null ${RELAY_V4_URL} && exit 0; sleep 0.5; done; exit 1`,
    env,
  );
}

function makeFile(service, filePath, mib) {
  execIn(
    service,
    `mkdir -p "$(dirname '${filePath}')" && dd if=/dev/urandom of='${filePath}' bs=1M count=${mib} status=none`,
    env,
  );
  return execIn(service, `sha256sum '${filePath}' | awk '{print $1}'`, env).stdout.trim();
}

function sha256In(service, filePath) {
  return execIn(service, `sha256sum '${filePath}' | awk '{print $1}'`, env).stdout.trim();
}

function runIperf3(serverSvc, serverIp, clientSvc, seconds = 6) {
  execIn(
    serverSvc,
    "pkill -x iperf3 2>/dev/null || true; nohup iperf3 -s -1 -D >/dev/null 2>&1",
    env,
  );
  const res = execIn(clientSvc, `iperf3 -c ${serverIp} -t ${seconds} -J`, env, {
    timeoutMs: 60_000,
  });
  const parsed = JSON.parse(res.stdout);
  const bps =
    parsed?.end?.sum_received?.bits_per_second ?? parsed?.end?.sum_sent?.bits_per_second ?? 0;
  return {
    mbps: Number((bps / 1_000_000).toFixed(2)),
    mb_s: Number((bps / 8_000_000).toFixed(2)),
    retransmits: parsed?.end?.sum_sent?.retransmits ?? 0,
  };
}

function runRsyncBench(serverSvc, serverIp, clientSvc, srcPath, bytes) {
  const conf = [
    "port = 8730",
    "pid file = /tmp/rsyncd.pid",
    "use chroot = no",
    "uid = root",
    "gid = root",
    "[bench]",
    "  path = /tmp/rsync-dst",
    "  read only = no",
  ].join("\n");
  execIn(
    serverSvc,
    `pkill -x rsync 2>/dev/null || true; rm -rf /tmp/rsync-dst /tmp/rsyncd.pid && mkdir -p /tmp/rsync-dst && printf '%s\n' '${conf}' >/tmp/rsyncd.conf && rsync --daemon --config=/tmp/rsyncd.conf`,
    env,
  );
  const t0 = Date.now();
  execIn(
    clientSvc,
    `rsync -a --whole-file --no-compress '${srcPath}' rsync://${serverIp}:8730/bench/`,
    env,
    { timeoutMs: 240_000 },
  );
  const secs = Math.max((Date.now() - t0) / 1000, 0.001);
  execIn(serverSvc, "pkill -x rsync 2>/dev/null || true; rm -rf /tmp/rsync-dst", env, {
    allowFail: true,
  });
  return {
    secs: Number(secs.toFixed(2)),
    mb_s: Number((bytes / 1_000_000 / secs).toFixed(2)),
  };
}

async function runArcTransferSeries({
  tag,
  senderSvc,
  recvSvc,
  daemonFlags,
  srcPath,
  expectedSha,
  expectedBytes,
  fileName,
  runs,
}) {
  const transferSpeeds = [];
  const e2eSpeeds = [];
  let route = "unknown";

  try {
    startDaemon(senderSvc, tag, daemonFlags, env);
    startDaemon(recvSvc, tag, daemonFlags, env);
    await sleep(1800);

    for (let i = 1; i <= runs; i++) {
      const outDir = `/tmp/bench-out-${tag}-${i}`;
      execIn(recvSvc, `rm -rf '${outDir}' && mkdir -p '${outDir}'`, env);

      const tTotal0 = Date.now();
      const sendRes = arcCmd(senderSvc, tag, ["send", srcPath], env, {
        timeoutMs: 180_000,
      });
      const ticket =
        sendRes.result?.ticket ?? sendRes.lines?.find((e) => typeof e.ticket === "string")?.ticket;
      assert(ticket, `arc send failed for ${tag} run ${i}`);

      const tXfer0 = Date.now();
      const getRes = arcCmd(recvSvc, tag, ["get", ticket, "--out", outDir], env, {
        timeoutMs: 240_000,
      });
      const xferSecs = Math.max((Date.now() - tXfer0) / 1000, 0.001);
      const totalSecs = Math.max((Date.now() - tTotal0) / 1000, 0.001);

      const routeEv = getRes.lines?.find(
        (e) =>
          (e.type === "event" && e.event === "route.changed" && e.params?.route) ||
          (e.type === "route" && e.route),
      );
      if (routeEv) route = routeEv.params?.route ?? routeEv.route ?? route;

      if (expectedSha && fileName) {
        const gotSha = sha256In(recvSvc, `${outDir}/${fileName}`);
        assert(gotSha === expectedSha, `SHA-256 mismatch on ${tag} run ${i}`);
      }

      transferSpeeds.push(expectedBytes / 1_000_000 / xferSecs);
      e2eSpeeds.push(expectedBytes / 1_000_000 / totalSecs);
      execIn(recvSvc, `rm -rf '${outDir}'`, env, { allowFail: true });
    }
  } finally {
    stopDaemon(senderSvc, tag, env);
    stopDaemon(recvSvc, tag, env);
  }

  return {
    runs,
    route,
    median_transfer_mb_s: Number(median(transferSpeeds).toFixed(2)),
    median_e2e_mb_s: Number(median(e2eSpeeds).toFixed(2)),
    samples_transfer_mb_s: transferSpeeds.map((v) => Number(v.toFixed(2))),
  };
}

function formatMarkdown(report) {
  const lines = [
    "# Arc Docker Netlab Comparative Benchmark Report",
    "",
    `- Generated: \`${report.generatedAt}\``,
    `- Binary dir: \`${report.binDir}\``,
    "",
    "| Profile | Condition | Payload | iperf3 TCP (MB/s) | rsync TCP (MB/s) | Arc BBRv3 (MB/s) | Arc CUBIC (MB/s) | Arc Route | Arc vs rsync |",
    "|---|---|---:|---:|---:|---:|---:|---|---:|",
  ];
  for (const p of report.profiles) {
    const bestArc = p.arcBbr?.median_transfer_mb_s ?? p.arcCubic?.median_transfer_mb_s ?? 0;
    const vsRsync = p.rsync?.mb_s > 0 ? `${(bestArc / p.rsync.mb_s).toFixed(2)}×` : "n/a";
    const bbrCol = p.arcBbr ? `${p.arcBbr.median_transfer_mb_s.toFixed(2)}` : "—";
    const cubicCol = p.arcCubic ? `${p.arcCubic.median_transfer_mb_s.toFixed(2)}` : "—";
    const route = p.arcBbr?.route ?? p.arcCubic?.route ?? "—";
    lines.push(
      `| ${p.name} | ${p.condition} | ${p.payloadLabel} | ${p.iperf3.mb_s.toFixed(2)} | ${p.rsync.mb_s.toFixed(2)} | ${bbrCol} | ${cubicCol} | \`${route}\` | ${vsRsync} |`,
    );
  }
  if (report.lanSmallFiles) {
    lines.push(
      "",
      `### LAN Small-Files Collection (${report.lanSmallFiles.fileCount} × 4 KiB)`,
      `- Arc transfer median: **${report.lanSmallFiles.arc.median_transfer_mb_s.toFixed(2)} MB/s** (E2E **${report.lanSmallFiles.arc.median_e2e_mb_s.toFixed(2)} MB/s**)`,
    );
  }
  return `${lines.join("\n")}\n`;
}

async function main() {
  assert(
    fs.existsSync(path.join(binDir, "arcd")),
    `arcd binary not found at ${path.join(binDir, "arcd")}`,
  );

  process.stdout.write(`[bench-matrix] Starting Docker Netlab topology (binDir=${binDir})\n`);
  setupTopology();

  const profiles = [];
  let lanSmallFiles = null;

  try {
    // 1. Clean offline LAN
    resetShaping();
    const lanBytes = lanMib * 1024 * 1024;
    const lanFile = "/tmp/bench-lan.bin";
    const lanSha = makeFile("peer-a", lanFile, lanMib);
    process.stdout.write(`[bench-matrix] >>> Profile 1: Clean LAN (${lanMib} MiB)\n`);
    const lanIperf = runIperf3("peer-b", "10.90.0.20", "peer-a", 5);
    const lanRsync = runRsyncBench("peer-b", "10.90.0.20", "peer-a", lanFile, lanBytes);
    const lanCubic = await runArcTransferSeries({
      tag: "lan-cubic",
      senderSvc: "peer-a",
      recvSvc: "peer-b",
      daemonFlags: ["--lan-only", "--cc", "cubic"],
      srcPath: lanFile,
      expectedSha: lanSha,
      expectedBytes: lanBytes,
      fileName: "bench-lan.bin",
      runs: lanRuns,
    });
    const lanBbr = await runArcTransferSeries({
      tag: "lan-bbr",
      senderSvc: "peer-a",
      recvSvc: "peer-b",
      daemonFlags: ["--lan-only", "--cc", "bbr"],
      srcPath: lanFile,
      expectedSha: lanSha,
      expectedBytes: lanBytes,
      fileName: "bench-lan.bin",
      runs: lanRuns,
    });
    profiles.push({
      id: "lan-clean",
      name: "Clean LAN (Offline mDNS)",
      condition: "0 ms RTT, 0% loss",
      payloadLabel: `${lanMib} MiB`,
      iperf3: lanIperf,
      rsync: lanRsync,
      arcCubic: lanCubic,
      arcBbr: lanBbr,
    });

    // Small-file collection on LAN
    process.stdout.write(`[bench-matrix] >>> LAN Small-Files (${smallCount} × 4 KiB)\n`);
    execIn(
      "peer-a",
      `rm -rf /tmp/bench-small && mkdir -p /tmp/bench-small && for i in $(seq 1 ${smallCount}); do dd if=/dev/urandom of=/tmp/bench-small/f_$i.bin bs=4096 count=1 status=none; done`,
      env,
    );
    const smallArc = await runArcTransferSeries({
      tag: "lan-small",
      senderSvc: "peer-a",
      recvSvc: "peer-b",
      daemonFlags: ["--lan-only", "--cc", "cubic"],
      srcPath: "/tmp/bench-small",
      expectedSha: null,
      expectedBytes: smallCount * 4096,
      fileName: null,
      runs: 1,
    });
    lanSmallFiles = { fileCount: smallCount, arc: smallArc };

    // 2. Transatlantic WAN (120 ms RTT, 0.1% loss)
    const wanSpecs = [
      {
        id: "wan-transatlantic",
        name: "Transatlantic WAN",
        condition: "120 ms RTT, 0.1% loss",
        halfRttMs: 60,
        lossPct: 0.1,
        rateMbit: null,
        mib: wanMib,
      },
      {
        id: "wan-intercontinental",
        name: "Intercontinental WAN (US↔IN)",
        condition: "240 ms RTT, 0.5% loss",
        halfRttMs: 120,
        lossPct: 0.5,
        rateMbit: null,
        mib: hardWanMib,
      },
      {
        id: "wan-lossy-wifi",
        name: "Lossy Wi-Fi / Mobile",
        condition: "40 ms RTT, 2.0% loss, 50 Mbps",
        halfRttMs: 20,
        lossPct: 2.0,
        rateMbit: 50,
        mib: hardWanMib,
      },
    ];

    for (const spec of wanSpecs) {
      process.stdout.write(
        `[bench-matrix] >>> Profile: ${spec.name} (${spec.condition}, ${spec.mib} MiB)\n`,
      );
      applyWanShaping(spec);
      const bytes = spec.mib * 1024 * 1024;
      const srcFile = `/tmp/bench-${spec.id}.bin`;
      const sha = makeFile("peer-a", srcFile, spec.mib);

      const iperf = runIperf3("wan-peer", "198.51.100.20", "peer-a", 8);
      const rsync = runRsyncBench("wan-peer", "198.51.100.20", "peer-a", srcFile, bytes);
      const commonFlags = ["--relay-url", RELAY_V4_URL, "--no-public-relays"];
      const arcBbr = await runArcTransferSeries({
        tag: `${spec.id}-bbr`,
        senderSvc: "peer-a",
        recvSvc: "wan-peer",
        daemonFlags: [...commonFlags, "--cc", "bbr"],
        srcPath: srcFile,
        expectedSha: sha,
        expectedBytes: bytes,
        fileName: `bench-${spec.id}.bin`,
        runs: wanRuns,
      });
      const arcCubic = await runArcTransferSeries({
        tag: `${spec.id}-cubic`,
        senderSvc: "peer-a",
        recvSvc: "wan-peer",
        daemonFlags: [...commonFlags, "--cc", "cubic"],
        srcPath: srcFile,
        expectedSha: sha,
        expectedBytes: bytes,
        fileName: `bench-${spec.id}.bin`,
        runs: wanRuns,
      });

      profiles.push({
        id: spec.id,
        name: spec.name,
        condition: spec.condition,
        payloadLabel: `${spec.mib} MiB`,
        iperf3: iperf,
        rsync,
        arcBbr,
        arcCubic,
      });
    }
  } finally {
    resetShaping();
    dockerCompose(["down", "-v", "--remove-orphans"], env, { capture: true });
  }

  const report = {
    generatedAt: new Date().toISOString(),
    binDir,
    profiles,
    lanSmallFiles,
  };
  const markdown = formatMarkdown(report);
  process.stdout.write(`\n${markdown}`);

  if (opts["json-out"]) {
    const outPath = path.resolve(opts["json-out"]);
    fs.mkdirSync(path.dirname(outPath), { recursive: true });
    fs.writeFileSync(outPath, `${JSON.stringify(report, null, 2)}\n`);
  }
  if (opts["md-out"]) {
    const outPath = path.resolve(opts["md-out"]);
    fs.mkdirSync(path.dirname(outPath), { recursive: true });
    fs.writeFileSync(outPath, markdown);
  }
}

main().catch((err) => {
  process.stderr.write(`[bench-matrix] FATAL: ${err instanceof Error ? err.stack : String(err)}\n`);
  process.exit(1);
});
