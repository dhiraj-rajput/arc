import type { IpcConnectionLike } from "../runtime.js";
import type { DaemonSnapshot } from "./daemon-state.js";

/** What every screen receives from the app. */
export interface ScreenProps {
  snapshot: DaemonSnapshot;
  conn: IpcConnectionLike;
  /** Only the visible screen reacts to keys. */
  active: boolean;
  /** Shows a one-line result at the bottom. */
  say: (message: string) => void;
  refresh: () => void;
  /** While a screen is reading text, the app stops treating keys as shortcuts. */
  setCapture: (on: boolean) => void;
  /** Paths from `arc <path>`; the Share screen starts from them. */
  sharePaths: string[];
  /** Leaves the interface for a game while files move, then comes back. */
  playGame: () => void;
}
