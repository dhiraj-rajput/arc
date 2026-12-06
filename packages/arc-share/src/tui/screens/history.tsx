import { Box, Text, useInput } from "ink";
import { useCallback, useEffect, useState } from "react";
import { formatBytes, timeAgo } from "../../format.js";
import type { HistoryEntry, HistoryResult } from "../../generated/ipc.js";
import { useSelection } from "../list-keys.js";
import type { ScreenProps } from "../types.js";
import { clean, Empty, Row } from "../widgets.js";

const LIMIT = 100;

export function HistoryScreen({ conn, active, say }: ScreenProps) {
  const [entries, setEntries] = useState<HistoryEntry[] | undefined>();
  const selected = useSelection(entries?.length ?? 0, active);

  const load = useCallback(async () => {
    try {
      const result = await conn.call<HistoryResult>("history", { limit: LIMIT });
      setEntries(result.entries);
    } catch (err) {
      setEntries([]);
      say(`history failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }, [conn, say]);

  useEffect(() => {
    if (active) {
      void load();
    }
  }, [active, load]);

  useInput(
    (input) => {
      if (input === "r") {
        void load();
      }
    },
    { isActive: active },
  );

  if (entries === undefined || entries.length === 0) {
    return <Empty loaded={entries !== undefined} text="No transfers have finished yet." />;
  }
  const now = Math.floor(Date.now() / 1000);
  return (
    <Box flexDirection="column">
      {entries.map((entry, index) => (
        <Box key={`${entry.transferId}-${entry.completedAtUnix}`} flexDirection="column">
          <Row selected={index === selected}>
            <Text color={entry.status === "completed" ? "green" : "red"}>
              {entry.status === "completed" ? "✓" : "✗"}
            </Text>{" "}
            {entry.direction === "send" ? "↑" : "↓"} {clean(entry.peerOrTicket).slice(0, 40)}{" "}
            <Text dimColor>
              {entry.files} {entry.files === 1 ? "file" : "files"} · {formatBytes(entry.totalBytes)}{" "}
              · {timeAgo(entry.completedAtUnix, now)}
            </Text>
          </Row>
          {index === selected && (
            <Box paddingLeft={4}>
              <Text dimColor>{clean(entry.destPath)}</Text>
            </Box>
          )}
        </Box>
      ))}
    </Box>
  );
}
