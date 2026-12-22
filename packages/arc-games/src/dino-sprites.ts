/** Pixel-art sprites and hitboxes for Dino Dash. */
import type { Color } from "./canvas.js";

export type ObstacleKind = "small" | "tall" | "cluster" | "bird";

export interface Shape {
  readonly frames: readonly (readonly string[])[];
  readonly color: Color;
  /** Hitbox inside the sprite, a little smaller than the drawing. */
  readonly hit: { readonly x: number; readonly width: number; readonly height: number };
}

const CACTUS_COLOR = 0x3fa34d;

export const SHAPES: Readonly<Record<ObstacleKind, Shape>> = {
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
export const BIRD_ALTITUDES = [1, 7, 13] as const;

export const DINO_COLOR = 0xb8e07c;

export const STANDING = [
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

export const DUCKING = [
  ["#...........", "##......####", "#########.##", ".###########", "..######....", "..##..#....."],
  ["#...........", "##......####", "#########.##", ".###########", "..######....", "...#..##...."],
] as const;

export function spriteWidth(kind: ObstacleKind): number {
  return SHAPES[kind].frames[0]?.[0]?.length ?? 0;
}
