import { render } from "ink";
import { cancelRunningTransfers, gameEventsFrom, loadGames } from "../games.js";
import type { IpcConnectionLike } from "../runtime.js";
import { parseBool } from "../settings.js";
import { App } from "./app.js";

/** Plays the Waiting Room full screen; it reacts to offers and to the transfer ending. */
async function playWaitingRoom(conn: IpcConnectionLike | undefined): Promise<void> {
  const games = await loadGames();
  const stored = await conn
    ?.call<{ value?: string }>("config.get", { key: "ui.ascii-games" })
    .catch(() => undefined);
  await games.playGame("dino", {
    embedded: true,
    ascii: parseBool(stored?.value, false),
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
  io: { stdout?: NodeJS.WriteStream; stdin?: NodeJS.ReadStream } = {},
): Promise<void> {
  let paths = sharePaths;
  for (;;) {
    let wantsGame = false;
    const instance = render(
      <App
        conn={conn}
        version={version}
        sharePaths={paths}
        onGame={() => {
          wantsGame = true;
        }}
      />,
      {
        stdout: io.stdout ?? process.stdout,
        stdin: io.stdin ?? process.stdin,
        exitOnCtrlC: false,
      },
    );
    await instance.waitUntilExit();
    if (!wantsGame) {
      return;
    }
    paths = [];
    try {
      await playWaitingRoom(conn);
    } catch (err) {
      process.stderr.write(`${err instanceof Error ? err.message : String(err)}\n`);
      return;
    }
  }
}
