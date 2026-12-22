import fs from "node:fs";
import path from "node:path";
import { sanitizeTerminalText } from "../escape.js";
import type { SendParams, SendResult } from "../ipc-types.js";
import { writeNdjson } from "../output.js";
import { parseRateBytesPerSec } from "../rate.js";
import { EXIT_CODES, type ExitCode, NO_TIMEOUT } from "../runtime.js";
import type { Invocation } from "./context.js";

const DEFAULT_DEBOUNCE_MS = 750;
const IGNORED_SEGMENTS = new Set([".git", ".arc-tmp", "node_modules", ".DS_Store"]);

function shouldIgnoreEvent(filename: string | null): boolean {
  if (!filename) return false;
  const parts = filename.split(/[/\\]/);
  return parts.some((p) => IGNORED_SEGMENTS.has(p));
}

/** `arc watch <dir> [--to <peer>] [--note <text>] [--debounce-ms <N>] [--limit-rate <rate>]`. */
export async function runWatchCommand(run: Invocation): Promise<ExitCode> {
  const { stdout, stderr, version, jsonFlag, values, positionals } = run;
  const target = positionals[1];
  if (!target) {
    return run.usageError("watch requires a <dir> argument.");
  }
  const absDir = path.resolve(target);
  if (!fs.existsSync(absDir) || !fs.statSync(absDir).isDirectory()) {
    return run.usageError(`watch target must be an existing directory: ${absDir}`);
  }

  let debounceMs = DEFAULT_DEBOUNCE_MS;
  if (typeof values["debounce-ms"] === "string") {
    const parsed = Number(values["debounce-ms"]);
    if (!Number.isSafeInteger(parsed) || parsed < 50 || parsed > 60_000) {
      return run.usageError("--debounce-ms must be between 50 and 60000.");
    }
    debounceMs = parsed;
  }

  let limitRateBps: number | undefined;
  if (typeof values["limit-rate"] === "string") {
    limitRateBps = parseRateBytesPerSec(values["limit-rate"]);
    if (limitRateBps === undefined) {
      return run.usageError(`Invalid --limit-rate "${values["limit-rate"]}".`);
    }
  }

  const client = await run.connect();
  try {
    await client.handshake(version);

    const shareNow = async (reason: string): Promise<void> => {
      const params: SendParams = {
        paths: [absDir],
        ...(typeof values.to === "string" ? { to: values.to } : {}),
        ...(typeof values.note === "string" ? { note: values.note } : {}),
        ...(values.approve ? { approve: true } : {}),
        ...(limitRateBps !== undefined ? { limitRateBps } : {}),
        ...(run.network.lanOnly ? { lanOnly: true } : {}),
        ...(run.network.forceRelay ? { forceRelay: true } : {}),
        ...(run.network.relayUrl ? { relayUrl: run.network.relayUrl } : {}),
      };
      const result = await client.call<SendResult, SendParams>("send", params, NO_TIMEOUT);
      if (jsonFlag) {
        writeNdjson(stdout, { type: "watch", reason, ok: true, ...result });
      } else {
        const ticketPart = result.ticket ? ` ticket=${sanitizeTerminalText(result.ticket)}` : "";
        stdout.write(
          `[watch] ${sanitizeTerminalText(reason)} -> ${sanitizeTerminalText(result.transferId)} (${result.state})${ticketPart}\n`,
        );
      }
    };

    await shareNow("initial");
    if (!jsonFlag) {
      stdout.write(`Watching ${sanitizeTerminalText(absDir)} for changes (Ctrl+C to stop)...\n`);
    }

    let timer: ReturnType<typeof setTimeout> | undefined;
    let inFlight = false;
    let pendingReason: string | undefined;

    const flush = async (reason: string) => {
      if (inFlight) {
        pendingReason = reason;
        return;
      }
      inFlight = true;
      try {
        await shareNow(reason);
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        if (jsonFlag) {
          writeNdjson(stdout, { type: "watch_error", ok: false, message: msg });
        } else {
          stderr.write(`[watch] error: ${sanitizeTerminalText(msg)}\n`);
        }
      } finally {
        inFlight = false;
        if (pendingReason !== undefined) {
          const next = pendingReason;
          pendingReason = undefined;
          void flush(next);
        }
      }
    };

    await new Promise<void>((resolve) => {
      const watcher = fs.watch(absDir, { recursive: true }, (_event, filename) => {
        const name = typeof filename === "string" ? filename : null;
        if (shouldIgnoreEvent(name)) return;
        if (timer) clearTimeout(timer);
        timer = setTimeout(() => {
          void flush(name ? `changed:${name}` : "changed");
        }, debounceMs);
      });
      const stop = () => {
        if (timer) clearTimeout(timer);
        watcher.close();
        resolve();
      };
      const detachInterrupt = run.onInterrupt(stop);
      watcher.on("error", () => {
        detachInterrupt();
        stop();
      });
    });

    return EXIT_CODES.OK;
  } finally {
    client.close();
  }
}
