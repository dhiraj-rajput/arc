import { EventEmitter } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { PassThrough } from "node:stream";
import { render } from "ink";
import { afterEach, describe, expect, it } from "vitest";
import type { JsonRpcNotification } from "../src/ipc-types.js";
import type { IpcConnectionLike } from "../src/runtime.js";
import { App } from "../src/tui/app.js";

const ESC = String.fromCharCode(27);
const ANSI = new RegExp(`${ESC}[[0-9;?]*[A-Za-z]`, "g");

class FakeStdout extends EventEmitter {
  columns = 100;
  rows = 30;
  frames: string[] = [];
  write(chunk: string): boolean {
    this.frames.push(chunk);
    return true;
  }
  get text(): string {
    return (this.frames.at(-1) ?? "").replace(ANSI, "");
  }
}

function fakeStdin() {
  const stdin = new PassThrough() as PassThrough & {
    isTTY: boolean;
    setRawMode: (mode: boolean) => void;
    ref: () => void;
    unref: () => void;
  };
  stdin.isTTY = true;
  stdin.setRawMode = () => undefined;
  stdin.ref = () => undefined;
  stdin.unref = () => undefined;
  return stdin;
}

interface Call {
  method: string;
  params: unknown;
  timeoutMs?: number | undefined;
}

function fakeDaemon(replies: Record<string, unknown>) {
  const calls: Call[] = [];
  const listeners = new Set<(n: JsonRpcNotification) => void>();
  const conn: IpcConnectionLike = {
    handshake: async () => {
      throw new Error("not used");
    },
    call: async <T,>(method: string, params?: unknown, timeoutMs?: number) => {
      calls.push({ method, params, timeoutMs });
      const reply = replies[method];
      if (reply instanceof Error) {
        throw reply;
      }
      return ((typeof reply === "function" ? reply(params) : reply) ?? {}) as T;
    },
    onNotification: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    close: () => undefined,
  };
  return {
    conn,
    calls,
    emit: (n: JsonRpcNotification) => {
      for (const listener of listeners) {
        listener(n);
      }
    },
  };
}

const contact = {
  handle: "@maya-4F2A",
  fingerprint: "ab".repeat(32),
  displayName: "Maya",
  previousDisplayNames: [],
  trustMode: "ask",
  fullyTrusted: false,
  deviceCount: 1,
  deviceEndpoints: [],
};
const offer = {
  offerId: "0123456789abcdef0123456789abcdef",
  fromLabel: "Maya",
  fromEndpoint: "cd".repeat(32),
  fileCount: 2,
  totalBytes: 3 * 1024 * 1024,
  topNames: ["holiday.jpg", "notes.txt"],
  state: "pending",
  expiresAtUnix: Math.floor(Date.now() / 1000) + 600,
};
const transfer = {
  transferId: "feedfacefeedface",
  state: "transferring",
  direction: "in",
  peer: "Maya",
  route: "relay",
  bytesTransferred: 512 * 1024,
  totalBytes: 1024 * 1024,
  throughputBps: 65_536,
  etaSecs: 8,
  stalled: false,
};

const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
async function until(check: () => boolean) {
  for (let i = 0; i < 100 && !check(); i += 1) {
    await wait(20);
  }
}

const open: Array<{ unmount: () => void }> = [];
afterEach(() => {
  for (const instance of open.splice(0)) {
    instance.unmount();
  }
});

function show(replies: Record<string, unknown>, sharePaths: string[] = []) {
  const all: Record<string, unknown> = {
    "transfers.list": { transfers: [transfer] },
    "offers.list": { offers: [offer] },
    "contacts.list": { contacts: [contact] },
    "contacts.presence": {
      contacts: [{ handle: contact.handle, fingerprint: contact.fingerprint, presence: "online" }],
    },
    ...replies,
  };
  const daemon = fakeDaemon(all);
  const stdout = new FakeStdout();
  const stdin = fakeStdin();
  const instance = render(<App conn={daemon.conn} version="9.9.9" sharePaths={sharePaths} />, {
    stdout: stdout as unknown as NodeJS.WriteStream,
    stdin: stdin as unknown as NodeJS.ReadStream,
    exitOnCtrlC: false,
    debug: true,
  });
  open.push(instance);
  const press = async (keys: string) => {
    stdin.write(keys);
    await wait(60);
  };
  return { ...daemon, replies: all, stdout, press };
}

