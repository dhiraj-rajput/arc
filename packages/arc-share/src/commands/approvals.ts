import { sanitizeTerminalText } from "../escape.js";
import type {
  ApprovalRespondParams,
  ApprovalRespondResult,
  ApprovalsListResult,
} from "../ipc-types.js";
import { EXIT_CODES, UsageError } from "../runtime.js";
import type { DaemonCommandContext } from "./context.js";

/** `arc approvals [ls | allow <transfer-id> | deny <transfer-id>]`. */
export async function runApprovalsCommand(
  ctx: DaemonCommandContext,
  positionals: string[],
): Promise<number> {
  const action = positionals[1] ?? "ls";
  const out = (line: string) => ctx.stdout.write(`${line}\n`);

  if (action === "ls" || action === "list") {
    const result = await ctx.client.call<ApprovalsListResult>("approvals.list");
    if (ctx.jsonFlag) {
      ctx.writeNdjson(ctx.stdout, { type: "result", command: "approvals", ok: true, ...result });
      return EXIT_CODES.OK;
    }
    if (result.approvals.length === 0) {
      out("No pending transfer approvals.");
      return EXIT_CODES.OK;
    }
    for (const item of result.approvals) {
      const peers =
        item.waitingPeers.length > 0 ? `${item.waitingPeers.length} peer(s) waiting` : "idle";
      out(
        `${sanitizeTerminalText(item.transferId)}  (${peers})  hash=${sanitizeTerminalText(item.rootHash.slice(0, 16))}…`,
      );
    }
    return EXIT_CODES.OK;
  }

  if (action === "allow" || action === "deny") {
    const transferId = positionals[2];
    if (!transferId) {
      throw new UsageError(`Usage: arc approvals ${action} <transfer-id>`);
    }
    const allow = action === "allow";
    const result = await ctx.client.call<ApprovalRespondResult, ApprovalRespondParams>(
      "approvals.respond",
      { transferId, allow },
    );
    if (ctx.jsonFlag) {
      ctx.writeNdjson(ctx.stdout, { type: "result", command: "approvals", ok: true, ...result });
    } else {
      out(`${sanitizeTerminalText(result.transferId)}: ${result.allowed ? "approved" : "denied"}`);
    }
    return EXIT_CODES.OK;
  }

  throw new UsageError("Usage: arc approvals [ls | allow <transfer-id> | deny <transfer-id>]");
}
