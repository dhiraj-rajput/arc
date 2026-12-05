import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import * as GeneratedIpc from "../src/generated/ipc.js";
import { IpcClient, IpcError, MAX_IPC_LINE_BYTES, resolveIpcEndpoint } from "../src/ipc-client.js";
import type {
  DoctorResult,
  GetParams,
  GetResult,
  Handshake,
  HandshakeParams,
  HistoryEntry,
  HistoryParams,
  HistoryResult,
  JsonRpcNotification,
  RecvParams,
  RecvResult,
  SendParams,
  SendResult,
  StatusResult,
  TransferControlParams,
  TransferControlResult,
  TransferProgressEvent,
  VerifyParams,
  VerifyResult,
} from "../src/ipc-types.js";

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

  it("matches ts-rs generated IPC schema types and protocol version", () => {
    const _hsParams: GeneratedIpc.HandshakeParams = {
      clientVersion: "0.1.0",
      protocolVersion: GeneratedIpc.IPC_PROTOCOL_VERSION,
    } satisfies HandshakeParams;
    const _hs: GeneratedIpc.Handshake = {
      daemonVersion: "0.1.0",
      protocolVersion: 1,
      capabilities: ["send"],
    } satisfies Handshake;
    const _sendParams: GeneratedIpc.SendParams = { paths: ["/tmp/a"] } satisfies SendParams;
    const _sendRes: GeneratedIpc.SendResult = {
      transferId: "1",
      state: "completed",
    } satisfies SendResult;
    const _getParams: GeneratedIpc.GetParams = { ticket: "arc1_00" } satisfies GetParams;
    const _getRes: GeneratedIpc.GetResult = {
      transferId: "1",
      outDir: "/tmp",
      filesReceived: 1,
      bytesReceived: 10,
    } satisfies GetResult;
    const _recvParams: GeneratedIpc.RecvParams = { auto: false } satisfies RecvParams;
    const _recvRes: GeneratedIpc.RecvResult = {
      active: false,
      transfersCompleted: 0,
    } satisfies RecvResult;
    const _docRes: GeneratedIpc.DoctorResult = { ok: true, checks: [] } satisfies DoctorResult;
    const _statusRes: GeneratedIpc.StatusResult = {
      running: true,
      version: "0.1.0",
      uptimeSecs: 1,
      activeTransfers: 0,
    } satisfies StatusResult;
    const _progressEv: GeneratedIpc.TransferProgressEvent = {
      transferId: "tx-1",
      state: "transferring",
      bytesTransferred: 50,
      totalBytes: 100,
      filesDone: 0,
      filesTotal: 1,
      route: "direct",
      rttMs: 12,
      throughputBytesPerSec: 1024,
      etaSecs: 1,
      stalled: false,
      chunksVerified: 2,
    } satisfies TransferProgressEvent;
    const _verifyParams: GeneratedIpc.VerifyParams = {
      path: "/tmp/file.bin",
    } satisfies VerifyParams;
    const _verifyRes: GeneratedIpc.VerifyResult = {
      path: "/tmp/file.bin",
      ok: true,
      expectedHash: "aa".repeat(32),
      actualHash: "aa".repeat(32),
      bytes: 128,
      message: "ok",
    } satisfies VerifyResult;
    const _historyParams: GeneratedIpc.HistoryParams = { limit: 10 } satisfies HistoryParams;
    const _historyEntry: GeneratedIpc.HistoryEntry = {
      transferId: "tx-1",
      direction: "get",
      peerOrTicket: "peer-1",
      rootHash: "bb".repeat(32),
      files: 1,
      totalBytes: 128,
      destPath: "/tmp/file.bin",
      completedAtUnix: 100,
      status: "completed",
    } satisfies HistoryEntry;
    const _historyRes: GeneratedIpc.HistoryResult = {
      entries: [_historyEntry],
    } satisfies HistoryResult;
    const _ctrlParams: GeneratedIpc.TransferControlParams = {
      transferId: "tx-1",
    } satisfies TransferControlParams;
    const _ctrlRes: GeneratedIpc.TransferControlResult = {
      transferId: "tx-1",
      state: "paused",
    } satisfies TransferControlResult;

    expect(GeneratedIpc.IPC_PROTOCOL_VERSION).toBe(1);
    expect([
      _hsParams,
      _hs,
      _sendParams,
      _sendRes,
      _getParams,
      _getRes,
      _recvParams,
      _recvRes,
      _docRes,
      _statusRes,
      _progressEv,
      _verifyParams,
      _verifyRes,
      _historyParams,
      _historyEntry,
      _historyRes,
      _ctrlParams,
      _ctrlRes,
    ]).toHaveLength(18);
  });
});
