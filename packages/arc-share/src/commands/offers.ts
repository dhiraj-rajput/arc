import path from "node:path";
import { sanitizeTerminalText } from "../escape.js";
import type { GetResult, OfferRespondParams, OffersListResult } from "../ipc-types.js";
import { NO_TIMEOUT, UsageError } from "../runtime.js";
import type { DaemonCommandContext } from "./context.js";

export async function runOffersCommand(
  ctx: DaemonCommandContext,
  positionals: string[],
  values: { out?: unknown; reason?: unknown; select?: unknown },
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
    let selection: number[] | undefined;
    if (typeof values.select === "string") {
      const parts = values.select
        .split(",")
        .map((s) => s.trim())
        .filter((s) => s.length > 0);
      if (parts.length === 0) {
        throw new UsageError("--select requires comma-separated zero-based file indices.");
      }
      selection = parts.map((part) => {
        if (!/^\d+$/.test(part)) {
          throw new UsageError(`Invalid --select index "${sanitizeTerminalText(part)}".`);
        }
        return Number(part);
      });
    }
    const res = await ctx.client.call<GetResult, OfferRespondParams>(
      "offers.accept",
      {
        offerId,
        ...(outDir ? { outDir } : {}),
        ...(selection ? { selection } : {}),
      },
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
