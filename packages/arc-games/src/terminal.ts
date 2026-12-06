/** Terminal capability detection and plain-terminal key decoding. */
import type { ColorMode, RendererOptions } from "./renderer.js";

type Env = Readonly<Record<string, string | undefined>>;

const LOCAL_FPS = 30;
const SSH_FPS = 15;

/** 30 FPS, lowered to 15 over SSH (docs/ARC-PLAN.md §8.2). */
export function targetFps(env: Env): number {
  return env.SSH_CONNECTION ? SSH_FPS : LOCAL_FPS;
}

function detectColorMode(env: Env, platform: string): ColorMode {
  const term = env.TERM ?? "";
  if ((env.NO_COLOR ?? "") !== "" || term === "dumb") return "none";
  if (term === "linux") return "16";
  if (/truecolor|24bit/i.test(env.COLORTERM ?? "") || env.WT_SESSION) return "truecolor";
  if (term.includes("256color")) return "256";
  // Windows consoles set no TERM, and every supported Windows build renders truecolor.
  if (platform === "win32" && term === "") return "truecolor";
  return "16";
}

export function detectRendererOptions(env: Env, platform: string): RendererOptions {
  const term = env.TERM ?? "";
  return {
    colorMode: detectColorMode(env, platform),
    unicode: term !== "linux" && term !== "dumb",
  };
}

/** `up`, `down`, `left`, `right`, `space`, `enter`, `escape`, `ctrl-c` or a lowercase letter. */
export type Key = string;

const ARROWS: Readonly<Record<string, Key>> = { A: "up", B: "down", C: "right", D: "left" };
const WASD: Readonly<Record<string, Key>> = { w: "up", a: "left", s: "down", d: "right" };

/** Decodes one chunk read from a raw-mode terminal. Unknown sequences are dropped. */
export function parseKeys(chunk: string): Key[] {
  const keys: Key[] = [];
  let i = 0;
  while (i < chunk.length) {
    const ch = chunk[i] ?? "";
    if (ch === "\x1b") {
      const intro = chunk[i + 1];
      if (intro === "[" || intro === "O") {
        let end = i + 2;
        // Parameter and intermediate bytes run until a final byte in 0x40..0x7e.
        while (end < chunk.length && !/[@-~]/.test(chunk[end] ?? "")) end += 1;
        const arrow = end === i + 2 ? ARROWS[chunk[end] ?? ""] : undefined;
        if (arrow) keys.push(arrow);
        i = end + 1;
      } else {
        keys.push("escape");
        i += 1;
      }
      continue;
    }
    if (ch === "\x03") keys.push("ctrl-c");
    else if (ch === "\r" || ch === "\n") keys.push("enter");
    else if (ch === " ") keys.push("space");
    else if (/[a-z]/i.test(ch)) keys.push(WASD[ch.toLowerCase()] ?? ch.toLowerCase());
    i += 1;
  }
  return keys;
}
