/** Shared types and timing constants for a Waiting Room game session. */
import type { Game, InputEvent } from "./game.js";
import type { Key } from "./terminal.js";

/** Pause between the last reason clearing and the game moving again. */
export const RESUME_DELAY_MS = 1500;
/** Time lost beyond this is dropped, so a stalled client never fast-forwards the game. */
export const MAX_CATCH_UP_MS = 100;

export type PauseReason =
  | "user"
  | "menu"
  | "confirm-quit"
  | "offer"
  | "error"
  | "too-small"
  | "hidden";

export type TransferOutcome =
  | { readonly kind: "complete" }
  | { readonly kind: "failed"; readonly message: string };

export interface Session<S> {
  readonly game: Game<S>;
  readonly seed: number;
  readonly state: S;
  readonly pauses: readonly PauseReason[];
  readonly resumeMs: number;
  readonly carryMs: number;
  readonly steps: number;
  readonly queued: readonly InputEvent[];
  readonly outcome: TransferOutcome | null;
  readonly offerText: string;
  readonly errorText: string;
  /** Set once this run's score has been reported. */
  readonly reported: boolean;
}

export type SessionEvent =
  | { readonly type: "key"; readonly key: Key; readonly kind?: InputEvent["kind"] }
  | { readonly type: "resize"; readonly columns: number; readonly rows: number }
  | { readonly type: "visibility"; readonly hidden: boolean }
  | { readonly type: "offer"; readonly text: string }
  | { readonly type: "offer-closed" }
  | { readonly type: "error"; readonly message: string }
  | { readonly type: "error-cleared" }
  | { readonly type: "transfer-complete" }
  | { readonly type: "transfer-failed"; readonly message: string }
  | { readonly type: "transfer-retried" };

/** Things only the host can do. */
export type Effect =
  | { readonly type: "run-ended"; readonly gameId: string; readonly seed: number; score: number }
  | { readonly type: "quit-ui" }
  | { readonly type: "cancel-transfer" }
  | { readonly type: "retry-transfer" }
  | { readonly type: "show-summary" }
  | { readonly type: "leave-game" };

export interface Update<S> {
  readonly session: Session<S>;
  readonly effects: readonly Effect[];
}
