import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { MAX_CLIPBOARD_BYTES, readOsClipboard, writeOsClipboard } from "../clipboard.js";
import { sanitizeTerminalText } from "../escape.js";
import type {
  GetParams,
  GetResult,
  RecvParams,
  RecvResult,
  SendParams,
  SendResult,
} from "../ipc-types.js";
import { writeNdjson } from "../output.js";
import { attachNotificationPrinter } from "../progress.js";
import { parseRateBytesPerSec } from "../rate.js";
import { runReceiveLoop } from "../recv-loop.js";
import { askOnTerminal, EXIT_CODES, type ExitCode, NO_TIMEOUT } from "../runtime.js";
import { watchSendEnd } from "../send-wait.js";
import type { Invocation } from "./context.js";

function parseLimitRate(raw: string | undefined): number | undefined | "invalid" {
  if (raw === undefined) return undefined;
  const parsed = parseRateBytesPerSec(raw);
  return parsed === undefined ? "invalid" : parsed;
}

/** `arc send <path…> | --clipboard`. */
export async function runSendCommand(run: Invocation): Promise<ExitCode> {
  const { stdout, version, jsonFlag, values, positionals, isTTY, io } = run;
  const { lanOnly: lanOnlyFlag, forceRelay: forceRelayFlag, relayUrl: relayUrlFlag } = run.network;

  const limitRate = parseLimitRate(
    typeof values["limit-rate"] === "string" ? values["limit-rate"] : undefined,
  );
  if (limitRate === "invalid") {
    return run.usageError(`Invalid --limit-rate "${String(values["limit-rate"])}".`);
  }

  let targets = positionals.slice(1);
  let clipboardStageDir: string | undefined;
  if (values.clipboard) {
    if (targets.length > 0) {
      return run.usageError("Do not combine file paths with --clipboard.");
    }
    const text = (io.readClipboard ?? readOsClipboard)();
    if (text.length === 0) {
      return run.usageError("Clipboard is empty; copy text first or pass a file path.");
    }
    if (Buffer.byteLength(text, "utf8") > MAX_CLIPBOARD_BYTES) {
      return run.usageError(`Clipboard text exceeds ${MAX_CLIPBOARD_BYTES} bytes.`);
    }
    clipboardStageDir = fs.mkdtempSync(path.join(os.tmpdir(), "arc-clip-send-"));
    const clipFile = path.join(clipboardStageDir, "clipboard.txt");
    fs.writeFileSync(clipFile, text, "utf8");
    targets = [clipFile];
  } else if (targets.length === 0) {
    return run.usageError("send requires a <path> argument (or --clipboard).");
  }

  const params: SendParams = {
    paths: targets.map((target) => path.resolve(target)),
    ...(typeof values.to === "string" ? { to: values.to } : {}),
    ...(typeof values.note === "string" ? { note: values.note } : {}),
    ...(values.approve ? { approve: true } : {}),
    ...(limitRate !== undefined ? { limitRateBps: limitRate } : {}),
    ...(lanOnlyFlag ? { lanOnly: true } : {}),
    ...(forceRelayFlag ? { forceRelay: true } : {}),
    ...(relayUrlFlag ? { relayUrl: relayUrlFlag } : {}),
  };

  const client = await run.connect();
  const printer = attachNotificationPrinter(client, stdout, { command: "send", jsonFlag, isTTY });
  const sendEnd = values.wait ? watchSendEnd(client) : undefined;
  try {
    await client.handshake(version);
    if (isTTY && !jsonFlag) {
      stdout.write("Preparing files...\n");
    }
    const result = await client.call<SendResult, SendParams>("send", params, NO_TIMEOUT);
    printer.endStatusLine();
    if (jsonFlag) {
      writeNdjson(stdout, { type: "result", command: "send", ok: true, ...result });
    } else {
      const safeId = sanitizeTerminalText(result.transferId);
      const safeTicket = result.ticket ? sanitizeTerminalText(result.ticket) : undefined;
      stdout.write(
        safeTicket
          ? `Transfer ${safeId} (${result.state}) ticket=${safeTicket}\n`
          : `Transfer ${safeId} (${result.state})\n`,
      );
      if (values.approve) {
        stdout.write(
          `Approval required: run \`arc approvals allow ${safeId}\` when your peer connects.\n`,
        );
      }
      if (result.state === "deferred") {
        stdout.write("The peer is offline; the offer is saved and will be retried.\n");
      }
    }
    if (result.state === "declined") {
      return EXIT_CODES.DECLINED;
    }
    if (!sendEnd || result.state === "completed") {
      return EXIT_CODES.OK;
    }
    if (!jsonFlag) {
      stdout.write("Waiting for the peer to download (Ctrl+C stops waiting, not the share)...\n");
    }
    const end = await sendEnd.wait(result.transferId);
    printer.endStatusLine();
    if (jsonFlag) {
      writeNdjson(stdout, {
        type: "end",
        command: "send",
        ok: end.exitCode === EXIT_CODES.OK,
        transferId: result.transferId,
        exitCode: end.exitCode,
        message: end.summary,
      });
    } else {
      stdout.write(`${end.summary}\n`);
    }
    return end.exitCode;
  } finally {
    sendEnd?.stop();
    printer.detach();
    client.close();
  }
}

