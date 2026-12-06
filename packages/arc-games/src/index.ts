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
export { type GameName, type PlayFlags, playGame } from "./runner.js";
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
export { detectRendererOptions, type Key, parseKeys, targetFps } from "./terminal.js";
