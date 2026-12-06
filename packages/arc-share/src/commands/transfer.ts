import path from "node:path";
import { sanitizeTerminalText } from "../escape.js";
import type {
  GetParams,
  GetResult,
  RecvParams,
  RecvResult,
  SendParams,
  SendResult,
} from "../ipc-types.js";
import { attachNotificationPrinter, writeNdjson } from "../output.js";
import { runReceiveLoop } from "../recv-loop.js";
import { askOnTerminal, EXIT_CODES, type ExitCode, NO_TIMEOUT } from "../runtime.js";
import type { Invocation } from "./context.js";

/** `arc send <path…>`. */
export async function runSendCommand(run: Invocation): Promise<ExitCode> {
  const { stdout, version, jsonFlag, values, positionals } = run;
  const { lanOnly: lanOnlyFlag, forceRelay: forceRelayFlag, relayUrl: relayUrlFlag } = run.network;

  const targets = positionals.slice(1);
  if (targets.length === 0) {
    return run.usageError("send requires a <path> argument.");
  }

  const params: SendParams = {
    paths: targets.map((target) => path.resolve(target)),
    ...(typeof values.to === "string" ? { to: values.to } : {}),
    ...(typeof values.note === "string" ? { note: values.note } : {}),
    ...(values.approve ? { approve: true } : {}),
    ...(lanOnlyFlag ? { lanOnly: true } : {}),
    ...(forceRelayFlag ? { forceRelay: true } : {}),
    ...(relayUrlFlag ? { relayUrl: relayUrlFlag } : {}),
  };

  const client = await run.connect();
  const detach = attachNotificationPrinter(client, stdout, "send", jsonFlag);
  try {
    await client.handshake(version);
    const result = await client.call<SendResult, SendParams>("send", params, NO_TIMEOUT);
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
      if (result.state === "deferred") {
        stdout.write("The peer is offline; the offer is saved and will be retried.\n");
      }
    }
    return result.state === "declined" ? EXIT_CODES.DECLINED : EXIT_CODES.OK;
  } finally {
    detach();
    client.close();
  }
}

/** `arc get <ticket>`. */
export async function runGetCommand(run: Invocation): Promise<ExitCode> {
  const { stdout, version, jsonFlag, values, positionals } = run;
  const { lanOnly: lanOnlyFlag, forceRelay: forceRelayFlag, relayUrl: relayUrlFlag } = run.network;

  const ticket = positionals[1];
  if (!ticket) {
    return run.usageError("get requires a <ticket> argument.");
  }

  const params: GetParams = {
    ticket,
    ...(typeof values.out === "string" ? { outDir: path.resolve(values.out) } : {}),
    ...(lanOnlyFlag ? { lanOnly: true } : {}),
    ...(forceRelayFlag ? { forceRelay: true } : {}),
    ...(relayUrlFlag ? { relayUrl: relayUrlFlag } : {}),
  };

  const client = await run.connect();
  const detach = attachNotificationPrinter(client, stdout, "get", jsonFlag);
  try {
    await client.handshake(version);
    const result = await client.call<GetResult, GetParams>("get", params, NO_TIMEOUT);
    if (jsonFlag) {
      writeNdjson(stdout, { type: "result", command: "get", ok: true, ...result });
    } else {
      stdout.write(
        `Received ${result.filesReceived} file(s) (${result.bytesReceived} bytes) into ${sanitizeTerminalText(result.outDir)}\n`,
      );
    }
    return EXIT_CODES.OK;
  } finally {
    detach();
    client.close();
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
  const detach = attachNotificationPrinter(client, stdout, "recv", jsonFlag);
  try {
    await client.handshake(version);
    // With someone at the terminal, stay open and ask about each offer.
    if (isTTY && !jsonFlag && (io.ask || process.stdin.isTTY)) {
      await runReceiveLoop({
        client,
        stdout,
        ask: io.ask ?? askOnTerminal,
        outDir: params.outDir,
        auto: Boolean(values.auto),
      });
      return EXIT_CODES.OK;
    }
    const result = await client.call<RecvResult, RecvParams>("recv", params, NO_TIMEOUT);
    if (jsonFlag) {
      writeNdjson(stdout, { type: "result", command: "recv", ok: true, ...result });
    } else {
      stdout.write(
        `Receive loop finished (completed=${result.transfersCompleted}, active=${result.active})\n`,
      );
    }
    return EXIT_CODES.OK;
  } finally {
    detach();
    client.close();
  }
}
