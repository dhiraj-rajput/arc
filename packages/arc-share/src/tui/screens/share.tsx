import { Text } from "ink";
import { useEffect, useRef, useState } from "react";
import type { ConfigGetResult, SendResult } from "../../ipc-types.js";
import { errMessage, NO_TIMEOUT } from "../../runtime.js";
import { parseBool } from "../../settings.js";
import type { ScreenProps } from "../types.js";
import { Destination, NoteStep, SentStep } from "./share/destination.js";
import { Picker } from "./share/picker.js";

type Step =
  | { kind: "pick" }
  | { kind: "to" }
  | { kind: "note"; to: string | undefined; label: string }
  | { kind: "sending" }
  | { kind: "sent"; result: SendResult; label: string };

export function ShareScreen(props: ScreenProps) {
  const { conn, sharePaths, consumeSharePaths, say, refresh, setCapture, snapshot } = props;
  const [step, setStep] = useState<Step>(() =>
    sharePaths.length > 0 ? { kind: "to" } : { kind: "pick" },
  );
  const [chosen, setChosen] = useState<string[]>(() => [...sharePaths]);
  const [dir, setDir] = useState(() => process.cwd());
  const [showHidden, setShowHidden] = useState(false);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  // Consume CLI-provided paths once so switching tabs never re-stages already sent files.
  useEffect(() => {
    if (sharePaths.length > 0) {
      consumeSharePaths();
    }
  }, [sharePaths, consumeSharePaths]);

  // Load `ui.show-hidden` once per Share screen mount; directory navigation keeps the toggle.
  useEffect(() => {
    let cancelled = false;
    conn
      .call<ConfigGetResult>("config.get", { key: "ui.show-hidden" })
      .then((got) => {
        if (!cancelled) {
          setShowHidden(parseBool(got.value, false));
        }
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [conn]);

  const send = async (to: string | undefined, label: string, note: string) => {
    setStep({ kind: "sending" });
    try {
      const result = await conn.call<SendResult>(
        "send",
        { paths: chosen, ...(to ? { to } : {}), ...(note ? { note } : {}) },
        NO_TIMEOUT,
      );
      if (mountedRef.current) {
        setStep({ kind: "sent", result, label });
        refresh();
      }
    } catch (err) {
      if (mountedRef.current) {
        say(`send failed: ${errMessage(err)}`);
        setStep({ kind: "to" });
      }
    }
  };

  const restart = () => {
    setChosen([]);
    setStep({ kind: "pick" });
  };

  switch (step.kind) {
    case "pick":
      return (
        <Picker
          key={dir}
          dir={dir}
          chosen={chosen}
          showHidden={showHidden}
          onToggleHidden={() => setShowHidden((v) => !v)}
          onDir={setDir}
          onChosen={setChosen}
          onDone={() => setStep({ kind: "to" })}
          say={say}
        />
      );
    case "to":
      return (
        <Destination
          contacts={snapshot.contacts}
          count={chosen.length}
          onBack={() => setStep({ kind: "pick" })}
          onPick={(to, label) => setStep({ kind: "note", to, label })}
        />
      );
    case "note":
      return (
        <NoteStep
          label={step.label}
          setCapture={setCapture}
          onBack={() => setStep({ kind: "to" })}
          onSend={(note) => void send(step.to, step.label, note)}
        />
      );
    case "sending":
      return <Text>Preparing {chosen.length} item(s)… large folders take a while to hash.</Text>;
    case "sent":
      return <SentStep result={step.result} label={step.label} onAgain={restart} />;
  }
}
