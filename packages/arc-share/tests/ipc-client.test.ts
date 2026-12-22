import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { IpcClient, IpcError, MAX_IPC_LINE_BYTES, resolveIpcEndpoint } from "../src/ipc-client.js";
import type { JsonRpcNotification } from "../src/ipc-types.js";

let pipeCounter = 0;
const cleanups: Array<() => Promise<void>> = [];

function nextTestEndpoint(): string {
  pipeCounter += 1;
  if (process.platform === "win32") {
    return `\\\\.\\pipe\\arc-test-${process.pid}-${Date.now()}-${pipeCounter}`;
  }
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "arc-ipc-"));
  const sockPath = path.join(dir, "arcd.sock");
  cleanups.push(async () => {
    fs.rmSync(dir, { recursive: true, force: true });
  });
  return sockPath;
}

async function startMockServer(
  endpoint: string,
  onConnection: (socket: net.Socket) => void,
): Promise<net.Server> {
  const server = net.createServer(onConnection);
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(endpoint, () => {
      server.removeListener("error", reject);
      resolve();
    });
  });
  cleanups.push(
    () =>
      new Promise<void>((resolve) => {
        server.close(() => resolve());
      }),
  );
  return server;
}

afterEach(async () => {
  while (cleanups.length > 0) {
    const fn = cleanups.pop();
    if (fn) {
      await fn();
    }
  }
});

describe("IPC endpoint resolution", () => {
  it("resolves Unix XDG_RUNTIME_DIR, TMPDIR fallback, Windows named pipe, and ARC_IPC_PATH", () => {
    expect(resolveIpcEndpoint({ ARC_IPC_PATH: "/custom/arc.sock" }, "linux")).toBe(
      "/custom/arc.sock",
    );
    expect(resolveIpcEndpoint({ XDG_RUNTIME_DIR: "/run/user/1000" }, "linux")).toBe(
      path.join("/run/user/1000", "arc", "arcd.sock"),
    );
    expect(resolveIpcEndpoint({ TMPDIR: "/tmp" }, "darwin")).toMatch(/arc-\d+[/\\]arcd\.sock$/);
    expect(resolveIpcEndpoint({ USERNAME: "Alice Dev" }, "win32")).toBe(
      "\\\\.\\pipe\\arc-arcd-Alice_Dev",
    );
  });
});

