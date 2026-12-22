import { sanitizeTerminalText } from "../escape.js";
import type { ConfigGetResult, ConfigSetResult } from "../ipc-types.js";
import { EXIT_CODES, UsageError } from "../runtime.js";
import { findSetting, parseBool, SETTINGS } from "../settings.js";
import type { DaemonCommandContext } from "./context.js";

const BOOLEAN_WORDS: Record<string, string> = {
  on: "true",
  yes: "true",
  off: "false",
  no: "false",
};

/** Settings take `true` or `false` (also on/off, yes/no). */
function toJson(raw: string): string | undefined {
  const lower = raw.toLowerCase();
  const word = Object.hasOwn(BOOLEAN_WORDS, lower) ? BOOLEAN_WORDS[lower] : lower;
  return word === "true" || word === "false" ? word : undefined;
}

/** `arc config [get <key> | set <key> <value>]`. */
export async function runConfigCommand(
  ctx: DaemonCommandContext,
  positionals: string[],
): Promise<number> {
  const action = positionals[1];
  const out = (text: string) => ctx.stdout.write(`${text}\n`);

  if (action === undefined || action === "list") {
    const rows: Array<{ key: string; value: boolean; description: string }> = [];
    for (const setting of SETTINGS) {
      const stored = await ctx.client.call<ConfigGetResult>("config.get", { key: setting.key });
      rows.push({
        key: setting.key,
        value: parseBool(stored.value, setting.default),
        description: setting.description,
      });
    }
    if (ctx.jsonFlag) {
      ctx.writeNdjson(ctx.stdout, { type: "result", command: "config", ok: true, settings: rows });
    } else {
      for (const row of rows) {
        out(`${row.key} = ${row.value}   ${row.description}`);
      }
    }
    return EXIT_CODES.OK;
  }

  const key = positionals[2];
  const setting = key ? findSetting(key) : undefined;
  if ((action !== "get" && action !== "set") || !key || !setting) {
    const known = SETTINGS.map((s) => s.key).join(", ");
    throw new UsageError(
      `Usage: arc config [get <key> | set <key> <true|false>]. Known settings: ${known}`,
    );
  }

  if (action === "set") {
    const raw = positionals[3];
    const json = raw === undefined ? undefined : toJson(raw);
    if (json === undefined) {
      throw new UsageError(`Give ${sanitizeTerminalText(key)} a value of true or false.`);
    }
    const stored = await ctx.client.call<ConfigGetResult>("config.get", { key });
    const saved = await ctx.client.call<ConfigSetResult>("config.set", {
      key,
      value: json,
      expectedVersion: stored.version,
    });
    if (ctx.jsonFlag) {
      ctx.writeNdjson(ctx.stdout, { type: "result", command: "config", ok: true, ...saved });
    } else {
      out(`${key} = ${json}`);
    }
    return EXIT_CODES.OK;
  }

  const stored = await ctx.client.call<ConfigGetResult>("config.get", { key });
  const value = parseBool(stored.value, setting.default);
  if (ctx.jsonFlag) {
    ctx.writeNdjson(ctx.stdout, { type: "result", command: "config", ok: true, key, value });
  } else {
    out(String(value));
  }
  return EXIT_CODES.OK;
}
