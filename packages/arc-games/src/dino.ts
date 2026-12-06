/**
 * Dino Dash. Horizontal positions are in cells; heights are in half-block pixels above the
 * ground.
 */
import type { Canvas, Color } from "./canvas.js";
import type { Game, GameStatus, Input } from "./game.js";
import { nextInt, nextRandom, seedRng } from "./rng.js";

const WIDTH = 72;
const HEIGHT = 18;
const GROUND_ROW = HEIGHT - 2;
const GROUND_PY = GROUND_ROW * 2;

export const DINO_X = 6;
const GRAVITY = 310;
const JUMP_VELOCITY = 111.4;
/** Extra gravity while duck is pressed in the air. */
const FAST_FALL = 2.5;
/** Seconds from take-off to landing. */
const AIR_TIME = (2 * JUMP_VELOCITY) / GRAVITY;
/** Seconds of clear ground guaranteed between landing and the next obstacle's jump point. */
const REACTION_TIME = 0.4;

const START_SPEED = 28;
export const MAX_SPEED = 56;
const ACCELERATION = 0.4;
const BIRD_SCORE = 120;
const CELLS_PER_POINT = 3;

/** A lone tap lasts long enough to bridge a terminal's key-repeat delay. */
export const DUCK_TAP_MS = 600;
/** Once ducking, the duck is released after this much silence (docs/ARC-PLAN.md §8.2). */
export const DUCK_REPEAT_MS = 250;

type ObstacleKind = "small" | "tall" | "cluster" | "bird";

export interface Obstacle {
  readonly kind: ObstacleKind;
  /** Left edge of the sprite. */
  readonly x: number;
  /** Height of the sprite's bottom edge above the ground. */
  readonly altitude: number;
}

export interface DinoState {
  readonly rng: number;
  readonly status: GameStatus;
  readonly timeMs: number;
  readonly distance: number;
  readonly speed: number;
  readonly y: number;
  readonly vy: number;
  readonly duckMs: number;
  readonly duckHeld: boolean;
  readonly obstacles: readonly Obstacle[];
  /** Cells still to travel before the next obstacle appears. */
  readonly spawnIn: number;
}

interface Box {
  readonly left: number;
  readonly right: number;
  readonly bottom: number;
  readonly top: number;
}

interface Shape {
  readonly frames: readonly (readonly string[])[];
  readonly color: Color;
  /** Hitbox inside the sprite, a little smaller than the drawing. */
  readonly hit: { readonly x: number; readonly width: number; readonly height: number };
}

const CACTUS_COLOR = 0x3fa34d;

const SHAPES: Readonly<Record<ObstacleKind, Shape>> = {
  small: {
    frames: [[".#.", "##.", "###", ".##", ".#.", ".#."]],
    color: CACTUS_COLOR,
    hit: { x: 0, width: 3, height: 6 },
  },
  tall: {
    frames: [["..#..", "..#.#", "#.#.#", "#.#.#", "#.###", "###..", "..#..", "..#..", "..#.."]],
    color: CACTUS_COLOR,
    hit: { x: 1, width: 3, height: 9 },
  },
  cluster: {
    frames: [[".#....#.", ".#.#..#.", "##.#..##", "######.#", ".#.####.", ".#.#..#.", ".#.#..#."]],
    color: CACTUS_COLOR,
    hit: { x: 1, width: 6, height: 7 },
  },
  bird: {
    frames: [
      ["...#....", ".#.##...", "########", "...###..", "........"],
      ["........", ".#......", "########", "...###..", "...##..."],
    ],
    color: 0xd9a441,
    hit: { x: 2, width: 4, height: 5 },
  },
};

/** Low birds must be jumped, middle birds ducked under, high birds ignored. */
const BIRD_ALTITUDES = [1, 7, 13] as const;

const DINO_COLOR = 0xb8e07c;
const STANDING = [
  [
    ".....####",
    ".....#.##",
    ".....####",
    ".....##..",
    "#...###..",
    "##.#####.",
    "########.",
    ".######..",
    "..#..#...",
    "..##.##..",
  ],
  [
    ".....####",
    ".....#.##",
    ".....####",
    ".....##..",
    "#...###..",
    "##.#####.",
    "########.",
    ".######..",
    "..##.#...",
    ".....##..",
  ],
] as const;
const DUCKING = [
  ["#...........", "##......####", "#########.##", ".###########", "..######....", "..##..#....."],
  ["#...........", "##......####", "#########.##", ".###########", "..######....", "...#..##...."],
] as const;

export function isDucking(state: DinoState): boolean {
  return state.duckHeld || state.duckMs > 0;
}

export function dinoBox(state: DinoState): Box {
  const duck = isDucking(state);
  const left = DINO_X + (duck ? 1 : 2);
  return { left, right: left + (duck ? 8 : 5), bottom: state.y, top: state.y + (duck ? 5 : 9) };
}

export function obstacleBox(obstacle: Obstacle): Box {
  const { hit } = SHAPES[obstacle.kind];
  const left = obstacle.x + hit.x;
  return {
    left,
    right: left + hit.width,
    bottom: obstacle.altitude,
    top: obstacle.altitude + hit.height,
  };
}

function overlaps(a: Box, b: Box): boolean {
  return a.left < b.right && b.left < a.right && a.bottom < b.top && b.bottom < a.top;
}

