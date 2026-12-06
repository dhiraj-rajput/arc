import { describe, expect, it } from "vitest";
import { Canvas } from "../src/canvas.js";
import { dinoDash } from "../src/dino.js";
import { createFrameRenderer } from "../src/renderer.js";
import { advance, createSession, renderSession } from "../src/session.js";
import { detectRendererOptions, parseKeys, targetFps } from "../src/terminal.js";

const truecolor = { colorMode: "truecolor", unicode: true } as const;

describe("frame renderer", () => {
  it("writes one synchronized frame, then only what changed", () => {
    const canvas = new Canvas(10, 2);
    const renderer = createFrameRenderer(truecolor);
    canvas.text(0, 0, "ab", 0xff0000);
    const first = renderer.render(canvas);
    expect(first.startsWith("\x1b[?2026h")).toBe(true);
    expect(first.endsWith("\x1b[0m\x1b[?2026l")).toBe(true);
    expect(renderer.render(canvas)).toBe("");
    canvas.set(4, 1, "x", 0x00ff00);
    expect(renderer.render(canvas, 3, 2)).toContain("\x1b[4;4H");
    canvas.set(5, 1, "y", 0x00ff00);
    expect(renderer.render(canvas, 3, 2)).toBe(
      "\x1b[?2026h\x1b[4;9H\x1b[38;2;0;255;0my\x1b[0m\x1b[?2026l",
    );
  });

  it("moves the cursor and sets the colour once for a run of cells", () => {
    const canvas = new Canvas(5, 1);
    canvas.text(0, 0, "hello", 0x112233);
    expect(createFrameRenderer(truecolor).render(canvas)).toBe(
      "\x1b[?2026h\x1b[1;1H\x1b[38;2;17;34;51mhello\x1b[0m\x1b[?2026l",
    );
  });

  it("draws everything again after invalidate", () => {
    const canvas = new Canvas(3, 1);
    const renderer = createFrameRenderer(truecolor);
    const first = renderer.render(canvas);
    renderer.invalidate();
    expect(renderer.render(canvas)).toBe(first);
  });

  it.each([
    ["truecolor", "38;2;255;0;0"],
    ["256", "38;5;196"],
    ["16", "[31m"],
  ] as const)("J03: encodes colour for %s", (colorMode, expected) => {
    const canvas = new Canvas(1, 1);
    canvas.set(0, 0, "x", 0xee0000 + (colorMode === "16" ? 0 : 0x110000));
    expect(createFrameRenderer({ colorMode, unicode: true }).render(canvas)).toContain(expected);
  });

  it("J03, J04: emits no colour and only ASCII when asked", () => {
    const session = advance(createSession(dinoDash, 1), 100).session;
    const canvas = new Canvas(dinoDash.width, dinoDash.height);
    renderSession(session, canvas);
    const bytes = createFrameRenderer({ colorMode: "none", unicode: false }).render(canvas);
    const colour = new RegExp(`${"\x1b"}\\[[0-9;]*[1-9][0-9;]*m`);
    expect(bytes).not.toMatch(colour);
    expect([...bytes].every((ch) => (ch.codePointAt(0) ?? 0) < 0x7f)).toBe(true);
    expect(bytes).toContain("Dino Dash");
  });

  it("keeps a steady Dino frame small (ADR 0003)", () => {
    const renderer = createFrameRenderer(truecolor);
    const canvas = new Canvas(dinoDash.width, dinoDash.height);
    let session = createSession(dinoDash, 2);
    renderSession(session, canvas);
    const full = renderer.render(canvas).length;
    let total = 0;
    for (let i = 0; i < 30; i += 1) {
      session = advance(session, 1000 / 30).session;
      renderSession(session, canvas);
      total += renderer.render(canvas).length;
    }
    expect(total / 30).toBeLessThan(full / 4);
  });
});

describe("canvas pixels", () => {
  it("combines two half blocks in one cell", () => {
    const canvas = new Canvas(1, 1);
    canvas.pixel(0, 1, 5);
    expect(canvas.get(0, 0)).toMatchObject({ ch: "▄", fg: 5 });
    canvas.pixel(0, 0, 7);
    expect(canvas.get(0, 0)).toMatchObject({ ch: "▀", fg: 7, bg: 5 });
    canvas.pixel(0, 0, 5);
    expect(canvas.get(0, 0)).toMatchObject({ ch: "█", fg: 5 });
    canvas.pixel(3, 9, 1);
  });
});

describe("terminal", () => {
  it("J07: halves the frame rate over SSH", () => {
    expect(targetFps({})).toBe(30);
    expect(targetFps({ SSH_CONNECTION: "10.0.0.1 5 10.0.0.2 22" })).toBe(15);
  });

  it.each([
    [{ COLORTERM: "truecolor", TERM: "xterm-256color" }, "linux", "truecolor", true],
    [{ TERM: "xterm-256color" }, "linux", "256", true],
    [{ TERM: "xterm" }, "linux", "16", true],
    [{ TERM: "linux" }, "linux", "16", false],
    [{ TERM: "xterm-256color", NO_COLOR: "1" }, "linux", "none", true],
    [{}, "win32", "truecolor", true],
  ] as const)("detects capabilities of %o", (env, platform, colorMode, unicode) => {
    expect(detectRendererOptions(env, platform)).toEqual({ colorMode, unicode });
  });

  it("decodes keys and drops unknown sequences", () => {
    expect(parseKeys("\x1b[A\x1bOBwasd \r\x03P")).toEqual([
      "up",
      "down",
      "up",
      "left",
      "down",
      "right",
      "space",
      "enter",
      "ctrl-c",
      "p",
    ]);
    expect(parseKeys("\x1b")).toEqual(["escape"]);
    expect(parseKeys("\x1b[200~\x1b[1;5C\x1b[15~!")).toEqual([]);
  });
});
