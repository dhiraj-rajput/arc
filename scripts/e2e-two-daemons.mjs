#!/usr/bin/env node
// End-to-end check: two isolated `arcd` daemons (alice and bob) driven only through the `arc` CLI.
//
// Usage: ARC_DAEMON_BIN=/path/to/arcd node scripts/e2e-two-daemons.mjs [--big-mib 1024] [--interrupt-mib 512]
// Requires `bun run build` first. Exits 1 if any check fails.

import { spawn } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

const { values: opts } = parseArgs({
  options: {
    "big-mib": { type: "string", default: "256" },
    "interrupt-mib": { type: "string", default: "512" },
    mode: { type: "string", default: "lan-only" },
  },
});
const modeArgs = opts.mode === "hybrid" ? [] : ["--lan-only"];
const cli = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../packages/arc-share/dist/cli.js",
);
if (!process.env.ARC_DAEMON_BIN) {
  console.error("ARC_DAEMON_BIN must point at a built arcd binary.");
  process.exit(2);
}

// Short root: Unix socket paths are limited to about 100 bytes.
const root = fs.mkdtempSync(path.join(os.tmpdir(), "arce2e-"));

function makeUser(name) {
  const home = path.join(root, name);
  const work = path.join(home, "work");
  fs.mkdirSync(work, { recursive: true });
  const ipc =
    process.platform === "win32"
      ? `\\\\.\\pipe\\arc-e2e-${path.basename(root)}-${name}`
      : path.join(home, "ipc", "arcd.sock");
  const env = {
    ...process.env,
    ARC_IPC_PATH: ipc,
    ARC_DATA_DIR: path.join(home, "data"),
    ARC_DISPLAY_NAME: name,
    ARC_NO_UPDATE_CHECK: "1",
    ARC_INSECURE_DEV_KEY: "1",
  };
  return { name, home, work, env };
}

const alice = makeUser("alice");
const bob = makeUser("bob");

function arc(user, args, { cwd = user.work, timeoutMs = 120_000, input } = {}) {
  return new Promise((resolve) => {
    const child = spawn(process.execPath, [cli, ...args, "--json"], { cwd, env: user.env });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (d) => {
      stdout += d;
    });
    child.stderr.on("data", (d) => {
      stderr += d;
    });
    child.stdin.end(input ?? "");
    const timer = setTimeout(() => child.kill("SIGKILL"), timeoutMs);
    child.on("close", (code) => {
      clearTimeout(timer);
      const lines = stdout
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
      resolve({ code, result, lines, stdout, stderr });
    });
  });
}

async function ok(user, args, options) {
  const res = await arc(user, args, options);
  if (res.code !== 0) {
    throw new Error(
      `arc ${args.join(" ")} exited ${res.code}: ${res.result.message ?? res.stderr.trim()}`,
    );
  }
  return res.result;
}

function assert(condition, message) {
  if (!condition) {
    throw new Error(message);
  }
}

function sha(file) {
  // Read in pieces: test files can be larger than a Node buffer.
  const hash = createHash("sha256");
  const chunk = Buffer.alloc(1 << 22);
  const fd = fs.openSync(file, "r");
  for (let n = fs.readSync(fd, chunk); n > 0; n = fs.readSync(fd, chunk)) {
    hash.update(chunk.subarray(0, n));
  }
  fs.closeSync(fd);
  return hash.digest("hex");
}

function write(file, bytes) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, bytes);
  return file;
}

function writeRandom(file, mib) {
  const fd = fs.openSync(file, "w");
  for (let i = 0; i < mib; i += 1) {
    fs.writeSync(fd, randomBytes(1 << 20));
  }
  fs.closeSync(fd);
  return file;
}

function sameFile(expected, actual) {
  assert(fs.existsSync(actual), `missing received file ${path.relative(root, actual)}`);
  assert(sha(expected) === sha(actual), `content differs: ${path.relative(root, actual)}`);
}

const checks = [];
const check = (name, fn) => checks.push({ name, fn });

check(`daemons start in ${opts.mode} mode`, async () => {
  await ok(alice, ["daemon", "start", ...modeArgs]);
  await ok(bob, ["daemon", "start", ...modeArgs]);
  if (opts.mode === "hybrid") {
    // Allow initial iroh home-relay + pkarr DNS address publication before the first ticket fetch.
    await new Promise((resolve) => setTimeout(resolve, 4_000));
  }
});

