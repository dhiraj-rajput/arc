import { Box, Text, useInput } from "ink";
import { useCallback, useEffect, useRef, useState } from "react";
import type { PairJoinResult, PairStartResult } from "../../ipc-types.js";
import { errMessage, NO_TIMEOUT } from "../../runtime.js";
import type { ScreenProps } from "../types.js";
import { clean } from "../widgets.js";
import { HostView } from "./pair/host-view.js";
import { JoinView } from "./pair/join-view.js";
import { ConfirmingView, SasConfirmView } from "./pair/sas-confirm.js";

type Stage =
  | { kind: "menu" }
  | { kind: "host"; start: PairStartResult; status: string; peer: string | undefined }
  | { kind: "code" }
  | { kind: "peer"; code: string }
  | { kind: "joining" }
  | { kind: "words"; sessionId: string; peer: string; words: string[] }
  | { kind: "confirming"; sessionId: string; accept: boolean }
  | { kind: "done"; text: string };

export function PairScreen(props: ScreenProps) {
  const { conn, say, refresh, setCapture } = props;
  const [stage, setStage] = useState<Stage>({ kind: "menu" });
  const mounted = useRef(true);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const fail = useCallback(
    (what: string, err: unknown) => {
      if (!mounted.current) {
        return;
      }
      say(`${what} failed: ${errMessage(err)}`);
      setStage({ kind: "menu" });
    },
    [say],
  );

  const onDone = useCallback(
    (text: string, paired: boolean) => {
      if (!mounted.current) {
        return;
      }
      setStage({ kind: "done", text });
      if (paired) {
        refresh();
      }
    },
    [refresh],
  );

  const onHostStatus = useCallback((status: string, peer: string | undefined) => {
    setStage((prev) => (prev.kind === "host" ? { ...prev, status, peer } : prev));
  }, []);

  const onHostWords = useCallback((sessionId: string, peer: string, words: string[]) => {
    setStage({ kind: "words", sessionId, peer, words });
  }, []);

  const onHostCancel = useCallback(() => {
    say("Pairing cancelled.");
    setStage({ kind: "menu" });
  }, [say]);

  const startHosting = async () => {
    try {
      const start = await conn.call<PairStartResult>("pair.start", {});
      if (mounted.current) {
        setStage({ kind: "host", start, status: "waiting", peer: undefined });
      }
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
      if (!mounted.current) {
        return;
      }
      if (res.status === "paired") {
        onDone(`Paired with ${clean(res.peerHandle)}.`, true);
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

  useInput(
    (input) => {
      if (stage.kind === "menu") {
        if (input === "h") {
          void startHosting();
        } else if (input === "j") {
          setStage({ kind: "code" });
        }
      } else if (stage.kind === "done") {
        setStage({ kind: "menu" });
      }
    },
    { isActive: stage.kind === "menu" || stage.kind === "done" },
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
    case "host":
      return (
        <HostView
          conn={conn}
          start={stage.start}
          status={stage.status}
          peer={stage.peer}
          onStatus={onHostStatus}
          onWords={onHostWords}
          onDone={onDone}
          onCancel={onHostCancel}
        />
      );
    case "code":
    case "peer":
      return (
        <JoinView
          step={stage}
          setCapture={setCapture}
          say={say}
          onCancel={() => setStage({ kind: "menu" })}
          onCode={(code) => setStage({ kind: "peer", code })}
          onBackToCode={() => setStage({ kind: "code" })}
          onJoin={(code, peerEndpointId) => void join(code, peerEndpointId)}
        />
      );
    case "joining":
      return <Text>Connecting…</Text>;
    case "words":
      return (
        <SasConfirmView
          peer={stage.peer}
          words={stage.words}
          onDecide={(accept) =>
            setStage({ kind: "confirming", sessionId: stage.sessionId, accept })
          }
        />
      );
    case "confirming":
      return (
        <ConfirmingView
          conn={conn}
          sessionId={stage.sessionId}
          accept={stage.accept}
          say={say}
          onDone={onDone}
          onFail={fail}
        />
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