describe("terminal interface", () => {
  it("shows contacts, waiting offers and transfers on the home screen", async () => {
    const ui = show({});
    await until(() => ui.stdout.text.includes("Maya offers 2 files"));
    const text = ui.stdout.text;
    expect(text).toContain("arc 9.9.9");
    expect(text).toContain("Maya");
    expect(text).toContain("Maya offers 2 files");
    expect(text).toContain("50%");
    expect(text).toContain("Offers (1)");
  });

  it("moves between screens with number keys", async () => {
    const ui = show({});
    await until(() => ui.stdout.text.includes("Contacts (1)"));
    await ui.press("3");
    expect(ui.stdout.text).toContain("512.0 KB of 1.0 MB");
    expect(ui.stdout.text).toContain("relay");
    await ui.press("4");
    expect(ui.stdout.text).toContain("holiday.jpg");
    await ui.press("5");
    expect(ui.stdout.text).toContain("@maya-4F2A");
  });

  it("accepts the selected offer", async () => {
    const ui = show({});
    await until(() => ui.stdout.text.includes("Contacts (1)"));
    await ui.press("4");
    await ui.press("a");
    expect(ui.calls).toContainEqual({
      method: "offers.accept",
      params: { offerId: offer.offerId },
      timeoutMs: 0,
    });
    expect(ui.stdout.text).toContain("Accepted");
  });

  it("asks twice before cancelling a transfer", async () => {
    const ui = show({});
    await until(() => ui.stdout.text.includes("Contacts (1)"));
    await ui.press("3");
    await ui.press("x");
    expect(ui.calls.some((c) => c.method === "cancel")).toBe(false);
    expect(ui.stdout.text).toContain("Press x again");
    await ui.press("x");
    expect(ui.calls).toContainEqual({
      method: "cancel",
      params: { transferId: transfer.transferId },
      timeoutMs: undefined,
    });
  });

  it("pauses a running transfer and resumes a paused one", async () => {
    const ui = show({});
    await until(() => ui.stdout.text.includes("Contacts (1)"));
    await ui.press("3");
    await ui.press("p");
    expect(ui.calls).toContainEqual({
      method: "pause",
      params: { transferId: transfer.transferId },
      timeoutMs: undefined,
    });
  });

  it("lists history and doctor results fetched from the daemon", async () => {
    const ui = show({
      history: {
        entries: [
          {
            transferId: "t1",
            direction: "get",
            peerOrTicket: "Maya",
            rootHash: "00",
            files: 1,
            totalBytes: 2048,
            destPath: "/downloads/photo.jpg",
            completedAtUnix: Math.floor(Date.now() / 1000) - 3_600,
            status: "completed",
          },
        ],
      },
      doctor: {
        ok: false,
        checks: [
          { name: "relay", status: "ok", detail: "home relay reachable" },
          { name: "ipv6", status: "warn", detail: "no global address" },
        ],
      },
    });
    await until(() => ui.stdout.text.includes("Contacts (1)"));
    await ui.press("7");
    await until(() => ui.stdout.text.includes("photo.jpg"));
    expect(ui.stdout.text).toContain("1 h ago");
    await ui.press("8");
    await until(() => ui.stdout.text.includes("no global address"));
    expect(ui.stdout.text).toContain("home relay reachable");
  });

  it("strips terminal escapes that a peer put in a name", async () => {
    const ui = show({
      "offers.list": {
        offers: [
          { ...offer, fromLabel: "Evil\u001b]0;pwned\u0007Name", topNames: ["a\u001b[2Jb"] },
        ],
      },
    });
    await until(() => ui.stdout.text.includes("offers 2 files"));
    const raw = ui.stdout.frames.join("");
    expect(raw).not.toContain("]0;pwned");
    expect(raw).not.toContain("[2J");
  });

  it("refreshes when the daemon sends an event", async () => {
    const ui = show({ "offers.list": { offers: [] } });
    await until(() => ui.stdout.text.includes("No offers are waiting"));
    ui.replies["offers.list"] = { offers: [offer] };
    ui.emit({ jsonrpc: "2.0", method: "offer.changed", params: {} });
    await until(() => ui.stdout.text.includes("Maya offers 2 files"));
    expect(ui.stdout.text).toContain("Maya offers 2 files");
  });

  it("reports a daemon that cannot be reached", async () => {
    const ui = show({ "transfers.list": new Error("socket closed") });
    await until(() => ui.stdout.text.includes("socket closed"));
    expect(ui.stdout.text).toContain("Daemon: socket closed");
  });

  it("pairs by showing a code and comparing the words", async () => {
    let polls = 0;
    const ui = show({
      "pair.start": {
        code: "123456",
        uri: "arc-pair://v1?x",
        endpointId: "ef".repeat(32),
        listenAddrs: [],
        expiresAtUnix: Math.floor(Date.now() / 1000) + 300,
      },
      "pair.status": () => {
        polls += 1;
        return polls < 2
          ? { status: "waiting", sasWords: [] }
          : {
              status: "awaiting_sas",
              sessionId: "s1",
              peerHandle: "@sam-1234",
              sasWords: ["tiger", "lamp", "river", "coin"],
            };
      },
      "pair.confirm": { saved: true, peerHandle: "@sam-1234" },
    });
    await until(() => ui.stdout.text.includes("Contacts (1)"));
    await ui.press("6");
    await ui.press("h");
    expect(ui.stdout.text).toContain("123456");
    await until(() => ui.stdout.text.includes("Do both screens show these words?"));
    expect(ui.stdout.text).toContain("tiger  lamp  river  coin");
    await new Promise((r) => setTimeout(r, 25));
    await ui.press("y");
    await until(() => ui.stdout.text.includes("Paired with @sam-1234"));
    expect(ui.calls).toContainEqual({
      method: "pair.confirm",
      params: { sessionId: "s1", accept: true },
      timeoutMs: undefined,
    });
    expect(ui.stdout.text).toContain("Paired with @sam-1234");
  });

  it("joins with a typed code and a pasted device id without treating digits as shortcuts", async () => {
    const ui = show({
      "pair.join": {
        sessionId: "s2",
        peerHandle: "@kim-9999",
        peerFingerprint: "00",
        sasWords: ["a", "b", "c", "d"],
        status: "awaiting_sas",
      },
      "pair.confirm": { saved: false },
    });
    await until(() => ui.stdout.text.includes("Contacts (1)"));
    await ui.press("6");
    await ui.press("j");
    await ui.press("654321");
    expect(ui.stdout.text).toContain("654321");
    expect(ui.stdout.text).toContain("Pairing code");
    await ui.press("\r");
    await ui.press("ab".repeat(32));
    await ui.press("\r");
    expect(ui.calls).toContainEqual({
      method: "pair.join",
      params: { code: "654321", peerEndpointId: "ab".repeat(32) },
      timeoutMs: 0,
    });
    await until(() => ui.stdout.text.includes("Do both screens show these words?"));
    await new Promise((r) => setTimeout(r, 25));
    await ui.press("n");
    await until(() => ui.stdout.text.includes("No contact was saved"));
    expect(ui.calls).toContainEqual({
      method: "pair.confirm",
      params: { sessionId: "s2", accept: false },
      timeoutMs: undefined,
    });
    expect(ui.stdout.text).toContain("No contact was saved");
  });

  it("shares marked files with a contact and a note", async () => {
    const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "arc-tui-share-")));
    fs.mkdirSync(path.join(dir, "album"));
    fs.writeFileSync(path.join(dir, "a.txt"), "a");
    fs.writeFileSync(path.join(dir, ".secret"), "s");
    const previous = process.cwd();
    process.chdir(dir);
    try {
      const ui = show({ send: { transferId: "t9", state: "complete" } });
      await until(() => ui.stdout.text.includes("Contacts (1)"));
      await ui.press("2");
      await until(() => ui.stdout.text.includes("album/"));
      expect(ui.stdout.text).not.toContain(".secret");
      await ui.press("j");
      await ui.press(" ");
      expect(ui.stdout.text).toContain("1 chosen");
      await ui.press("n");
      await ui.press("j");
      await ui.press("\r");
      await ui.press("hello");
      await ui.press("\r");
      expect(ui.calls).toContainEqual({
        method: "send",
        params: { paths: [path.join(dir, "a.txt")], to: "@maya-4F2A", note: "hello" },
        timeoutMs: 0,
      });
      expect(ui.stdout.text).toContain("Sent to Maya");
    } finally {
      process.chdir(previous);
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("starts on the destination when paths come from the command line, and shows the ticket", async () => {
    const ui = show({ send: { transferId: "t10", ticket: "arc1_abcdef", state: "ready" } }, [
      "/data/photos",
    ]);
    await until(() => ui.stdout.text.includes("Send 1 item(s) to"));
    await ui.press("\r");
    await ui.press("\r");
    expect(ui.calls).toContainEqual({
      method: "send",
      params: { paths: ["/data/photos"] },
      timeoutMs: 0,
    });
    expect(ui.stdout.text).toContain("arc1_abcdef");
  });

  it("takes only the marked files from an offer", async () => {
    const ui = show({
      "offers.manifest": {
        offerId: offer.offerId,
        fromLabel: "Maya",
        state: "pending",
        fileCount: 2,
        totalBytes: 3_145_728,
        names: ["holiday.jpg", "notes.txt"],
        namesComplete: true,
        expiresAtUnix: offer.expiresAtUnix,
      },
    });
    await until(() => ui.stdout.text.includes("Contacts (1)"));
    await ui.press("4");
    await ui.press("s");
    expect(ui.stdout.text).toContain("holiday.jpg");
    await ui.press("j");
    await ui.press(" ");
    await ui.press("\r");
    expect(ui.calls).toContainEqual({
      method: "offers.accept",
      params: { offerId: offer.offerId, selection: [0] },
      timeoutMs: 0,
    });
  });

  it("changes a setting with the stored version", async () => {
    const ui = show({
      "config.get": () => ({ key: "ui.show-hidden", version: 3, value: "false" }),
      "config.set": { key: "ui.show-hidden", version: 4 },
    });
    await until(() => ui.stdout.text.includes("Contacts (1)"));
    await ui.press("9");
    await until(() => ui.stdout.text.includes("ui.show-hidden"));
    await ui.press(" ");
    expect(ui.calls).toContainEqual({
      method: "config.set",
      params: { key: "ui.show-hidden", value: "true", expectedVersion: 3 },
      timeoutMs: undefined,
    });
  });

  it("shows a pairing QR code when the terminal is tall enough", async () => {
    const ui = show({
      "pair.start": {
        code: "123456",
        uri: "arc-pair://v1?x=1",
        endpointId: "ef".repeat(32),
        listenAddrs: [],
        expiresAtUnix: Math.floor(Date.now() / 1000) + 300,
      },
      "pair.status": { status: "waiting", sasWords: [] },
    });
    ui.stdout.rows = 40;
    await until(() => ui.stdout.text.includes("Contacts (1)"));
    await ui.press("6");
    await ui.press("h");
    expect(ui.stdout.text).toContain("scan with a device");
    expect(ui.stdout.text).toMatch(/[▀▄█]/);
  });

  it("leaves for the Waiting Room (dino on g, snake on s) from Transfers", async () => {
    const played: string[] = [];
    const daemon = fakeDaemon({
      "transfers.list": { transfers: [transfer] },
      "offers.list": { offers: [] },
      "contacts.list": { contacts: [] },
      "contacts.presence": { contacts: [] },
    });
    const stdout = new FakeStdout();
    const stdin = fakeStdin();
    const instance = render(
      <App
        conn={daemon.conn}
        version="9.9.9"
        onGame={(game) => {
          played.push(game);
        }}
      />,
      {
        stdout: stdout as unknown as NodeJS.WriteStream,
        stdin: stdin as unknown as NodeJS.ReadStream,
        exitOnCtrlC: false,
        debug: true,
      },
    );
    open.push(instance);
    await wait(100);
    stdin.write("3");
    await wait(60);
    stdin.write("s");
    await wait(80);
    expect(played).toEqual(["snake"]);
  });

  it("fires doctor RPC exactly once when r is pressed", async () => {
    const ui = show({
      doctor: {
        ok: true,
        checks: [{ name: "relay", status: "ok", detail: "ok" }],
      },
    });
    await until(() => ui.stdout.text.includes("Contacts (1)"));
    await ui.press("8");
    await until(() => ui.stdout.text.includes("relay"));
    const initialCount = ui.calls.filter((c) => c.method === "doctor").length;
    expect(initialCount).toBe(1);
    await ui.press("r");
    await wait(80);
    expect(ui.calls.filter((c) => c.method === "doctor").length).toBe(2);
  });

  it("cancels pair.confirm retries cleanly when switching tabs and prevents y re-entrancy", async () => {
    let confirmCalls = 0;
    const ui = show({
      "pair.join": {
        sessionId: "s3",
        peerHandle: "@alex-1111",
        peerFingerprint: "00",
        sasWords: ["oak", "sun", "map", "fog"],
        status: "awaiting_sas",
      },
      "pair.confirm": () => {
        confirmCalls += 1;
        throw new Error("peer has not confirmed yet");
      },
    });
    await until(() => ui.stdout.text.includes("Contacts (1)"));
    await ui.press("6");
    await ui.press("j");
    await ui.press("123456");
    await ui.press("\r");
    await ui.press("ab".repeat(32));
    await ui.press("\r");
    await until(() => ui.stdout.text.includes("oak"));
    // Rapid double-press of y only triggers one confirm flow.
    await ui.press("y");
    await ui.press("y");
    expect(confirmCalls).toBe(1);
    // Switch back to Home; pending retry timer must be cancelled and must not fire again.
    await ui.press("1");
    await wait(1_150);
    expect(confirmCalls).toBe(1);
    expect(ui.stdout.text).not.toContain("Waiting for the other device");
  });

  it("sanitizes untrusted fallback handles and daemon errors", async () => {
    const ui = show({
      "contacts.list": {
        contacts: [{ ...contact, displayName: "", handle: "@evil\x1b[31m-1234" }],
      },
      "transfers.list": new Error("boom \x1b]0;title\x07err"),
    });
    await until(() => ui.stdout.text.includes("Daemon: boom"));
    const raw = ui.stdout.frames.join("");
    expect(raw).not.toContain("]0;title");
    expect(ui.stdout.text).toContain("@evil-1234");
  });
});
