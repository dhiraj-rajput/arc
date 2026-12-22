import { Box, Text, useInput } from "ink";
import { useEffect, useState } from "react";
import type { DoctorResult } from "../../ipc-types.js";
import { errMessage } from "../../runtime.js";
import type { ScreenProps } from "../types.js";
import { clean, Empty } from "../widgets.js";

const MARK = { ok: ["✓", "green"], warn: ["!", "yellow"], fail: ["✗", "red"] } as const;

export function DoctorScreen({ conn, say }: ScreenProps) {
  const [result, setResult] = useState<DoctorResult | undefined>();
  const [runId, setRunId] = useState(0);

  useEffect(() => {
    let cancelled = false;
    setResult(undefined);
    conn.call<DoctorResult>("doctor", {}, 30_000).then(
      (res) => {
        if (!cancelled) {
          setResult(res);
        }
      },
      (err) => {
        if (!cancelled) {
          say(`doctor failed: ${errMessage(err)}`);
          setResult({ ok: false, checks: [] });
        }
      },
    );
    return () => {
      cancelled = true;
    };
  }, [conn, say, runId]);

  useInput((input) => {
    if (input === "r" && result !== undefined) {
      setRunId((n) => n + 1);
    }
  });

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
