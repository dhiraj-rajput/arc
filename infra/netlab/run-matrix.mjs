#!/usr/bin/env node
// Automated multi-network Docker Network Lab verification matrix for Arc.
//
// Usage:
//   node infra/netlab/run-matrix.mjs [--bin-dir target/debug] [--lan-mib 64] [--resume-mib 24] [--skip-xtask] [--json-out report.json]

import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";
import {
  arcCmd,
  composeEnv,
  dockerCompose,
  execIn,
  parseNftCounter,
  REPO_ROOT,
  spawnIn,
  startDaemon,
  stopDaemon,
} from "./lib/docker.mjs";

const { values: opts } = parseArgs({
  options: {
    "bin-dir": { type: "string", default: path.join(REPO_ROOT, "target", "debug") },
    "cli-dir": { type: "string", default: path.join(REPO_ROOT, "packages", "arc-share", "dist") },
    "lan-mib": { type: "string", default: "64" },
    "resume-mib": { type: "string", default: "24" },
    "skip-xtask": { type: "boolean", default: false },
    "json-out": { type: "string" },
  },
});

const binDir = path.resolve(opts["bin-dir"]);
const cliDir = path.resolve(opts["cli-dir"]);
const lanMib = Number(opts["lan-mib"]);
const resumeMib = Number(opts["resume-mib"]);
const env = composeEnv(binDir, REPO_ROOT);
const RELAY_V4_URL = "http://198.51.100.10:3340";
const RELAY_V6_URL = "http://[2001:db8:a4c::10]:3340";

const results = [];

function assert(cond, msg) {
  if (!cond) {
    throw new Error(msg);
  }
}

async function sleep(ms) {
  await new Promise((r) => setTimeout(r, ms));
}

async function runScenario(id, name, fn) {
  const t0 = Date.now();
  process.stdout.write(`\n[netlab] >>> ${id}: ${name}\n`);
  try {
    const metrics = (await fn()) ?? {};
    const ms = Date.now() - t0;
    results.push({ id, name, ok: true, durationMs: ms, metrics });
    process.stdout.write(
      `[netlab] PASS ${id} (${(ms / 1000).toFixed(2)}s) ${JSON.stringify(metrics)}\n`,
    );
  } catch (err) {
    const ms = Date.now() - t0;
    const message = err instanceof Error ? err.message : String(err);
    results.push({ id, name, ok: false, durationMs: ms, error: message });
    process.stdout.write(`[netlab] FAIL ${id} (${(ms / 1000).toFixed(2)}s): ${message}\n`);
  }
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

function configureNatMode(mode) {
  const natAWan = ifaceForIp("nat-a", "198.51.100.2");
  const natBWan = ifaceForIp("nat-b", "198.51.100.3");
  const masq = mode === "symmetric" ? "masquerade random" : "masquerade";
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
        `nft add rule ip nat postrouting oifname "${wanIf}" ${masq}`,
      ].join(" && "),
      env,
    );
  }
}

