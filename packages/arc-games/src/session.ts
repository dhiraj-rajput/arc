/**
 * Host-side rules around a game: fixed timestep, pause and resume, transfer events and
 * overlays (docs/ARC-PLAN.md §8.2). Pure: the host owns clocks, streams and the daemon.
 */
import { Canvas } from "./canvas.js";
import { ACTIONS, type Action, type Game, type InputEvent, STEP_MS } from "./game.js";
import { nextInt, seedRng } from "./rng.js";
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

const KEY_ACTIONS: Readonly<Record<string, Action>> = {
  up: "up",
  down: "down",
  left: "left",
  right: "right",
  space: "primary",
};

const RELEASE_ALL: readonly InputEvent[] = ACTIONS.map((action) => ({ action, kind: "up" }));

export function createSession<S>(game: Game<S>, seed: number): Session<S> {
  return {
    game,
    seed: seed >>> 0,
    state: game.init(seed >>> 0),
    pauses: [],
    resumeMs: 0,
    carryMs: 0,
    steps: 0,
    queued: [],
    outcome: null,
    offerText: "",
    errorText: "",
    reported: false,
  };
}

/** Whether time changes anything. When false the host needs no timer at all. */
export function isTicking<S>(session: Session<S>): boolean {
  return (
    session.pauses.length === 0 &&
    session.outcome === null &&
    session.game.status(session.state) === "running"
  );
}

function pause<S>(session: Session<S>, reason: PauseReason): Session<S> {
  if (session.pauses.includes(reason)) return session;
  // Releasing every key here means nothing stays stuck if the key-up arrives while paused.
  return { ...session, pauses: [...session.pauses, reason], queued: RELEASE_ALL, carryMs: 0 };
}

function resume<S>(session: Session<S>, ...reasons: readonly PauseReason[]): Session<S> {
  const pauses = session.pauses.filter((reason) => !reasons.includes(reason));
  if (pauses.length === session.pauses.length) return session;
  const resumeMs = pauses.length === 0 && session.steps > 0 ? RESUME_DELAY_MS : 0;
  return { ...session, pauses, resumeMs };
}

function report<S>(session: Session<S>): Update<S> {
  if (session.reported) return { session, effects: [] };
  const { game, seed, state } = session;
  return {
    session: { ...session, reported: true },
    effects: [{ type: "run-ended", gameId: game.id, seed, score: game.score(state) }],
  };
}

function withEffect<S>(session: Session<S>, effect: Effect): Update<S> {
  return { session, effects: [effect] };
}

function reportThen<S>(session: Session<S>, effect: Effect): Update<S> {
  const ended = report(session);
  return { session: ended.session, effects: [...ended.effects, effect] };
}

function restart<S>(session: Session<S>): Update<S> {
  const ended = report(session);
  const [seed] = nextInt(seedRng(session.seed), 0x100000000);
  const kept = session.pauses.filter((r) => r !== "menu" && r !== "user");
  return {
    session: { ...createSession(session.game, seed), pauses: kept },
    effects: ended.effects,
  };
}

function handleKey<S>(session: Session<S>, key: Key, kind: InputEvent["kind"]): Update<S> {
  const same: Update<S> = { session, effects: [] };
  const to = (next: Session<S>): Update<S> => ({ session: next, effects: [] });
  const has = (reason: PauseReason): boolean => session.pauses.includes(reason);
  const action = KEY_ACTIONS[key];
  if (kind === "up") {
    if (!action || !isTicking(session)) return same;
    return to({ ...session, queued: [...session.queued, { action, kind }] });
  }

  if (has("confirm-quit")) {
    if (key === "q" || key === "ctrl-c") return reportThen(session, { type: "quit-ui" });
    if (key === "c" && session.outcome === null) {
      return withEffect(resume(session, "confirm-quit"), { type: "cancel-transfer" });
    }
    return key === "escape" ? to(resume(session, "confirm-quit")) : same;
  }
  if (key === "ctrl-c") return to(pause(session, "confirm-quit"));
  // The offer banner has the focus; the host handles accept, decline and details.
  if (has("offer")) return same;

  if (session.outcome !== null) {
    if (key === "enter") return withEffect(session, { type: "show-summary" });
    if (key === "r" && session.outcome.kind === "failed") {
      return withEffect(session, { type: "retry-transfer" });
    }
    return same;
  }

  if (has("menu")) {
    if (key === "escape" || key === "p" || key === "enter") {
      return to(resume(session, "menu", "user"));
    }
    if (key === "r") return restart(session);
    if (key === "q") return reportThen(session, { type: "leave-game" });
    return same;
  }
  if (key === "escape") return to(pause(session, "menu"));

  if (session.game.status(session.state) !== "running") {
    return key === "enter" || key === "r" ? restart(session) : same;
  }

  if (key === "p") {
    if (has("error")) return to(resume(session, "error", "user"));
    return to(has("user") ? resume(session, "user") : pause(session, "user"));
  }
  if (!action || !isTicking(session) || session.resumeMs > 0) return same;
  return to({ ...session, queued: [...session.queued, { action, kind }] });
}

