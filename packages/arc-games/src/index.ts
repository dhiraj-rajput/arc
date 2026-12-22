export { Canvas, type Cell, type Color, DEFAULT_COLOR } from "./canvas.js";
export { type DinoState, dinoDash } from "./dino.js";
export {
  ACTIONS,
  type Action,
  type Game,
  type GameStatus,
  type Input,
  type InputEvent,
  NO_INPUT,
  STEP_MS,
} from "./game.js";
export {
  type ColorMode,
  createFrameRenderer,
  type FrameRenderer,
  type RendererOptions,
} from "./renderer.js";
export { type GameExitReason, type GameName, type PlayFlags, playGame } from "./runner.js";
export {
  addScore,
  bestScore,
  emptyHighScores,
  type HighScores,
  type LoadedScores,
  loadHighScores,
  parseHighScores,
  type ScoreEntry,
  saveHighScores,
} from "./scores.js";
export {
  advance,
  applyEvent,
  createGameCanvas,
  createSession,
  type Effect,
  isTicking,
  type PauseReason,
  renderSession,
  type Session,
  type SessionEvent,
  type TransferOutcome,
  type Update,
} from "./session.js";
export { createSnake, type SnakeOptions, type SnakeState } from "./snake.js";
export {
  createKeyParser,
  detectRendererOptions,
  type Key,
  type KeyParser,
  parseKeys,
  targetFps,
} from "./terminal.js";
export {
  formatRunStats,
  type RunStats,
  restoreTerminal,
  type TerminalInput,
  type TerminalOutput,
} from "./terminal-io.js";
