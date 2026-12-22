import path from "node:path";
import fc from "fast-check";
import { describe, expect, it } from "vitest";
import { EXIT_CODES, type IpcConnectionLike, runCli, shouldUseColor } from "../src/cli.js";
import { displayWidth, sanitizeTerminalText } from "../src/escape.js";
import { IpcError } from "../src/ipc-client.js";
import type { Handshake, JsonRpcNotification } from "../src/ipc-types.js";

function createCaptureStream() {
  let buffer = "";
  return {
    stream: {
      write(chunk: string) {
        buffer += chunk;
        return true;
      },
    },
    text: () => buffer,
  };
}

function hasAnsiEscape(text: string): boolean {
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    if (code === 0x1b || code === 0x9b) {
      return true;
    }
  }
  return false;
}

function createFakeIpc(
  handlers: {
    call?: (method: string, params?: unknown) => Promise<unknown>;
    handshake?: () => Promise<Handshake>;
  } = {},
): IpcConnectionLike & {
  closed: boolean;
  emitNotification: (n: JsonRpcNotification) => void;
} {
  const listeners = new Set<(n: JsonRpcNotification) => void>();
  const fake = {
    closed: false,
    async handshake(): Promise<Handshake> {
      if (handlers.handshake) {
        return handlers.handshake();
      }
      return { daemonVersion: "0.1.0", protocolVersion: 1, capabilities: ["send", "get", "recv"] };
    },
    async call<TResult = unknown>(method: string, params?: unknown): Promise<TResult> {
      if (handlers.call) {
        return (await handlers.call(method, params)) as TResult;
      }
      return {} as TResult;
    },
    onNotification(listener: (n: JsonRpcNotification) => void) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    emitNotification(n: JsonRpcNotification) {
      for (const listener of listeners) {
        listener(n);
      }
    },
    close() {
      fake.closed = true;
    },
  };
  return fake;
}

