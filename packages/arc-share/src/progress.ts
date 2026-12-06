import { sanitizeTerminalText } from "./escape.js";
import type {
  JsonRpcNotification,
  OfferChangedEvent,
  RouteChangedEvent,
  TransferProgressEvent,
} from "./ipc-types.js";
import { writeNdjson } from "./output.js";
import type { IpcConnectionLike } from "./runtime.js";

/** Without a terminal, a running transfer gets at most one line per this period. */
const PLAIN_LINE_EVERY_MS = 2_000;

/** Returns to the start of the line and clears it. */
const CLEAR_LINE = "\r\x1b[2K";

const UNITS = ["B", "KB", "MB", "GB", "TB"] as const;

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) {
    return "0 B";
  }
  const unit = Math.min(UNITS.length - 1, Math.floor(Math.log2(bytes) / 10));
  const value = bytes / 1024 ** unit;
  return unit === 0 ? `${Math.round(value)} B` : `${value.toFixed(1)} ${UNITS[unit]}`;
}

function formatEta(seconds: number): string {
  const total = Math.max(0, Math.floor(seconds));
  if (total < 60) {
    return `${total}s`;
  }
  if (total < 3600) {
    return `${Math.floor(total / 60)}m${total % 60}s`;
  }
  return `${Math.floor(total / 3600)}h${Math.floor((total % 3600) / 60)}m`;
}

function finite(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}

function text(value: unknown, fallback: string): string {
  return typeof value === "string" ? sanitizeTerminalText(value) : fallback;
}

/** One human-readable line for a `transfer.progress` payload. */
function formatProgress(params: Partial<TransferProgressEvent>): string {
  const parts = [`[${text(params.transferId, "")}] ${text(params.state, "progress")}`];
  const done = finite(params.bytesTransferred);
  const total = finite(params.totalBytes);
  if (done !== undefined && total !== undefined && total > 0) {
    parts.push(`${Math.min(100, Math.max(0, Math.floor((done / total) * 100)))}%`);
  }
  if (typeof params.route === "string" && params.route.length > 0) {
    parts.push(`route=${sanitizeTerminalText(params.route)}`);
  }
  const rate = finite(params.throughputBytesPerSec);
  if (rate !== undefined) {
    parts.push(`${formatBytes(rate)}/s`);
  }
  const eta = finite(params.etaSecs);
  if (params.stalled === true) {
    parts.push("stalled");
  } else if (eta !== undefined) {
    parts.push(`eta=${formatEta(eta)}`);
  }
  if (done !== undefined && total !== undefined && total > 0) {
    parts.push(`(${formatBytes(done)} of ${formatBytes(total)})`);
  }
  return parts.join(" ");
}

function formatRouteChange(params: Partial<RouteChangedEvent>): string {
  const to = text(params.toRoute, "unknown");
  const peer = typeof params.peerId === "string" ? params.peerId.slice(0, 12) : "peer";
  const rtt = finite(params.rttMs);
  const suffix = rtt === undefined ? "" : ` (${Math.max(0, Math.round(rtt))}ms)`;
  const change =
    params.upgraded && typeof params.fromRoute === "string"
      ? `route upgraded: ${sanitizeTerminalText(params.fromRoute)} -> ${to}`
      : `route=${to}`;
  return `[${sanitizeTerminalText(peer)}] ${change}${suffix}`;
}

export interface PrinterOptions {
  command: string;
  jsonFlag: boolean;
  /** Redraw one status line instead of printing a line per update. */
  isTTY: boolean;
  now?: () => number;
}

export interface Printer {
  /** Finishes a redrawn status line so that other output starts on its own line. */
  endStatusLine: () => void;
  /** Ends the status line and stops printing; calling it again does nothing. */
  detach: () => void;
}

/** Prints daemon notifications while a command runs. */
export function attachNotificationPrinter(
  client: IpcConnectionLike,
  stdout: { write: (chunk: string) => unknown },
  options: PrinterOptions,
): Printer {
  const { command, jsonFlag, isTTY, now = Date.now } = options;
  const lastLine = new Map<string, { state: string; at: number }>();
  let statusLineOpen = false;

  const endStatusLine = () => {
    if (statusLineOpen) {
      stdout.write("\n");
      statusLineOpen = false;
    }
  };
  const line = (content: string) => {
    endStatusLine();
    stdout.write(`${content}\n`);
  };
  const progress = (params: Partial<TransferProgressEvent>) => {
    if (isTTY) {
      stdout.write(`${CLEAR_LINE}${formatProgress(params)}`);
      statusLineOpen = true;
      return;
    }
    const id = text(params.transferId, "");
    const state = text(params.state, "");
    const previous = lastLine.get(id);
    const finished = params.bytesTransferred === params.totalBytes;
    if (previous?.state === state && !finished && now() - previous.at < PLAIN_LINE_EVERY_MS) {
      return;
    }
    lastLine.set(id, { state, at: now() });
    line(formatProgress(params));
  };

  const print = (notification: JsonRpcNotification) => {
    if (jsonFlag) {
      writeNdjson(stdout, {
        type: "event",
        command,
        method: notification.method,
        ...(notification.seq !== undefined ? { seq: notification.seq } : {}),
        ...(notification.params !== undefined ? { params: notification.params } : {}),
      });
      return;
    }
    const params = (notification.params ?? {}) as Record<string, unknown>;
    if (notification.method === "transfer.progress") {
      progress(params as Partial<TransferProgressEvent>);
    } else if (notification.method === "route.changed") {
      line(formatRouteChange(params as Partial<RouteChangedEvent>));
    } else if (notification.method === "transfer.done") {
      endStatusLine();
    } else if (notification.method === "offer.changed") {
      const offer = params as Partial<OfferChangedEvent>;
      const reason = typeof offer.reason === "string" ? `: ${text(offer.reason, "")}` : "";
      line(`[${text(offer.offerId, "")}] offer ${text(offer.state, "changed")}${reason}`);
    }
  };

  const unsubscribe = client.onNotification(print);
  return {
    endStatusLine,
    detach: () => {
      unsubscribe();
      endStatusLine();
    },
  };
}
