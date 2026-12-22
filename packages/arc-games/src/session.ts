/**
 * Host-side rules around a game: fixed timestep, pause and resume, transfer events and
 * overlays (docs/ARC-PLAN.md §8.2). Pure: the host owns clocks, streams and the daemon.
 */
import { ACTIONS, type Action, type Game, type InputEvent, STEP_MS } from "./game.js";
import { nextInt, seedRng } from "./rng.js";
import {
  type Effect,
  MAX_CATCH_UP_MS,
  type PauseReason,
  RESUME_DELAY_MS,
  type Session,
  type SessionEvent,
  type Update,
} from "./session-types.js";
import type { Key } from "./terminal.js";

export { createGameCanvas, renderSession } from "./session-overlay.js";
export {
  type Effect,
  MAX_CATCH_UP_MS,
  type PauseReason,
  RESUME_DELAY_MS,
  type Session,
  type SessionEvent,
  type TransferOutcome,
  type Update,
} from "./session-types.js";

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
    session: {
      ...createSession(session.game, seed),
      pauses: kept,
      offerText: kept.includes("offer") ? session.offerText : "",
      errorText: kept.includes("error") ? session.errorText : "",
    },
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
  if (has("offer")) {
    if (key === "escape" || key === "d") return to(resume(session, "offer"));
    if (key === "enter") return reportThen(session, { type: "leave-game" });
    return same;
  }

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
      return report({ ...session, outcome: { kind: "failed", message: event.message } });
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
