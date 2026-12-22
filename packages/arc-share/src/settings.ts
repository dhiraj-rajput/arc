/** Settings the interface and daemon expose via `arc config`. Stored as JSON text in `ArcStore`. */
interface BoolSettingDef {
  key: string;
  kind: "boolean";
  description: string;
  default: boolean;
}

interface RateSettingDef {
  key: string;
  kind: "rate";
  description: string;
  default: number;
}

export type SettingDef = BoolSettingDef | RateSettingDef;

export const UI_BOOL_SETTINGS: readonly BoolSettingDef[] = [
  {
    key: "ui.show-hidden",
    kind: "boolean",
    description: "Show hidden files in the Share screen's file picker",
    default: false,
  },
  {
    key: "ui.ascii-games",
    kind: "boolean",
    description: "Draw the Waiting Room games with plain ASCII characters",
    default: false,
  },
];

export const SETTINGS: readonly SettingDef[] = [
  ...UI_BOOL_SETTINGS,
  {
    key: "transfer.max-upload-bps",
    kind: "rate",
    description: "Global upload bandwidth cap in bytes/sec (0 = unlimited, e.g. 10M, 500K)",
    default: 0,
  },
  {
    key: "transfer.max-download-bps",
    kind: "rate",
    description: "Global download bandwidth cap in bytes/sec (0 = unlimited, e.g. 10M, 500K)",
    default: 0,
  },
];

export function findSetting(key: string): SettingDef | undefined {
  return SETTINGS.find((setting) => setting.key === key);
}

/** The stored JSON text as a yes/no; anything that is not a JSON boolean falls back to the default. */
export function parseBool(value: string | undefined, fallback: boolean): boolean {
  if (value === undefined) {
    return fallback;
  }
  try {
    const parsed: unknown = JSON.parse(value);
    return typeof parsed === "boolean" ? parsed : fallback;
  } catch {
    return fallback;
  }
}

/** The stored JSON text as a non-negative integer; anything else falls back to the default. */
export function parseNumberSetting(value: string | undefined, fallback: number): number {
  if (value === undefined) {
    return fallback;
  }
  try {
    const parsed: unknown = JSON.parse(value);
    return typeof parsed === "number" && Number.isSafeInteger(parsed) && parsed >= 0
      ? parsed
      : fallback;
  } catch {
    return fallback;
  }
}
