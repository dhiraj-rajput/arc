import path from "node:path";
import { sanitizeTerminalText } from "../escape.js";
import type {
  ContactRevokeParams,
  ContactRevokeResult,
  ContactSummary,
  ContactsListResult,
  ContactTrustParams,
} from "../ipc-types.js";
import { UsageError } from "../runtime.js";
import type { DaemonCommandContext } from "./context.js";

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
  ctx: DaemonCommandContext,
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

export async function runContactsCommand(
  ctx: DaemonCommandContext,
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
