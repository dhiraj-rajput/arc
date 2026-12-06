import os from "node:os";
import path from "node:path";
import { Box, Text, useInput } from "ink";
import { useEffect, useState } from "react";
import type { SendResult } from "../../generated/ipc.js";
import { NO_TIMEOUT } from "../../runtime.js";
import { parseBool } from "../../settings.js";
import { type BrowserEntry, listDirectory } from "../file-browser.js";
import { useSelection } from "../list-keys.js";
import { useTextInput } from "../text-input.js";
import type { ScreenProps } from "../types.js";
import { clean, Empty, Row } from "../widgets.js";

type Step =
  | { kind: "pick" }
  | { kind: "to" }
  | { kind: "note"; to: string | undefined; label: string }
  | { kind: "sending" }
  | { kind: "sent"; result: SendResult; label: string };

type ShareProps = ScreenProps;

function message(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export function ShareScreen(props: ShareProps) {
  const [step, setStep] = useState<Step>(
    props.sharePaths.length > 0 ? { kind: "to" } : { kind: "pick" },
  );
  const [chosen, setChosen] = useState<string[]>(props.sharePaths);
  const [dir, setDir] = useState(() => process.cwd());

  const send = async (to: string | undefined, label: string, note: string) => {
    setStep({ kind: "sending" });
    try {
      const result = await props.conn.call<SendResult>(
        "send",
        { paths: chosen, ...(to ? { to } : {}), ...(note ? { note } : {}) },
        NO_TIMEOUT,
      );
      setStep({ kind: "sent", result, label });
      props.refresh();
    } catch (err) {
      props.say(`send failed: ${message(err)}`);
      setStep({ kind: "to" });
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
          {...props}
          dir={dir}
          chosen={chosen}
          onDir={setDir}
          onChosen={setChosen}
          onDone={() => setStep({ kind: "to" })}
        />
      );
    case "to":
      return (
        <Destination
          {...props}
          count={chosen.length}
          onBack={restart}
          onPick={(to, label) => setStep({ kind: "note", to, label })}
        />
      );
    case "note":
      return (
        <Note
          {...props}
          label={step.label}
          onBack={() => setStep({ kind: "to" })}
          onSend={(note) => void send(step.to, step.label, note)}
        />
      );
    case "sending":
      return <Text>Preparing {chosen.length} item(s)… large folders take a while to hash.</Text>;
    case "sent":
      return <Sent {...props} result={step.result} label={step.label} onAgain={restart} />;
  }
}

function Picker(
  props: ShareProps & {
    dir: string;
    chosen: string[];
    onDir: (dir: string) => void;
    onChosen: (paths: string[]) => void;
    onDone: () => void;
  },
) {
  const [entries, setEntries] = useState<BrowserEntry[] | undefined>();
  const [hidden, setHidden] = useState(false);
  const { conn } = props;
  useEffect(() => {
    conn
      .call<{ value?: string }>("config.get", { key: "ui.show-hidden" })
      .then((got) => setHidden(parseBool(got.value, false)))
      .catch(() => undefined);
  }, [conn]);
  const [problem, setProblem] = useState<string | undefined>();
  const selected = useSelection(entries?.length ?? 0, props.active);
  const current = entries?.[selected];

  useEffect(() => {
    let stale = false;
    listDirectory(props.dir, hidden).then(
      (found) => {
        if (!stale) {
          setEntries(found);
          setProblem(undefined);
        }
      },
      (err) => {
        if (!stale) {
          setEntries([]);
          setProblem(message(err));
        }
      },
    );
    return () => {
      stale = true;
    };
  }, [props.dir, hidden]);

  const toggle = (target: string) =>
    props.onChosen(
      props.chosen.includes(target)
        ? props.chosen.filter((p) => p !== target)
        : [...props.chosen, target],
    );
  const up = () => {
    const parent = path.dirname(props.dir);
    if (parent !== props.dir) {
      props.onDir(parent);
    }
  };

  useInput(
    (input, key) => {
      if (key.leftArrow || key.backspace || key.delete) {
        up();
      } else if ((key.rightArrow || key.return) && current?.isDirectory) {
        props.onDir(current.path);
      } else if (input === " " || key.return) {
        if (current) {
          toggle(current.path);
        }
      } else if (input === ".") {
        setHidden((value) => !value);
      } else if (input === "~") {
        props.onDir(os.homedir());
      } else if (input === "n") {
        if (props.chosen.length === 0) {
          props.say("Choose something first: Space marks a file or folder.");
        } else {
          props.onDone();
        }
      }
    },
    { isActive: props.active },
  );

  return (
    <Box flexDirection="column">
      <Text bold>{clean(props.dir)}</Text>
      {problem ? <Text color="red">{clean(problem)}</Text> : null}
      {entries === undefined || entries.length === 0 ? (
        <Empty loaded={entries !== undefined} text="This folder is empty." />
      ) : (
        entries.map((entry, index) => (
          <Row key={entry.path} selected={index === selected}>
            {props.chosen.includes(entry.path) ? "[x]" : "[ ]"} {clean(entry.name)}
            {entry.isDirectory ? "/" : ""}
          </Row>
        ))
      )}
      <Box marginTop={1}>
        <Text dimColor>
          {props.chosen.length} chosen · Space mark · Enter open folder · ←/Backspace up · . hidden
          · ~ home · n next
        </Text>
      </Box>
    </Box>
  );
}

function Destination(
  props: ShareProps & {
    count: number;
    onBack: () => void;
    onPick: (to: string | undefined, label: string) => void;
  },
) {
  const { contacts } = props.snapshot;
  const choices: Array<{ to: string | undefined; label: string; hint: string }> = [
    {
      to: undefined,
      label: "A link",
      hint: "Anyone who gets the ticket can download while you are online",
    },
    ...contacts.map((contact) => ({
      to: contact.handle,
      label: clean(contact.displayName, contact.handle),
      hint: clean(contact.handle),
    })),
  ];
  const selected = useSelection(choices.length, props.active);

  useInput(
    (_input, key) => {
      const choice = choices[selected];
      if (key.return && choice) {
        props.onPick(choice.to, choice.label);
      } else if (key.escape || key.backspace || key.delete) {
        props.onBack();
      }
    },
    { isActive: props.active },
  );

  return (
    <Box flexDirection="column">
      <Text bold>Send {props.count} item(s) to</Text>
      {choices.map((choice, index) => (
        <Row key={choice.to ?? "link"} selected={index === selected}>
          {choice.label} <Text dimColor>{choice.hint}</Text>
        </Row>
      ))}
      <Box marginTop={1}>
        <Text dimColor>Enter choose · Esc start over</Text>
      </Box>
    </Box>
  );
}

function Note(
  props: ShareProps & { label: string; onBack: () => void; onSend: (note: string) => void },
) {
  const { setCapture, active } = props;
  useEffect(() => {
    setCapture(active);
    return () => setCapture(false);
  }, [active, setCapture]);
  const note = useTextInput({
    active,
    onCancel: props.onBack,
    onSubmit: props.onSend,
  });
  return (
    <Box flexDirection="column">
      <Text>To: {props.label}</Text>
      <Text>Note (optional): {note}▏</Text>
      <Text dimColor>Enter to send · Esc to go back</Text>
    </Box>
  );
}

function Sent(props: ShareProps & { result: SendResult; label: string; onAgain: () => void }) {
  useInput(
    (input) => {
      if (input === "n") {
        props.onAgain();
      }
    },
    { isActive: props.active },
  );
  const { result } = props;
  return (
    <Box flexDirection="column">
      <Text color="green">
        {result.ticket ? "Ready to share." : `Sent to ${props.label}.`}{" "}
        <Text dimColor>({clean(result.state)})</Text>
      </Text>
      {result.ticket ? (
        <Box flexDirection="column">
          <Text>Give this ticket to the other person; they run `arc get` with it:</Text>
          <Text wrap="wrap" color="cyan">
            {clean(result.ticket)}
          </Text>
        </Box>
      ) : null}
      <Text dimColor>Progress is on the Transfers screen · n share something else</Text>
    </Box>
  );
}