function setupTopology() {
  dockerCompose(["down", "-v", "--remove-orphans"], env, { capture: true });
  dockerCompose(["up", "-d", "--build"], env, { capture: false, timeoutMs: 300_000 });

  configureNatMode("cone");

  // Route WAN subnet through each peer's NAT gateway, and route mDNS multicast (224.0.0.0/4)
  // over the strictly isolated `--internal` offline LAN bridge.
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

  // Wait for relay HTTP endpoint to answer from behind nat-a.
  execIn(
    "peer-a",
    `for i in $(seq 1 30); do curl -sS -o /dev/null ${RELAY_V4_URL} && exit 0; sleep 0.5; done; exit 1`,
    env,
  );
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

async function testOfflineLan() {
  const id = "lan";
  try {
    startDaemon("peer-a", id, ["--lan-only"], env);
    startDaemon("peer-b", id, ["--lan-only"], env);
    await sleep(1500);

    const src = "/tmp/netlab-lan/payload.bin";
    const expectedSha = makeFile("peer-a", src, lanMib);

    const sent = arcCmd("peer-a", id, ["send", src, "--lan-only"], env);
    assert(sent.result.ticket, `missing ticket: ${sent.stdout}`);

    const t0 = Date.now();
    const got = arcCmd(
      "peer-b",
      id,
      ["get", sent.result.ticket, "--out", "/tmp/netlab-lan-out"],
      env,
      { timeoutMs: 300_000 },
    );
    const secs = Math.max(0.001, (Date.now() - t0) / 1000);
    const actualSha = sha256In("peer-b", "/tmp/netlab-lan-out/payload.bin");
    assert(actualSha === expectedSha, `SHA-256 mismatch: ${actualSha} != ${expectedSha}`);

    const mibPerSec = Number((lanMib / secs).toFixed(1));
    return {
      mib: lanMib,
      secs: Number(secs.toFixed(2)),
      mibPerSec,
      filesReceived: got.result.filesReceived,
    };
  } finally {
    stopDaemon("peer-a", id, env);
    stopDaemon("peer-b", id, env);
    execIn("peer-a", "rm -rf /tmp/netlab-lan", env, { allowFail: true });
    execIn("peer-b", "rm -rf /tmp/netlab-lan-out", env, { allowFail: true });
  }
}

async function testZeroRefetchResume() {
  const id = "resume";
  const lanIfB = ifaceForIp("peer-b", "10.90.0.20");
  const lanIfA = ifaceForIp("peer-a", "10.90.0.10");
  try {
    execIn(
      "peer-a",
      `tc qdisc replace dev ${lanIfA} root tbf rate 32mbit burst 128kbit latency 50ms`,
      env,
    );
    execIn(
      "peer-b",
      [
        "nft delete table inet arcresume 2>/dev/null || true",
        "nft add table inet arcresume",
        "nft 'add chain inet arcresume input { type filter hook input priority 0 ; policy accept ; }'",
        `nft add rule inet arcresume input iifname "${lanIfB}" ip saddr 10.90.0.10 counter`,
      ].join(" && "),
      env,
    );

    startDaemon("peer-a", id, ["--lan-only"], env);
    startDaemon("peer-b", id, ["--lan-only"], env);
    await sleep(1500);

    const src = "/tmp/netlab-res/big.bin";
    const expectedSha = makeFile("peer-a", src, resumeMib);
    const fileBytes = resumeMib * 1024 * 1024;
    const sent = arcCmd("peer-a", id, ["send", src, "--lan-only"], env);
    const ticket = sent.result.ticket;
    assert(ticket, "missing ticket for resume test");

    const envPrefix = [
      "ARC_DAEMON_BIN=/opt/arc/bin/arcd",
      `ARC_IPC_PATH=/tmp/arc-${id}.sock`,
      `ARC_DATA_DIR=/tmp/arc-data-${id}`,
      "ARC_INSECURE_DEV_KEY=1",
      "ARC_NO_UPDATE_CHECK=1",
    ].join(" ");
    const firstGet = spawnIn(
      "peer-b",
      `${envPrefix} node /opt/arc/repo/packages/arc-share/dist/cli.js get '${ticket}' --out /tmp/netlab-res-out --json`,
      env,
    );

    const killThreshold = Math.floor(fileBytes * 0.35);
    const deadline = Date.now() + 45_000;
    let bytesAtKill = 0;
    while (Date.now() < deadline) {
      const chain = execIn("peer-b", "nft list chain inet arcresume input", env).stdout;
      const c = parseNftCounter(chain, "10.90.0.10");
      bytesAtKill = c?.bytes ?? 0;
      if (bytesAtKill >= killThreshold) {
        break;
      }
      await sleep(250);
    }
    assert(
      bytesAtKill >= killThreshold,
      `transfer did not reach 35% before kill (${bytesAtKill}/${fileBytes})`,
    );

    execIn("peer-b", "pkill -9 arcd || true", env, { allowFail: true });
    await firstGet.done;

    startDaemon("peer-b", id, ["--lan-only"], env);
    await sleep(1500);
    const resumed = arcCmd("peer-b", id, ["get", ticket, "--out", "/tmp/netlab-res-out"], env, {
      timeoutMs: 180_000,
    });
    assert(resumed.ok, `resumed get failed: ${resumed.stderr}`);

    const actualSha = sha256In("peer-b", "/tmp/netlab-res-out/big.bin");
    assert(actualSha === expectedSha, "SHA-256 mismatch after resume");

    const finalChain = execIn("peer-b", "nft list chain inet arcresume input", env).stdout;
    const finalCounter = parseNftCounter(finalChain, "10.90.0.10");
    assert(finalCounter, "missing nft byte counter");
    const overheadRatio = Number((finalCounter.bytes / fileBytes).toFixed(3));
    assert(
      overheadRatio < 1.15,
      `expected zero-refetch wire ratio < 1.15, got ${overheadRatio} (${finalCounter.bytes} / ${fileBytes})`,
    );
    return {
      fileBytes,
      bytesAtKill,
      totalWireBytes: finalCounter.bytes,
      wireRatio: overheadRatio,
    };
  } finally {
    resetShaping();
    execIn("peer-b", "nft delete table inet arcresume 2>/dev/null || true", env, {
      allowFail: true,
    });
    stopDaemon("peer-a", id, env);
    stopDaemon("peer-b", id, env);
    execIn("peer-a", "rm -rf /tmp/netlab-res", env, { allowFail: true });
    execIn("peer-b", "rm -rf /tmp/netlab-res-out", env, { allowFail: true });
  }
}

async function testNatTraversalDirectInternet() {
  const id = "nat";
  try {
    startDaemon("wan-peer", id, ["--relay-url", RELAY_V4_URL, "--no-public-relays"], env);
    startDaemon("peer-a", id, ["--relay-url", RELAY_V4_URL, "--no-public-relays"], env);
    await sleep(2000);

    const src = "/tmp/netlab-nat/wan-file.bin";
    const expectedSha = makeFile("wan-peer", src, 8);
    const sent = arcCmd("wan-peer", id, ["send", src], env);
    assert(sent.result.ticket, "missing ticket from wan-peer");

    const got = arcCmd(
      "peer-a",
      id,
      ["get", sent.result.ticket, "--out", "/tmp/netlab-nat-out"],
      env,
    );
    const actualSha = sha256In("peer-a", "/tmp/netlab-nat-out/wan-file.bin");
    assert(actualSha === expectedSha, "SHA-256 mismatch across NAT");

    const routes = got.lines
      .filter(
        (l) =>
          l.type === "event" && (l.method === "route.changed" || l.method === "transfer.progress"),
      )
      .map((l) => l.params?.toRoute ?? l.params?.route)
      .filter(Boolean);
    const sawDirectInternet =
      routes.includes("direct · internet") || got.result.route === "direct · internet";
    assert(
      sawDirectInternet,
      `expected route 'direct · internet' across Cone NAT to public WAN peer, saw routes=${JSON.stringify(routes)} result=${JSON.stringify(got.result)}`,
    );
    return { routes: [...new Set(routes)], finalRoute: got.result.route ?? routes.at(-1) };
  } finally {
    stopDaemon("wan-peer", id, env);
    stopDaemon("peer-a", id, env);
    execIn("wan-peer", "rm -rf /tmp/netlab-nat", env, { allowFail: true });
    execIn("peer-a", "rm -rf /tmp/netlab-nat-out", env, { allowFail: true });
  }
}

async function testIpv6Direct() {
  const id = "ipv6";
  try {
    execIn(
      "wan-peer",
      [
        "nft delete table inet arcv6 2>/dev/null || true",
        "nft add table inet arcv6",
        "nft 'add chain inet arcv6 input { type filter hook input priority 0 ; policy accept ; }'",
        "nft add rule inet arcv6 input ip saddr 198.51.100.2 counter drop",
        "nft add rule inet arcv6 input ip6 saddr 2001:db8:a4c::2 counter accept",
      ].join(" && "),
      env,
    );

    startDaemon("nat-a", id, ["--relay-url", RELAY_V6_URL, "--no-public-relays"], env);
    startDaemon("wan-peer", id, ["--relay-url", RELAY_V6_URL, "--no-public-relays"], env);
    await sleep(2000);

    const src = "/tmp/netlab-v6/v6.bin";
    const expectedSha = makeFile("nat-a", src, 4);
    const sent = arcCmd("nat-a", id, ["send", src], env);
    assert(sent.result.ticket, "missing ticket for IPv6 test");

    arcCmd("wan-peer", id, ["get", sent.result.ticket, "--out", "/tmp/netlab-v6-out"], env);
    const actualSha = sha256In("wan-peer", "/tmp/netlab-v6-out/v6.bin");
    assert(actualSha === expectedSha, "SHA-256 mismatch over IPv6");

    const rules = execIn("wan-peer", "nft list chain inet arcv6 input", env).stdout;
    const v6 = parseNftCounter(rules, "2001:db8:a4c::2");
    assert(v6 && v6.packets > 0, `expected IPv6 packets > 0, got:\n${rules}`);
    return { ipv6Packets: v6.packets, ipv6Bytes: v6.bytes };
  } finally {
    execIn("wan-peer", "nft delete table inet arcv6 2>/dev/null || true", env, { allowFail: true });
    stopDaemon("nat-a", id, env);
    stopDaemon("wan-peer", id, env);
    execIn("nat-a", "rm -rf /tmp/netlab-v6", env, { allowFail: true });
    execIn("wan-peer", "rm -rf /tmp/netlab-v6-out", env, { allowFail: true });
  }
}

async function testForceRelayZeroDirectUdp() {
  const id = "e21";
  try {
    execIn(
      "nat-a",
      [
        "nft delete table inet arce21 2>/dev/null || true",
        "nft add table inet arce21",
        "nft 'add chain inet arce21 forward { type filter hook forward priority 0 ; policy accept ; }'",
        "nft add rule inet arce21 forward ip daddr 198.51.100.3 ip protocol udp counter drop",
      ].join(" && "),
      env,
    );

    startDaemon(
      "peer-a",
      id,
      ["--force-relay", "--relay-url", RELAY_V4_URL, "--no-public-relays"],
      env,
    );
    startDaemon(
      "peer-b",
      id,
      ["--force-relay", "--relay-url", RELAY_V4_URL, "--no-public-relays"],
      env,
    );
    await sleep(2000);

    const src = "/tmp/netlab-e21/relayed.bin";
    const expectedSha = makeFile("peer-a", src, 4);
    const sent = arcCmd("peer-a", id, ["send", src, "--force-relay"], env);
    assert(sent.result.ticket, "missing ticket for E21");

    const got = arcCmd(
      "peer-b",
      id,
      ["get", sent.result.ticket, "--out", "/tmp/netlab-e21-out", "--force-relay"],
      env,
    );
    const actualSha = sha256In("peer-b", "/tmp/netlab-e21-out/relayed.bin");
    assert(actualSha === expectedSha, "SHA-256 mismatch on forced relay");

    const rules = execIn("nat-a", "nft list chain inet arce21 forward", env).stdout;
    const directUdp = parseNftCounter(rules, "198.51.100.3");
    assert(
      directUdp && directUdp.packets === 0,
      `expected 0 direct UDP packets, got ${JSON.stringify(directUdp)}`,
    );
    return { directUdpPackets: directUdp.packets, route: got.result.route ?? "relay" };
  } finally {
    execIn("nat-a", "nft delete table inet arce21 2>/dev/null || true", env, { allowFail: true });
    stopDaemon("peer-a", id, env);
    stopDaemon("peer-b", id, env);
    execIn("peer-a", "rm -rf /tmp/netlab-e21", env, { allowFail: true });
    execIn("peer-b", "rm -rf /tmp/netlab-e21-out", env, { allowFail: true });
  }
}

async function testSymmetricNatBothEnds() {
  const id = "e04";
  try {
    configureNatMode("symmetric");
    startDaemon("peer-a", id, ["--relay-url", RELAY_V4_URL, "--no-public-relays"], env);
    startDaemon("peer-b", id, ["--relay-url", RELAY_V4_URL, "--no-public-relays"], env);
    await sleep(2000);

    const src = "/tmp/netlab-e04/symnat.bin";
    const expectedSha = makeFile("peer-a", src, 4);
    const sent = arcCmd("peer-a", id, ["send", src], env);
    assert(sent.result.ticket, "missing ticket for E04 symmetric NAT");

    arcCmd("peer-b", id, ["get", sent.result.ticket, "--out", "/tmp/netlab-e04-out"], env);
    const actualSha = sha256In("peer-b", "/tmp/netlab-e04-out/symnat.bin");
    assert(actualSha === expectedSha, "SHA-256 mismatch across dual symmetric NAT");
    return { natMode: "symmetric-random", mib: 4 };
  } finally {
    configureNatMode("cone");
    stopDaemon("peer-a", id, env);
    stopDaemon("peer-b", id, env);
    execIn("peer-a", "rm -rf /tmp/netlab-e04", env, { allowFail: true });
    execIn("peer-b", "rm -rf /tmp/netlab-e04-out", env, { allowFail: true });
  }
}

async function testCrossRegionWanShaping() {
  const id = "wan";
  const natAWan = ifaceForIp("nat-a", "198.51.100.2");
  try {
    execIn("nat-a", `tc qdisc replace dev ${natAWan} root netem delay 120ms 10ms loss 0.5%`, env);
    execIn("wan-peer", "tc qdisc replace dev eth0 root netem delay 120ms 10ms loss 0.5%", env);

    startDaemon("wan-peer", id, ["--relay-url", RELAY_V4_URL, "--no-public-relays"], env);
    startDaemon("peer-a", id, ["--relay-url", RELAY_V4_URL, "--no-public-relays"], env);
    await sleep(2000);

    const src = "/tmp/netlab-wan/cross-region.bin";
    const expectedSha = makeFile("wan-peer", src, 8);
    const sent = arcCmd("wan-peer", id, ["send", src], env);
    const t0 = Date.now();
    arcCmd("peer-a", id, ["get", sent.result.ticket, "--out", "/tmp/netlab-wan-out"], env, {
      timeoutMs: 180_000,
    });
    const secs = Math.max(0.001, (Date.now() - t0) / 1000);
    const actualSha = sha256In("peer-a", "/tmp/netlab-wan-out/cross-region.bin");
    assert(actualSha === expectedSha, "SHA-256 mismatch on 240ms/0.5% loss WAN");
    return {
      rttMs: 240,
      lossPct: 0.5,
      mib: 8,
      secs: Number(secs.toFixed(2)),
      mibPerSec: Number((8 / secs).toFixed(2)),
    };
  } finally {
    resetShaping();
    stopDaemon("wan-peer", id, env);
    stopDaemon("peer-a", id, env);
    execIn("wan-peer", "rm -rf /tmp/netlab-wan", env, { allowFail: true });
    execIn("peer-a", "rm -rf /tmp/netlab-wan-out", env, { allowFail: true });
  }
}

async function testXtaskNetnsSuite() {
  const xtaskPath = "/opt/arc/bin/xtask";
  const hasXtask = execIn("wan-peer", `test -x ${xtaskPath}`, env, { allowFail: true }).ok;
  assert(
    hasXtask,
    `xtask binary not found at ${xtaskPath} (build with: cargo build -p arcd -p xtask)`,
  );
  const scenarios = ["e12-netem-loss", "e13-blackhole", "e14-reorder-dup", "e15-mtu1280"];
  for (const s of scenarios) {
    execIn(
      "wan-peer",
      `ARC_DAEMON_BIN=/opt/arc/bin/arcd ${xtaskPath} netlab --scenario ${s} --runs 1`,
      env,
      { timeoutMs: 180_000 },
    );
  }
  return { executedScenarios: scenarios };
}

async function main() {
  assert(fs.existsSync(path.join(binDir, "arcd")), `Linux arcd binary not found in ${binDir}`);
  assert(fs.existsSync(path.join(cliDir, "cli.js")), `Built CLI not found in ${cliDir}`);

  try {
    setupTopology();
    await runScenario("N01", `Offline --internal LAN transfer (${lanMib} MiB)`, testOfflineLan);
    await runScenario(
      "N02",
      `Zero-refetch resume proof (${resumeMib} MiB + kill -9 + nft counter)`,
      testZeroRefetchResume,
    );
    await runScenario(
      "N03",
      "Cone NAT traversal & direct · internet route verification",
      testNatTraversalDirectInternet,
    );
    await runScenario(
      "N04",
      "IPv6-only direct transfer (IPv4 dropped by nftables)",
      testIpv6Direct,
    );
    await runScenario(
      "N05",
      "E21 --force-relay isolation (zero direct UDP packets)",
      testForceRelayZeroDirectUdp,
    );
    await runScenario(
      "N06",
      "E04 dual symmetric NAT (nft masquerade random) relay traversal",
      testSymmetricNatBothEnds,
    );
    await runScenario(
      "N07",
      "Cross-region WAN shaping (240ms RTT + 0.5% loss, BBRv3)",
      testCrossRegionWanShaping,
    );
    if (!opts["skip-xtask"]) {
      await runScenario(
        "N08",
        "Real Linux xtask netlab (E12/E13/E14/E15 ip netns + tc netem)",
        testXtaskNetnsSuite,
      );
    }
  } finally {
    dockerCompose(["down", "-v", "--remove-orphans"], env, { capture: true });
  }

  const passed = results.filter((r) => r.ok).length;
  const summary = { passed, total: results.length, results };
  if (opts["json-out"]) {
    fs.writeFileSync(opts["json-out"], `${JSON.stringify(summary, null, 2)}\n`);
  }
  process.stdout.write(`\n[netlab] Summary: ${passed}/${results.length} passed\n`);
  if (passed !== results.length) {
    process.exit(1);
  }
}

main().catch((err) => {
  console.error(`[netlab] Fatal: ${err instanceof Error ? err.message : String(err)}`);
  process.exit(1);
});
