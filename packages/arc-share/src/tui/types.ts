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
}
