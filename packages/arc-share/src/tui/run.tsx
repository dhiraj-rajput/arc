import { render } from "ink";
import {
  cancelRunningTransfers,
  type GameExitReason,
  type GameName,
  gameEventsFrom,
  loadGames,
} from "../games.js";
import { errMessage, type IpcConnectionLike } from "../runtime.js";
import { parseBool } from "../settings.js";
import { App, TRANSFERS_INDEX } from "./app.js";

export interface TuiIo {
  stdout?: NodeJS.WriteStream;
  stdin?: NodeJS.ReadStream;
  reconnect?: () => Promise<IpcConnectionLike>;
}

/** Plays the Waiting Room full screen; it reacts to offers and to the transfer ending. */
async function playWaitingRoom(
  conn: IpcConnectionLike | undefined,
  gameName: GameName,
  io: TuiIo,
): Promise<GameExitReason> {
  const games = await loadGames();
  const stored = await conn
    ?.call<{ value?: string }>("config.get", { key: "ui.ascii-games" })
    .catch(() => undefined);
  return games.playGame(gameName, {
    embedded: true,
    ascii: parseBool(stored?.value, false),
    ...(io.stdin ? { stdin: io.stdin } : {}),
    ...(io.stdout ? { stdout: io.stdout } : {}),
    ...(conn
      ? {
          subscribe: gameEventsFrom(conn),
          onCancelTransfer: () => void cancelRunningTransfers(conn).catch(() => undefined),
        }
      : {}),
  });
}

/** Shows the interface until the user quits; resolves when it has been closed. */
export async function runTui(
  conn: IpcConnectionLike,
  version: string,
  sharePaths: string[] = [],
  io: TuiIo = {},
): Promise<void> {
  let paths = sharePaths;
  let initialScreen: number | undefined;
  for (;;) {
    let requestedGame: GameName | undefined;
    const instance = render(
      <App
        conn={conn}
        version={version}
        sharePaths={paths}
        {...(initialScreen !== undefined ? { initialScreen } : {})}
        {...(io.reconnect ? { reconnect: io.reconnect } : {})}
        onGame={(game) => {
          requestedGame = game;
        }}
      />,
      {
        stdout: io.stdout ?? process.stdout,
        stdin: io.stdin ?? process.stdin,
        exitOnCtrlC: false,
      },
    );
    await instance.waitUntilExit();
    if (!requestedGame) {
      return;
    }
    paths = [];
    initialScreen = TRANSFERS_INDEX;
    try {
      const reason = await playWaitingRoom(conn, requestedGame, io);
      if (reason === "quit-ui") {
        return;
      }
    } catch (err) {
      process.stderr.write(`${errMessage(err)}\n`);
      return;
    }
  }
}
