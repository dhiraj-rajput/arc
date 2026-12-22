import { describe, expect, it } from "vitest";
import { dinoDash, isDucking } from "../src/dino.js";
import { STEP_MS } from "../src/game.js";
import {
  advance,
  applyEvent,
  createGameCanvas,
  createSession,
  type Effect,
  isTicking,
  MAX_CATCH_UP_MS,
  RESUME_DELAY_MS,
  renderSession,
  type Session,
  type SessionEvent,
} from "../src/session.js";
import { createSnake, type SnakeState } from "../src/snake.js";

const game = createSnake();
type S = Session<SnakeState>;

function send<T>(session: Session<T>, ...events: SessionEvent[]) {
  const effects: Effect[] = [];
  let next = session;
  for (const event of events) {
    const update = applyEvent(next, event);
    next = update.session;
    effects.push(...update.effects);
  }
  return { session: next, effects };
}

const key = (name: string): SessionEvent => ({ type: "key", key: name });

function play<T>(session: Session<T>, ms: number) {
  const effects: Effect[] = [];
  let next = session;
  for (let t = 0; t < ms; t += 50) {
    const update = advance(next, 50);
    next = update.session;
    effects.push(...update.effects);
  }
  return { session: next, effects };
}

const started = (): S => play(createSession(game, 1), 200).session;

const screen = <T>(session: Session<T>): string => {
  const canvas = createGameCanvas(session.game);
  renderSession(session, canvas);
  return canvas.toLines().join("\n");
};