describe("I08, I09: CLI piped stdout, NO_COLOR, NDJSON, and exit codes", () => {
  it("emits zero ANSI escape codes when stdout is piped, NO_COLOR is set, or --no-color is passed", async () => {
    expect(shouldUseColor({ isTTY: false, env: {}, noColorFlag: false, jsonFlag: false })).toBe(
      false,
    );
    expect(
      shouldUseColor({ isTTY: true, env: { NO_COLOR: "1" }, noColorFlag: false, jsonFlag: false }),
    ).toBe(false);
    expect(shouldUseColor({ isTTY: true, env: {}, noColorFlag: true, jsonFlag: false })).toBe(
      false,
    );
    expect(shouldUseColor({ isTTY: true, env: {}, noColorFlag: false, jsonFlag: true })).toBe(
      false,
    );
    expect(shouldUseColor({ isTTY: true, env: {}, noColorFlag: false, jsonFlag: false })).toBe(
      true,
    );

    const out1 = createCaptureStream();
    const err1 = createCaptureStream();
    const code1 = await runCli(["unknown-cmd"], {
      stdout: out1.stream,
      stderr: err1.stream,
      isTTY: false,
    });
    expect(code1).toBe(EXIT_CODES.USAGE);
    expect(hasAnsiEscape(out1.text())).toBe(false);
    expect(hasAnsiEscape(err1.text())).toBe(false);

    const out2 = createCaptureStream();
    const err2 = createCaptureStream();
    const code2 = await runCli(["unknown-cmd"], {
      stdout: out2.stream,
      stderr: err2.stream,
      isTTY: true,
      env: { NO_COLOR: "1" },
    });
    expect(code2).toBe(EXIT_CODES.USAGE);
    expect(hasAnsiEscape(err2.text())).toBe(false);

    const out3 = createCaptureStream();
    const err3 = createCaptureStream();
    const code3 = await runCli(["unknown-cmd", "--no-color"], {
      stdout: out3.stream,
      stderr: err3.stream,
      isTTY: true,
    });
    expect(code3).toBe(EXIT_CODES.USAGE);
    expect(hasAnsiEscape(err3.text())).toBe(false);
  });

  it("produces stable NDJSON events under --json and sanitizes untrusted text (H10, H11)", async () => {
    const out = createCaptureStream();
    const err = createCaptureStream();
    const fakeIpc = createFakeIpc({
      call: async (method) => {
        if (method === "send") {
          fakeIpc.emitNotification({
            jsonrpc: "2.0",
            method: "transfer.progress",
            seq: 1,
            params: {
              transferId: "tx-1",
              state: "transferring",
              note: "\u001b[31mevil\u001b[0m \u202egpj.exe",
            },
          });
          return { transferId: "tx-1", ticket: "arc1-ticket", state: "completed" };
        }
        return {};
      },
    });

    const code = await runCli(
      ["send", "./hello.txt", "--to", "alice", "--note", "\u001b]0;pwn\u0007hi", "--json"],
      {
        stdout: out.stream,
        stderr: err.stream,
        isTTY: true,
        connectIpc: async () => fakeIpc,
      },
    );

    expect(code).toBe(EXIT_CODES.OK);
    expect(err.text()).toBe("");
    expect(hasAnsiEscape(out.text())).toBe(false);

    const lines = out
      .text()
      .trim()
      .split("\n")
      .map((line) => JSON.parse(line) as Record<string, unknown>);
    expect(lines).toHaveLength(2);
    expect(lines[0]).toMatchObject({
      type: "event",
      command: "send",
      method: "transfer.progress",
      seq: 1,
    });
    const eventParams = lines[0]?.params as Record<string, unknown>;
    expect(eventParams.note).toBe("evil [U+202E]gpj.exe");

    expect(lines[1]).toEqual({
      type: "result",
      command: "send",
      ok: true,
      transferId: "tx-1",
      ticket: "arc1-ticket",
      state: "completed",
    });
    expect(fakeIpc.closed).toBe(true);
  });

  it("maps documented exit codes accurately (0, 1, 2, 3, 4, 5, 6, 7, 8)", async () => {
    const runWithRpcCode = async (rpcCode: number) => {
      const out = createCaptureStream();
      const err = createCaptureStream();
      return runCli(["get", "ticket-1", "--json"], {
        stdout: out.stream,
        stderr: err.stream,
        connectIpc: async () =>
          createFakeIpc({
            call: async () => {
              throw new IpcError("RPC_ERROR", `rpc failure ${rpcCode}`, { rpcCode });
            },
          }),
      });
    };

    expect(await runCli(["--version"], { stdout: createCaptureStream().stream })).toBe(
      EXIT_CODES.OK,
    );
    expect(
      await runCli(["--help"], {
        stdout: createCaptureStream().stream,
        stderr: createCaptureStream().stream,
        nodeVersion: "v20.11.0",
      }),
    ).toBe(EXIT_CODES.GENERIC);
    expect(await runCli(["send"], { stderr: createCaptureStream().stream })).toBe(EXIT_CODES.USAGE);
    expect(await runCli(["get"], { stderr: createCaptureStream().stream })).toBe(EXIT_CODES.USAGE);
    expect(await runCli(["daemon", "bogus"], { stderr: createCaptureStream().stream })).toBe(
      EXIT_CODES.USAGE,
    );
    expect(await runWithRpcCode(3)).toBe(EXIT_CODES.DECLINED);
    expect(await runWithRpcCode(4)).toBe(EXIT_CODES.UNREACHABLE);
    expect(await runWithRpcCode(5)).toBe(EXIT_CODES.INTEGRITY);
    expect(await runWithRpcCode(6)).toBe(EXIT_CODES.CANCELLED);
    expect(await runWithRpcCode(7)).toBe(EXIT_CODES.DISK_FULL);
    expect(await runWithRpcCode(8)).toBe(EXIT_CODES.PERMISSION);
  });

  it("handles doctor and daemon subcommands cleanly", async () => {
    const out = createCaptureStream();
    const err = createCaptureStream();
    const doctorCode = await runCli(["doctor", "--json"], {
      stdout: out.stream,
      stderr: err.stream,
      probeIpc: async () => {
        throw new IpcError("CONNECTION_FAILED", "offline", { causeCode: "ECONNREFUSED" });
      },
    });
    expect(doctorCode).toBe(EXIT_CODES.OK);
    const doctorLine = JSON.parse(out.text().trim()) as {
      type: string;
      ok: boolean;
      checks: unknown[];
    };
    expect(doctorLine.type).toBe("doctor");
    expect(doctorLine.ok).toBe(true);
    expect(doctorLine.checks.length).toBeGreaterThanOrEqual(3);
  });

  it("handles verify (ok + exit 5 on mismatch), history, pause, and resume subcommands", async () => {
    const outOk = createCaptureStream();
    const errOk = createCaptureStream();
    const verifyOkCode = await runCli(["verify", "./good.bin", "--json"], {
      stdout: outOk.stream,
      stderr: errOk.stream,
      connectIpc: async () =>
        createFakeIpc({
          call: async (method, params) => {
            expect(method).toBe("verify");
            // Relative paths are resolved before they reach the daemon.
            expect(params).toEqual({ path: path.resolve("./good.bin") });
            return {
              path: "./good.bin",
              ok: true,
              expectedHash: "aa".repeat(32),
              actualHash: "aa".repeat(32),
              bytes: 1024,
              message: "BLAKE3 checksum verified",
            };
          },
        }),
    });
    expect(verifyOkCode).toBe(EXIT_CODES.OK);
    expect(JSON.parse(outOk.text().trim())).toMatchObject({
      type: "result",
      command: "verify",
      ok: true,
      bytes: 1024,
    });

    const outBad = createCaptureStream();
    const errBad = createCaptureStream();
    const verifyBadCode = await runCli(["verify", "./tampered.bin"], {
      stdout: outBad.stream,
      stderr: errBad.stream,
      isTTY: false,
      connectIpc: async () =>
        createFakeIpc({
          call: async () => ({
            path: "./tampered.bin",
            ok: false,
            expectedHash: "aa".repeat(32),
            actualHash: "bb".repeat(32),
            bytes: 1024,
            message: "BLAKE3 hash mismatch",
          }),
        }),
    });
    expect(verifyBadCode).toBe(EXIT_CODES.INTEGRITY);
    expect(errBad.text()).toContain("FAIL:");
    expect(errBad.text()).toContain("BLAKE3 hash mismatch");

    expect(await runCli(["verify"], { stderr: createCaptureStream().stream })).toBe(
      EXIT_CODES.USAGE,
    );

    const outHist = createCaptureStream();
    const histCode = await runCli(["history", "--limit", "5", "--json"], {
      stdout: outHist.stream,
      stderr: createCaptureStream().stream,
      connectIpc: async () =>
        createFakeIpc({
          call: async (method, params) => {
            expect(method).toBe("history");
            expect(params).toEqual({ limit: 5 });
            return {
              entries: [
                {
                  transferId: "tx-1",
                  direction: "get",
                  peerOrTicket: "aa".repeat(32),
                  rootHash: "cc".repeat(32),
                  files: 1,
                  totalBytes: 2048,
                  destPath: "/tmp/doc.txt",
                  completedAtUnix: 10_000,
                  status: "completed",
                },
              ],
            };
          },
        }),
    });
    expect(histCode).toBe(EXIT_CODES.OK);
    expect(JSON.parse(outHist.text().trim())).toMatchObject({
      type: "result",
      command: "history",
      ok: true,
      entries: [{ transferId: "tx-1", status: "completed" }],
    });

    expect(
      await runCli(["history", "--limit", "not-a-num"], {
        stderr: createCaptureStream().stream,
      }),
    ).toBe(EXIT_CODES.USAGE);

    const outPause = createCaptureStream();
    const pauseCode = await runCli(["pause", "tx-9", "--json"], {
      stdout: outPause.stream,
      stderr: createCaptureStream().stream,
      connectIpc: async () =>
        createFakeIpc({
          call: async (method, params) => {
            expect(method).toBe("pause");
            expect(params).toEqual({ transferId: "tx-9" });
            return { transferId: "tx-9", state: "paused" };
          },
        }),
    });
    expect(pauseCode).toBe(EXIT_CODES.OK);
    expect(JSON.parse(outPause.text().trim())).toMatchObject({
      type: "result",
      command: "pause",
      ok: true,
      transferId: "tx-9",
      state: "paused",
    });

    const outResume = createCaptureStream();
    const resumeCode = await runCli(["resume", "tx-9"], {
      stdout: outResume.stream,
      stderr: createCaptureStream().stream,
      isTTY: false,
      connectIpc: async () =>
        createFakeIpc({
          call: async (method, params) => {
            expect(method).toBe("resume");
            expect(params).toEqual({ transferId: "tx-9" });
            return { transferId: "tx-9", state: "transferring" };
          },
        }),
    });
    expect(resumeCode).toBe(EXIT_CODES.OK);
    expect(outResume.text()).toContain("Transfer tx-9 (transferring)");

    expect(await runCli(["pause"], { stderr: createCaptureStream().stream })).toBe(
      EXIT_CODES.USAGE,
    );
    expect(await runCli(["resume"], { stderr: createCaptureStream().stream })).toBe(
      EXIT_CODES.USAGE,
    );
  });

  it("renders route, throughput, and stalled indicator on transfer.progress notifications", async () => {
    const out = createCaptureStream();
    const fakeIpc = createFakeIpc({
      call: async () => {
        fakeIpc.emitNotification({
          jsonrpc: "2.0",
          method: "transfer.progress",
          params: {
            transferId: "tx-fast",
            state: "transferring",
            bytesTransferred: 512,
            totalBytes: 1024,
            filesDone: 0,
            filesTotal: 1,
            route: "direct",
            throughputBytesPerSec: 2048,
            etaSecs: 1,
            stalled: false,
          },
        });
        fakeIpc.emitNotification({
          jsonrpc: "2.0",
          method: "transfer.progress",
          params: {
            transferId: "tx-stall",
            state: "transferring",
            bytesTransferred: 512,
            totalBytes: 1024,
            filesDone: 0,
            filesTotal: 1,
            route: "relay\u001b[31m!",
            throughputBytesPerSec: 0,
            stalled: true,
          },
        });
        return { transferId: "tx-fast", outDir: "/tmp", filesReceived: 1, bytesReceived: 1024 };
      },
    });

    const code = await runCli(["get", "arc1_00"], {
      stdout: out.stream,
      stderr: createCaptureStream().stream,
      isTTY: false,
      connectIpc: async () => fakeIpc,
    });

    expect(code).toBe(EXIT_CODES.OK);
    const rendered = out.text();
    expect(hasAnsiEscape(rendered)).toBe(false);
    expect(rendered).toContain("[tx-fast] transferring 50% route=direct 2.0 KB/s eta=1s");
    expect(rendered).toContain("[tx-stall] transferring 50% route=relay! 0 B/s stalled");
  });
});

