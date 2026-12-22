import type { GameName } from "../games.js";
import type { IpcConnectionLike } from "../runtime.js";
import type { DaemonSnapshot } from "./daemon-state.js";

/** What every screen receives from the app. */
export interface ScreenProps {
  snapshot: DaemonSnapshot;
  conn: IpcConnectionLike;
  /** Shows a one-line result at the bottom. */
  say: (message: string) => void;
  refresh: () => void;
  /** While a screen is reading text or showing a modal, the app stops treating keys as shortcuts. */
  setCapture: (on: boolean) => void;
  /** Paths from `arc <path>`; the Share screen starts from them once. */
  sharePaths: string[];
  /** Marks CLI-provided share paths as consumed so switching tabs does not re-stage them. */
  consumeSharePaths: () => void;
  /** Leaves the interface for a Waiting Room game, then comes back. */
  playGame: (game?: GameName) => void;
}
