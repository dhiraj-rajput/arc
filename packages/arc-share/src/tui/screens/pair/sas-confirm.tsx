import { Box, Text, useInput } from "ink";
import { useEffect } from "react";
import type { PairConfirmResult } from "../../../ipc-types.js";
import { errMessage, type IpcConnectionLike } from "../../../runtime.js";
import { clean } from "../../widgets.js";

const POLL_MS = 1_000;
/** How long a host keeps asking before giving up on the other device (about half a minute). */
const WAIT_TRIES = 30;

export function SasConfirmView(props: {
  peer: string;
  words: string[];
  onDecide: (accept: boolean) => void;
}) {
  useInput((input) => {
    if (input === "y") {
      props.onDecide(true);
    } else if (input === "n") {
      props.onDecide(false);
    }
  });

  return (
    <Box flexDirection="column">
      <Text>Pairing with {clean(props.peer)}</Text>
      <Text bold color="cyan">
        {props.words.map((word) => clean(word)).join("  ")}
      </Text>
      <Text>Do both screens show these words?</Text>
      <Text dimColor>y yes, pair · n no, stop</Text>
    </Box>
  );
}

/** Cancellable confirmation stage; clears retry timers cleanly on unmount or tab switch. */
export function ConfirmingView(props: {
  conn: IpcConnectionLike;
  sessionId: string;
  accept: boolean;
  say: (text: string) => void;
  onDone: (text: string, paired: boolean) => void;
  onFail: (what: string, err: unknown) => void;
}) {
  const { conn, sessionId, accept, say, onDone, onFail } = props;

  useEffect(() => {
    let stopped = false;
    let timer: NodeJS.Timeout | undefined;

    const attempt = async (tries: number) => {
      if (stopped) {
        return;
      }
      try {
        const res = await conn.call<PairConfirmResult>("pair.confirm", { sessionId, accept });
        if (stopped) {
          return;
        }
        onDone(
          res.saved
            ? `Paired with ${clean(res.peerHandle, "the other device")}.`
            : "Pairing stopped. No contact was saved.",
          Boolean(res.saved),
        );
      } catch (err) {
        if (stopped) {
          return;
        }
        // The host can say yes a moment before the joiner's own yes has arrived; wait for it.
        if (accept && tries < WAIT_TRIES && /not confirmed/.test(errMessage(err))) {
          say("Waiting for the other device to confirm the words…");
          timer = setTimeout(() => {
            timer = undefined;
            void attempt(tries + 1);
          }, POLL_MS);
          return;
        }
        onFail("pair.confirm", err);
      }
    };

    void attempt(0);
    return () => {
      stopped = true;
      if (timer) {
        clearTimeout(timer);
      }
    };
  }, [conn, sessionId, accept, say, onDone, onFail]);

  return <Text>{accept ? "Confirming pairing with the other device…" : "Stopping pairing…"}</Text>;
}
