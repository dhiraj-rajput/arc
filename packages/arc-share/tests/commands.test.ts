import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { EXIT_CODES, type IpcConnectionLike, runCli } from "../src/cli.js";
import type { Handshake, JsonRpcNotification } from "../src/ipc-types.js";
import { daemonLogPath } from "../src/spawn-daemon.js";

function capture() {
  let text = "";
  return {
    stream: {
      write: (chunk: string) => {
        text += chunk;
        return true;
      },
    },
    text: () => text,
  };
}

function daemon(replies: Record<string, unknown>) {
  const calls: Array<{ method: string; params: unknown }> = [];
  const conn: IpcConnectionLike = {
    handshake: async (): Promise<Handshake> => ({
      daemonVersion: "0.1.0",
      protocolVersion: 1,
      capabilities: [],
    }),
    call: async <T>(method: string, params?: unknown) => {
      calls.push({ method, params });
      return (replies[method] ?? {}) as T;
    },
    onNotification: (_listener: (n: JsonRpcNotification) => void) => () => undefined,
    close: () => undefined,
  };
  return { conn, calls };
}

async function arc(args: string[], replies: Record<string, unknown> = {}, env = {}) {
  const out = capture();
  const err = capture();
  const fake = daemon(replies);
  const code = await runCli(args, {
    stdout: out.stream,
    stderr: err.stream,
    isTTY: false,
    env,
    connectIpc: async () => fake.conn,
    probeIpc: async () => fake.conn,
  });
  return { code, out: out.text(), err: err.text(), calls: fake.calls };
}

describe("arc config", () => {
  it("lists the settings with their defaults", async () => {
    const result = await arc(["config"]);
    expect(result.code).toBe(EXIT_CODES.OK);
    expect(result.out).toContain("ui.show-hidden = false");
    expect(result.out).toContain("ui.ascii-games = false");
  });

  it("writes with the version it read", async () => {
    const result = await arc(["config", "set", "ui.show-hidden", "on"], {
      "config.get": { key: "ui.show-hidden", version: 2, value: "false" },
      "config.set": { key: "ui.show-hidden", version: 3 },
    });
    expect(result.code).toBe(EXIT_CODES.OK);
    expect(result.calls).toContainEqual({
      method: "config.set",
      params: { key: "ui.show-hidden", value: "true", expectedVersion: 2 },
    });
  });

  it("refuses unknown keys and non-boolean values before calling config.get and respects --json", async () => {
    expect((await arc(["config", "get", "nope"])).code).toBe(EXIT_CODES.USAGE);
    const bad = await arc(["config", "set", "ui.show-hidden", "maybe", "--json"], {
      "config.get": { key: "ui.show-hidden", version: 0 },
    });
    expect(bad.code).toBe(EXIT_CODES.USAGE);
    expect(bad.calls.some((c) => c.method === "config.get")).toBe(false);
    expect(bad.calls.some((c) => c.method === "config.set")).toBe(false);
    expect(JSON.parse(bad.out.trim())).toMatchObject({ type: "error", ok: false, exitCode: 2 });
  });
});

describe("arc history --search", () => {
  const entry = (name: string, id: string) => ({
    transferId: id,
    direction: "get",
    peerOrTicket: name,
    rootHash: "00",
    files: 1,
    totalBytes: 10,
    destPath: `/downloads/${name}`,
    completedAtUnix: 1,
    status: "completed",
  });

  it("keeps only matching entries", async () => {
    const result = await arc(["history", "--search", "PHOTO"], {
      history: { entries: [entry("photo.jpg", "a1"), entry("notes.txt", "b2")] },
    });
    expect(result.out).toContain("a1");
    expect(result.out).not.toContain("b2");
  });

  it("says so when nothing matches", async () => {
    const result = await arc(["history", "--search", "zzz"], {
      history: { entries: [entry("photo.jpg", "a1")] },
    });
    expect(result.out).toContain("No history matches");
  });
});

