import { Box, Text } from "ink";
import { useEffect } from "react";
import { useTextInput } from "../../text-input.js";

const isDigit = (c: string) => c >= "0" && c <= "9";
const isHex = (c: string) => /[0-9a-fA-F]/.test(c);

function CodeStep(props: {
  onCancel: () => void;
  onCode: (code: string) => void;
  say: (text: string) => void;
}) {
  const code = useTextInput({
    active: true,
    accept: isDigit,
    onCancel: props.onCancel,
    onSubmit: (value) => {
      if (value.length === 6) {
        props.onCode(value);
      } else {
        props.say("The code has 6 digits.");
      }
    },
  });
  return (
    <Box flexDirection="column">
      <Text>Pairing code (6 digits): {code}▏</Text>
      <Text dimColor>Enter to continue · Esc to go back</Text>
    </Box>
  );
}

function PeerStep(props: {
  code: string;
  onBack: () => void;
  onJoin: (code: string, peerEndpointId: string) => void;
  say: (text: string) => void;
}) {
  const peer = useTextInput({
    active: true,
    accept: isHex,
    onCancel: props.onBack,
    onSubmit: (value) => {
      if (value.length === 64) {
        props.onJoin(props.code, value.toLowerCase());
      } else {
        props.say("The device ID has 64 characters (0-9, a-f).");
      }
    },
  });
  return (
    <Box flexDirection="column">
      <Text>Code {props.code}</Text>
      <Text>Their device ID: {peer}▏</Text>
      <Text dimColor>Paste the 64 characters · Enter to pair · Esc to go back</Text>
    </Box>
  );
}

export function JoinView(props: {
  step: { kind: "code" } | { kind: "peer"; code: string };
  setCapture: (on: boolean) => void;
  say: (text: string) => void;
  onCancel: () => void;
  onCode: (code: string) => void;
  onBackToCode: () => void;
  onJoin: (code: string, peerEndpointId: string) => void;
}) {
  const { setCapture } = props;
  useEffect(() => {
    setCapture(true);
    return () => setCapture(false);
  }, [setCapture]);

  if (props.step.kind === "code") {
    return <CodeStep onCancel={props.onCancel} onCode={props.onCode} say={props.say} />;
  }
  return (
    <PeerStep
      code={props.step.code}
      onBack={props.onBackToCode}
      onJoin={props.onJoin}
      say={props.say}
    />
  );
}
