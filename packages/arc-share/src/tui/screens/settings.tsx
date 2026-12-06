import { Box, Text, useInput } from "ink";
import { useCallback, useEffect, useState } from "react";
import type { ConfigGetResult } from "../../generated/ipc.js";
import { parseBool, SETTINGS } from "../../settings.js";
import { useSelection } from "../list-keys.js";
import type { ScreenProps } from "../types.js";
import { Empty, Row } from "../widgets.js";

interface Stored {
  value: boolean;
  version: number;
}

export function SettingsScreen({ conn, active, say }: ScreenProps) {
  const [stored, setStored] = useState<Record<string, Stored> | undefined>();
  const selected = useSelection(SETTINGS.length, active);

  const load = useCallback(async () => {
    try {
      const entries = await Promise.all(
        SETTINGS.map(async (setting) => {
          const got = await conn.call<ConfigGetResult>("config.get", { key: setting.key });
          return [
            setting.key,
            { value: parseBool(got.value, setting.default), version: got.version },
          ] as const;
        }),
      );
      setStored(Object.fromEntries(entries));
    } catch (err) {
      say(`config failed: ${err instanceof Error ? err.message : String(err)}`);
      setStored({});
    }
  }, [conn, say]);

  useEffect(() => {
    void load();
  }, [load]);

  const toggle = async (key: string) => {
    const setting = SETTINGS.find((s) => s.key === key);
    const current = stored?.[key];
    if (!setting || !current) {
      return;
    }
    try {
      await conn.call("config.set", {
        key,
        value: String(!current.value),
        expectedVersion: current.version,
      });
      say(`${key} is now ${!current.value}`);
    } catch (err) {
      say(`config failed: ${err instanceof Error ? err.message : String(err)}`);
    }
    await load();
  };

  useInput(
    (input, key) => {
      const setting = SETTINGS[selected];
      if (setting && (input === " " || key.return)) {
        void toggle(setting.key);
      }
    },
    { isActive: active },
  );

  if (stored === undefined) {
    return <Empty loaded={false} text="" />;
  }
  return (
    <Box flexDirection="column">
      {SETTINGS.map((setting, index) => {
        const value = stored[setting.key]?.value ?? setting.default;
        return (
          <Box key={setting.key} flexDirection="column">
            <Row selected={index === selected}>
              {value ? "[x]" : "[ ]"} {setting.key} <Text dimColor>{setting.description}</Text>
            </Row>
          </Box>
        );
      })}
      <Box marginTop={1}>
        <Text dimColor>
          Space or Enter changes the setting. `arc config` does the same from a shell.
        </Text>
      </Box>
    </Box>
  );
}