check("doctor reports no failures", async () => {
  const res = await ok(alice, ["doctor"]);
  assert(res.ok, "doctor not ok");
});

check("send and get one file using relative paths", async () => {
  const src = write(path.join(alice.work, "one.bin"), randomBytes(1 << 20));
  // Run from a folder other than the one the daemons were started in.
  const cwd = path.join(alice.work, "elsewhere");
  fs.mkdirSync(cwd, { recursive: true });
  const sent = await ok(alice, ["send", "../one.bin", ...modeArgs], { cwd });
  await ok(bob, ["get", sent.ticket, "--out", "inbox-one"]);
  sameFile(src, path.join(bob.work, "inbox-one", "one.bin"));
});

check("folder keeps its name and layout", async () => {
  const a = write(path.join(alice.work, "photos", "a.txt"), "alpha");
  const b = write(path.join(alice.work, "photos", "sub", "b.bin"), randomBytes(4096));
  const sent = await ok(alice, ["send", path.join(alice.work, "photos"), ...modeArgs]);
  const out = path.join(bob.work, "inbox-folder");
  await ok(bob, ["get", sent.ticket, "--out", out]);
  sameFile(a, path.join(out, "photos", "a.txt"));
  sameFile(b, path.join(out, "photos", "sub", "b.bin"));
  const staging = fs.readdirSync(out, { recursive: true }).filter((p) => p.endsWith(".arc-tmp"));
  assert(staging.length === 0, `staging folders left behind: ${staging.join(", ")}`);
});

check("several paths in one send", async () => {
  const a = write(path.join(alice.work, "m1.txt"), "first");
  const b = write(path.join(alice.work, "m2.txt"), "second");
  const sent = await ok(alice, ["send", a, b, ...modeArgs]);
  const out = path.join(bob.work, "inbox-multi");
  await ok(bob, ["get", sent.ticket, "--out", out]);
  sameFile(a, path.join(out, "m1.txt"));
  sameFile(b, path.join(out, "m2.txt"));
});

check("large file transfers and verifies", async () => {
  const mib = Number(opts["big-mib"]);
  const src = writeRandom(path.join(alice.work, "big.bin"), mib);
  const sent = await ok(alice, ["send", src, ...modeArgs], { timeoutMs: 600_000 });
  const out = path.join(bob.work, "inbox-big");
  await ok(bob, ["get", sent.ticket, "--out", out], { timeoutMs: 600_000 });
  const received = path.join(out, "big.bin");
  assert(fs.statSync(received).size === mib * (1 << 20), "size differs");
  await ok(bob, ["verify", received], { timeoutMs: 600_000 });
});

check("name collision keeps both files and verifies the new one", async () => {
  const out = path.join(bob.work, "inbox-collide");
  write(path.join(out, "clash.txt"), "already here");
  write(path.join(alice.work, "clash.txt"), "incoming");
  const sent = await ok(alice, ["send", "clash.txt", ...modeArgs]);
  await ok(bob, ["get", sent.ticket, "--out", out]);
  assert(fs.readFileSync(path.join(out, "clash.txt"), "utf8") === "already here", "overwritten");
  const published = path.join(out, "clash (1).txt");
  assert(fs.existsSync(published), "renamed copy missing");
  await ok(bob, ["verify", published]);
});

check("verify detects tampering with exit code 5", async () => {
  const file = path.join(bob.work, "inbox-one", "one.bin");
  fs.appendFileSync(file, "x");
  const res = await arc(bob, ["verify", file]);
  assert(res.code === 5, `expected exit 5, got ${res.code}`);
});

check("verify works on a received folder", async () => {
  await ok(bob, ["verify", path.join(bob.work, "inbox-folder", "photos", "sub", "b.bin")]);
});

check("history records direction and file count", async () => {
  const res = await ok(bob, ["history", "--limit", "50"]);
  const entries = res.entries ?? res.transfers ?? res.records ?? [];
  assert(entries.length > 0, "empty history");
  assert(
    entries.every((e) => e.direction === "get" || e.direction === "recv"),
    `directions: ${[...new Set(entries.map((e) => e.direction))].join(",")}`,
  );
  assert(
    entries.some((e) => e.files === 2),
    "no record with 2 files",
  );
});

let bobContact;