describe("arc completions", () => {
  it.each(["bash", "zsh", "fish", "powershell"])("prints a %s script", async (shell) => {
    const result = await arc(["completions", shell]);
    expect(result.code).toBe(EXIT_CODES.OK);
    expect(result.out).toContain("history");
    expect(result.out).toContain("daemon");
  });

  it("needs a known shell and rejects Object.prototype keys", async () => {
    expect((await arc(["completions", "tcsh"])).code).toBe(EXIT_CODES.USAGE);
    expect((await arc(["completions", "constructor"])).code).toBe(EXIT_CODES.USAGE);
    expect((await arc(["completions", "toString"])).code).toBe(EXIT_CODES.USAGE);
    expect((await arc(["completions", "__proto__"])).code).toBe(EXIT_CODES.USAGE);
  });

  it("includes arcsend alias and tui subcommand", async () => {
    for (const shell of ["bash", "zsh", "fish", "powershell"]) {
      const result = await arc(["completions", shell]);
      expect(result.out).toContain("arcsend");
      expect(result.out).toContain("tui");
    }
  });

  it("lists sanitized contact handles for the shell scripts", async () => {
    const result = await arc(["__complete", "contacts"], {
      "contacts.list": { contacts: [{ handle: "@maya-4F2A\x1b[31m" }] },
    });
    expect(result.out).toBe("@maya-4F2A\n");
  });
});

