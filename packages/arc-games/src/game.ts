/** Game plugin API (docs/ARC-PLAN.md §8.1). */
import type { Canvas } from "./canvas.js";

/** Fixed simulation timestep: 60 Hz. */
export const STEP_MS = 1000 / 60;

export type Action = "up" | "down" | "left" | "right" | "primary";

export const ACTIONS: readonly Action[] = ["up", "down", "left", "right", "primary"];

/**
 * `tap` is a key press from a plain terminal, which never reports key-up.
 * `down` and `up` are true key events (for example from the Kitty keyboard protocol).
 */
export interface InputEvent {
  readonly action: Action;
  readonly kind: "tap" | "down" | "up";
}

export interface Input {
  readonly events: readonly InputEvent[];
}

export const NO_INPUT: Input = { events: [] };

export type GameStatus = "running" | "over" | "won";

/**
 * A game is a set of pure functions over an immutable, JSON-serialisable state:
 * the same seed and the same input log always give the same states.
 */
export interface Game<S> {
  /** Also the high-score table key: lowercase letters, digits and `-`. */
  readonly id: string;
  readonly title: string;
  /** Canvas size in cells. Row 0 and the last row belong to the host's HUD and help line. */
  readonly width: number;
  readonly height: number;
  readonly help: string;
  init(seed: number): S;
  step(state: S, input: Input, dtMs: number): S;
  render(state: S, canvas: Canvas): void;
  score(state: S): number;
  status(state: S): GameStatus;
}
