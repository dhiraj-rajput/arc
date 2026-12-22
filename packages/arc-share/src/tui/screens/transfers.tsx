import { Box, Text, useInput } from "ink";
import { useState } from "react";
import { formatBytes, formatEta, percent } from "../../format.js";
import { errMessage, isTransferTerminal } from "../../runtime.js";
import { useSelection } from "../list-keys.js";
import type { ScreenProps } from "../types.js";
import { Bar, clean, Empty, Row, ScrollHint, useViewport } from "../widgets.js";

export function TransfersScreen({ snapshot, conn, say, refresh, playGame }: ScreenProps) {
  const { transfers, loaded } = snapshot;
  const selected = useSelection(transfers.length, true);
  const [confirmCancel, setConfirmCancel] = useState<string | undefined>();
  const current = transfers[selected];
  const view = useViewport(transfers.length, selected, 4);

  const control = async (method: "pause" | "resume" | "cancel", transferId: string) => {
    try {
      await conn.call(method, { transferId });
      say(`${method} sent for ${transferId.slice(0, 8)}`);
    } catch (err) {
      say(`${method} failed: ${errMessage(err)}`);
    }
    refresh();
  };

  useInput((input) => {
    if (input === "g") {
      playGame("dino");
      return;
    }
    if (input === "s") {
      playGame("snake");
      return;
    }
    if (!current) {
      return;
    }
    if (input !== "x") {
      setConfirmCancel(undefined);
    }
    if (input === "p" && !isTransferTerminal(current.state)) {
      void control(current.state === "paused" ? "resume" : "pause", current.transferId);
    } else if (input === "x" && !isTransferTerminal(current.state)) {
      if (confirmCancel === current.transferId) {
        setConfirmCancel(undefined);
        void control("cancel", current.transferId);
      } else {
        setConfirmCancel(current.transferId);
        say("Press x again to cancel this transfer.");
      }
    }
  });

  if (transfers.length === 0) {
    return <Empty loaded={loaded} text="Nothing is being transferred." />;
  }
  const visible = transfers.slice(view.start, view.end);
  return (
    <Box flexDirection="column">
      <ScrollHint count={view.above} direction="up" />
      {visible.map((transfer, offset) => {
        const index = view.start + offset;
        const pct = percent(transfer.bytesTransferred, transfer.totalBytes);
        const details = [
          transfer.route ? clean(transfer.route) : undefined,
          transfer.throughputBps > 0 ? `${formatBytes(transfer.throughputBps)}/s` : undefined,
          transfer.state === "queued"
            ? "waiting for the other side"
            : transfer.stalled
              ? "stalled"
              : transfer.etaSecs === undefined
                ? undefined
                : `eta ${formatEta(transfer.etaSecs)}`,
        ].filter((part): part is string => part !== undefined);
        return (
          <Box key={transfer.transferId} flexDirection="column" marginBottom={1}>
            <Row selected={index === selected}>
              {transfer.direction === "out" ? "↑ sending" : "↓ receiving"}{" "}
              {clean(transfer.peer, "peer")} <Text dimColor>[{clean(transfer.state)}]</Text>
            </Row>
            <Text>
              {"  "}
              <Bar fraction={pct / 100} /> {pct}%{" "}
              <Text dimColor>
                {formatBytes(transfer.bytesTransferred)} of {formatBytes(transfer.totalBytes)}
              </Text>
            </Text>
            {details.length > 0 && (
              <Text dimColor>
                {"  "}
                {details.join(" · ")}
              </Text>
            )}
          </Box>
        );
      })}
      <ScrollHint count={view.below} direction="down" />
    </Box>
  );
}
