import { Box, Text, useInput, useStdout } from "ink";
import { useEffect, useState } from "react";
import { renderUnicodeCompact } from "uqr";
import { formatEta } from "../../format.js";
import type {
  PairConfirmResult,
  PairJoinResult,
  PairStartResult,
  PairStatusResult,
} from "../../generated/ipc.js";
import { NO_TIMEOUT } from "../../runtime.js";
import { useTextInput } from "../text-input.js";
import type { ScreenProps } from "../types.js";
import { clean } from "../widgets.js";

type Stage =
  | { kind: "menu" }
  | { kind: "host"; start: PairStartResult; status: string; peer: string | undefined }
  | { kind: "code" }
  | { kind: "peer"; code: string }
  | { kind: "joining" }
  | { kind: "words"; sessionId: string; peer: string; words: string[] }
  | { kind: "done"; text: string };

const POLL_MS = 1_000;
const isDigit = (c: string) => c >= "0" && c <= "9";
const isHex = (c: string) => /[0-9a-fA-F]/.test(c);

function message(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export function PairScreen(props: ScreenProps) {
  const { conn, active, say, refresh, setCapture } = props;
  const [stage, setStage] = useState<Stage>({ kind: "menu" });
  const typing = stage.kind === "code" || stage.kind === "peer";
  const { stdout } = useStdout();
  const tall = (stdout.rows ?? 24) >= 34;

  useEffect(() => {
    setCapture(active && typing);
    return () => setCapture(false);
  }, [active, typing, setCapture]);

  const fail = (what: string, err: unknown) => {
    say(`${what} failed: ${message(err)}`);
    setStage({ kind: "menu" });
  };

  const startHosting = async () => {
    try {
      const start = await conn.call<PairStartResult>("pair.start", {});
      setStage({ kind: "host", start, status: "waiting", peer: undefined });
    } catch (err) {
      fail("pair.start", err);
    }
  };

  const join = async (code: string, peerEndpointId: string) => {
    setStage({ kind: "joining" });
    try {
      const res = await conn.call<PairJoinResult>(
        "pair.join",
        { code, peerEndpointId },
        NO_TIMEOUT,
      );
      if (res.status === "paired") {
        setStage({ kind: "done", text: `Paired with ${clean(res.peerHandle)}.` });
        refresh();
      } else {
        setStage({
          kind: "words",
          sessionId: res.sessionId,
          peer: res.peerHandle,
          words: res.sasWords,
        });
      }
    } catch (err) {
      fail("pair.join", err);
    }
  };

  const confirm = async (sessionId: string, accept: boolean) => {
    try {
      const res = await conn.call<PairConfirmResult>("pair.confirm", { sessionId, accept });
      setStage({
        kind: "done",
        text: res.saved
          ? `Paired with ${clean(res.peerHandle, "the other device")}.`
          : "Pairing stopped. No contact was saved.",
      });
      refresh();
    } catch (err) {
      fail("pair.confirm", err);
    }
  };

  // The host shows a code and then waits; the daemon says when someone has joined.
  const hosting = stage.kind === "host";
  useEffect(() => {
    if (!hosting) {
      return;
    }
    let stopped = false;
    const timer = setInterval(async () => {
      try {
        const res = await conn.call<PairStatusResult>("pair.status");
        if (stopped) {
          return;
        }
        if (res.status === "awaiting_sas" && res.sessionId) {
          setStage({
            kind: "words",
            sessionId: res.sessionId,
            peer: res.peerHandle ?? "the other device",
            words: res.sasWords,
          });
        } else if (res.status === "paired") {
          setStage({
            kind: "done",
            text: `Paired with ${clean(res.peerHandle, "the other device")}.`,
          });
          refresh();
        } else if (res.status === "idle") {
          setStage({ kind: "done", text: "The pairing code expired." });
        } else {
          setStage((prev) =>
            prev.kind === "host" ? { ...prev, status: res.status, peer: res.peerHandle } : prev,
          );
        }
      } catch {
        // The next tick tries again; the daemon connection is reported on every screen.
      }
    }, POLL_MS);
    return () => {
      stopped = true;
      clearInterval(timer);
    };
  }, [hosting, conn, refresh]);

  const code = useTextInput({
    active: active && stage.kind === "code",
    accept: isDigit,
    onCancel: () => setStage({ kind: "menu" }),
    onSubmit: (value) => {
      if (value.length === 6) {
        setStage({ kind: "peer", code: value });
      } else {
        say("The code has 6 digits.");
      }
    },
  });
  const peer = useTextInput({
    active: active && stage.kind === "peer",
    accept: isHex,
    onCancel: () => setStage({ kind: "code" }),
    onSubmit: (value) => {
      if (stage.kind === "peer" && value.length === 64) {
        void join(stage.code, value.toLowerCase());
      } else {
        say("The device ID has 64 characters (0-9, a-f).");
      }
    },
  });

  useInput(
    (input, key) => {
      if (stage.kind === "menu") {
        if (input === "h") {
          void startHosting();
        } else if (input === "j") {
          setStage({ kind: "code" });
        }
      } else if (stage.kind === "host" && key.escape) {
        setStage({ kind: "menu" });
      } else if (stage.kind === "words") {
        if (input === "y") {
          void confirm(stage.sessionId, true);
        } else if (input === "n") {
          void confirm(stage.sessionId, false);
        }
      } else if (stage.kind === "done") {
        setStage({ kind: "menu" });
      }
    },
    { isActive: active },
  );

  switch (stage.kind) {
    case "menu":
      return (
        <Box flexDirection="column">
          <Text>
            <Text bold>h</Text> Show a code for someone else to enter
          </Text>
          <Text>
            <Text bold>j</Text> Enter a code someone showed you
          </Text>
        </Box>
      );
    case "host": {
      const left = Math.max(0, stage.start.expiresAtUnix - Math.floor(Date.now() / 1000));
      return (
        <Box flexDirection="column">
          <Text>
            Code{" "}
            <Text bold color="cyan">
              {clean(stage.start.code)}
            </Text>{" "}
            <Text dimColor>expires in {formatEta(left)}</Text>
          </Text>
          <Text>Device ID</Text>
          <Text dimColor>{clean(stage.start.endpointId)}</Text>
          <Text dimColor>Give the other person both. They enter them under “Enter a code”.</Text>
          {tall ? (
            <Box flexDirection="column" marginTop={1}>
              <Text dimColor>Or scan with a device that reads arc pairing links:</Text>
              <Text>{renderUnicodeCompact(stage.start.uri, { border: 1 })}</Text>
            </Box>
          ) : null}
          <Text>
            {stage.status === "awaiting_peer"
              ? `${clean(stage.peer, "Someone")} is connecting…`
              : "Waiting for the other device…"}
          </Text>
        </Box>
      );
    }
    case "code":
      return (
        <Box flexDirection="column">
          <Text>Pairing code (6 digits): {code}▏</Text>
          <Text dimColor>Enter to continue · Esc to go back</Text>
        </Box>
      );
    case "peer":
      return (
        <Box flexDirection="column">
          <Text>Code {stage.code}</Text>
          <Text>Their device ID: {peer}▏</Text>
          <Text dimColor>Paste the 64 characters · Enter to pair · Esc to go back</Text>
        </Box>
      );
    case "joining":
      return <Text>Connecting…</Text>;
    case "words":
      return (
        <Box flexDirection="column">
          <Text>Pairing with {clean(stage.peer)}</Text>
          <Text bold color="cyan">
            {stage.words.map((word) => clean(word)).join("  ")}
          </Text>
          <Text>Do both screens show these words?</Text>
          <Text dimColor>y yes, pair · n no, stop</Text>
        </Box>
      );
    case "done":
      return (
        <Box flexDirection="column">
          <Text color="green">{stage.text}</Text>
          <Text dimColor>Press any key to go back.</Text>
        </Box>
      );
  }
}
