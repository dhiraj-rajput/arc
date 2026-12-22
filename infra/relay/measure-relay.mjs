#!/usr/bin/env node
// Measures transfer throughput between two local daemons forced through a relay.
//
//   node infra/relay/measure-relay.mjs --arcd target/release/arcd --cli packages/arc-share/dist/cli.js \
//        --relay /path/to/iroh-relay [--mib 256] [--public-mib 0]
//
// Runs once through a relay started here from gen-relay-config.sh (HTTP only, access token on,
// no per-client limit), proving the own-relay path and the token. With --public-mib N it also
// sends N MiB through the public n0 relays for comparison. Both daemons run on this machine,
// so the numbers show the relay path and the daemon, not an internet round trip.

import { spawn, spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

const { values } = parseArgs({
  options: {
    arcd: { type: "string" },
    cli: { type: "string" },
    relay: { type: "string" },
    mib: { type: "string", default: "256" },
    "public-mib": { type: "string", default: "0" },
    port: { type: "string", default: "3340" },
  },
});
const here = path.dirname(fileURLToPath(import.meta.url));
for (const key of ["arcd", "cli", "relay"]) {
  if (!values[key]) {
    console.error(`--${key} is required`);
    process.exit(2);
  }
}
const root = fs.mkdtempSync(path.join(os.tmpdir(), "arcrelay-"));
const children = [];

function makeUser(name, extraEnv) {
  const home = path.join(root, name);
  fs.mkdirSync(path.join(home, "work"), { recursive: true });
  return {
    name,
    work: path.join(home, "work"),
    env: {
      ...process.env,
      ARC_IPC_PATH: path.join(home, "ipc", `${name}.sock`),
      ARC_DATA_DIR: path.join(home, "data"),
      ARC_DISPLAY_NAME: name,
      ARC_DAEMON_BIN: path.resolve(values.arcd),
      ARC_NO_UPDATE_CHECK: "1",
      ARC_INSECURE_DEV_KEY: "1",
      ...extraEnv,
    },
  };
}

function arc(user, args) {
  return new Promise((resolve) => {
    const started = Date.now();
    const child = spawn(process.execPath, [path.resolve(values.cli), ...args, "--json"], {
      cwd: user.work,
      env: user.env,
    });
    let out = "";
    let err = "";
    child.stdout.on("data", (d) => {
      out += d;
    });
    child.stderr.on("data", (d) => {
      err += d;
    });
    child.on("close", (code) => {
      const lines = out
        .split("\n")
        .filter(Boolean)
        .flatMap((l) => {
          try {
            return [JSON.parse(l)];
          } catch {
            return [];
          }
        });
      const result = lines.findLast((l) => l.type !== "event") ?? {};
      resolve({ code, result, lines, err, ms: Date.now() - started });
    });
    child.stdin.end();
  });
}

async function ok(user, args) {
  const res = await arc(user, args);
  if (res.code !== 0) {
    throw new Error(`arc ${args.join(" ")} -> ${res.code}: ${res.result.message ?? res.err}`);
  }
  return res;
}

function findCheck(node, name) {
  if (node && typeof node === "object") {
    if (node.name === name && typeof node.detail === "string") {
      return node;
    }
    for (const value of Object.values(node)) {
      const found = findCheck(value, name);
      if (found) {
        return found;
      }
    }
  }
  return undefined;
}

/** A daemon without the token must be turned away by the relay. */
async function rejectsMissingToken(port) {
  const user = makeUser("no-token", {
    ARC_RELAY_URL: `http://127.0.0.1:${port}`,
    ARC_PUBLIC_RELAYS: "off",
  });
  await ok(user, ["daemon", "start", "--force-relay"]);
  try {
    await new Promise((r) => setTimeout(r, 3000));
    const doctor = (await ok(user, ["doctor"])).result;
    const detail = findCheck(doctor, "relay")?.detail ?? "";
    const home = detail.match(/home=([^,]*)/)?.[1] ?? "?";
    const accepted = /connected\)/.test(home) && !/not connected/.test(home);
    console.log(`no token: relay ${accepted ? "ACCEPTED (bad)" : "rejected (good)"}; home=${home}`);
    if (accepted) {
      throw new Error(`Relay unexpectedly accepted connection without access token (home=${home})`);
    }
  } finally {
    await arc(user, ["daemon", "stop"]);
  }
}

async function measure(label, extraEnv, mib) {
  const alice = makeUser(`a-${label}`, extraEnv);
  const bob = makeUser(`b-${label}`, extraEnv);
  try {
    await ok(alice, ["daemon", "start", "--force-relay"]);
    await ok(bob, ["daemon", "start", "--force-relay"]);
    const doctor = (await ok(alice, ["doctor"])).result;
    const relayCheck = findCheck(doctor, "relay")?.detail ?? "";
    const file = path.join(alice.work, "payload.bin");
    const fd = fs.openSync(file, "w");
    try {
      for (let i = 0; i < mib; i += 1) {
        fs.writeSync(fd, randomBytes(1 << 20));
      }
    } finally {
      fs.closeSync(fd);
    }
    const sent = await ok(alice, ["send", file, "--force-relay"]);
    const got = await ok(bob, [
      "get",
      sent.result.ticket,
      "--out",
      path.join(bob.work, "in"),
      "--force-relay",
    ]);
    const seconds = got.ms / 1000;
    const route =
      JSON.stringify(got.lines)
        .match(/"route":"([^"]+)"/g)
        ?.at(-1) ?? "route unknown";
    const rate = mib / seconds;
    console.log(
      `${label}: ${mib} MiB in ${seconds.toFixed(1)} s = ${rate.toFixed(2)} MiB/s (${(rate * 1024).toFixed(0)} KiB/s), ${route}`,
    );
    console.log(`  doctor relay: ${relayCheck}`);
    console.log(`  doctor direct_path: ${findCheck(doctor, "direct_path")?.detail ?? ""}`);
    return rate;
  } finally {
    await arc(alice, ["daemon", "stop"]);
    await arc(bob, ["daemon", "stop"]);
  }
}

let cleanedUp = false;
function cleanup() {
  if (cleanedUp) {
    return;
  }
  cleanedUp = true;
  for (const c of children) {
    c.kill("SIGTERM");
  }
  fs.rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}
process.on("exit", cleanup);

const port = values.port;
const cfg = path.join(root, "relay.toml");
const gen = spawnSync(
  "bash",
  [
    path.join(here, "gen-relay-config.sh"),
    "--local",
    port,
    "--concurrent",
    "0",
    "--generate-token",
    "--out",
    cfg,
  ],
  { encoding: "utf8" },
);
if (gen.status !== 0) {
  console.error(gen.stderr);
  cleanup();
  process.exit(1);
}
const token = gen.stderr.match(/: ([0-9a-f]{20,})/)?.[1];
const relay = spawn(path.resolve(values.relay), ["-c", cfg], { stdio: "inherit" });
children.push(relay);
await new Promise((r) => setTimeout(r, 1500));

try {
  await measure(
    "own relay (local, token)",
    {
      ARC_RELAY_URL: `http://127.0.0.1:${port}`,
      ARC_RELAY_TOKEN: token,
      ARC_PUBLIC_RELAYS: "off",
    },
    Number(values.mib),
  );
  await rejectsMissingToken(port);
  const publicMib = Number(values["public-mib"]);
  if (publicMib > 0) {
    await measure("public n0 relays", {}, publicMib);
  }
} finally {
  cleanup();
}
