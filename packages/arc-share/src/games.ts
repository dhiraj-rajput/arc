import type { JsonRpcNotification, OfferChangedEvent, TransferDoneEvent } from "./ipc-types.js";
import { type IpcConnectionLike, isTransferActive } from "./runtime.js";

/** What the game needs to hear; the same shapes as `SessionEvent` in arc-games. */
export type GameEvent =
  | { type: "offer"; text: string }
  | { type: "offer-closed" }
  | { type: "transfer-complete" }
  | { type: "transfer-failed"; message: string };

export type GameName = "dino" | "snake";
export type GameExitReason = "leave" | "quit-ui" | "summary";

interface GamesModule {
  playGame(
    name: GameName,
    options: {
      embedded?: boolean;
      ascii?: boolean;
      stdin?: NodeJS.ReadStream;
      stdout?: NodeJS.WriteStream;
      subscribe?: (send: (event: GameEvent) => void) => () => void;
      onCancelTransfer?: () => void;
    },
  ): Promise<GameExitReason>;
}

/** The games ship inside this package (`dist/games`); a source checkout finds the sibling package. */
const LOCATIONS = ["./games/index.js", "../../arc-games/dist/index.js"];

export async function loadGames(): Promise<GamesModule> {
  for (const location of LOCATIONS) {
    try {
      return (await import(new URL(location, import.meta.url).href)) as GamesModule;
    } catch {
      // Try the next place.
    }
  }
  throw new Error("The games are not installed with this build of arc.");
}

/** Turns daemon notifications into the events the Waiting Room reacts to. */
export function gameEventsFrom(
  conn: IpcConnectionLike,
): (send: (event: GameEvent) => void) => () => void {
  return (send) =>
    conn.onNotification((notification: JsonRpcNotification) => {
      if (notification.method === "offer.changed") {
        const offer = (notification.params ?? {}) as Partial<OfferChangedEvent>;
        send(
          offer.state === "pending"
            ? { type: "offer", text: "A file offer is waiting for you" }
            : { type: "offer-closed" },
        );
      } else if (notification.method === "transfer.done") {
        const done = (notification.params ?? {}) as Partial<TransferDoneEvent>;
        send(
          done.ok === false
            ? { type: "transfer-failed", message: done.error ?? "The transfer failed" }
            : { type: "transfer-complete" },
        );
      }
    });
}

/** Cancels every transfer that is still active, for the game's "cancel transfer" choice. */
export async function cancelRunningTransfers(conn: IpcConnectionLike): Promise<void> {
  const list = await conn.call<{ transfers: Array<{ transferId: string; state: string }> }>(
    "transfers.list",
  );
  for (const transfer of list.transfers) {
    if (isTransferActive(transfer.state)) {
      await conn.call("cancel", { transferId: transfer.transferId });
    }
  }
}