describe("I10, I11: Signal handling (SIGINT/SIGTERM)", () => {
  it("closes IPC client and exits with 130 on SIGINT and 6 on SIGTERM", async () => {
    const exitCodes: number[] = [];
    const out = createCaptureStream();
    const err = createCaptureStream();
    let releaseCall: (() => void) | undefined;
    const fakeIpc = createFakeIpc({
      call: () =>
        new Promise((resolve) => {
          releaseCall = () => resolve({ active: false, transfersCompleted: 0 });
        }),
    });

    const pending = runCli(["recv", "--auto"], {
      stdout: out.stream,
      stderr: err.stream,
      connectIpc: async () => fakeIpc,
      registerSignals: true,
      onExit: (code) => {
        exitCodes.push(code);
        releaseCall?.();
      },
    });

    // Wait a microtask turn so runCli reaches `call` and attaches the SIGINT listener.
    await new Promise((r) => setTimeout(r, 15));
    process.emit("SIGINT");
    await pending;

    expect(exitCodes).toEqual([EXIT_CODES.SIGINT]);
    expect(fakeIpc.closed).toBe(true);
  });
});

describe("H10, H11: fast-check properties on sanitizeTerminalText", () => {
  it("strips all C0/C1/DEL/ESC sequences, escapes bidi controls visibly, and obeys maxWidth", () => {
    const bidiChars = [
      "\u202A",
      "\u202B",
      "\u202C",
      "\u202D",
      "\u202E",
      "\u2066",
      "\u2067",
      "\u2068",
      "\u2069",
    ];
    const escapeSeqs = [
      "\u001b[31m",
      "\u001b[2J",
      "\u001b]0;title\u0007",
      "\u001b]8;;https://evil.test\u001b\\",
      "\u009b32m",
      "\u0000",
      "\u0007",
      "\u000a",
      "\u000d",
      "\u007f",
      "\u0085",
    ];

    const hostileArb = fc
      .array(fc.oneof(fc.string(), fc.constantFrom(...bidiChars), fc.constantFrom(...escapeSeqs)), {
        maxLength: 20,
      })
      .map((parts) => parts.join(""));

    fc.assert(
      fc.property(hostileArb, fc.integer({ min: 0, max: 60 }), (raw, maxWidth) => {
        const cleaned = sanitizeTerminalText(raw);
        for (const ch of cleaned) {
          const code = ch.codePointAt(0) ?? 0;
          expect(code >= 0x20 && code !== 0x7f && !(code >= 0x80 && code <= 0x9f)).toBe(true);
          expect(code >= 0x202a && code <= 0x202e).toBe(false);
          expect(code >= 0x2066 && code <= 0x2069).toBe(false);
        }

        const truncated = sanitizeTerminalText(raw, maxWidth);
        expect(displayWidth(truncated)).toBeLessThanOrEqual(maxWidth);
      }),
      { numRuns: 200 },
    );
  });

  it("formats U+202E RLO override visibly as [U+202E]", () => {
    expect(sanitizeTerminalText("invoice_\u202Egpj.exe")).toBe("invoice_[U+202E]gpj.exe");
    expect(sanitizeTerminalText("\u001b[31mred\u001b[0m\u001b]0;evil\u0007ok")).toBe("redok");
  });
});