/** `arc get <ticket> [--out <dir>] [--clipboard] [--limit-rate <rate>]`. */
export async function runGetCommand(run: Invocation): Promise<ExitCode> {
  const { stdout, version, jsonFlag, values, positionals, isTTY, io } = run;
  const { lanOnly: lanOnlyFlag, forceRelay: forceRelayFlag, relayUrl: relayUrlFlag } = run.network;

  const ticket = positionals[1];
  if (!ticket) {
    return run.usageError("get requires a <ticket> argument.");
  }

  const limitRate = parseLimitRate(
    typeof values["limit-rate"] === "string" ? values["limit-rate"] : undefined,
  );
  if (limitRate === "invalid") {
    return run.usageError(`Invalid --limit-rate "${String(values["limit-rate"])}".`);
  }

  let clipTempDir: string | undefined;
  let resolvedOut: string | undefined;
  if (typeof values.out === "string") {
    resolvedOut = path.resolve(values.out);
  } else if (values.clipboard) {
    clipTempDir = fs.mkdtempSync(path.join(os.tmpdir(), "arc-clip-get-"));
    resolvedOut = clipTempDir;
  }

  const params: GetParams = {
    ticket,
    ...(resolvedOut !== undefined ? { outDir: resolvedOut } : {}),
    ...(limitRate !== undefined ? { limitRateBps: limitRate } : {}),
    ...(lanOnlyFlag ? { lanOnly: true } : {}),
    ...(forceRelayFlag ? { forceRelay: true } : {}),
    ...(relayUrlFlag ? { relayUrl: relayUrlFlag } : {}),
  };

  const client = await run.connect();
  const printer = attachNotificationPrinter(client, stdout, { command: "get", jsonFlag, isTTY });
  try {
    await client.handshake(version);
    const result = await client.call<GetResult, GetParams>("get", params, NO_TIMEOUT);
    printer.endStatusLine();

    let copiedToClipboard = false;
    if (
      values.clipboard &&
      result.filesReceived === 1 &&
      result.bytesReceived <= MAX_CLIPBOARD_BYTES
    ) {
      const entries = fs.readdirSync(result.outDir, { withFileTypes: true });
      const firstFile = entries.find((e) => e.isFile());
      if (firstFile) {
        const text = fs.readFileSync(path.join(result.outDir, firstFile.name), "utf8");
        (io.writeClipboard ?? writeOsClipboard)(text);
        copiedToClipboard = true;
      }
    }

    if (jsonFlag) {
      writeNdjson(stdout, {
        type: "result",
        command: "get",
        ok: true,
        ...result,
        ...(copiedToClipboard ? { copiedToClipboard: true } : {}),
      });
    } else {
      const dedupNote =
        result.dedupBytes && result.dedupBytes > 0
          ? ` (reused ${result.dedupBytes} bytes locally via dedup)`
          : "";
      const clipNote = copiedToClipboard ? " and copied to clipboard" : "";
      stdout.write(
        `Received ${result.filesReceived} file(s) (${result.bytesReceived} bytes) into ${sanitizeTerminalText(result.outDir)}${dedupNote}${clipNote}\n`,
      );
    }
    return EXIT_CODES.OK;
  } finally {
    printer.detach();
    client.close();
    if (clipTempDir) {
      fs.rmSync(clipTempDir, { recursive: true, force: true });
    }
  }
}

/** `arc recv`. */
export async function runRecvCommand(run: Invocation): Promise<ExitCode> {
  const { stdout, version, jsonFlag, values, io, isTTY } = run;

  const params: RecvParams = {
    ...(typeof values.out === "string" ? { outDir: path.resolve(values.out) } : {}),
    ...(values.auto ? { auto: true } : {}),
  };

  const client = await run.connect();
  const printer = attachNotificationPrinter(client, stdout, { command: "recv", jsonFlag, isTTY });
  try {
    await client.handshake(version);
    // With someone at the terminal, stay open and ask about each offer.
    if (isTTY && !jsonFlag && (io.ask || process.stdin.isTTY)) {
      await runReceiveLoop({
        client,
        stdout,
        ask: io.ask ?? askOnTerminal,
        endStatusLine: printer.endStatusLine,
        outDir: params.outDir,
        auto: Boolean(values.auto),
      });
      return EXIT_CODES.OK;
    }
    const result = await client.call<RecvResult, RecvParams>("recv", params, NO_TIMEOUT);
    printer.endStatusLine();
    if (jsonFlag) {
      writeNdjson(stdout, { type: "result", command: "recv", ok: true, ...result });
    } else {
      stdout.write(
        `Receive loop finished (completed=${result.transfersCompleted}, active=${result.active})\n`,
      );
    }
    return EXIT_CODES.OK;
  } finally {
    printer.detach();
    client.close();
  }
}