function spriteWidth(kind: ObstacleKind): number {
  return SHAPES[kind].frames[0]?.[0]?.length ?? 0;
}

function spawn(
  rng: number,
  speed: number,
  score: number,
): { obstacle: Obstacle; gap: number; rng: number } {
  const kinds: ObstacleKind[] = ["small", "tall", "cluster"];
  if (score >= BIRD_SCORE) kinds.push("bird");
  const [pick, afterKind] = nextInt(rng, kinds.length);
  const kind = kinds[pick] ?? "small";
  let next = afterKind;
  let altitude = 0;
  if (kind === "bird") {
    const [level, afterLevel] = nextInt(next, BIRD_ALTITUDES.length);
    altitude = BIRD_ALTITUDES[level] ?? 1;
    next = afterLevel;
  }
  const [extra, afterGap] = nextRandom(next);
  const gap = spriteWidth(kind) + speed * (AIR_TIME + REACTION_TIME + extra * 0.9);
  return { obstacle: { kind, x: WIDTH, altitude }, gap, rng: afterGap };
}

function init(seed: number): DinoState {
  return {
    rng: seedRng(seed),
    status: "running",
    timeMs: 0,
    distance: 0,
    speed: START_SPEED,
    y: 0,
    vy: 0,
    duckMs: 0,
    duckHeld: false,
    obstacles: [],
    spawnIn: 20,
  };
}

const score = (state: DinoState): number => Math.floor(state.distance / CELLS_PER_POINT);

function step(state: DinoState, input: Input, dtMs: number): DinoState {
  if (state.status !== "running") return state;
  const dt = dtMs / 1000;
  let { y, vy, duckMs, duckHeld, rng, spawnIn } = state;
  duckMs = Math.max(0, duckMs - dtMs);

  for (const { action, kind } of input.events) {
    if (action === "down") {
      if (kind === "tap") {
        duckMs = Math.max(duckMs, duckMs > 0 ? DUCK_REPEAT_MS : DUCK_TAP_MS);
      } else {
        duckHeld = kind === "down";
        if (kind === "up") duckMs = 0;
      }
    } else if ((action === "up" || action === "primary") && kind !== "up" && y === 0 && vy === 0) {
      vy = JUMP_VELOCITY;
      duckMs = 0;
      duckHeld = false;
    }
  }

  if (y > 0 || vy > 0) {
    const gravity = GRAVITY * (duckHeld || duckMs > 0 ? FAST_FALL : 1);
    y += vy * dt - 0.5 * gravity * dt * dt;
    vy -= gravity * dt;
    if (y <= 0) {
      y = 0;
      vy = 0;
    }
  }

  const speed = Math.min(MAX_SPEED, state.speed + ACCELERATION * dt);
  const travel = speed * dt;
  const distance = state.distance + travel;
  const obstacles = state.obstacles
    .map((obstacle) => ({ ...obstacle, x: obstacle.x - travel }))
    .filter((obstacle) => obstacle.x + spriteWidth(obstacle.kind) > 0);
  spawnIn -= travel;
  if (spawnIn <= 0) {
    const made = spawn(rng, speed, Math.floor(distance / CELLS_PER_POINT));
    obstacles.push(made.obstacle);
    spawnIn = made.gap;
    rng = made.rng;
  }

  const next: DinoState = {
    rng,
    status: "running",
    timeMs: state.timeMs + dtMs,
    distance,
    speed,
    y,
    vy,
    duckMs,
    duckHeld,
    obstacles,
    spawnIn,
  };
  const body = dinoBox(next);
  return obstacles.some((obstacle) => overlaps(body, obstacleBox(obstacle)))
    ? { ...next, status: "over" }
    : next;
}

function render(state: DinoState, canvas: Canvas): void {
  const scrolled = Math.floor(state.distance);
  for (let x = 0; x < canvas.width; x += 1) {
    // A static line with a few moving pebbles keeps the per-frame diff small (ADR 0003).
    const pebble = (x + scrolled) % 23 === 0 || (x + scrolled) % 37 === 5;
    canvas.set(x, GROUND_ROW, pebble ? "┬" : "─", 0x8a7a5c);
  }
  const stride = Math.floor(state.timeMs / 100) % 2;
  const frames = isDucking(state) ? DUCKING : STANDING;
  const dino = frames[state.y > 0 || state.status !== "running" ? 0 : stride] ?? frames[0];
  const flap = Math.floor(state.timeMs / 220) % 2;
  for (const obstacle of state.obstacles) {
    const shape = SHAPES[obstacle.kind];
    const frame = shape.frames[flap % shape.frames.length] ?? [];
    canvas.sprite(
      Math.round(obstacle.x),
      GROUND_PY - obstacle.altitude - frame.length,
      frame,
      shape.color,
    );
  }
  canvas.sprite(DINO_X, GROUND_PY - Math.round(state.y) - dino.length, dino, DINO_COLOR);
}

export const dinoDash: Game<DinoState> = {
  id: "dino",
  title: "Dino Dash",
  width: WIDTH,
  height: HEIGHT,
  help: "Space/Up jump  Down duck  p pause  Esc menu",
  init,
  step,
  render,
  score,
  status: (state) => state.status,
};
