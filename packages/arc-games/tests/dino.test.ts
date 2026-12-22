import fc from "fast-check";
import { describe, expect, it } from "vitest";
import {
  DINO_X,
  type DinoState,
  DUCK_REPEAT_MS,
  DUCK_TAP_MS,
  dinoBox,
  dinoDash,
  isDucking,
  MAX_SPEED,
  obstacleBox,
} from "../src/dino.js";
import { type InputEvent, NO_INPUT, STEP_MS } from "../src/game.js";

function run(state: DinoState, steps: number, events: readonly InputEvent[] = []): DinoState {
  let next = dinoDash.step(state, { events }, STEP_MS);
  for (let i = 1; i < steps; i += 1) next = dinoDash.step(next, NO_INPUT, STEP_MS);
  return next;
}

/** A clear track, so that only the controls are under test. */
const clear = (): DinoState => ({ ...dinoDash.init(1), spawnIn: 1e9 });

const stepsFor = (ms: number): number => Math.ceil(ms / STEP_MS);

/**
 * Plays with legal inputs only. With `trueKeys` it holds and releases duck; without, it only
 * taps, as in a plain terminal.
 */
function autopilot(state: DinoState, trueKeys: boolean): InputEvent[] {
  const body = dinoBox(state);
  const ahead = state.obstacles
    .map(obstacleBox)
    .filter((box) => box.right > DINO_X + 1)
    .sort((a, b) => a.left - b.left)[0];
  if (!ahead) return [];
  const mustDuck = ahead.bottom >= 5 && ahead.bottom < 9;
  const mustJump = ahead.bottom < 5;
  if (mustDuck && ahead.left - body.right < 4) {
    if (!trueKeys) return state.duckMs < 100 ? [{ action: "down", kind: "tap" }] : [];
    return state.duckHeld ? [] : [{ action: "down", kind: "down" }];
  }
  if (state.duckHeld) return [{ action: "down", kind: "up" }];
  if (mustJump && state.y === 0) {
    // Jump so that the top of the arc is over the middle of the obstacle.
    const centre = (ahead.left + ahead.right) / 2;
    const dinoCentre = DINO_X + 4.5;
    if ((centre - dinoCentre) / state.speed <= 0.36) return [{ action: "primary", kind: "tap" }];
  }
  return [];
}

describe("Dino Dash", () => {
  it("J12: the same seed and inputs give the same state at every frame", () => {
    fc.assert(
      fc.property(
        fc.integer({ min: 0, max: 0xffffffff }),
        fc.array(
          fc.record({
            action: fc.constantFrom("up" as const, "down" as const, "primary" as const),
            kind: fc.constantFrom("tap" as const, "down" as const, "up" as const),
          }),
          { maxLength: 40 },
        ),
        (seed, inputs) => {
          let a = dinoDash.init(seed);
          let b = dinoDash.init(seed);
          for (let frame = 0; frame < 600; frame += 1) {
            const input = inputs[frame / 15];
            const events = input ? [input] : [];
            a = dinoDash.step(a, { events }, STEP_MS);
            b = dinoDash.step(structuredClone(b), { events }, STEP_MS);
            expect(JSON.stringify(a)).toBe(JSON.stringify(b));
          }
        },
      ),
      { numRuns: 20 },
    );
  });

  it("does not modify the state passed to step", () => {
    const state = run(dinoDash.init(3), 200);
    const copy = JSON.stringify(state);
    dinoDash.step(state, { events: [{ action: "up", kind: "tap" }] }, STEP_MS);
    expect(JSON.stringify(state)).toBe(copy);
  });

  it("gives different tracks for different seeds", () => {
    const track = (seed: number) => JSON.stringify(run(dinoDash.init(seed), 90).obstacles);
    expect(new Set([1, 2, 3, 4, 5, 6].map(track)).size).toBeGreaterThan(1);
  });

  it("jumps on the first frame, cannot jump again in the air, and lands", () => {
    let state = run(clear(), 5, [{ action: "primary", kind: "tap" }]);
    expect(state.y).toBeGreaterThan(0);
    const rising = state.vy;
    state = run(state, 1, [{ action: "up", kind: "tap" }]);
    expect(state.vy).toBeLessThan(rising);
    expect(run(state, 60).y).toBe(0);
  });

  it("J13: a tapped duck releases by itself", () => {
    const state = run(clear(), 1, [{ action: "down", kind: "tap" }]);
    expect(isDucking(state)).toBe(true);
    expect(isDucking(run(state, stepsFor(DUCK_TAP_MS) - 2))).toBe(true);
    expect(isDucking(run(state, stepsFor(DUCK_TAP_MS) + 1))).toBe(false);
  });

  it("J13: a repeating key holds the duck until 250 ms after the last repeat", () => {
    const tap: InputEvent[] = [{ action: "down", kind: "tap" }];
    let state = run(clear(), 1, tap);
    state = run(state, stepsFor(500), []);
    for (let i = 0; i < 20; i += 1) state = run(state, 2, tap);
    expect(isDucking(state)).toBe(true);
    expect(isDucking(run(state, stepsFor(DUCK_REPEAT_MS) + 1))).toBe(false);
  });

  it("holds a true key until key-up, and a jump cancels a duck", () => {
    const held = run(clear(), 600, [{ action: "down", kind: "down" }]);
    expect(isDucking(held)).toBe(true);
    expect(isDucking(run(held, 1, [{ action: "down", kind: "up" }]))).toBe(false);
    const jumped = run(held, 2, [{ action: "up", kind: "down" }]);
    expect(isDucking(jumped)).toBe(false);
    expect(jumped.y).toBeGreaterThan(0);
  });

  it("falls faster while ducking in the air", () => {
    const airborne = run(clear(), 15, [{ action: "up", kind: "tap" }]);
    expect(run(airborne, 8, [{ action: "down", kind: "down" }]).y).toBeLessThan(run(airborne, 8).y);
  });

  it("ends on collision and then stops changing", () => {
    let state = dinoDash.init(7);
    for (let i = 0; i < 3000 && state.status === "running"; i += 1) state = run(state, 1);
    expect(state.status).toBe("over");
    expect(run(state, 10, [{ action: "up", kind: "tap" }])).toBe(state);
  });

  it.each([true, false])(
    "J14: every generated track is survivable, also at top speed (true keys: %s)",
    (trueKeys) => {
      let anyDucked = false;
      fc.assert(
        fc.property(fc.integer({ min: 0, max: 0xffffffff }), (seed) => {
          let state = dinoDash.init(seed);
          let ducked = false;
          // Two and a half minutes: well past the speed cap.
          for (let i = 0; i < 9000; i += 1) {
            state = dinoDash.step(state, { events: autopilot(state, trueKeys) }, STEP_MS);
            ducked ||= isDucking(state);
            if (state.status !== "running") break;
          }
          expect(state.status).toBe("running");
          expect(state.speed).toBe(MAX_SPEED);
          anyDucked ||= ducked;
        }),
        { numRuns: 25 },
      );
      expect(anyDucked).toBe(true);
    },
    30_000,
  );
});
