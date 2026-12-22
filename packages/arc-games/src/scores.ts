/** High scores: a pure model plus a small JSON file in the data directory. */
import fs from "node:fs";
import path from "node:path";

const MAX_ENTRIES = 10;
const MAX_FILE_BYTES = 256 * 1024;
const GAME_ID = /^[a-z0-9-]{1,32}$/;

export interface ScoreEntry {
  readonly score: number;
  readonly seed: number;
  readonly atMs: number;
}

export interface HighScores {
  readonly version: 1;
  readonly games: Readonly<Record<string, readonly ScoreEntry[]>>;
}

export interface LoadedScores {
  readonly scores: HighScores;
  readonly warning?: string;
}

export const emptyHighScores = (): HighScores => ({ version: 1, games: {} });

export function bestScore(scores: HighScores, gameId: string): number {
  return scores.games[gameId]?.[0]?.score ?? 0;
}

/** Keeps the ten best entries of each game, best first. A score of zero is not recorded. */
export function addScore(scores: HighScores, gameId: string, entry: ScoreEntry): HighScores {
  if (!GAME_ID.test(gameId) || !(entry.score > 0)) return scores;
  const table = [...(scores.games[gameId] ?? []), entry]
    .sort((a, b) => b.score - a.score || a.atMs - b.atMs)
    .slice(0, MAX_ENTRIES);
  return { version: 1, games: { ...scores.games, [gameId]: table } };
}

function isEntry(value: unknown): value is ScoreEntry {
  if (typeof value !== "object" || value === null) return false;
  const { score, seed, atMs } = value as Record<string, unknown>;
  return [score, seed, atMs].every((n) => typeof n === "number" && Number.isFinite(n) && n >= 0);
}

export function parseHighScores(text: string): LoadedScores {
  const invalid: LoadedScores = {
    scores: emptyHighScores(),
    warning: "the high-score file is not valid and was ignored",
  };
  let data: unknown;
  try {
    data = JSON.parse(text);
  } catch {
    return invalid;
  }
  if (typeof data !== "object" || data === null) return invalid;
  const { version, games } = data as Record<string, unknown>;
  if (version !== 1 || typeof games !== "object" || games === null) return invalid;
  let scores = emptyHighScores();
  for (const [gameId, table] of Object.entries(games)) {
    if (!Array.isArray(table)) return invalid;
    for (const entry of table) {
      if (!isEntry(entry)) return invalid;
      const { score, seed, atMs } = entry;
      scores = addScore(scores, gameId, { score, seed, atMs });
    }
  }
  return { scores };
}

const reason = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/** Never throws: a missing file is empty, and a bad one is ignored with a warning. */
export function loadHighScores(file: string): LoadedScores {
  try {
    if (fs.statSync(file).size > MAX_FILE_BYTES) {
      return { scores: emptyHighScores(), warning: "the high-score file is too large; ignored" };
    }
    return parseHighScores(fs.readFileSync(file, "utf8"));
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return { scores: emptyHighScores() };
    return { scores: emptyHighScores(), warning: `cannot read high scores: ${reason(error)}` };
  }
}

/**
 * Replaces the file atomically. A file that could not be understood is kept beside it as
 * `.bak`. Never throws; returns a warning when the scores could not be saved.
 */
export function saveHighScores(file: string, scores: HighScores): string | undefined {
  const temporary = `${file}.${process.pid}.tmp`;
  try {
    fs.mkdirSync(path.dirname(file), { recursive: true });
    if (loadHighScores(file).warning) fs.copyFileSync(file, `${file}.bak`);
    fs.writeFileSync(temporary, `${JSON.stringify(scores, null, 2)}\n`, { mode: 0o600 });
    fs.renameSync(temporary, file);
    return undefined;
  } catch (error) {
    try {
      fs.rmSync(temporary, { force: true });
    } catch {
      // Ignore cleanup errors (e.g. ENOTDIR on Linux when parent is not a directory).
    }
    return `cannot save high scores: ${reason(error)}`;
  }
}
