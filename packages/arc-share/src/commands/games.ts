import { gameEventsFrom, loadGames } from "../games.js";
import type { IpcConnectionLike } from "../runtime.js";
import { EXIT_CODES, type ExitCode } from "../runtime.js";
import { parseBool } from "../settings.js";
import type { Invocation } from "./context.js";

/** `arc games [dino|snake]`: the Waiting Room, on its own. */
export async function runGamesCommand(run: Invocation): Promise<ExitCode> {
  const name = run.positionals[1] ?? "dino";
  if (name !== "dino" && name !== "snake") {
    return run.usageError('games takes "dino" or "snake".');
  }
  if (!run.isTTY) {
    return run.usageError("The games need an interactive terminal.");
  }

  // With a daemon running, the game reacts to offers and transfers; without one it still plays.
  let client: IpcConnectionLike | undefined;
  let ascii = false;
  try {
    client = await run.probe();
    await client.handshake(run.version);
    const stored = await client.call<{ value?: string }>("config.get", { key: "ui.ascii-games" });
    ascii = parseBool(stored.value, false);
  } catch {
    // Not running; carry on without it.
  }
  try {
    const games = await loadGames();
    await games.playGame(name, {
      embedded: true,
      ascii,
      ...(client ? { subscribe: gameEventsFrom(client) } : {}),
    });
  } finally {
    client?.close();
  }
  return EXIT_CODES.OK;
}