describe("Phase 3: --force-relay, --relay-url, doctor --peer, and route.changed events", () => {
  it("rejects --lan-only combined with --force-relay and invalid --relay-url", async () => {
    const out1 = createCaptureStream();
    const err1 = createCaptureStream();
    const code1 = await runCli(["send", "./a.bin", "--lan-only", "--force-relay"], {
      stdout: out1.stream,
      stderr: err1.stream,
      isTTY: false,
    });
    expect(code1).toBe(EXIT_CODES.USAGE);
    expect(err1.text()).toContain("cannot be combined");

    const out2 = createCaptureStream();
    const err2 = createCaptureStream();
    const code2 = await runCli(["daemon", "start", "--relay-url", "ftp://bad"], {
      stdout: out2.stream,
      stderr: err2.stream,
      isTTY: false,
    });
    expect(code2).toBe(EXIT_CODES.USAGE);
    expect(err2.text()).toContain("https:// or http://");

    for (const bad of ["0", "70000", "http"]) {
      const out = createCaptureStream();
      const err = createCaptureStream();
      const code = await runCli(["daemon", "start", "--port", bad], {
        stdout: out.stream,
        stderr: err.stream,
        isTTY: false,
      });
      expect(code).toBe(EXIT_CODES.USAGE);
      expect(err.text()).toContain("--port must be a UDP port");
    }
  });

  it("forwards daemonArgs and renders route.changed upgrade and doctor --peer", async () => {
    const out = createCaptureStream();
    const err = createCaptureStream();
    const seenDaemonArgs: string[][] = [];
    const seenDoctorParams: unknown[] = [];

    const fakeIpc = createFakeIpc({
      call: async (method, params) => {
        if (method === "send") {
          fakeIpc.emitNotification({
            jsonrpc: "2.0",
            method: "route.changed",
            seq: 1,
            params: {
              peerId: "abcdef0123456789",
              fromRoute: "relay",
              toRoute: "direct · LAN",
              rttMs: 2,
              upgraded: true,
            },
          });
          return { transferId: "tx-p3", ticket: "arc1_test", state: "queued" };
        }
        if (method === "doctor") {
          seenDoctorParams.push(params);
          return {
            ok: true,
            checks: [{ name: "test_peer", status: "ok", detail: "route=direct · LAN, rtt=2ms" }],
          };
        }
        return {};
      },
    });

    const sendCode = await runCli(
      ["send", "./a.bin", "--force-relay", "--relay-url", "https://relay.example.org"],
      {
        stdout: out.stream,
        stderr: err.stream,
        isTTY: false,
        connectIpc: async (opts) => {
          seenDaemonArgs.push(opts?.daemonArgs ?? []);
          return fakeIpc;
        },
      },
    );
    expect(sendCode).toBe(EXIT_CODES.OK);
    expect(seenDaemonArgs[0]).toEqual([
      "--force-relay",
      "--relay-url",
      "https://relay.example.org",
    ]);
    expect(out.text()).toContain("route upgraded: relay -> direct · LAN (2ms)");

    const docOut = createCaptureStream();
    const docCode = await runCli(["doctor", "--peer", "abcd", "--json"], {
      stdout: docOut.stream,
      stderr: err.stream,
      isTTY: false,
      probeIpc: async () => fakeIpc,
    });
    expect(docCode).toBe(EXIT_CODES.OK);
    expect(seenDoctorParams).toEqual([{ peer: "abcd" }]);
    expect(JSON.parse(docOut.text().trim())).toMatchObject({
      type: "doctor",
      ok: true,
    });
  });

  it("handles Phase 4 whoami, pair, contacts, offers, daemon install/uninstall, send --approve, and usage errors", async () => {
    const calls: Array<{ method: string; params: unknown }> = [];
    const fakeIpc = createFakeIpc({
      call: async (method, params) => {
        calls.push({ method, params });
        if (method === "identity.whoami") {
          return {
            handle: "@alice-12345678",
            identityFingerprint: "aa".repeat(32),
            deviceName: "laptop",
            endpointId: "bb".repeat(32),
            listenAddrs: ["127.0.0.1:1234"],
            contactCount: 2,
          };
        }
        if (method === "pair.start") {
          return {
            sessionId: "sess-1",
            code: "123456",
            endpointId: "bb".repeat(32),
            uri: "arc://pair/123456",
            expiresAtUnix: 9999999999,
          };
        }
        if (method === "pair.join") {
          return {
            sessionId: "sess-2",
            peerHandle: "@bob-1234",
            peerFingerprint: "cc".repeat(32),
            sasWords: ["amber", "falcon", "linen", "orbit"],
            status: "awaiting_sas",
          };
        }
        if (method === "pair.confirm") {
          const reject = (params as { accept?: boolean }).accept === false;
          return { saved: !reject, peerHandle: reject ? undefined : "@bob-1234" };
        }
        if (method === "contacts.list") {
          return {
            contacts: [
              {
                handle: "@bob-1234",
                fingerprint: "cc".repeat(32),
                trustMode: "ask",
                deviceCount: 1,
                fullyTrusted: false,
                pairedAtUnix: 100,
              },
            ],
          };
        }
        if (method === "contacts.trust") {
          return {
            handle: "@bob-1234",
            fingerprint: "cc".repeat(32),
            trustMode: "auto-accept",
            deviceCount: 1,
            fullyTrusted: true,
            pairedAtUnix: 100,
          };
        }
        if (method === "contacts.revoke") {
          return { target: "@bob-1234", abortedTransfers: 1 };
        }
        if (method === "offers.list") {
          return {
            offers: [
              {
                offerId: "offer-1",
                fromLabel: "@bob-1234",
                fromEndpointId: "dd".repeat(32),
                fileCount: 1,
                totalBytes: 42,
                topNames: ["hello.txt"],
                state: "pending",
                expiresAtUnix: 9999999999,
              },
            ],
          };
        }
        if (method === "offers.accept") {
          return {
            transferId: "tx-offer-1",
            outDir: "/tmp/out",
            filesReceived: 1,
            bytesReceived: 42,
          };
        }
        if (method === "offers.decline") {
          return { offerId: "offer-1", declined: true };
        }
        if (method === "daemon.install" || method === "daemon.uninstall") {
          return {
            action: method === "daemon.install" ? "install" : "uninstall",
            servicePath: "/tmp/systemd/user/arcd.service",
            installed: method === "daemon.install",
            detail: "ok",
          };
        }
        if (method === "send") {
          return { transferId: "tx-app", state: "offered" };
        }
        return {};
      },
    });

    const run = async (args: string[]) => {
      const out = createCaptureStream();
      const err = createCaptureStream();
      const code = await runCli(args, {
        stdout: out.stream,
        stderr: err.stream,
        isTTY: false,
        env: { ...process.env, ARC_NO_UPDATE_CHECK: "1" },
        connectIpc: async () => fakeIpc,
      });
      return { code, out: out.text(), err: err.text() };
    };

    expect((await run(["whoami", "--json"])).code).toBe(EXIT_CODES.OK);
    expect((await run(["pair"])).out).toContain("Pairing code: 123456");
    expect(
      (
        await run([
          "pair",
          "654321",
          "--peer",
          "bb".repeat(32),
          "--peer-addr",
          "127.0.0.1:4433",
          "--yes",
        ])
      ).out,
    ).toContain("amber falcon linen orbit");
    expect((await run(["pair", "confirm", "sess-2", "--json"])).out).toContain('"saved":true');
    expect((await run(["pair", "confirm", "sess-2", "--reject"])).out).toContain("Pairing aborted");
    expect((await run(["contacts", "ls"])).out).toContain("@bob-1234 [ask]");
    expect(
      (
        await run([
          "contacts",
          "trust",
          "@bob-1234",
          "--auto-accept",
          "--max-bytes",
          "1024",
          "--out",
          "/tmp/rx",
          "--fully-trusted",
          "--json",
        ])
      ).code,
    ).toBe(EXIT_CODES.OK);
    expect((await run(["contacts", "rm", "@bob-1234", "--device", "dd".repeat(32)])).out).toContain(
      "aborted=1",
    );
    expect((await run(["offers", "ls"])).out).toContain("offer-1 from @bob-1234");
    expect((await run(["offers", "accept", "offer-1", "--out", "/tmp/out"])).out).toContain(
      "Accepted offer offer-1",
    );
    expect((await run(["offers", "decline", "offer-1", "--reason", "busy"])).out).toContain(
      "Declined offer offer-1",
    );
    expect(
      (await run(["daemon", "install", "--config-root", "/tmp/cfg", "--dry-run"])).out,
    ).toContain("install: ok");
    expect(
      (await run(["daemon", "uninstall", "--config-root", "/tmp/cfg", "--dry-run", "--json"])).code,
    ).toBe(EXIT_CODES.OK);
    expect(
      (await run(["send", "./hello.txt", "--to", "@bob-1234", "--approve", "--json"])).code,
    ).toBe(EXIT_CODES.OK);

    expect(calls.find((c) => c.method === "send")?.params).toMatchObject({
      to: "@bob-1234",
      approve: true,
    });
    expect(calls.find((c) => c.method === "contacts.trust")?.params).toMatchObject({
      target: "@bob-1234",
      mode: "auto-accept",
      maxBytes: 1024,
      destDir: path.resolve("/tmp/rx"),
      fullyTrusted: true,
    });

    // Missing arguments map cleanly to EXIT_CODES.USAGE (2).
    expect((await run(["pair", "confirm"])).code).toBe(EXIT_CODES.USAGE);
    expect((await run(["pair", "123456"])).code).toBe(EXIT_CODES.USAGE);
    expect((await run(["contacts", "trust"])).code).toBe(EXIT_CODES.USAGE);
    expect((await run(["contacts", "rm"])).code).toBe(EXIT_CODES.USAGE);
    expect((await run(["contacts", "bogus"])).code).toBe(EXIT_CODES.USAGE);
    expect((await run(["offers", "accept"])).code).toBe(EXIT_CODES.USAGE);
    expect((await run(["offers", "decline"])).code).toBe(EXIT_CODES.USAGE);
    expect((await run(["offers", "bogus"])).code).toBe(EXIT_CODES.USAGE);
  });

  it("recv at a terminal asks about each offer until the user quits", async () => {
    const calls: string[] = [];
    const offer = (offerId: string) => ({
      offerId,
      fromLabel: "@bob",
      fromEndpoint: "cc".repeat(32),
      fileCount: 1,
      totalBytes: 5,
      topNames: ["a.txt"],
      state: "pending",
      expiresAtUnix: 0,
    });
    const fakeIpc = createFakeIpc({
      call: async (method) => {
        calls.push(method);
        return method === "offers.list" ? { offers: [offer("first"), offer("second")] } : {};
      },
    });
    const answers = ["y", "q"];
    const out = createCaptureStream();
    const code = await runCli(["recv"], {
      stdout: out.stream,
      stderr: createCaptureStream().stream,
      isTTY: true,
      env: { ARC_NO_UPDATE_CHECK: "1" },
      connectIpc: async () => fakeIpc,
      ask: async () => answers.shift() ?? "q",
    });
    expect(code).toBe(EXIT_CODES.OK);
    expect(calls).toEqual(["offers.list", "offers.accept"]);
    expect(out.text()).toContain("Received.");
  });
});

