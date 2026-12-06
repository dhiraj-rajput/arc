import path from "node:path";
import { isDaemonNotRunning, stopDaemon } from "./daemon-control.js";
import { sanitizeTerminalText } from "./escape.js";
import type {
  ContactRevokeParams,
  ContactRevokeResult,
  ContactSummary,
  ContactsListResult,
  ContactTrustParams,
  DaemonServiceParams,
  DaemonServiceResult,
  GetResult,
  OfferRespondParams,
  OffersListResult,
  PairConfirmParams,
  PairConfirmResult,
  PairJoinParams,
  PairJoinResult,
  PairStartParams,
  PairStartResult,
  PairStatusResult,
  WhoamiResult,
} from "./ipc-types.js";
import { type IpcConnectionLike, NO_TIMEOUT, UsageError } from "./runtime.js";
import { checkForUpdate, defaultRunInstaller, type RunInstallerFn } from "./update.js";

interface StreamTarget {
  write: (chunk: string) => unknown;
}

interface CommandContext {
  stdout: StreamTarget;
  stderr: StreamTarget;
  env: NodeJS.ProcessEnv;
  version: string;
  jsonFlag: boolean;
  client: IpcConnectionLike;
  writeNdjson: (stream: StreamTarget, payload: Record<string, unknown>) => void;
}

const BYTE_UNITS: Record<string, number> = {
  "": 1,
  k: 1_000,
  m: 1_000_000,
  g: 1_000_000_000,
  t: 1_000_000_000_000,
  ki: 1024,
  mi: 1024 ** 2,
  gi: 1024 ** 3,
  ti: 1024 ** 4,
};

function parseByteSize(text: string): number | undefined {
  const match = /^(\d+)\s*([kmgt]i?)?b?$/i.exec(text.trim());
  if (!match) {
    return undefined;
  }
  const bytes = Number(match[1]) * (BYTE_UNITS[(match[2] ?? "").toLowerCase()] ?? Number.NaN);
  return Number.isSafeInteger(bytes) ? bytes : undefined;
}

async function currentTrustMode(
  ctx: CommandContext,
  target: string,
): Promise<ContactTrustParams["mode"]> {
  const res = await ctx.client.call<ContactsListResult>("contacts.list");
  const wanted = target.replace(/^@/, "").toLowerCase();
  const contact = res.contacts?.find(
    (c) =>
      c.handle.replace(/^@/, "").toLowerCase() === wanted ||
      c.fingerprint.toLowerCase().startsWith(wanted),
  );
  return (contact?.trustMode as ContactTrustParams["mode"] | undefined) ?? "ask";
}