check("pairing over the network", async () => {
  const started = await ok(alice, ["pair"]);
  const me = await ok(alice, ["whoami"]);
  const addr = me.listenAddrs?.find((a) => a.startsWith("127.")) ?? me.listenAddrs?.[0];
  const args = ["pair", started.code, "--peer", started.endpointId, "--yes"];
  if (addr) {
    args.push("--peer-addr", addr);
  }
  const joined = await ok(bob, args);
  const status = await ok(alice, ["pair", "status"]);
  assert(status.status === "awaiting_sas", `host status ${status.status}`);
  assert(status.sasWords.join(" ") === joined.sasWords.join(" "), "security words differ");
  assert((await ok(alice, ["contacts", "ls"])).contacts.length === 0, "saved before confirming");
  await ok(alice, ["pair", "confirm", status.sessionId]);
  const contacts = await ok(alice, ["contacts", "ls"]);
  bobContact = contacts.contacts?.[0]?.handle;
  assert(bobContact, "alice has no contact for bob");
});

check("offer to a contact is accepted and received", async () => {
  assert(bobContact, "skipped: pairing failed");
  const src = write(path.join(alice.work, "offer.txt"), "offered");
  await ok(alice, ["send", "offer.txt", "--to", bobContact]);
  const offers = await ok(bob, ["offers", "ls"]);
  assert(offers.offers.length === 1, `expected 1 offer, got ${offers.offers.length}`);
  const out = path.join(bob.work, "inbox-offer");
  await ok(bob, ["offers", "accept", offers.offers[0].offerId, "--out", out]);
  sameFile(src, path.join(out, "offer.txt"));
});

check("the same file can be offered again", async () => {
  assert(bobContact, "skipped: pairing failed");
  await ok(alice, ["send", "offer.txt", "--to", bobContact]);
  const offers = await ok(bob, ["offers", "ls"]);
  assert(offers.offers.length === 1, `expected 1 offer, got ${offers.offers.length}`);
});

check("pending offers survive a daemon restart", async () => {
  assert(bobContact, "skipped: pairing failed");
  const before = (await ok(bob, ["offers", "ls"])).offers.length;
  assert(before > 0, "no pending offer to test with");
  await ok(bob, ["daemon", "stop"]);
  await ok(bob, ["daemon", "start", ...modeArgs]);
  const after = (await ok(bob, ["offers", "ls"])).offers.length;
  assert(after === before, `before=${before} after=${after}`);
});

check("sender history records the accepted offer", async () => {
  const res = await ok(alice, ["history", "--limit", "50"]);
  assert(
    res.entries.some((e) => e.direction === "send" && e.status === "completed"),
    "no completed send record",
  );
});

check("cancelling a pending offer removes it", async () => {
  const [pending] = (await ok(bob, ["offers", "ls"])).offers;
  assert(pending, "no pending offer to cancel");
  await ok(bob, ["cancel", pending.offerId]);
  assert((await ok(bob, ["offers", "ls"])).offers.length === 0, "offer still pending");
});

check("an offer to an offline contact is delivered later", async () => {
  assert(bobContact, "skipped: pairing failed");
  await ok(bob, ["daemon", "stop"]);
  const src = write(path.join(alice.work, "later.txt"), "sent while you were away");
  const sent = await ok(alice, ["send", "later.txt", "--to", bobContact], { timeoutMs: 60_000 });
  assert(sent.state === "deferred", `state ${sent.state}`);
  // The retry has to survive a restart of the sender too.
  await ok(alice, ["daemon", "stop"]);
  await ok(bob, ["daemon", "start", ...modeArgs]);
  await ok(alice, ["daemon", "start", ...modeArgs]);
  let offer;
  for (let i = 0; i < 90 && !offer; i += 1) {
    await new Promise((resolve) => setTimeout(resolve, 1_000));
    offer = (await ok(bob, ["offers", "ls"])).offers.find((o) => o.offerId === sent.transferId);
  }
  assert(offer, "offer never arrived");
  const out = path.join(bob.work, "inbox-later");
  await ok(bob, ["offers", "accept", offer.offerId, "--out", out]);
  sameFile(src, path.join(out, "later.txt"));
});

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Shares a fresh file of `--interrupt-mib` and returns what is needed to interrupt its download. */
async function startInterruptibleGet(name) {
  const src = writeRandom(path.join(alice.work, `${name}.bin`), Number(opts["interrupt-mib"]));
  const sent = await ok(alice, ["send", src, ...modeArgs], { timeoutMs: 600_000 });
  const out = path.join(bob.work, `inbox-${name}`);
  const getArgs = ["get", sent.ticket, "--out", out];
  // A ticket download is tracked under the first 16 bytes of its root hash.
  const transferId = sent.ticket.slice("arc1_".length + 64, "arc1_".length + 96);
  const download = arc(bob, getArgs, { timeoutMs: 600_000 });
  return { src, getArgs, transferId, download, received: path.join(out, `${name}.bin`) };
}

