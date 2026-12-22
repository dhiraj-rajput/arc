import { Box, Text, useInput } from "ink";
import { useEffect } from "react";
import type { ContactSummary, SendResult } from "../../../ipc-types.js";
import { useSelection } from "../../list-keys.js";
import { useTextInput } from "../../text-input.js";
import { clean, Row, ScrollHint, useViewport } from "../../widgets.js";

export function Destination(props: {
  contacts: ContactSummary[];
  count: number;
  onBack: () => void;
  onPick: (to: string | undefined, label: string) => void;
}) {
  const choices: Array<{ to: string | undefined; label: string; hint: string }> = [
    {
      to: undefined,
      label: "A link",
      hint: "Anyone who gets the ticket can download while you are online",
    },
    ...props.contacts.map((contact) => ({
      to: contact.handle,
      label: clean(contact.displayName, contact.handle),
      hint: clean(contact.handle),
    })),
  ];
  const selected = useSelection(choices.length, true);
  const view = useViewport(choices.length, selected, 1, 11);

  useInput((_input, key) => {
    const choice = choices[selected];
    if (key.return && choice) {
      props.onPick(choice.to, choice.label);
    } else if (key.escape || key.backspace || key.delete) {
      props.onBack();
    }
  });

  const visible = choices.slice(view.start, view.end);
  return (
    <Box flexDirection="column">
      <Text bold>Send {props.count} item(s) to</Text>
      <ScrollHint count={view.above} direction="up" />
      {visible.map((choice, offset) => {
        const index = view.start + offset;
        return (
          <Row key={choice.to ?? "link"} selected={index === selected}>
            {choice.label} <Text dimColor>{choice.hint}</Text>
          </Row>
        );
      })}
      <ScrollHint count={view.below} direction="down" />
      <Box marginTop={1}>
        <Text dimColor>Enter choose · Esc back to files</Text>
      </Box>
    </Box>
  );
}

export function NoteStep(props: {
  label: string;
  setCapture: (on: boolean) => void;
  onBack: () => void;
  onSend: (note: string) => void;
}) {
  const { setCapture } = props;
  useEffect(() => {
    setCapture(true);
    return () => setCapture(false);
  }, [setCapture]);

  const note = useTextInput({
    active: true,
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

export function SentStep(props: { result: SendResult; label: string; onAgain: () => void }) {
  useInput((input) => {
    if (input === "n") {
      props.onAgain();
    }
  });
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