describe("arc daemon logs", () => {
  it("prints the last lines of the log the daemon wrote", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "arc-logs-"));
    const endpoint = path.join(dir, "sock");
    const env = { ARC_IPC_PATH: endpoint, ARC_DATA_DIR: dir };
    const file = daemonLogPath(endpoint, env);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, "one\ntwo\nthree\n");
    try {
      const result = await arc(["daemon", "logs", "-n", "2"], {}, env);
      expect(result.out).toBe("two\nthree\n");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("preserves newlines and emits NDJSON when following appended lines", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "arc-logs-follow-"));
    const endpoint = path.join(dir, "sock");
    const env = { ARC_IPC_PATH: endpoint, ARC_DATA_DIR: dir };
    const file = daemonLogPath(endpoint, env);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, "init\n");
    try {
      const out = capture();
      const err = capture();
      const pending = runCli(["daemon", "logs", "--follow"], {
        stdout: out.stream,
        stderr: err.stream,
        isTTY: false,
        env,
        registerSignals: true,
      });
      await new Promise((r) => setTimeout(r, 80));
      fs.appendFileSync(file, "line-a\x1b[31m\nline-b\n");
      await new Promise((r) => setTimeout(r, 600));
      process.emit("SIGINT");
      const code = await pending;
      expect(code).toBe(EXIT_CODES.OK);
      expect(out.text()).toBe("init\nline-a\nline-b\n");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("explains when there is no log", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "arc-none-"));
    const endpoint = path.join(dir, "sock");
    try {
      const result = await arc(
        ["daemon", "logs"],
        {},
        { ARC_IPC_PATH: endpoint, ARC_DATA_DIR: dir },
      );
      expect(result.code).toBe(EXIT_CODES.OK);
      expect(result.out).toContain("No log yet");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("arc games", () => {
  it("needs a terminal", async () => {
    expect((await arc(["games"])).code).toBe(EXIT_CODES.USAGE);
  });
});

describe("arc benchmark", () => {
  const sampleResult = {
    workload: "large",
    cc: "bbr",
    filesPerRun: 1,
    bytesPerRun: 32 * 1024 * 1024,
    medianTransferMbS: 420.5,
    p95TransferMbS: 440.0,
    medianE2eMbS: 310.2,
    p95E2eMbS: 325.0,
    runs: [
      {
        runIndex: 1,
        files: 1,
        bytes: 32 * 1024 * 1024,
        stageMs: 42,
        transferMs: 80,
        totalMs: 122,
        transferMbS: 420.5,
        e2eMbS: 310.2,
      },
    ],
  };

  it("calls benchmark.run with parsed flags and prints a summary", async () => {
    const result = await arc(
      ["benchmark", "--workload", "large", "--size-mb", "32", "--runs", "1", "--cc", "bbr"],
      { "benchmark.run": sampleResult },
    );
    expect(result.code).toBe(EXIT_CODES.OK);
    expect(result.calls).toContainEqual({
      method: "benchmark.run",
      params: { workload: "large", sizeMb: 32, runs: 1, cc: "bbr" },
    });
    expect(result.out).toContain("420.5 MB/s");
    expect(result.out).toContain("310.2 MB/s");
  });

  it("emits NDJSON with --json", async () => {
    const result = await arc(["benchmark", "--json"], { "benchmark.run": sampleResult });
    expect(result.code).toBe(EXIT_CODES.OK);
    const parsed = JSON.parse(result.out.trim());
    expect(parsed).toMatchObject({
      type: "benchmark",
      command: "benchmark",
      ok: true,
      workload: "large",
      medianTransferMbS: 420.5,
    });
  });

  it("rejects invalid flags with exit code 2", async () => {
    expect((await arc(["benchmark", "--workload", "huge"])).code).toBe(EXIT_CODES.USAGE);
    expect((await arc(["benchmark", "--size-mb", "999"])).code).toBe(EXIT_CODES.USAGE);
    expect((await arc(["benchmark", "--runs", "0"])).code).toBe(EXIT_CODES.USAGE);
    expect((await arc(["benchmark", "--cc", "reno"])).code).toBe(EXIT_CODES.USAGE);
  });
});

describe("Phase 8 advanced sharing CLI", () => {
  it("parses bandwidth rate settings in arc config", async () => {
    const res = await arc(["config", "set", "transfer.max-upload-bps", "10M"], {
      "config.get": { key: "transfer.max-upload-bps", version: 0 },
      "config.set": { key: "transfer.max-upload-bps", version: 1 },
    });
    expect(res.code).toBe(EXIT_CODES.OK);
    expect(res.calls).toContainEqual({
      method: "config.set",
      params: {
        key: "transfer.max-upload-bps",
        value: String(10 * 1024 * 1024),
        expectedVersion: 0,
      },
    });
    const bad = await arc(["config", "set", "transfer.max-download-bps", "fast"]);
    expect(bad.code).toBe(EXIT_CODES.USAGE);
  });

  it("lists and responds to pending transfer approvals", async () => {
    const listed = await arc(["approvals", "ls"], {
      "approvals.list": {
        approvals: [
          {
            transferId: "aabbccdd11223344",
            rootHash: "aabbccdd11223344".repeat(4),
            waitingPeers: ["peer1"],
          },
        ],
      },
    });
    expect(listed.code).toBe(EXIT_CODES.OK);
    expect(listed.out).toContain("aabbccdd11223344");
    expect(listed.out).toContain("1 peer(s) waiting");

    const allowed = await arc(["approvals", "allow", "aabbccdd11223344"], {
      "approvals.respond": { transferId: "aabbccdd11223344", allowed: true },
    });
    expect(allowed.code).toBe(EXIT_CODES.OK);
    expect(allowed.calls).toContainEqual({
      method: "approvals.respond",
      params: { transferId: "aabbccdd11223344", allow: true },
    });
  });

  it("shares clipboard text via --clipboard and sends --limit-rate", async () => {
    const out = capture();
    const err = capture();
    const fake = daemon({
      send: { transferId: "clip01", ticket: "arc1_clip", state: "queued" },
    });
    const code = await runCli(["send", "--clipboard", "--limit-rate", "2M"], {
      stdout: out.stream,
      stderr: err.stream,
      isTTY: false,
      connectIpc: async () => fake.conn,
      probeIpc: async () => fake.conn,
      readClipboard: () => "hello from clipboard",
    });
    expect(code).toBe(EXIT_CODES.OK);
    const sendCall = fake.calls.find((c) => c.method === "send");
    expect(sendCall?.params).toMatchObject({ limitRateBps: 2 * 1024 * 1024 });
    const sentPaths = (sendCall?.params as { paths?: string[] } | undefined)?.paths ?? [];
    expect(sentPaths[0]).toContain("clipboard.txt");
    expect(fs.readFileSync(sentPaths[0] ?? "", "utf8")).toBe("hello from clipboard");
    fs.rmSync(path.dirname(sentPaths[0] ?? ""), { recursive: true, force: true });
  });

  it("surfaces local dedup telemetry on arc get", async () => {
    const res = await arc(["get", "arc1_deadbeef"], {
      get: {
        transferId: "t1",
        outDir: "/tmp/out",
        filesReceived: 1,
        bytesReceived: 4096,
        dedupBytes: 4096,
      },
    });
    expect(res.code).toBe(EXIT_CODES.OK);
    expect(res.out).toContain("reused 4096 bytes locally via dedup");
  });

  it("validates arc watch target directory", async () => {
    expect((await arc(["watch"])).code).toBe(EXIT_CODES.USAGE);
    expect((await arc(["watch", "/nonexistent-arc-watch-dir-xyz"])).code).toBe(EXIT_CODES.USAGE);
  });
});