export function applyEvent<S>(session: Session<S>, event: SessionEvent): Update<S> {
  const to = (next: Session<S>): Update<S> => ({ session: next, effects: [] });
  switch (event.type) {
    case "key":
      return handleKey(session, event.key, event.kind ?? "tap");
    case "resize": {
      const small = event.columns < session.game.width || event.rows < session.game.height;
      return to(small ? pause(session, "too-small") : resume(session, "too-small"));
    }
    case "visibility":
      return to(event.hidden ? pause(session, "hidden") : resume(session, "hidden"));
    case "offer":
      return to(pause({ ...session, offerText: event.text }, "offer"));
    case "offer-closed":
      return to(resume(session, "offer"));
    case "error":
      return to(pause({ ...session, errorText: event.message }, "error"));
    case "error-cleared":
      return to(resume(session, "error"));
    case "transfer-complete":
      return report({ ...session, outcome: { kind: "complete" } });
    case "transfer-failed":
      return to({ ...session, outcome: { kind: "failed", message: event.message } });
    case "transfer-retried": {
      if (session.outcome === null) return to(session);
      const resumeMs = session.pauses.length === 0 && session.steps > 0 ? RESUME_DELAY_MS : 0;
      return to({ ...session, outcome: null, resumeMs, queued: RELEASE_ALL, carryMs: 0 });
    }
  }
}

/** Advances by wall-clock time, in fixed 60 Hz steps. */
export function advance<S>(session: Session<S>, elapsedMs: number): Update<S> {
  if (!isTicking(session)) return { session, effects: [] };
  let budget = Math.max(0, elapsedMs);
  if (session.resumeMs > 0) {
    return {
      session: { ...session, resumeMs: Math.max(0, session.resumeMs - budget) },
      effects: [],
    };
  }
  budget = session.carryMs + Math.min(budget, MAX_CATCH_UP_MS);
  const { game } = session;
  let { state, queued, steps } = session;
  while (budget + 1e-6 >= STEP_MS && game.status(state) === "running") {
    state = game.step(state, { events: queued }, STEP_MS);
    queued = [];
    steps += 1;
    budget -= STEP_MS;
  }
  const next = { ...session, state, queued, steps, carryMs: Math.max(0, budget) };
  return game.status(state) === "running" ? { session: next, effects: [] } : report(next);
}

interface Panel {
  readonly title: string;
  readonly lines: readonly string[];
}

function panel<S>(session: Session<S>): Panel | null {
  const has = (reason: PauseReason): boolean => session.pauses.includes(reason);
  const score = `Score: ${session.game.score(session.state)}`;
  if (has("confirm-quit")) {
    const cancel = session.outcome === null ? ["c  Cancel transfer"] : [];
    return { title: "Leave?", lines: ["q  Quit UI (transfer continues)", ...cancel, "Esc  Back"] };
  }
  if (has("offer")) return { title: "Incoming offer", lines: [session.offerText, "Game paused"] };
  if (session.outcome?.kind === "complete") {
    return { title: "Transfer complete", lines: [score, "Enter  Back to summary"] };
  }
  if (session.outcome?.kind === "failed") {
    return {
      title: "Transfer failed",
      lines: [session.outcome.message, score, "r  Retry   Enter  Summary"],
    };
  }
  if (has("menu")) return { title: "Menu", lines: ["p  Resume", "r  Restart", "q  Leave game"] };
  if (has("error")) return { title: "Error", lines: [session.errorText, "p  Keep playing"] };
  if (has("user")) return { title: "Paused", lines: ["p  Resume"] };
  if (session.pauses.length > 0) return { title: "Paused", lines: [] };
  const status = session.game.status(session.state);
  if (status !== "running") {
    return {
      title: status === "won" ? "You win!" : "Game over",
      lines: [score, "Enter  Play again"],
    };
  }
  return session.resumeMs > 0 ? { title: "Get ready", lines: [] } : null;
}

function drawPanel(canvas: Canvas, { title, lines }: Panel): void {
  const max = canvas.width - 6;
  const rows = [title, ...lines].map((row) => [...row].slice(0, max).join(""));
  const inner = Math.max(...rows.map((row) => [...row].length)) + 2;
  const left = Math.floor((canvas.width - inner - 2) / 2);
  const top = Math.max(1, Math.floor((canvas.height - rows.length - 2) / 2));
  const color = 0xffffff;
  const edge = "─".repeat(inner);
  canvas.text(left, top, `┌${edge}┐`, color);
  rows.forEach((row, i) => {
    const pad = inner - [...row].length;
    const before = Math.floor(pad / 2);
    canvas.text(
      left,
      top + 1 + i,
      `│${" ".repeat(before)}${row}${" ".repeat(pad - before)}│`,
      color,
    );
  });
  canvas.text(left, top + rows.length + 1, `└${edge}┘`, color);
}

/** Draws the game, HUD, help line and any overlay. `canvas` must have the game's size. */
export function renderSession<S>(session: Session<S>, canvas: Canvas, highScore = 0): void {
  const { game, state } = session;
  canvas.clear();
  game.render(state, canvas);
  const score = game.score(state);
  canvas.text(1, 0, `${game.title}  ${score}`, 0xffffff);
  const best = `HI ${Math.max(highScore, score)}`;
  canvas.text(canvas.width - best.length - 1, 0, best, 0xaaaaaa);
  canvas.text(1, canvas.height - 1, game.help, 0x777777);
  const overlay = panel(session);
  if (overlay) drawPanel(canvas, overlay);
}

export function createGameCanvas<S>(game: Game<S>): Canvas {
  return new Canvas(game.width, game.height);
}
