import fc from "fast-check";
import { describe, expect, it } from "vitest";
import { type Action, type Game, type InputEvent, NO_INPUT, STEP_MS } from "../src/game.js";
import {
  createSnake,
  MIN_INTERVAL_MS,
  moveInterval,
  type SnakeState,
  START_INTERVAL_MS,
} from "../src/snake.js";

const tap = (action: Action): InputEvent => ({ action, kind: "tap" });

/** Runs the simulation until the snake has moved once. */
function move(game: Game<SnakeState>, state: SnakeState, ...actions: Action[]): SnakeState {
  let next = game.step(state, { events: actions.map(tap) }, STEP_MS);
  while (next.status === "running" && next.body === state.body) {
    next = game.step(next, NO_INPUT, STEP_MS);
  }
  return next;
}

const grid = createSnake({ width: 10, height: 8 });
const at = (x: number, y: number): number => y * 10 + x;

/** A snake of the given cells with the food out of the way. */
const snake = (body: number[], extra: Partial<SnakeState> = {}): SnakeState => ({
  ...grid.init(1),
  body,
  food: at(0, 7),
  ...extra,
});

describe("Snake", () => {
  it("is deterministic for a seed and an input log", () => {
    fc.assert(
      fc.property(
        fc.integer({ min: 0, max: 0xffffffff }),
        fc.array(fc.constantFrom<Action>("up", "down", "left", "right"), { maxLength: 30 }),
        (seed, actions) => {
          const play = () => {
            let state = createSnake({ wrap: true }).init(seed);
            const game = createSnake({ wrap: true });
            for (let i = 0; i < 600; i += 1) {
              const action = actions[i / 12];
              state = game.step(state, { events: action ? [tap(action)] : [] }, STEP_MS);
            }
            return JSON.stringify(state);
          };
          expect(play()).toBe(play());
        },
      ),
      { numRuns: 20 },
    );
  });

  it("moves once per interval", () => {
    let state = grid.init(1);
    const start = state.body[0] ?? 0;
    let steps = 0;
    while (state.body[0] === start) {
      state = grid.step(state, NO_INPUT, STEP_MS);
      steps += 1;
    }
    expect(steps).toBe(Math.round(START_INTERVAL_MS / STEP_MS));
    expect(state.body).toEqual([start + 1, start, start - 1]);
  });

  it("J15: ignores a reversal", () => {
    const state = move(grid, snake([at(5, 4), at(4, 4), at(3, 4)]), "left");
    expect(state.status).toBe("running");
    expect(state.body[0]).toBe(at(6, 4));
  });

  it("J15: a rapid key pair turns twice and never reverses into the body", () => {
    let state = move(grid, snake([at(5, 4), at(4, 4), at(3, 4)]), "up", "left");
    expect(state.body[0]).toBe(at(5, 3));
    state = move(grid, state);
    expect(state.body[0]).toBe(at(4, 3));
    expect(state.status).toBe("running");
  });

  it("dies at a wall, or wraps around when asked", () => {
    const edge = snake([at(9, 4), at(8, 4), at(7, 4)]);
    expect(move(grid, edge).status).toBe("over");
    const wrapping = createSnake({ width: 10, height: 8, wrap: true });
    expect(move(wrapping, edge).body[0]).toBe(at(0, 4));
    const top = snake([at(2, 0), at(1, 0)]);
    expect(move(wrapping, top, "up").body[0]).toBe(at(2, 7));
  });

  it("dies on its own body, but may follow its tail", () => {
    const loop = [at(5, 4), at(5, 5), at(4, 5), at(4, 4)];
    expect(move(grid, snake(loop, { direction: "up" }), "left").status).toBe("running");
    const longer = [...loop, at(3, 4)];
    expect(move(grid, snake(longer, { direction: "up" }), "left").status).toBe("over");
  });

  it("grows, scores and speeds up when it eats", () => {
    const state = move(grid, snake([at(5, 4), at(4, 4)], { food: at(6, 4) }));
    expect(state.body).toEqual([at(6, 4), at(5, 4), at(4, 4)]);
    expect(grid.score(state)).toBe(10);
    expect(state.body).not.toContain(state.food);
    expect(moveInterval(1)).toBeLessThan(moveInterval(0));
    expect(moveInterval(1000)).toBe(MIN_INTERVAL_MS);
  });

  it("J16: filling the board wins", () => {
    const tiny = createSnake({ width: 4, height: 1 });
    const state = tiny.init(5);
    expect(state.food).toBe(3);
    const won = move(tiny, state);
    expect(won.status).toBe("won");
    expect(won.body).toHaveLength(4);
    expect(won.food).toBe(-1);
  });

  it("never places food on the snake", () => {
    fc.assert(
      fc.property(fc.integer({ min: 0, max: 0xffffffff }), (seed) => {
        const small = createSnake({ width: 5, height: 3 });
        const state = small.init(seed);
        expect(state.body).not.toContain(state.food);
        expect(state.food).toBeGreaterThanOrEqual(0);
        expect(state.food).toBeLessThan(15);
      }),
    );
  });
});
