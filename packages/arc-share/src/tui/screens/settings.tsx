import { Box, Text, useInput } from "ink";
import { useCallback, useEffect, useRef, useState } from "react";
import type { ConfigGetResult } from "../../ipc-types.js";
import { errMessage } from "../../runtime.js";
import { parseBool, UI_BOOL_SETTINGS as SETTINGS } from "../../settings.js";
import { useSelection } from "../list-keys.js";
import type { ScreenProps } from "../types.js";
import { Empty, Row } from "../widgets.js";

interface Stored {
  value: boolean;
  version: number;
}

export function SettingsScreen({ conn, say }: ScreenProps) {
  const [stored, setStored] = useState<Record<string, Stored> | undefined>();
  const selected = useSelection(SETTINGS.length, true);
  const mountedRef = useRef(true);
  const busyRef = useRef(false);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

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
      if (mountedRef.current) {
        setStored(Object.fromEntries(entries));
      }
    } catch (err) {
      if (mountedRef.current) {
        say(`config failed: ${errMessage(err)}`);
        setStored({});
      }
    }
  }, [conn, say]);

  useEffect(() => {
    void load();
  }, [load]);

  const toggle = async (key: string) => {
    if (busyRef.current) {
      return;
    }
    const setting = SETTINGS.find((s) => s.key === key);
    const current = stored?.[key];
    if (!setting || !current) {
      return;
    }
    busyRef.current = true;
    try {
      await conn.call("config.set", {
        key,
        value: String(!current.value),
        expectedVersion: current.version,
      });
      if (mountedRef.current) {
        say(`${key} is now ${!current.value}`);
      }
    } catch (err) {
      if (mountedRef.current) {
        say(`config failed: ${errMessage(err)}`);
      }
    } finally {
      await load();
      busyRef.current = false;
    }
  };

  useInput((input, key) => {
    const setting = SETTINGS[selected];
    if (setting && (input === " " || key.return)) {
      void toggle(setting.key);
    }
  });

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
