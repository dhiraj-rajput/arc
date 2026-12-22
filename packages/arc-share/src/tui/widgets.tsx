import { Box, Text, useStdout } from "ink";
import { type ReactNode, useEffect, useState } from "react";
import { sanitizeTerminalText } from "../escape.js";
import { progressBar } from "../format.js";

/** Remote peers choose these strings, so neither value nor fallback reaches the terminal unfiltered. */
export function clean(value: string | undefined, fallback = ""): string {
  return value === undefined || value === ""
    ? sanitizeTerminalText(fallback)
    : sanitizeTerminalText(value);
}

/** Tracks terminal row count reactively across terminal resizes. */
export function useTerminalRows(): number {
  const { stdout } = useStdout();
  const [rows, setRows] = useState(() => stdout.rows ?? 24);

  useEffect(() => {
    const update = () => setRows(stdout.rows ?? 24);
    update();
    stdout.on("resize", update);
    return () => {
      stdout.off("resize", update);
    };
  }, [stdout]);

  return rows;
}

interface ViewportWindow {
  start: number;
  end: number;
  above: number;
  below: number;
}

/** Computes a visible slice around `selected` so long lists never overflow terminal height. */
function computeWindow(total: number, selected: number, maxVisible: number): ViewportWindow {
  if (total <= 0) {
    return { start: 0, end: 0, above: 0, below: 0 };
  }
  const size = Math.max(1, Math.min(total, maxVisible));
  const clamped = Math.max(0, Math.min(total - 1, selected));
  let start = Math.max(0, clamped - Math.floor(size / 2));
  let end = start + size;
  if (end > total) {
    end = total;
    start = Math.max(0, end - size);
  }
  return { start, end, above: start, below: total - end };
}

export function useViewport(
  total: number,
  selected: number,
  rowsPerItem = 1,
  reservedRows = 9,
): ViewportWindow {
  const rows = useTerminalRows();
  const available = Math.max(3, Math.floor((rows - reservedRows) / Math.max(1, rowsPerItem)));
  return computeWindow(total, selected, available);
}

export function ScrollHint(props: { count: number; direction: "up" | "down" }) {
  if (props.count <= 0) {
    return null;
  }
  const arrow = props.direction === "up" ? "↑" : "↓";
  return (
    <Text dimColor>
      {"  "}
      {arrow} {props.count} more
    </Text>
  );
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
