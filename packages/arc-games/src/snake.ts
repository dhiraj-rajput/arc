/** Snake on a grid. Cells are drawn two columns wide so that they look square. */
import type { Canvas } from "./canvas.js";
import type { Game, GameStatus, Input } from "./game.js";
import { nextInt, seedRng } from "./rng.js";

type Direction = "up" | "down" | "left" | "right";

export const START_INTERVAL_MS = 150;
export const MIN_INTERVAL_MS = 70;
const SPEEDUP_MS = 3;
const POINTS_PER_FOOD = 10;
/** Turns remembered between moves, so quick key pairs are not lost. */
const MAX_QUEUED_TURNS = 3;

const OPPOSITE: Readonly<Record<Direction, Direction>> = {
  up: "down",
  down: "up",
  left: "right",
  right: "left",
};

export interface SnakeState {
  readonly rng: number;
  readonly status: GameStatus;
  /** Cell indices (`y * width + x`), head first. */
  readonly body: readonly number[];
  readonly direction: Direction;
  readonly turns: readonly Direction[];
  /** Cell index, or -1 when the board is full. */
  readonly food: number;
  readonly eaten: number;
  readonly sinceMoveMs: number;
}

export interface SnakeOptions {
  /** Leaving one edge enters the opposite one instead of ending the game. */
  readonly wrap?: boolean;
  readonly width?: number;
  readonly height?: number;
}

export function moveInterval(eaten: number): number {
  return Math.max(MIN_INTERVAL_MS, START_INTERVAL_MS - eaten * SPEEDUP_MS);
}

export function createSnake(options: SnakeOptions = {}): Game<SnakeState> {
  const { wrap = false, width = 30, height = 18 } = options;
  const cells = width * height;
  const canvasWidth = Math.max(48, width * 2 + 2);
  const left = Math.floor((canvasWidth - width * 2 - 2) / 2);

  function placeFood(rng: number, body: readonly number[]): [food: number, rng: number] {
    const taken = new Set(body);
    const free = cells - taken.size;
    if (free <= 0) return [-1, rng];
    let [skip, next] = nextInt(rng, free);
    for (let cell = 0; cell < cells; cell += 1) {
      if (taken.has(cell)) continue;
      if (skip === 0) return [cell, next];
      skip -= 1;
    }
    return [-1, next];
  }

  function init(seed: number): SnakeState {
    const headX = Math.floor(width / 2);
    const head = Math.floor(height / 2) * width + headX;
    const length = Math.min(3, headX + 1);
    const body = Array.from({ length }, (_, i) => head - i);
    const [food, rng] = placeFood(seedRng(seed), body);
    return {
      rng,
      status: food < 0 ? "won" : "running",
      body,
      direction: "right",
      turns: [],
      food,
      eaten: 0,
      sinceMoveMs: 0,
    };
  }

  /** The cell one step from `head`, or -1 when that step hits a wall. */
  function ahead(head: number, direction: Direction): number {
    let x = head % width;
    let y = Math.floor(head / width);
    if (direction === "left") x -= 1;
    else if (direction === "right") x += 1;
    else if (direction === "up") y -= 1;
    else y += 1;
    if (wrap) {
      x = (x + width) % width;
      y = (y + height) % height;
    } else if (x < 0 || y < 0 || x >= width || y >= height) {
      return -1;
    }
    return y * width + x;
  }

  function move(state: SnakeState): SnakeState {
    const [turn, ...turns] = state.turns;
    const direction = turn ?? state.direction;
    const target = ahead(state.body[0] ?? 0, direction);
    const eats = target >= 0 && target === state.food;
    // The tail leaves its cell during this move unless the snake is growing.
    const solid = eats ? state.body : state.body.slice(0, -1);
    if (target < 0 || solid.includes(target)) {
      return { ...state, direction, turns, status: "over" };
    }
    const body = [target, ...solid];
    if (!eats) return { ...state, direction, turns, body };
    const [food, rng] = placeFood(state.rng, body);
    return {
      ...state,
      rng,
      direction,
      turns,
      body,
      food,
      eaten: state.eaten + 1,
      status: food < 0 ? "won" : "running",
    };
  }

  function step(state: SnakeState, input: Input, dtMs: number): SnakeState {
    if (state.status !== "running") return state;
    let turns = state.turns;
    for (const { action, kind } of input.events) {
      if (kind === "up" || action === "primary") continue;
      // Compare with the last queued turn, so no key pair can reverse the snake into itself.
      const last = turns.at(-1) ?? state.direction;
      if (action === last || action === OPPOSITE[last] || turns.length >= MAX_QUEUED_TURNS) {
        continue;
      }
      turns = [...turns, action];
    }
    const sinceMoveMs = state.sinceMoveMs + dtMs;
    const interval = moveInterval(state.eaten);
    // The tolerance absorbs the rounding of repeated 1000/60 additions.
    if (sinceMoveMs + 1e-6 < interval) return { ...state, turns, sinceMoveMs };
    return move({ ...state, turns, sinceMoveMs: Math.max(0, sinceMoveMs - interval) });
  }

  function render(state: SnakeState, canvas: Canvas): void {
    const wall = 0x6c7a89;
    const right = left + width * 2 + 1;
    const bottom = height + 2;
    const horizontal = wrap ? "┄" : "─";
    const vertical = wrap ? "┆" : "│";
    for (let x = left + 1; x < right; x += 1) {
      canvas.set(x, 1, horizontal, wall);
      canvas.set(x, bottom, horizontal, wall);
    }
    for (let y = 2; y < bottom; y += 1) {
      canvas.set(left, y, vertical, wall);
      canvas.set(right, y, vertical, wall);
    }
    canvas.set(left, 1, "┌", wall);
    canvas.set(right, 1, "┐", wall);
    canvas.set(left, bottom, "└", wall);
    canvas.set(right, bottom, "┘", wall);

    const draw = (cell: number, glyphs: string, color: number): void => {
      const x = left + 1 + (cell % width) * 2;
      const y = 2 + Math.floor(cell / width);
      canvas.set(x, y, glyphs[0] ?? " ", color);
      canvas.set(x + 1, y, glyphs[1] ?? " ", color);
    };
    if (state.food >= 0) draw(state.food, "()", 0xe5534b);
    for (let i = state.body.length - 1; i >= 0; i -= 1) {
      const cell = state.body[i] ?? 0;
      if (i === 0) draw(cell, "▓▓", 0xf2e45c);
      else draw(cell, "██", 0x57b86b);
    }
  }

  return {
    id: wrap ? "snake-wrap" : "snake",
    title: wrap ? "Snake (wrap)" : "Snake",
    width: canvasWidth,
    height: height + 4,
    help: "Arrows/WASD turn  p pause  Esc menu",
    init,
    step,
    render,
    score: (state) => state.eaten * POINTS_PER_FOOD,
    status: (state) => state.status,
  };
}
