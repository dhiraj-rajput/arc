/**
 * Imperative cell-diff region writer with synchronized output (ADR 0003). It returns strings and
 * never touches a stream, so it works with or without the TUI.
 */
import { type Canvas, type Color, DEFAULT_COLOR } from "./canvas.js";

export type ColorMode = "truecolor" | "256" | "16" | "none";

export interface RendererOptions {
  readonly colorMode: ColorMode;
  readonly unicode: boolean;
}

export interface FrameRenderer {
  /**
   * Returns the bytes that turn the previously rendered frame into this one, or `""` when
   * nothing changed. `originX` and `originY` are the 0-based screen position of the canvas.
   */
  render(canvas: Canvas, originX?: number, originY?: number): string;
  /** Forgets the previous frame, so the next one is drawn in full. */
  invalidate(): void;
}

const BEGIN_SYNC = "\x1b[?2026h";
const END_SYNC = "\x1b[?2026l";

const ASCII_GLYPHS: Readonly<Record<string, string>> = {
  "▀": "#",
  "▄": "#",
  "█": "#",
  "▓": "@",
  "●": "*",
  "─": "-",
  "┬": "+",
  "│": "|",
  "┆": ":",
  "┄": ".",
  "┌": "+",
  "┐": "+",
  "└": "+",
  "┘": "+",
};

function asciiGlyph(ch: string): string {
  if ((ch.codePointAt(0) ?? 0) < 0x7f) return ch;
  return ASCII_GLYPHS[ch] ?? "?";
}

const channels = (color: number): [number, number, number] => [
  (color >> 16) & 0xff,
  (color >> 8) & 0xff,
  color & 0xff,
];

function distance(a: readonly number[], b: readonly number[]): number {
  return a.reduce((sum, value, i) => sum + (value - (b[i] ?? 0)) ** 2, 0);
}

const CUBE = [0, 95, 135, 175, 215, 255];

function to256(color: number): number {
  const rgb = channels(color);
  const index = rgb.map((v) => (v < 48 ? 0 : v < 115 ? 1 : Math.floor((v - 35) / 40)));
  const cube = index.map((i) => CUBE[i] ?? 0);
  const average = (rgb[0] + rgb[1] + rgb[2]) / 3;
  const gray = Math.min(23, Math.max(0, Math.round((average - 8) / 10)));
  const level = 8 + gray * 10;
  if (distance(rgb, [level, level, level]) < distance(rgb, cube)) return 232 + gray;
  return 16 + 36 * (index[0] ?? 0) + 6 * (index[1] ?? 0) + (index[2] ?? 0);
}

const ANSI16 = [
  0x000000, 0xaa0000, 0x00aa00, 0xaa5500, 0x0000aa, 0xaa00aa, 0x00aaaa, 0xaaaaaa, 0x555555,
  0xff5555, 0x55ff55, 0xffff55, 0x5555ff, 0xff55ff, 0x55ffff, 0xffffff,
];

function to16(color: number): number {
  const rgb = channels(color);
  let best = 0;
  let bestDistance = Number.POSITIVE_INFINITY;
  ANSI16.forEach((candidate, i) => {
    const d = distance(rgb, channels(candidate));
    if (d < bestDistance) {
      best = i;
      bestDistance = d;
    }
  });
  return best;
}

/** SGR parameters for one colour; `base` is 30 for foreground and 40 for background. */
function sgr(color: Color, base: 30 | 40, mode: ColorMode): string {
  if (mode === "none") return "";
  if (color === DEFAULT_COLOR) return String(base + 9);
  if (mode === "truecolor") return `${base + 8};2;${channels(color).join(";")}`;
  if (mode === "256") return `${base + 8};5;${to256(color)}`;
  const index = to16(color);
  return String(index < 8 ? base + index : base + 60 + index - 8);
}

export function createFrameRenderer(options: RendererOptions): FrameRenderer {
  let previous: string[] = [];
  let geometry = "";

  return {
    invalidate() {
      geometry = "";
    },
    render(canvas, originX = 0, originY = 0) {
      const nextGeometry = `${canvas.width}x${canvas.height}@${originX},${originY}`;
      if (nextGeometry !== geometry) {
        geometry = nextGeometry;
        previous = [];
      }
      const defaultFg = sgr(DEFAULT_COLOR, 30, options.colorMode);
      const defaultBg = sgr(DEFAULT_COLOR, 40, options.colorMode);
      let currentFg = defaultFg;
      let currentBg = defaultBg;
      let cursor = -1;
      let out = "";

      for (let y = 0; y < canvas.height; y += 1) {
        for (let x = 0; x < canvas.width; x += 1) {
          const cell = canvas.get(x, y);
          if (!cell) continue;
          // Without colour, two differently coloured pixels would otherwise lose one.
          const filled =
            options.colorMode === "none" && cell.bg !== DEFAULT_COLOR && cell.ch === "▀"
              ? "█"
              : cell.ch;
          const glyph = options.unicode ? filled : asciiGlyph(filled);
          const fg = sgr(cell.fg, 30, options.colorMode);
          const bg = sgr(cell.bg, 40, options.colorMode);
          const index = y * canvas.width + x;
          const key = `${fg}|${bg}|${glyph}`;
          if (previous[index] === key) continue;
          previous[index] = key;

          if (cursor !== index || x === 0) out += `\x1b[${originY + y + 1};${originX + x + 1}H`;
          const changes: string[] = [];
          if (fg !== currentFg) changes.push(fg);
          if (bg !== currentBg) changes.push(bg);
          if (changes.length > 0) out += `\x1b[${changes.join(";")}m`;
          currentFg = fg;
          currentBg = bg;
          out += glyph;
          cursor = index + 1;
        }
      }
      return out === "" ? "" : `${BEGIN_SYNC}${out}\x1b[0m${END_SYNC}`;
    },
  };
}
