import { Box, Text, useApp, useInput } from "ink";
import { type ComponentType, useCallback, useState } from "react";
import type { IpcConnectionLike } from "../runtime.js";
import { useDaemon } from "./daemon-state.js";
import { ContactsScreen } from "./screens/contacts.js";
import { DoctorScreen } from "./screens/doctor.js";
import { HistoryScreen } from "./screens/history.js";
import { HomeScreen } from "./screens/home.js";
import { OffersScreen } from "./screens/offers.js";
import { PairScreen } from "./screens/pair.js";
import { SettingsScreen } from "./screens/settings.js";
import { ShareScreen } from "./screens/share.js";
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
  { key: "2", title: "Share", hint: "", Component: ShareScreen },
  {
    key: "3",
    title: "Transfers",
    hint: "p pause/resume · x cancel · g play while you wait",
    Component: TransfersScreen,
  },
  {
    key: "4",
    title: "Offers",
    hint: "a accept · s choose files · d decline",
    Component: OffersScreen,
  },
  { key: "5", title: "Contacts", hint: "", Component: ContactsScreen },
  { key: "6", title: "Pair", hint: "", Component: PairScreen },
  { key: "7", title: "History", hint: "r reload", Component: HistoryScreen },
  { key: "8", title: "Doctor", hint: "r run again", Component: DoctorScreen },
  { key: "9", title: "Settings", hint: "Space change", Component: SettingsScreen },
];

const SHARE = SCREENS.findIndex((screen) => screen.title === "Share");

export function App(props: {
  conn: IpcConnectionLike;
  version: string;
  sharePaths?: string[];
  onGame?: () => void;
}) {
  const { exit } = useApp();
  const { snapshot, refresh } = useDaemon(props.conn);
  const sharePaths = props.sharePaths ?? [];
  const [index, setIndex] = useState(sharePaths.length > 0 ? SHARE : 0);
  const [message, setMessage] = useState("");
  const [capturing, setCapturing] = useState(false);
  const { onGame } = props;
  const playGame = useCallback(() => {
    if (onGame) {
      onGame();
      exit();
    }
  }, [onGame, exit]);
  const say = useCallback((text: string) => setMessage(text), []);
  const setCapture = useCallback((on: boolean) => setCapturing(on), []);

  const go = (next: number) => {
    setIndex(next);
    setMessage("");
  };

  // Ctrl+C always leaves, even while a text field has the keyboard.
  useInput((input, key) => {
    if (key.ctrl && input === "c") {
      exit();
    }
  });
  useInput(
    (input, key) => {
      if (input === "q") {
        exit();
        return;
      }
      const direct = SCREENS.findIndex((screen) => screen.key === input);
      if (direct >= 0) {
        go(direct);
      } else if (key.tab) {
        go((index + (key.shift ? SCREENS.length - 1 : 1)) % SCREENS.length);
      }
    },
    { isActive: !capturing },
  );

  const running = snapshot.transfers.filter(
    (t) => !["complete", "failed", "cancelled"].includes(t.state),
  ).length;
  const current = SCREENS[index];
  const hint = [current?.hint, capturing ? "Esc back" : "Tab screens · q quit"]
    .filter(Boolean)
    .join(" · ");

  return (
    <Box flexDirection="column" paddingX={1}>
      <Text>
        <Text bold>arc</Text> <Text dimColor>{props.version}</Text>
      </Text>
      <Box marginBottom={1} flexWrap="wrap">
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
            setCapture={setCapture}
            sharePaths={sharePaths}
            playGame={playGame}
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
