import { Box, Text, useInput } from "ink";
import { useEffect, useRef } from "react";
import { renderUnicodeCompact } from "uqr";
import { formatEta } from "../../../format.js";
import type { PairStartResult, PairStatusResult } from "../../../ipc-types.js";
import type { IpcConnectionLike } from "../../../runtime.js";
import { clean, useTerminalRows } from "../../widgets.js";

const POLL_MS = 1_000;

export function HostView(props: {
  conn: IpcConnectionLike;
  start: PairStartResult;
  status: string;
  peer: string | undefined;
  onStatus: (status: string, peer: string | undefined) => void;
  onWords: (sessionId: string, peer: string, words: string[]) => void;
  onDone: (text: string, paired: boolean) => void;
  onCancel: () => void;
}) {
  const { conn, start, status, peer, onStatus, onWords, onDone, onCancel } = props;
  const rows = useTerminalRows();
  const tall = rows >= 34;
  const sessionIdRef = useRef<string | undefined>(undefined);

  useEffect(() => {
    let stopped = false;
    let busy = false;
    const poll = async () => {
      if (stopped || busy) {
        return;
      }
      busy = true;
      try {
        const res = await conn.call<PairStatusResult>("pair.status");
        if (stopped) {
          return;
        }
        if (res.sessionId) {
          sessionIdRef.current = res.sessionId;
        }
        if (
          (res.status === "awaiting_sas" || res.status === "awaiting_peer") &&
          res.sessionId &&
          res.sasWords.length > 0
        ) {
          onWords(res.sessionId, res.peerHandle ?? "the other device", res.sasWords);
        } else if (res.status === "paired") {
          onDone(`Paired with ${clean(res.peerHandle, "the other device")}.`, true);
        } else if (res.status === "idle") {
          onDone("The pairing code expired.", false);
        } else {
          onStatus(res.status, res.peerHandle);
        }
      } catch {
        // The next tick tries again; the daemon connection is reported on every screen.
      } finally {
        busy = false;
      }
    };
    const timer = setInterval(() => void poll(), POLL_MS);
    return () => {
      stopped = true;
      clearInterval(timer);
    };
  }, [conn, onStatus, onWords, onDone]);

  useInput((_input, key) => {
    if (key.escape) {
      const sid = sessionIdRef.current;
      if (sid) {
        void conn.call("pair.confirm", { sessionId: sid, accept: false }).catch(() => undefined);
      }
      onCancel();
    }
  });

  const left = Math.max(0, start.expiresAtUnix - Math.floor(Date.now() / 1000));
  return (
    <Box flexDirection="column">
      <Text>
        Code{" "}
        <Text bold color="cyan">
          {clean(start.code)}
        </Text>{" "}
        <Text dimColor>expires in {formatEta(left)}</Text>
      </Text>
      <Text>Device ID</Text>
      <Text dimColor>{clean(start.endpointId)}</Text>
      <Text dimColor>Give the other person both. They enter them under “Enter a code”.</Text>
      {tall ? (
        <Box flexDirection="column" marginTop={1}>
          <Text dimColor>Or scan with a device that reads arc pairing links:</Text>
          <Text>{renderUnicodeCompact(start.uri, { border: 1 })}</Text>
        </Box>
      ) : null}
      <Text>
        {status === "awaiting_peer"
          ? `${clean(peer, "Someone")} is connecting…`
          : "Waiting for the other device…"}
      </Text>
    </Box>
  );
}