/** Repeats a control command until the download it targets is running. */
async function onceRunning(args) {
  let last;
  for (let i = 0; i < 200; i += 1) {
    last = await arc(bob, args);
    if (last.code === 0) {
      return last.result;
    }
    await sleep(50);
  }
  throw new Error(`arc ${args.join(" ")} never succeeded: ${last.result.message}`);
}

const stillRunning = async (promise, ms) =>
  (await Promise.race([promise.then(() => false), sleep(ms).then(() => true)])) === true;

check("a running download pauses and resumes", async () => {
  const run = await startInterruptibleGet("paused");
  const paused = await onceRunning(["pause", run.transferId]);
  assert(paused.state === "paused", `state ${paused.state}`);
  assert(await stillRunning(run.download, 5_000), "download finished although paused");
  assert(!fs.existsSync(run.received), "file published while paused");
  await ok(bob, ["resume", run.transferId]);
  const done = await run.download;
  assert(done.code === 0, `get exited ${done.code}: ${done.result.message}`);
  sameFile(run.src, run.received);
});

check("a running download can be cancelled", async () => {
  const run = await startInterruptibleGet("cancelled");
  await onceRunning(["cancel", run.transferId]);
  const done = await run.download;
  assert(done.code === 6, `expected exit 6, got ${done.code}: ${done.result.message}`);
  assert(!fs.existsSync(run.received), "cancelled download was published");
});

check("a download survives kill -9 of the receiving daemon", async () => {
  const run = await startInterruptibleGet("killed");
  const { pid } = await ok(bob, ["daemon", "status"]);
  await onceRunning(["pause", run.transferId]);
  process.kill(pid, "SIGKILL");
  const interrupted = await run.download;
  assert(interrupted.code !== 0, "get succeeded although the daemon was killed");
  assert(!fs.existsSync(run.received), "partial file published");
  await ok(bob, ["daemon", "start", ...modeArgs]);
  await ok(bob, run.getArgs, { timeoutMs: 600_000 });
  sameFile(run.src, run.received);
});

check("a killed daemon restarts its download by itself", async () => {
  const run = await startInterruptibleGet("restarted");
  // Pausing proves the download is running; resuming puts it back as a running one.
  await onceRunning(["pause", run.transferId]);
  await onceRunning(["resume", run.transferId]);
  const { pid } = await ok(bob, ["daemon", "status"]);
  process.kill(pid, "SIGKILL");
  await run.download;
  await ok(bob, ["daemon", "start", ...modeArgs]);
  for (let i = 0; i < 600 && !fs.existsSync(run.received); i += 1) {
    await sleep(1_000);
  }
  assert(fs.existsSync(run.received), "download did not restart after the daemon came back");
  await sleep(500);
  sameFile(run.src, run.received);
});

const isAlive = (pid) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};

check("daemons stop and leave nothing behind", async () => {
  for (const user of [alice, bob]) {
    const { pid } = await ok(user, ["daemon", "status"]);
    await ok(user, ["daemon", "stop"]);
    for (let i = 0; i < 50 && isAlive(pid); i += 1) {
      await sleep(100);
    }
    assert(!isAlive(pid), `${user.name}: arcd ${pid} still running`);
    if (process.platform !== "win32") {
      assert(!fs.existsSync(user.env.ARC_IPC_PATH), `${user.name}: socket left behind`);
    }
  }
});

let failed = 0;
for (const { name, fn } of checks) {
  const start = Date.now();
  try {
    await fn();
    console.log(`PASS ${name} (${Date.now() - start} ms)`);
  } catch (err) {
    failed += 1;
    console.log(`FAIL ${name}: ${err.message}`);
  }
}
for (const user of [alice, bob]) {
  await arc(user, ["daemon", "stop"], { timeoutMs: 15_000 });
}
console.log(`\n${checks.length - failed}/${checks.length} checks passed (scratch: ${root})`);
if (failed === 0) {
  fs.rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}
process.exit(failed === 0 ? 0 : 1);
