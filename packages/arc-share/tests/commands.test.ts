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

  it("refuses unknown keys and non-boolean values", async () => {
    expect((await arc(["config", "get", "nope"])).code).toBe(EXIT_CODES.USAGE);
    const bad = await arc(["config", "set", "ui.show-hidden", "maybe"], {
      "config.get": { key: "ui.show-hidden", version: 0 },
    });
    expect(bad.code).toBe(EXIT_CODES.USAGE);
    expect(bad.calls.some((c) => c.method === "config.set")).toBe(false);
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

  it("needs a known shell", async () => {
    expect((await arc(["completions", "tcsh"])).code).toBe(EXIT_CODES.USAGE);
  });

  it("lists contact handles for the shell scripts", async () => {
    const result = await arc(["__complete", "contacts"], {
      "contacts.list": { contacts: [{ handle: "@maya-4F2A" }] },
    });
    expect(result.out).toBe("@maya-4F2A\n");
  });
});

describe("arc daemon logs", () => {
  it("prints the last lines of the log the daemon wrote", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "arc-logs-"));
    const endpoint = path.join(dir, "sock");
    const file = daemonLogPath(endpoint);
    fs.writeFileSync(file, "one\ntwo\nthree\n");
    try {
      const result = await arc(["daemon", "logs", "-n", "2"], {}, { ARC_IPC_PATH: endpoint });
      expect(result.out).toBe("two\nthree\n");
    } finally {
      fs.rmSync(file, { force: true });
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("explains when there is no log", async () => {
    const endpoint = path.join(os.tmpdir(), `arc-none-${Date.now()}`, "sock");
    const result = await arc(["daemon", "logs"], {}, { ARC_IPC_PATH: endpoint });
    expect(result.code).toBe(EXIT_CODES.OK);
    expect(result.out).toContain("No log yet");
  });
});

describe("arc games", () => {
  it("needs a terminal", async () => {
    expect((await arc(["games"])).code).toBe(EXIT_CODES.USAGE);
  });
});
