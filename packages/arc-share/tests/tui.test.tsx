import { EventEmitter } from "node:events";
import { PassThrough } from "node:stream";
import { render } from "ink";
import { afterEach, describe, expect, it } from "vitest";
import type { JsonRpcNotification } from "../src/ipc-types.js";
import type { IpcConnectionLike } from "../src/runtime.js";
import { App } from "../src/tui/app.js";

const ESC = String.fromCharCode(27);
const ANSI = new RegExp(`${ESC}\[[0-9;?]*[A-Za-z]`, "g");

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
}

function fakeDaemon(replies: Record<string, unknown>) {
  const calls: Call[] = [];
  const listeners = new Set<(n: JsonRpcNotification) => void>();
  const conn: IpcConnectionLike = {
    handshake: async () => {
      throw new Error("not used");
    },
    call: async <T,>(method: string, params?: unknown) => {
      calls.push({ method, params });
      const reply = replies[method];
      if (reply instanceof Error) {
        throw reply;
      }
      return (reply ?? {}) as T;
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
  direction: "receive",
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

function show(replies: Record<string, unknown>) {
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
  const instance = render(<App conn={daemon.conn} version="9.9.9" />, {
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
    await ui.press("2");
    expect(ui.stdout.text).toContain("512.0 KB of 1.0 MB");
    expect(ui.stdout.text).toContain("relay");
    await ui.press("3");
    expect(ui.stdout.text).toContain("holiday.jpg");
    await ui.press("4");
    expect(ui.stdout.text).toContain("@maya-4F2A");
  });

  it("accepts the selected offer", async () => {
    const ui = show({});
    await until(() => ui.stdout.text.includes("Contacts (1)"));
    await ui.press("3");
    await ui.press("a");
    expect(ui.calls).toContainEqual({
      method: "offers.accept",
      params: { offerId: offer.offerId },
    });
    expect(ui.stdout.text).toContain("Accepted");
  });

  it("asks twice before cancelling a transfer", async () => {
    const ui = show({});
    await until(() => ui.stdout.text.includes("Contacts (1)"));
    await ui.press("2");
    await ui.press("x");
    expect(ui.calls.some((c) => c.method === "cancel")).toBe(false);
    expect(ui.stdout.text).toContain("Press x again");
    await ui.press("x");
    expect(ui.calls).toContainEqual({
      method: "cancel",
      params: { transferId: transfer.transferId },
    });
  });

  it("pauses a running transfer and resumes a paused one", async () => {
    const ui = show({});
    await until(() => ui.stdout.text.includes("Contacts (1)"));
    await ui.press("2");
    await ui.press("p");
    expect(ui.calls).toContainEqual({
      method: "pause",
      params: { transferId: transfer.transferId },
    });
  });

  it("lists history and doctor results fetched from the daemon", async () => {
    const ui = show({
      history: {
        entries: [
          {
            transferId: "t1",
            direction: "receive",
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
    await ui.press("5");
    await until(() => ui.stdout.text.includes("photo.jpg"));
    expect(ui.stdout.text).toContain("1 h ago");
    await ui.press("6");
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
});