describe("I01, I03, I04, I05: IpcClient over node:net", () => {
  it("completes handshake, RPC calls, and sequenced notifications", async () => {
    const endpoint = nextTestEndpoint();
    await startMockServer(endpoint, (socket) => {
      let buf = "";
      socket.on("data", (chunk) => {
        buf += chunk.toString("utf8");
        const lines = buf.split("\n");
        buf = lines.pop() ?? "";
        for (const line of lines) {
          if (!line.trim()) {
            continue;
          }
          const req = JSON.parse(line) as { id: number; method: string };
          if (req.method === "handshake") {
            socket.write(
              `${JSON.stringify({
                jsonrpc: "2.0",
                id: req.id,
                result: { daemonVersion: "0.1.0", protocolVersion: 1, capabilities: ["send"] },
              })}\n`,
            );
          } else if (req.method === "ping") {
            socket.write(
              `${JSON.stringify({
                jsonrpc: "2.0",
                method: "transfer.progress",
                seq: 7,
                params: { transferId: "tx-1", state: "completed" },
              })}\n`,
            );
            socket.write(
              `${JSON.stringify({
                jsonrpc: "2.0",
                id: req.id,
                result: { pong: true },
              })}\n`,
            );
          }
        }
      });
    });

    const events: JsonRpcNotification[] = [];
    const client = await IpcClient.connect({
      endpoint,
      onNotification: (n) => events.push(n),
    });

    const hs = await client.handshake("0.1.0");
    expect(hs.daemonVersion).toBe("0.1.0");
    const res = await client.call<{ pong: boolean }>("ping");
    expect(res.pong).toBe(true);
    expect(events).toHaveLength(1);
    expect(events[0]?.seq).toBe(7);

    client.close();
  });

  it("rejects mismatched daemon version or protocolVersion with VERSION_MISMATCH (I03)", async () => {
    const endpoint = nextTestEndpoint();
    await startMockServer(endpoint, (socket) => {
      socket.on("data", (chunk) => {
        const req = JSON.parse(chunk.toString("utf8").trim()) as { id: number };
        socket.write(
          `${JSON.stringify({
            jsonrpc: "2.0",
            id: req.id,
            result: { daemonVersion: "0.2.0", protocolVersion: 1, capabilities: [] },
          })}\n`,
        );
      });
    });

    const client = await IpcClient.connect({ endpoint });
    let caught: unknown;
    try {
      await client.handshake("0.1.0");
    } catch (err) {
      caught = err;
    }

    expect(caught).toBeInstanceOf(IpcError);
    const ipcErr = caught as IpcError;
    expect(ipcErr.code).toBe("VERSION_MISMATCH");
    expect(ipcErr.details.offerRestart).toBe(true);
    expect(ipcErr.details.daemonVersion).toBe("0.2.0");
    client.close();
  });

  it("rejects oversized IPC lines exceeding 1_048_576 bytes before unbounded allocation (I05)", async () => {
    expect(MAX_IPC_LINE_BYTES).toBe(1_048_576);

    const endpoint = nextTestEndpoint();
    await startMockServer(endpoint, (socket) => {
      socket.once("data", () => {
        const hugePayload = "a".repeat(MAX_IPC_LINE_BYTES + 64);
        socket.write(`${hugePayload}\n`);
      });
    });

    const protocolErrors: IpcError[] = [];
    const client = await IpcClient.connect({
      endpoint,
      onProtocolError: (err) => protocolErrors.push(err),
    });

    let caught: unknown;
    try {
      await client.call("status");
    } catch (err) {
      caught = err;
    }

    expect(caught).toBeInstanceOf(IpcError);
    expect((caught as IpcError).code).toBe("LINE_TOO_LARGE");
    expect(protocolErrors.some((e) => e.code === "LINE_TOO_LARGE")).toBe(true);
    client.close();
  });

  it("handles malformed JSON from daemon cleanly (I04)", async () => {
    const endpoint = nextTestEndpoint();
    await startMockServer(endpoint, (socket) => {
      socket.once("data", () => {
        socket.write("{not-valid-json\n");
      });
    });

    const client = await IpcClient.connect({ endpoint });
    let caught: unknown;
    try {
      await client.call("status");
    } catch (err) {
      caught = err;
    }

    expect(caught).toBeInstanceOf(IpcError);
    expect((caught as IpcError).code).toBe("MALFORMED_JSON");
    client.close();
  });

  it("auto-spawns daemon when endpoint is absent and completes handshake (I01)", async () => {
    const endpoint = nextTestEndpoint();
    let spawnedBin = "";

    const client = await IpcClient.connectOrSpawn({
      endpoint,
      daemonBin: "/fake/arcd",
      spawnTimeoutMs: 2_000,
      spawnDaemon: (binPath) => {
        spawnedBin = binPath;
        void startMockServer(endpoint, (socket) => {
          socket.once("data", (chunk) => {
            const req = JSON.parse(chunk.toString("utf8").trim()) as { id: number };
            socket.write(
              `${JSON.stringify({
                jsonrpc: "2.0",
                id: req.id,
                result: { daemonVersion: "0.1.0", protocolVersion: 1, capabilities: ["send"] },
              })}\n`,
            );
          });
        });
      },
    });

    expect(spawnedBin).toBe("/fake/arcd");
    const hs = await client.handshake("0.1.0");
    expect(hs.daemonVersion).toBe("0.1.0");
    client.close();
  });
});

describe("starting the daemon while another one is still starting", () => {
  it("waits for the first daemon when the second loses the instance lock", async () => {
    const endpoint = nextTestEndpoint();
    const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), "arc-ipc-data-"));
    cleanups.push(async () => {
      fs.rmSync(dataDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
    });
    const late = setTimeout(() => {
      void startMockServer(endpoint, () => {});
    }, 1_500);
    cleanups.push(async () => clearTimeout(late));

    const client = await IpcClient.connectOrSpawn({
      endpoint,
      env: { ...process.env, ARC_DATA_DIR: dataDir },
      daemonBin: process.execPath,
      daemonArgs: ["-e", "console.error('daemon already running at x'); process.exit(1)"],
      spawnTimeoutMs: 10_000,
    });
    client.close();
  });
});
