import { sanitizeTerminalText } from "../escape.js";
import type { ConfigGetResult, ConfigSetResult } from "../ipc-types.js";
import { formatRateBps, parseRateBytesPerSec } from "../rate.js";
import { EXIT_CODES, UsageError } from "../runtime.js";
import {
  findSetting,
  parseBool,
  parseNumberSetting,
  SETTINGS,
  type SettingDef,
} from "../settings.js";
import type { DaemonCommandContext } from "./context.js";

const BOOLEAN_WORDS: Record<string, string> = {
  on: "true",
  yes: "true",
  off: "false",
  no: "false",
};

function serializeSettingValue(setting: SettingDef, raw: string): string | undefined {
  if (setting.kind === "boolean") {
    const lower = raw.toLowerCase();
    const word = Object.hasOwn(BOOLEAN_WORDS, lower) ? BOOLEAN_WORDS[lower] : lower;
    return word === "true" || word === "false" ? word : undefined;
  }
  const bps = parseRateBytesPerSec(raw);
  return bps !== undefined ? String(bps) : undefined;
}

function readSettingValue(setting: SettingDef, storedJson: string | undefined): boolean | number {
  if (setting.kind === "boolean") {
    return parseBool(storedJson, setting.default);
  }
  return parseNumberSetting(storedJson, setting.default);
}

function displaySettingValue(setting: SettingDef, value: boolean | number): string {
  if (setting.kind === "rate" && typeof value === "number") {
    return formatRateBps(value);
  }
  return String(value);
}

/** `arc config [get <key> | set <key> <value>]`. */
export async function runConfigCommand(
  ctx: DaemonCommandContext,
  positionals: string[],
): Promise<number> {
  const action = positionals[1];
  const out = (text: string) => ctx.stdout.write(`${text}\n`);

  if (action === undefined || action === "list") {
    const rows: Array<{ key: string; value: boolean | number; description: string }> = [];
    for (const setting of SETTINGS) {
      const stored = await ctx.client.call<ConfigGetResult>("config.get", { key: setting.key });
      rows.push({
        key: setting.key,
        value: readSettingValue(setting, stored.value),
        description: setting.description,
      });
    }
    if (ctx.jsonFlag) {
      ctx.writeNdjson(ctx.stdout, { type: "result", command: "config", ok: true, settings: rows });
    } else {
      for (const row of rows) {
        const def = findSetting(row.key);
        const formatted = def ? displaySettingValue(def, row.value) : String(row.value);
        out(`${row.key} = ${formatted}   ${row.description}`);
      }
    }
    return EXIT_CODES.OK;
  }

  const key = positionals[2];
  const setting = key ? findSetting(key) : undefined;
  if ((action !== "get" && action !== "set") || !key || !setting) {
    const known = SETTINGS.map((s) => s.key).join(", ");
    throw new UsageError(
      `Usage: arc config [get <key> | set <key> <value>]. Known settings: ${known}`,
    );
  }

  if (action === "set") {
    const raw = positionals[3];
    const json = raw === undefined ? undefined : serializeSettingValue(setting, raw);
    if (json === undefined) {
      const expected =
        setting.kind === "boolean" ? "true or false" : "a byte rate (e.g. 0, 500K, 10M, 2MB/s)";
      throw new UsageError(`Give ${sanitizeTerminalText(key)} a value of ${expected}.`);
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
  const value = readSettingValue(setting, stored.value);
  if (ctx.jsonFlag) {
    ctx.writeNdjson(ctx.stdout, { type: "result", command: "config", ok: true, key, value });
  } else {
    out(displaySettingValue(setting, value));
  }
  return EXIT_CODES.OK;
}