export async function runWhoamiCommand(ctx: CommandContext): Promise<number> {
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

function writeSecurityWords(ctx: CommandContext, res: PairStatusResult): void {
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
async function followHostPairing(ctx: CommandContext, expiresAtUnix: number): Promise<void> {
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
  ctx: CommandContext,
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

export async function runContactsCommand(
  ctx: CommandContext,
  positionals: string[],
  values: {
    ask?: unknown;
    "auto-accept"?: unknown;
    block?: unknown;
    "max-bytes"?: unknown;
    out?: unknown;
    "fully-trusted"?: unknown;
    device?: unknown;
  },
): Promise<number> {
  const action = positionals[1] ?? "ls";

  if (action === "ls") {
    const res = await ctx.client.call<ContactsListResult>("contacts.list");
    if (ctx.jsonFlag) {
      ctx.writeNdjson(ctx.stdout, { type: "result", command: "contacts", ok: true, ...res });
    } else if (res.contacts.length === 0) {
      ctx.stdout.write("No paired contacts.\n");
    } else {
      for (const c of res.contacts) {
        ctx.stdout.write(
          `${sanitizeTerminalText(c.handle)} [${sanitizeTerminalText(c.trustMode)}] devices=${c.deviceCount} fp=${sanitizeTerminalText(c.fingerprint.slice(0, 16))}...\n`,
        );
      }
    }
    return 0;
  }

  if (action === "trust" || action === "block") {
    const target = positionals[2];
    if (!target) {
      throw new UsageError(`contacts ${action} requires a <target> handle or fingerprint.`);
    }
    let mode: ContactTrustParams["mode"] | undefined;
    if (action === "block" || values.block) {
      mode = "block";
    } else if (values["auto-accept"]) {
      mode = "auto-accept";
    } else if (values.ask) {
      mode = "ask";
    }
    // Changing limits alone must not silently reset the trust mode.
    mode ??= await currentTrustMode(ctx, target);

    let maxBytes: number | undefined;
    if (typeof values["max-bytes"] === "string") {
      maxBytes = parseByteSize(values["max-bytes"]);
      if (maxBytes === undefined) {
        throw new UsageError("--max-bytes must be a size such as 500000, 200MB or 10GiB.");
      }
    }

    const params: ContactTrustParams = {
      target,
      mode,
      ...(maxBytes !== undefined ? { maxBytes } : {}),
      ...(typeof values.out === "string" ? { destDir: path.resolve(values.out) } : {}),
      ...(values["fully-trusted"] ? { fullyTrusted: true } : {}),
    };
    const updated = await ctx.client.call<ContactSummary, ContactTrustParams>(
      "contacts.trust",
      params,
    );
    if (ctx.jsonFlag) {
      ctx.writeNdjson(ctx.stdout, {
        type: "result",
        command: "contacts",
        action,
        ok: true,
        contact: updated,
      });
    } else {
      ctx.stdout.write(
        `Updated ${sanitizeTerminalText(updated.handle)} -> mode=${sanitizeTerminalText(updated.trustMode)}\n`,
      );
    }
    return 0;
  }

  if (action === "rm" || action === "revoke" || action === "revoke-device") {
    const target = positionals[2];
    if (!target) {
      throw new UsageError(`contacts ${action} requires a <target> handle or fingerprint.`);
    }
    const devicePub = typeof values.device === "string" ? values.device.trim() : undefined;
    if (action === "revoke-device" && !devicePub) {
      throw new UsageError("contacts revoke-device requires --device <id>.");
    }
    const res = await ctx.client.call<ContactRevokeResult, ContactRevokeParams>("contacts.revoke", {
      target,
      ...(devicePub ? { devicePub } : {}),
    });
    if (ctx.jsonFlag) {
      ctx.writeNdjson(ctx.stdout, {
        type: "result",
        command: "contacts",
        action,
        ok: true,
        ...res,
      });
    } else {
      ctx.stdout.write(
        `Revoked ${sanitizeTerminalText(target)} (aborted=${res.abortedTransfers})\n`,
      );
    }
    return 0;
  }

  throw new UsageError(`Unknown contacts subcommand "${sanitizeTerminalText(action)}".`);
}

export async function runOffersCommand(
  ctx: CommandContext,
  positionals: string[],
  values: { out?: unknown; reason?: unknown },
): Promise<number> {
  const action = positionals[1] ?? "ls";

  if (action === "ls") {
    const res = await ctx.client.call<OffersListResult>("offers.list");
    if (ctx.jsonFlag) {
      ctx.writeNdjson(ctx.stdout, { type: "result", command: "offers", ok: true, ...res });
    } else if (res.offers.length === 0) {
      ctx.stdout.write("No pending offers.\n");
    } else {
      for (const o of res.offers) {
        ctx.stdout.write(
          `${sanitizeTerminalText(o.offerId)} from ${sanitizeTerminalText(o.fromLabel)}: ${o.fileCount} file(s), ${o.totalBytes} bytes [${sanitizeTerminalText(o.state)}]\n`,
        );
      }
    }
    return 0;
  }

  if (action === "accept") {
    const offerId = positionals[2];
    if (!offerId) {
      throw new UsageError("offers accept requires an <offer-id>.");
    }
    const outDir = typeof values.out === "string" ? path.resolve(values.out) : undefined;
    const res = await ctx.client.call<GetResult, OfferRespondParams>(
      "offers.accept",
      { offerId, ...(outDir ? { outDir } : {}) },
      NO_TIMEOUT,
    );
    if (ctx.jsonFlag) {
      ctx.writeNdjson(ctx.stdout, {
        type: "result",
        command: "offers",
        action: "accept",
        ok: true,
        ...res,
      });
    } else {
      ctx.stdout.write(
        `Accepted offer ${sanitizeTerminalText(offerId)}: received ${res.filesReceived} file(s) (${res.bytesReceived} bytes) into ${sanitizeTerminalText(res.outDir)}\n`,
      );
    }
    return 0;
  }

  if (action === "decline") {
    const offerId = positionals[2];
    if (!offerId) {
      throw new UsageError("offers decline requires an <offer-id>.");
    }
    const reason = typeof values.reason === "string" ? values.reason : undefined;
    await ctx.client.call<Record<string, unknown>, OfferRespondParams>("offers.decline", {
      offerId,
      ...(reason ? { reason } : {}),
    });
    if (ctx.jsonFlag) {
      ctx.writeNdjson(ctx.stdout, {
        type: "result",
        command: "offers",
        action: "decline",
        ok: true,
        offerId,
      });
    } else {
      ctx.stdout.write(`Declined offer ${sanitizeTerminalText(offerId)}\n`);
    }
    return 0;
  }

  throw new UsageError(`Unknown offers subcommand "${sanitizeTerminalText(action)}".`);
}

export async function runDaemonServiceCommand(
  ctx: CommandContext,
  action: "install" | "uninstall",
  values: { "config-root"?: unknown; "dry-run"?: unknown },
): Promise<number> {
  const method = action === "install" ? "daemon.install" : "daemon.uninstall";
  const params: DaemonServiceParams = {
    ...(typeof values["config-root"] === "string"
      ? { configRoot: path.resolve(values["config-root"]) }
      : {}),
    ...(values["dry-run"] ? { dryRun: true } : {}),
  };
  const res = await ctx.client.call<DaemonServiceResult, DaemonServiceParams>(method, params);
  if (ctx.jsonFlag) {
    ctx.writeNdjson(ctx.stdout, {
      type: "daemon",
      command: "daemon",
      ok: true,
      ...res,
    });
  } else {
    ctx.stdout.write(`${sanitizeTerminalText(res.action)}: ${sanitizeTerminalText(res.detail)}\n`);
  }
  return 0;
}

export async function runUpdateSubcommand(options: {
  stdout: StreamTarget;
  env: NodeJS.ProcessEnv;
  version: string;
  jsonFlag: boolean;
  checkOnly: boolean;
  dryRun: boolean;
  registryUrl?: string | undefined;
  endpoint: string;
  probeIpc: (opts?: { endpoint?: string; env?: NodeJS.ProcessEnv }) => Promise<IpcConnectionLike>;
  fetchImpl?: typeof fetch | undefined;
  runInstaller?: RunInstallerFn | undefined;
  writeNdjson: (stream: StreamTarget, payload: Record<string, unknown>) => void;
}): Promise<number> {
  const check = await checkForUpdate({
    currentVersion: options.version,
    registryUrl: options.registryUrl,
    bypassCache: true,
    env: options.env,
    fetchImpl: options.fetchImpl,
  });

  if (!check.updateAvailable || options.checkOnly) {
    if (options.jsonFlag) {
      options.writeNdjson(options.stdout, {
        type: "update",
        command: "update",
        ok: true,
        currentVersion: check.currentVersion,
        latestVersion: check.latestVersion,
        updateAvailable: check.updateAvailable,
        updateCommand: check.installCommand.displayCommand,
        updated: false,
      });
    } else if (check.updateAvailable) {
      options.stdout.write(
        `Update available: ${check.currentVersion} -> ${check.latestVersion}\n` +
          `Run: ${check.installCommand.displayCommand}\n`,
      );
    } else {
      options.stdout.write(`arc-share ${check.currentVersion} is up to date.\n`);
    }
    return 0;
  }

  let drainedDaemon = false;
  if (!options.dryRun) {
    try {
      const client = await options.probeIpc({
        endpoint: options.endpoint,
        env: options.env,
      });
      try {
        await stopDaemon(client, options.version);
        drainedDaemon = true;
      } finally {
        client.close();
      }
    } catch (err) {
      // Replacing the binary under a live daemon would fail, so only "not running" is safe.
      if (!isDaemonNotRunning(err)) {
        throw err;
      }
    }

    const runner = options.runInstaller ?? defaultRunInstaller;
    runner(check.installCommand.bin, check.installCommand.args, options.env);
  }

  if (options.jsonFlag) {
    options.writeNdjson(options.stdout, {
      type: "update",
      command: "update",
      ok: true,
      currentVersion: check.currentVersion,
      latestVersion: check.latestVersion,
      updateAvailable: true,
      updateCommand: check.installCommand.displayCommand,
      drainedDaemon,
      dryRun: options.dryRun,
      updated: !options.dryRun,
    });
  } else {
    options.stdout.write(
      options.dryRun
        ? `Dry-run: would run \`${check.installCommand.displayCommand}\`\n`
        : `Updated arc-share ${check.currentVersion} -> ${check.latestVersion}\n`,
    );
  }
  return 0;
}
