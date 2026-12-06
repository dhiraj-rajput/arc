import { Box, Text } from "ink";
import type { ReactNode } from "react";
import { sanitizeTerminalText } from "../escape.js";
import { progressBar } from "../format.js";

/** Remote peers choose these strings, so they never reach the terminal unfiltered. */
export function clean(value: string | undefined, fallback = ""): string {
  return value === undefined || value === "" ? fallback : sanitizeTerminalText(value);
}

export function Panel(props: { title: string; children: ReactNode }) {
  return (
    <Box flexDirection="column" marginBottom={1}>
      <Text bold>{props.title}</Text>
      {props.children}
    </Box>
  );
}

export function Empty(props: { loaded: boolean; text: string }) {
  return <Text dimColor>{props.loaded ? props.text : "Loading…"}</Text>;
}

/** One row of a list; the selected row gets a marker and a colour. */
export function Row(props: { selected: boolean; children: ReactNode }) {
  return (
    <Text {...(props.selected ? { color: "cyan" } : {})}>
      {props.selected ? "› " : "  "}
      {props.children}
    </Text>
  );
}

export function Bar(props: { fraction: number; width?: number }) {
  return <Text color="green">{progressBar(props.fraction, props.width ?? 20)}</Text>;
}

export function Dot(props: { online: boolean | undefined }) {
  if (props.online === undefined) {
    return <Text dimColor>·</Text>;
  }
  return <Text color={props.online ? "green" : "gray"}>{props.online ? "●" : "○"}</Text>;
}
