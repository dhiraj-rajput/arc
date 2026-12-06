import { Box, Text, useApp, useInput } from "ink";
import { type ComponentType, useCallback, useState } from "react";
import type { IpcConnectionLike } from "../runtime.js";
import { useDaemon } from "./daemon-state.js";
import { ContactsScreen } from "./screens/contacts.js";
import { DoctorScreen } from "./screens/doctor.js";
import { HistoryScreen } from "./screens/history.js";
import { HomeScreen } from "./screens/home.js";
import { OffersScreen } from "./screens/offers.js";
import { TransfersScreen } from "./screens/transfers.js";
import type { ScreenProps } from "./types.js";

interface ScreenDef {
  key: string;
  title: string;
  hint: string;
  Component: ComponentType<ScreenProps>;
}

const SCREENS: readonly ScreenDef[] = [
  { key: "1", title: "Home", hint: "", Component: HomeScreen },
  { key: "2", title: "Transfers", hint: "p pause/resume · x cancel", Component: TransfersScreen },
  { key: "3", title: "Offers", hint: "a accept · d decline", Component: OffersScreen },
  { key: "4", title: "Contacts", hint: "", Component: ContactsScreen },
  { key: "5", title: "History", hint: "r reload", Component: HistoryScreen },
  { key: "6", title: "Doctor", hint: "r run again", Component: DoctorScreen },
];

export function App(props: { conn: IpcConnectionLike; version: string }) {
  const { exit } = useApp();
  const { snapshot, refresh } = useDaemon(props.conn);
  const [index, setIndex] = useState(0);
  const [message, setMessage] = useState("");
  const say = useCallback((text: string) => setMessage(text), []);

  useInput((input, key) => {
    if (input === "q" || (key.ctrl && input === "c")) {
      exit();
      return;
    }
    const direct = SCREENS.findIndex((screen) => screen.key === input);
    if (direct >= 0) {
      setIndex(direct);
      setMessage("");
    } else if (key.rightArrow || key.tab) {
      setIndex((current) => (current + 1) % SCREENS.length);
      setMessage("");
    } else if (key.leftArrow) {
      setIndex((current) => (current + SCREENS.length - 1) % SCREENS.length);
      setMessage("");
    }
  });

  const running = snapshot.transfers.filter(
    (t) => !["complete", "failed", "cancelled"].includes(t.state),
  ).length;
  const current = SCREENS[index];
  const hint = [current?.hint, "←/→ screens · q quit"].filter(Boolean).join(" · ");

  return (
    <Box flexDirection="column" paddingX={1}>
      <Box marginBottom={1}>
        <Text bold>arc </Text>
        <Text dimColor>{props.version} </Text>
        {SCREENS.map((screen, i) => {
          const badge =
            screen.title === "Offers" && snapshot.offers.length > 0
              ? ` (${snapshot.offers.length})`
              : screen.title === "Transfers" && running > 0
                ? ` (${running})`
                : "";
          return (
            <Text
              key={screen.key}
              inverse={i === index}
              {...(i === index ? { color: "cyan" } : {})}
            >
              {` ${screen.key} ${screen.title}${badge} `}
            </Text>
          );
        })}
      </Box>
      {snapshot.error ? <Text color="red">Daemon: {snapshot.error}</Text> : null}
      {SCREENS.map((screen, i) =>
        i === index ? (
          <screen.Component
            key={screen.key}
            snapshot={snapshot}
            conn={props.conn}
            active
            say={say}
            refresh={refresh}
          />
        ) : null,
      )}
      <Box marginTop={1} flexDirection="column">
        {message ? <Text color="yellow">{message}</Text> : null}
        <Text dimColor>{hint}</Text>
      </Box>
    </Box>
  );
}
