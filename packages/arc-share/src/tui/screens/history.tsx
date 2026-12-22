import { Box, Text, useInput } from "ink";
import { useEffect, useState } from "react";
import { formatBytes, timeAgo } from "../../format.js";
import type { HistoryEntry, HistoryResult } from "../../ipc-types.js";
import { errMessage } from "../../runtime.js";
import { useSelection } from "../list-keys.js";
import type { ScreenProps } from "../types.js";
import { clean, Empty, Row, ScrollHint, useViewport } from "../widgets.js";

const LIMIT = 100;

/** A ticket download is recorded under a long hash; show only its start. */
const shortName = (name: string): string =>
  /^[0-9a-f]{32,}$/i.test(name) ? `${name.slice(0, 12)}…` : name;

export function HistoryScreen({ conn, say }: ScreenProps) {
  const [entries, setEntries] = useState<HistoryEntry[] | undefined>();
  const [runId, setRunId] = useState(0);
  const selected = useSelection(entries?.length ?? 0, true);
  const view = useViewport(entries?.length ?? 0, selected, 2);

  useEffect(() => {
    let cancelled = false;
    conn.call<HistoryResult>("history", { limit: LIMIT }).then(
      (result) => {
        if (!cancelled) {
          setEntries(result.entries);
        }
      },
      (err) => {
        if (!cancelled) {
          setEntries([]);
          say(`history failed: ${errMessage(err)}`);
        }
      },
    );
    return () => {
      cancelled = true;
    };
  }, [conn, say, runId]);

  useInput((input) => {
    if (input === "r") {
      setRunId((n) => n + 1);
    }
  });

  if (entries === undefined || entries.length === 0) {
    return <Empty loaded={entries !== undefined} text="No transfers have finished yet." />;
  }
  const now = Math.floor(Date.now() / 1000);
  const visible = entries.slice(view.start, view.end);
  return (
    <Box flexDirection="column">
      <ScrollHint count={view.above} direction="up" />
      {visible.map((entry, offset) => {
        const index = view.start + offset;
        return (
          <Box key={`${entry.transferId}-${entry.completedAtUnix}`} flexDirection="column">
            <Row selected={index === selected}>
              <Text color={entry.status === "completed" ? "green" : "red"}>
                {entry.status === "completed" ? "✓" : "✗"}
              </Text>{" "}
              {entry.direction === "send" ? "↑" : "↓"} {shortName(clean(entry.peerOrTicket))}{" "}
              <Text dimColor>
                {entry.files} {entry.files === 1 ? "file" : "files"} ·{" "}
                {formatBytes(entry.totalBytes)} · {timeAgo(entry.completedAtUnix, now)}
              </Text>
            </Row>
            {index === selected && (
              <Box paddingLeft={4}>
                <Text dimColor>{clean(entry.destPath)}</Text>
              </Box>
            )}
          </Box>
        );
      })}
      <ScrollHint count={view.below} direction="down" />
    </Box>
  );
}
