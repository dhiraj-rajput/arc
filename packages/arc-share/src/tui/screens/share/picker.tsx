import os from "node:os";
import path from "node:path";
import { Box, Text, useInput } from "ink";
import { useEffect, useState } from "react";
import { errMessage } from "../../../runtime.js";
import { type BrowserEntry, listDirectory } from "../../file-browser.js";
import { useSelection } from "../../list-keys.js";
import { clean, Empty, Row, ScrollHint, useViewport } from "../../widgets.js";

export function Picker(props: {
  dir: string;
  chosen: string[];
  showHidden: boolean;
  onToggleHidden: () => void;
  onDir: (dir: string) => void;
  onChosen: (paths: string[]) => void;
  onDone: () => void;
  say: (message: string) => void;
}) {
  const [entries, setEntries] = useState<BrowserEntry[] | undefined>();
  const [problem, setProblem] = useState<string | undefined>();
  const selected = useSelection(entries?.length ?? 0, true);
  const current = entries?.[selected];
  const view = useViewport(entries?.length ?? 0, selected, 1, 11);

  useEffect(() => {
    let stale = false;
    listDirectory(props.dir, props.showHidden).then(
      (found) => {
        if (!stale) {
          setEntries(found);
          setProblem(undefined);
        }
      },
      (err) => {
        if (!stale) {
          setEntries([]);
          setProblem(errMessage(err));
        }
      },
    );
    return () => {
      stale = true;
    };
  }, [props.dir, props.showHidden]);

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

  useInput((input, key) => {
    if (key.leftArrow || key.backspace || key.delete) {
      up();
    } else if ((key.rightArrow || key.return) && current?.isDirectory) {
      props.onDir(current.path);
    } else if (input === " " || key.return) {
      if (current) {
        toggle(current.path);
      }
    } else if (input === ".") {
      props.onToggleHidden();
    } else if (input === "~") {
      props.onDir(os.homedir());
    } else if (input === "n") {
      if (props.chosen.length === 0) {
        props.say("Choose something first: Space marks a file or folder.");
      } else {
        props.onDone();
      }
    }
  });

  const visible = entries ? entries.slice(view.start, view.end) : [];
  return (
    <Box flexDirection="column">
      <Text bold>{clean(props.dir)}</Text>
      {problem ? <Text color="red">{clean(problem)}</Text> : null}
      {entries === undefined || entries.length === 0 ? (
        <Empty loaded={entries !== undefined} text="This folder is empty." />
      ) : (
        <>
          <ScrollHint count={view.above} direction="up" />
          {visible.map((entry, offset) => {
            const index = view.start + offset;
            return (
              <Row key={entry.path} selected={index === selected}>
                {props.chosen.includes(entry.path) ? "[x]" : "[ ]"} {clean(entry.name)}
                {entry.isDirectory ? "/" : ""}
              </Row>
            );
          })}
          <ScrollHint count={view.below} direction="down" />
        </>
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
