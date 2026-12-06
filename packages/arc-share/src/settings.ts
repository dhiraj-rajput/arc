/** Settings the interface itself reads. The daemon stores them as JSON text under these names. */
export interface SettingDef {
  key: string;
  description: string;
  default: boolean;
}

export const SETTINGS: readonly SettingDef[] = [
  {
    key: "ui.show-hidden",
    description: "Show hidden files in the Share screen's file picker",
    default: false,
  },
  {
    key: "ui.ascii-games",
    description: "Draw the Waiting Room games with plain ASCII characters",
    default: false,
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
