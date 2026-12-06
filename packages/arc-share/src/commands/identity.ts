import { sanitizeTerminalText } from "../escape.js";
import type {
  PairConfirmParams,
  PairConfirmResult,
  PairJoinParams,
  PairJoinResult,
  PairStartParams,
  PairStartResult,
  PairStatusResult,
  WhoamiResult,
} from "../ipc-types.js";
import { NO_TIMEOUT, UsageError } from "../runtime.js";
import type { DaemonCommandContext } from "./context.js";

export async function runWhoamiCommand(ctx: DaemonCommandContext): Promise<number> {
  const res = await ctx.client.call<WhoamiResult>("identity.whoami");
  if (ctx.jsonFlag) {
    ctx.writeNdjson(ctx.stdout, { type: "result", command: "whoami", ok: true, ...res });
  } else {
    ctx.stdout.write(
      `Handle:      ${sanitizeTerminalText(res.handle)}\n` +
        `Fingerprint: ${sanitizeTerminalText(res.identityFingerprint)}\n` +
        `Device:      ${sanitizeTerminalText(res.deviceName)}\n` +
        `Endpoint:    ${sanitizeTerminalText(res.endpointId)}\n` +
        `Addresses:   ${res.listenAddrs.length > 0 ? sanitizeTerminalText(res.listenAddrs.join(", ")) : "(relay/mDNS)"}\n` +
        `Contacts:    ${res.contactCount}\n`,
    );
  }
  return 0;
}

const PAIR_POLL_MS = 1_000;

function writeSecurityWords(ctx: DaemonCommandContext, res: PairStatusResult): void {
  if (!res.sessionId || res.status === "paired") {
    return;
  }
  ctx.stdout.write(
    `Peer: ${sanitizeTerminalText(res.peerHandle ?? "peer")}\n` +
      `SAS:  ${sanitizeTerminalText(res.sasWords.join(" "))}\n`,
  );
  if (res.status === "awaiting_sas") {
    ctx.stdout.write(
      `If both devices show the same words, run: arc pair confirm ${sanitizeTerminalText(res.sessionId)}\n` +
        "Otherwise add --reject.\n",
    );
  }
}

/** Waits for the other device and shows the security words this side has to compare. */
async function followHostPairing(ctx: DaemonCommandContext, expiresAtUnix: number): Promise<void> {
  ctx.stdout.write("Waiting for the other device...\n");
  let shown = "";
  while (Date.now() / 1_000 < expiresAtUnix) {
    const res = await ctx.client.call<PairStatusResult>("pair.status");
    if (res?.status === "paired") {
      ctx.stdout.write(`Paired with ${sanitizeTerminalText(res.peerHandle ?? "peer")}\n`);
      return;
    }
    if (res?.status === "awaiting_sas") {
      writeSecurityWords(ctx, res);
      return;
    }
    if (res?.status === "awaiting_peer" && res.sessionId !== shown) {
      shown = res.sessionId ?? "";
      writeSecurityWords(ctx, res);
    } else if (res?.status !== "waiting" && res?.status !== "awaiting_peer") {
      return;
    }
    await new Promise((resolve) => setTimeout(resolve, PAIR_POLL_MS));
  }
  ctx.stdout.write("The pairing code expired.\n");
}

export async function runPairCommand(
  ctx: DaemonCommandContext,
  positionals: string[],
  values: {
    peer?: unknown;
    "peer-addr"?: unknown;
    yes?: unknown;
    reject?: unknown;
  },
): Promise<number> {
  const arg1 = positionals[1];
  const arg2 = positionals[2];

  if (arg1 === "confirm") {
    if (!arg2) {
      throw new UsageError("pair confirm requires a <session-id> argument.");
    }
    const accept = !values.reject;
    const res = await ctx.client.call<PairConfirmResult, PairConfirmParams>("pair.confirm", {
      sessionId: arg2,
      accept,
    });
    if (ctx.jsonFlag) {
      ctx.writeNdjson(ctx.stdout, { type: "result", command: "pair", ok: true, ...res });
    } else if (res.saved) {
      ctx.stdout.write(`Paired with ${sanitizeTerminalText(res.peerHandle ?? "peer")}\n`);
    } else {
      ctx.stdout.write("Pairing aborted; no contact saved.\n");
    }
    return 0;
  }

  if (arg1 === "status") {
    const res = await ctx.client.call<PairStatusResult>("pair.status");
    if (ctx.jsonFlag) {
      ctx.writeNdjson(ctx.stdout, {
        type: "result",
        command: "pair",
        ok: true,
        ...res,
      });
    } else {
      ctx.stdout.write(`Status: ${sanitizeTerminalText(res.status)}\n`);
      writeSecurityWords(ctx, res);
    }
    return 0;
  }

  if (!arg1) {
    const res = await ctx.client.call<PairStartResult, PairStartParams>(
      "pair.start",
      values.yes ? { autoConfirmSas: true } : {},
    );
    if (ctx.jsonFlag) {
      ctx.writeNdjson(ctx.stdout, { type: "result", command: "pair", ok: true, ...res });
    } else {
      ctx.stdout.write(
        `Pairing code: ${sanitizeTerminalText(res.code)} (expires ${res.expiresAtUnix})\n` +
          `Endpoint ID:  ${sanitizeTerminalText(res.endpointId)}\n` +
          `URI:          ${sanitizeTerminalText(res.uri)}\n`,
      );
      await followHostPairing(ctx, res.expiresAtUnix);
    }
    return 0;
  }

  const peerEndpointId = typeof values.peer === "string" ? values.peer.trim() : "";
  if (!peerEndpointId) {
    throw new UsageError("pair <code> requires --peer <endpoint-id>.");
  }
  const peerAddr = typeof values["peer-addr"] === "string" ? values["peer-addr"].trim() : undefined;
  // Only an explicit --yes skips comparing the security words.
  const autoConfirmSas = Boolean(values.yes);

  const res = await ctx.client.call<PairJoinResult, PairJoinParams>(
    "pair.join",
    { code: arg1, peerEndpointId, ...(peerAddr ? { peerAddr } : {}), autoConfirmSas },
    NO_TIMEOUT,
  );

  if (ctx.jsonFlag) {
    ctx.writeNdjson(ctx.stdout, { type: "result", command: "pair", ok: true, ...res });
  } else {
    ctx.stdout.write(
      `Peer: ${sanitizeTerminalText(res.peerHandle)} (${sanitizeTerminalText(res.peerFingerprint)})\n` +
        `SAS:  ${sanitizeTerminalText(res.sasWords.join(" "))}\n` +
        `Status: ${sanitizeTerminalText(res.status)}${res.status === "awaiting_sas" ? ` (run: arc pair confirm ${sanitizeTerminalText(res.sessionId)})` : ""}\n`,
    );
  }
  return 0;
}
