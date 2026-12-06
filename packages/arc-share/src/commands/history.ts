import path from "node:path";
import { sanitizeTerminalText } from "../escape.js";
import type {
  HistoryParams,
  HistoryResult,
  TransferControlParams,
  TransferControlResult,
  VerifyParams,
  VerifyResult,
} from "../ipc-types.js";
import { colorize, writeNdjson } from "../output.js";
import { EXIT_CODES, type ExitCode, NO_TIMEOUT } from "../runtime.js";
import type { Invocation } from "./context.js";

/** `arc verify <path>`. */
export async function runVerifyCommand(run: Invocation): Promise<ExitCode> {
  const { stdout, stderr, version, jsonFlag, useColor, positionals } = run;

  const targetPath = positionals[1];
  if (!targetPath) {
    return run.usageError("verify requires a <path> argument.");
  }

  const client = await run.connect();
  try {
    await client.handshake(version);
    const result = await client.call<VerifyResult, VerifyParams>(
      "verify",
      { path: path.resolve(targetPath) },
      NO_TIMEOUT,
    );
    if (jsonFlag) {
      writeNdjson(stdout, { type: "result", command: "verify", ...result });
    } else if (result.ok) {
      stdout.write(
        `${colorize("OK", "32", useColor)}: ${sanitizeTerminalText(result.path)} (${result.bytes} bytes, blake3=${sanitizeTerminalText(result.actualHash)})\n`,
      );
    } else {
      stderr.write(
        `${colorize("FAIL", "31", useColor)}: ${sanitizeTerminalText(result.path)}: ${sanitizeTerminalText(result.message)}\n`,
      );
    }
    return result.ok ? EXIT_CODES.OK : EXIT_CODES.INTEGRITY;
  } finally {
    client.close();
  }
}

/** `arc history`. */
export async function runHistoryCommand(run: Invocation): Promise<ExitCode> {
  const { stdout, version, jsonFlag, values } = run;

  let limit: number | undefined;
  if (typeof values.limit === "string") {
    const rawLimit = values.limit.trim();
    if (!/^\d+$/.test(rawLimit)) {
      return run.usageError("--limit must be a non-negative integer.");
    }
    const parsedLimit = Number.parseInt(rawLimit, 10);
    if (!Number.isSafeInteger(parsedLimit) || parsedLimit > 0xffff_ffff) {
      return run.usageError("--limit must fit within an unsigned 32-bit integer.");
    }
    limit = parsedLimit;
  }

  const search = typeof values.search === "string" ? values.search.trim().toLowerCase() : "";
  // A search looks through everything the daemon keeps, not just the newest rows.
  const params: HistoryParams = search ? {} : limit !== undefined ? { limit } : {};
  const client = await run.connect();
  try {
    await client.handshake(version);
    const found = await client.call<HistoryResult, HistoryParams>("history", params);
    const matches = search
      ? found.entries.filter((entry) =>
          [
            entry.peerOrTicket,
            entry.destPath,
            entry.transferId,
            entry.status,
            entry.direction,
          ].some((field) => field.toLowerCase().includes(search)),
        )
      : found.entries;
    const result = { ...found, entries: limit !== undefined ? matches.slice(0, limit) : matches };
    if (jsonFlag) {
      writeNdjson(stdout, {
        type: "result",
        command: "history",
        ok: true,
        entries: result.entries,
      });
    } else if (result.entries.length === 0) {
      stdout.write(search ? "No history matches that search.\n" : "No transfer history.\n");
    } else {
      for (const entry of result.entries) {
        stdout.write(
          `[${sanitizeTerminalText(entry.status)}] ${sanitizeTerminalText(entry.transferId)} (${sanitizeTerminalText(entry.direction)}) ${entry.totalBytes} bytes -> ${sanitizeTerminalText(entry.destPath)}\n`,
        );
      }
    }
    return EXIT_CODES.OK;
  } finally {
    client.close();
  }
}

/** `arc pause|resume|cancel <id>`. */
export async function runControlCommand(run: Invocation): Promise<ExitCode> {
  const { stdout, version, jsonFlag, positionals, command } = run;

  const transferId = positionals[1];
  if (!transferId) {
    return run.usageError(`${command} requires a <transfer-id> argument.`);
  }

  const client = await run.connect();
  try {
    await client.handshake(version);
    const result = await client.call<TransferControlResult, TransferControlParams>(command, {
      transferId,
    });
    if (jsonFlag) {
      writeNdjson(stdout, { type: "result", command, ok: true, ...result });
    } else {
      stdout.write(
        `Transfer ${sanitizeTerminalText(result.transferId)} (${sanitizeTerminalText(result.state)})\n`,
      );
    }
    return EXIT_CODES.OK;
  } finally {
    client.close();
  }
}