describe("session", () => {
  it("runs fixed steps and drops time after a stall", () => {
    const one = advance(createSession(game, 1), 50).session;
    expect(one.steps).toBe(3);
    const stalled = advance(createSession(game, 1), 5000).session;
    expect(stalled.steps).toBe(Math.floor((MAX_CATCH_UP_MS + 1e-6) / STEP_MS));
  });

  it("carries the remainder of a step between frames", () => {
    let session: S = createSession(game, 1);
    for (let i = 0; i < 100; i += 1) session = advance(session, STEP_MS / 2).session;
    expect(session.steps).toBe(50);
  });

  it.each([
    ["offer (H20, J21)", { type: "offer", text: "a file" }, { type: "offer-closed" }],
    ["error (J21)", { type: "error", message: "boom" }, { type: "error-cleared" }],
    [
      "small terminal (J01)",
      { type: "resize", columns: 40, rows: 10 },
      { type: "resize", columns: 80, rows: 24 },
    ],
    [
      "hidden terminal",
      { type: "visibility", hidden: true },
      { type: "visibility", hidden: false },
    ],
    ["user", key("p"), key("p")],
    ["menu", key("escape"), key("escape")],
  ] as [string, SessionEvent, SessionEvent][])(
    "pauses and resumes after a delay: %s",
    (_name, stop, go) => {
      const paused = send(started(), stop).session;
      expect(isTicking(paused)).toBe(false);
      expect(play(paused, 5000).session.state).toBe(paused.state);
      const resumed = send(paused, go).session;
      expect(isTicking(resumed)).toBe(true);
      expect(resumed.resumeMs).toBe(RESUME_DELAY_MS);
      expect(play(resumed, RESUME_DELAY_MS).session.state).toBe(paused.state);
      expect(play(resumed, RESUME_DELAY_MS + 200).session.steps).toBeGreaterThan(paused.steps);
    },
  );

  it("stays paused until every reason has cleared", () => {
    const both = send(started(), key("p"), { type: "offer", text: "x" }).session;
    const closed = send(both, { type: "offer-closed" }).session;
    expect(closed.pauses).toEqual(["user"]);
    expect(isTicking(closed)).toBe(false);
  });

  it("ignores gameplay keys on the offer banner, allows Esc/d to dismiss and Enter to view offers", () => {
    const offered = send(started(), { type: "offer", text: "x" }).session;
    const ignored = send(offered, key("p"), key("up"));
    expect(ignored.session).toEqual(offered);
    expect(ignored.effects).toEqual([]);

    const dismissedEsc = send(offered, key("escape"));
    expect(dismissedEsc.session.pauses).toEqual([]);
    expect(isTicking(dismissedEsc.session)).toBe(true);

    const dismissedD = send(offered, key("d"));
    expect(dismissedD.session.pauses).toEqual([]);

    const view = send(offered, key("enter"));
    expect(view.effects.map((e) => e.type)).toEqual(["run-ended", "leave-game"]);
  });

  it("J13: releases a held duck when it pauses", () => {
    let session = createSession(dinoDash, 1);
    session = send(session, { type: "key", key: "down", kind: "down" }).session;
    session = play(session, 100).session;
    expect(isDucking(session.state)).toBe(true);
    session = send(session, key("p"), { type: "key", key: "down", kind: "up" }, key("p")).session;
    session = play(session, RESUME_DELAY_MS + 100).session;
    expect(isDucking(session.state)).toBe(false);
  });

  it("asks before leaving on Ctrl+C", () => {
    const asked = send(started(), key("ctrl-c")).session;
    expect(screen(asked)).toContain("Quit UI (transfer continues)");
    expect(send(asked, key("escape")).session.pauses).toEqual([]);
    expect(send(asked, key("c")).effects).toEqual([{ type: "cancel-transfer" }]);
    expect(send(asked, key("q")).effects.map((e) => e.type)).toEqual(["run-ended", "quit-ui"]);
  });

  it("J18: freezes with the score when the transfer completes", () => {
    const done = send(started(), { type: "transfer-complete" });
    expect(done.effects.map((e) => e.type)).toEqual(["run-ended"]);
    expect(isTicking(done.session)).toBe(false);
    expect(screen(done.session)).toContain("Transfer complete");
    expect(screen(done.session)).toContain("Score: 0");
    expect(send(done.session, key("p"), key("up")).session).toEqual(done.session);
    expect(send(done.session, key("enter")).effects).toEqual([{ type: "show-summary" }]);
  });

  it("J19: freezes on failure, reports the score, offers a retry and then continues", () => {
    const failedUpdate = send(started(), { type: "transfer-failed", message: "link lost" });
    expect(failedUpdate.effects.map((e) => e.type)).toEqual(["run-ended"]);
    const failed = failedUpdate.session;
    expect(screen(failed)).toContain("link lost");
    expect(send(failed, key("r")).effects).toEqual([{ type: "retry-transfer" }]);
    const retried = send(failed, { type: "transfer-retried" }).session;
    expect(retried.state).toBe(failed.state);
    expect(isTicking(retried)).toBe(true);
  });

  it("preserves errorText when restarting while an error overlay is still active", () => {
    const paused = send(started(), { type: "error", message: "disk full" }, key("escape")).session;
    const restarted = send(paused, key("r")).session;
    expect(restarted.pauses).toEqual(["error"]);
    expect(restarted.errorText).toBe("disk full");
    expect(screen(restarted)).toContain("disk full");
  });

  it("reports a finished run once, and Enter starts another", () => {
    const over = play(createSession(game, 9), 5000);
    expect(over.effects).toEqual([{ type: "run-ended", gameId: "snake", seed: 9, score: 0 }]);
    expect(screen(over.session)).toContain("Game over");
    expect(send(over.session, { type: "transfer-complete" }).effects).toEqual([]);
    const again = send(over.session, key("enter"));
    expect(again.effects).toEqual([]);
    expect(again.session.seed).not.toBe(9);
    expect(isTicking(again.session)).toBe(true);
  });

  it("restarts or leaves from the menu", () => {
    const menu = send(started(), key("escape")).session;
    const restarted = send(menu, key("r"));
    expect(restarted.session.steps).toBe(0);
    expect(restarted.session.pauses).toEqual([]);
    expect(send(menu, key("q")).effects.map((e) => e.type)).toEqual(["run-ended", "leave-game"]);
  });

  it("strips terminal escapes and bidi overrides from peer text", () => {
    const offered = send(started(), { type: "offer", text: "\x1b[2J‮evil\u009B" }).session;
    const shown = screen(offered);
    expect(shown).toContain("?[2J?evil?");
    expect(shown).not.toContain("\x1b");
    expect(shown).not.toContain("‮");
  });
});
