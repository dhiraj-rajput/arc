import fs from "node:fs";
import { sanitizeTerminalText } from "../escape.js";
import { writeNdjson } from "../output.js";
import { EXIT_CODES, type ExitCode } from "../runtime.js";
import { daemonLogPath } from "../spawn-daemon.js";
import type { Invocation } from "./context.js";

const DEFAULT_LOG_LINES = 50;
const FOLLOW_POLL_MS = 500;
const MAX_LINE_WIDTH = 100_000;

function readRange(file: string, start: number): { bytes: Buffer; offset: number } | undefined {
  let fd: number | undefined;
  try {
    fd = fs.openSync(file, "r");
    const size = fs.fstatSync(fd).size;
    const from = size < start ? 0 : start;
    if (size === from) {
      return { bytes: Buffer.alloc(0), offset: size };
    }
    const total = size - from;
    const buf = Buffer.alloc(total);
    let filled = 0;
    while (filled < total) {
      const read = fs.readSync(fd, buf, filled, total - filled, from + filled);
      if (read === 0) {
        break;
      }
      filled += read;
    }
    return { bytes: buf.subarray(0, filled), offset: from + filled };
  } catch {
    return undefined;
  } finally {
    if (fd !== undefined) {
      try {
        fs.closeSync(fd);
      } catch {
        // Ignore close errors.
      }
    }
  }
}

function emitLogLine(run: Invocation, rawLine: string): void {
  const clean = sanitizeTerminalText(rawLine.replace(/\r$/, ""), MAX_LINE_WIDTH);
  if (run.jsonFlag) {
    writeNdjson(run.stdout, { type: "log", command: "daemon", line: clean });
  } else {
    run.stdout.write(`${clean}\n`);
  }
}

/** `arc daemon logs [-n N] [--follow] [--json]`: what the daemon that `arc` started has written. */
export async function runDaemonLogs(run: Invocation): Promise<ExitCode> {
  const file = daemonLogPath(run.endpoint, run.env);
  const raw = typeof run.values.lines === "string" ? run.values.lines.trim() : undefined;
  const count = raw === undefined ? DEFAULT_LOG_LINES : Number(raw);
  if (!Number.isInteger(count) || count < 0) {
    return run.usageError("--lines must be a non-negative integer.");
  }

  const initial = readRange(file, 0);
  if (!initial) {
    const message =
      "No log yet. Logs exist for a daemon that arc started; a service keeps its own.";
    if (run.jsonFlag) {
      writeNdjson(run.stdout, { type: "log", command: "daemon", ok: true, empty: true, message });
    } else {
      run.stdout.write(`${message}\n`);
    }
    return EXIT_CODES.OK;
  }

  const text = initial.bytes.toString("utf8");
  const lines = text.split("\n");
  if (lines.at(-1) === "") {
    lines.pop();
  }
  for (const line of count === 0 ? [] : lines.slice(-count)) {
    emitLogLine(run, line);
  }
  if (!run.values.follow) {
    return EXIT_CODES.OK;
  }

  // Keep printing appended lines (preserving line breaks) until the user interrupts.
  let offset = initial.offset;
  let pending = "";
  const poll = () => {
    const chunk = readRange(file, offset);
    if (!chunk) {
      return;
    }
    if (chunk.offset < offset) {
      pending = "";
    }
    offset = chunk.offset;
    if (chunk.bytes.length === 0) {
      return;
    }
    const parts = (pending + chunk.bytes.toString("utf8")).split("\n");
    pending = parts.pop() ?? "";
    for (const part of parts) {
      emitLogLine(run, part);
    }
  };

  const timer = setInterval(poll, FOLLOW_POLL_MS);
  await new Promise<void>((resolve) => {
    let settled = false;
    const stop = () => {
      if (settled) {
        return;
      }
      settled = true;
      unregister();
      process.removeListener("SIGINT", stop);
      resolve();
    };
    const unregister = run.onInterrupt(stop);
    if (!run.io.registerSignals) {
      process.once("SIGINT", stop);
    }
  });
  clearInterval(timer);
  poll();
  if (pending.length > 0) {
    emitLogLine(run, pending);
  }
  return EXIT_CODES.OK;
}