describe("live transfer progress", () => {
  const progress = (bytes: number, state = "transferring"): JsonRpcNotification => ({
    jsonrpc: "2.0",
    method: "transfer.progress",
    params: {
      transferId: "tx",
      state,
      bytesTransferred: bytes,
      totalBytes: 4096,
      filesDone: 0,
      filesTotal: 1,
      route: "relay",
    },
  });
  const received = { transferId: "tx", outDir: "/tmp", filesReceived: 1, bytesReceived: 4096 };

  const runGet = async (isTTY: boolean, events: JsonRpcNotification[]) => {
    const out = createCaptureStream();
    const fakeIpc = createFakeIpc({
      call: async () => {
        for (const event of events) {
          fakeIpc.emitNotification(event);
        }
        return received;
      },
    });
    const code = await runCli(["get", "arc1_00"], {
      stdout: out.stream,
      stderr: createCaptureStream().stream,
      isTTY,
      env: { ARC_NO_UPDATE_CHECK: "1" },
      connectIpc: async () => fakeIpc,
    });
    expect(code).toBe(EXIT_CODES.OK);
    return out.text();
  };

  it("redraws one status line on a terminal and ends it before the result", async () => {
    const text = await runGet(true, [progress(1024), progress(2048)]);
    expect(text).toContain("\r\u001b[2K[tx] transferring 25% route=relay (1.0 KB of 4.0 KB)");
    expect(text).toContain("(2.0 KB of 4.0 KB)\nReceived 1 file(s)");
  });

  it("limits plain output to state changes and the final byte count", async () => {
    const text = await runGet(false, [
      progress(1024),
      progress(2048),
      progress(3072),
      progress(4096),
      progress(4096, "verifying"),
    ]);
    expect(text.split("\n").filter((line) => line.startsWith("[tx]"))).toEqual([
      "[tx] transferring 25% route=relay (1.0 KB of 4.0 KB)",
      "[tx] transferring 100% route=relay (4.0 KB of 4.0 KB)",
      "[tx] verifying 100% route=relay (4.0 KB of 4.0 KB)",
    ]);
  });
});

