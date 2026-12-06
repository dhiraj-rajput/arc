import { Box, Text, useInput } from "ink";
import { useCallback, useEffect, useState } from "react";
import type { DoctorResult } from "../../generated/ipc.js";
import type { ScreenProps } from "../types.js";
import { clean, Empty } from "../widgets.js";

const MARK = { ok: ["✓", "green"], warn: ["!", "yellow"], fail: ["✗", "red"] } as const;

export function DoctorScreen({ conn, active, say }: ScreenProps) {
  const [result, setResult] = useState<DoctorResult | undefined>();

  const run = useCallback(async () => {
    setResult(undefined);
    try {
      setResult(await conn.call<DoctorResult>("doctor", {}, 30_000));
    } catch (err) {
      say(`doctor failed: ${err instanceof Error ? err.message : String(err)}`);
      setResult({ ok: false, checks: [] });
    }
  }, [conn, say]);

  useEffect(() => {
    if (active && result === undefined) {
      void run();
    }
  }, [active, result, run]);

  useInput(
    (input) => {
      if (input === "r") {
        void run();
      }
    },
    { isActive: active },
  );

  if (result === undefined) {
    return <Empty loaded={false} text="" />;
  }
  if (result.checks.length === 0) {
    return <Empty loaded text="The daemon reported no checks." />;
  }
  return (
    <Box flexDirection="column">
      {result.checks.map((check) => {
        const [mark, color] = MARK[check.status];
        return (
          <Text key={check.name}>
            <Text color={color}>{mark}</Text> {clean(check.name)}{" "}
            <Text dimColor>{clean(check.detail)}</Text>
          </Text>
        );
      })}
    </Box>
  );
}
