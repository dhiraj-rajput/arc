import { gameEventsFrom, loadGames } from "../games.js";
import type { ConfigGetResult } from "../ipc-types.js";
import { EXIT_CODES, type ExitCode } from "../runtime.js";
import { parseBool } from "../settings.js";
import { type Invocation, withOptionalDaemon } from "./context.js";

/** `arc games [dino|snake]`: the Waiting Room, on its own. */
export async function runGamesCommand(run: Invocation): Promise<ExitCode> {
  const name = run.positionals[1] ?? "dino";
  if (name !== "dino" && name !== "snake") {
    return run.usageError('games takes "dino" or "snake".');
  }
  if (!run.isInteractive) {
    return run.usageError("The games need an interactive terminal.");
  }

  await withOptionalDaemon(run, async (client) => {
    let ascii = false;
    if (client) {
      try {
        const stored = await client.call<ConfigGetResult>("config.get", { key: "ui.ascii-games" });
        ascii = parseBool(stored.value, false);
      } catch {
        // Use default when config cannot be read.
      }
    }
    const games = await loadGames();
    await games.playGame(name, {
      embedded: true,
      ascii,
      ...(client ? { subscribe: gameEventsFrom(client) } : {}),
    });
  });
  return EXIT_CODES.OK;
}