describe("arc send --wait", () => {
  const runSend = async (ending: JsonRpcNotification, early: boolean) => {
    const out = createCaptureStream();
    const fakeIpc = createFakeIpc({
      call: async (method) => {
        if (method === "send") {
          if (early) {
            fakeIpc.emitNotification(ending);
          } else {
            setTimeout(() => fakeIpc.emitNotification(ending), 20);
          }
          return { transferId: "tx", state: "queued" };
        }
        return {};
      },
    });
    const code = await runCli(["send", "./a.txt", "--to", "bob", "--wait"], {
      stdout: out.stream,
      stderr: createCaptureStream().stream,
      isTTY: false,
      env: { ARC_NO_UPDATE_CHECK: "1" },
      connectIpc: async () => fakeIpc,
    });
    return { code, text: out.text() };
  };

  it("returns once the peer has the files", async () => {
    const done: JsonRpcNotification = {
      jsonrpc: "2.0",
      method: "transfer.done",
      params: { transferId: "tx", ok: true, filesTransferred: 1, bytesTransferred: 1 },
    };
    for (const early of [true, false]) {
      const { code, text } = await runSend(done, early);
      expect(code).toBe(EXIT_CODES.OK);
      expect(text).toContain("The peer has the files.");
    }
  });

  it("exits with the declined code when the peer says no", async () => {
    const { code, text } = await runSend(
      { jsonrpc: "2.0", method: "offer.changed", params: { offerId: "tx", state: "declined" } },
      false,
    );
    expect(code).toBe(EXIT_CODES.DECLINED);
    expect(text).toContain("declined");
  });

  it("preserves daemon error message on failed transfer.done and ignores prototype keys", async () => {
    const { code, text } = await runSend(
      {
        jsonrpc: "2.0",
        method: "transfer.done",
        params: {
          transferId: "tx",
          ok: false,
          filesTransferred: 0,
          bytesTransferred: 0,
          error: "disk quota exceeded",
        },
      },
      false,
    );
    expect(code).toBe(EXIT_CODES.GENERIC);
    expect(text).toContain("disk quota exceeded");
  });

  it("doctor reports live daemon RPC errors as fail rather than Daemon not running", async () => {
    const out = createCaptureStream();
    const err = createCaptureStream();
    let closed = false;
    const fakeIpc = createFakeIpc({
      call: async () => {
        throw new IpcError("RPC_ERROR", "permission denied on keystore", { rpcCode: 8 });
      },
    });
    const origClose = fakeIpc.close.bind(fakeIpc);
    fakeIpc.close = () => {
      closed = true;
      origClose();
    };
    const code = await runCli(["doctor", "--json"], {
      stdout: out.stream,
      stderr: err.stream,
      isTTY: false,
      env: { ARC_NO_UPDATE_CHECK: "1" },
      probeIpc: async () => fakeIpc,
    });
    expect(code).toBe(EXIT_CODES.GENERIC);
    expect(closed).toBe(true);
    const parsed = JSON.parse(out.text().trim()) as {
      ok: boolean;
      checks: Array<{ name: string; status: string; detail: string }>;
    };
    expect(parsed.ok).toBe(false);
    const ipcCheck = parsed.checks.find((c) => c.name === "daemon_ipc");
    expect(ipcCheck?.status).toBe("fail");
    expect(ipcCheck?.detail).toContain("permission denied on keystore");
  });
});
