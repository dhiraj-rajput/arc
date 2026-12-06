import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  addScore,
  bestScore,
  emptyHighScores,
  loadHighScores,
  parseHighScores,
  saveHighScores,
} from "../src/scores.js";

const entry = (score: number, atMs = 0) => ({ score, seed: 1, atMs });

describe("high scores", () => {
  let dir: string;
  beforeEach(() => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "arc-games-"));
  });
  afterEach(() => {
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it("keeps the ten best, best first", () => {
    let scores = emptyHighScores();
    for (let i = 0; i <= 15; i += 1) scores = addScore(scores, "dino", entry(i, i));
    expect(scores.games.dino?.map((e) => e.score)).toEqual([15, 14, 13, 12, 11, 10, 9, 8, 7, 6]);
    expect(bestScore(scores, "dino")).toBe(15);
    expect(bestScore(scores, "snake")).toBe(0);
  });

  it("saves and loads", () => {
    const file = path.join(dir, "sub", "highscores.json");
    expect(loadHighScores(file)).toEqual({ scores: emptyHighScores() });
    const scores = addScore(emptyHighScores(), "snake", entry(30));
    expect(saveHighScores(file, scores)).toBeUndefined();
    expect(loadHighScores(file)).toEqual({ scores });
  });

  it.each([
    "",
    "{",
    "null",
    '{"version":2,"games":{}}',
    '{"version":1,"games":{"dino":{}}}',
    '{"version":1,"games":{"dino":[{"score":"9","seed":1,"atMs":0}]}}',
  ])("J22: ignores a corrupt file with a warning: %j", (text) => {
    expect(parseHighScores(text)).toMatchObject({ scores: emptyHighScores() });
    expect(parseHighScores(text).warning).toBeTruthy();
  });

  it("drops unusable game ids", () => {
    const text = '{"version":1,"games":{"__proto__":[{"score":1,"seed":1,"atMs":0}]}}';
    expect(Object.keys(parseHighScores(text).scores.games)).toEqual([]);
  });

  it("J22: keeps a copy of a corrupt file before replacing it", () => {
    const file = path.join(dir, "highscores.json");
    fs.writeFileSync(file, "garbage");
    expect(loadHighScores(file).warning).toBeTruthy();
    expect(saveHighScores(file, emptyHighScores())).toBeUndefined();
    expect(fs.readFileSync(`${file}.bak`, "utf8")).toBe("garbage");
  });

  it("J22: warns instead of throwing when the location cannot be written", () => {
    const blocker = path.join(dir, "file");
    fs.writeFileSync(blocker, "");
    expect(saveHighScores(path.join(blocker, "highscores.json"), emptyHighScores())).toContain(
      "cannot save",
    );
  });
});
