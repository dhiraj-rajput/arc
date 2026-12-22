/** HUD and overlay box rendering for a Waiting Room game session. */
import { Canvas } from "./canvas.js";
import type { Game } from "./game.js";
import type { PauseReason, Session } from "./session-types.js";

interface Panel {
  readonly title: string;
  readonly lines: readonly string[];
}

function panel<S>(session: Session<S>): Panel | null {
  const has = (reason: PauseReason): boolean => session.pauses.includes(reason);
  const score = `Score: ${session.game.score(session.state)}`;
  if (has("confirm-quit")) {
    const cancel = session.outcome === null ? ["c  Cancel transfer"] : [];
    return { title: "Leave?", lines: ["q  Quit UI (transfer continues)", ...cancel, "Esc  Back"] };
  }
  if (has("offer")) {
    return {
      title: "Incoming offer",
      lines: [session.offerText, "Enter  View offers   Esc  Dismiss"],
    };
  }
  if (session.outcome?.kind === "complete") {
    return { title: "Transfer complete", lines: [score, "Enter  Back to summary"] };
  }
  if (session.outcome?.kind === "failed") {
    return {
      title: "Transfer failed",
      lines: [session.outcome.message, score, "r  Retry   Enter  Summary"],
    };
  }
  if (has("menu")) return { title: "Menu", lines: ["p  Resume", "r  Restart", "q  Leave game"] };
  if (has("error")) return { title: "Error", lines: [session.errorText, "p  Keep playing"] };
  if (has("user")) return { title: "Paused", lines: ["p  Resume"] };
  if (session.pauses.length > 0) return { title: "Paused", lines: [] };
  const status = session.game.status(session.state);
  if (status !== "running") {
    return {
      title: status === "won" ? "You win!" : "Game over",
      lines: [score, "Enter  Play again"],
    };
  }
  return session.resumeMs > 0 ? { title: "Get ready", lines: [] } : null;
}

function drawPanel(canvas: Canvas, { title, lines }: Panel): void {
  const max = canvas.width - 6;
  const rows = [title, ...lines].map((row) => [...row].slice(0, max).join(""));
  const inner = Math.max(...rows.map((row) => [...row].length)) + 2;
  const left = Math.floor((canvas.width - inner - 2) / 2);
  const top = Math.max(1, Math.floor((canvas.height - rows.length - 2) / 2));
  const color = 0xffffff;
  const edge = "─".repeat(inner);
  canvas.text(left, top, `┌${edge}┐`, color);
  rows.forEach((row, i) => {
    const pad = inner - [...row].length;
    const before = Math.floor(pad / 2);
    canvas.text(
      left,
      top + 1 + i,
      `│${" ".repeat(before)}${row}${" ".repeat(pad - before)}│`,
      color,
    );
  });
  canvas.text(left, top + rows.length + 1, `└${edge}┘`, color);
}

/** Draws the game, HUD, help line and any overlay. `canvas` must have the game's size. */
export function renderSession<S>(session: Session<S>, canvas: Canvas, highScore = 0): void {
  const { game, state } = session;
  canvas.clear();
  game.render(state, canvas);
  const score = game.score(state);
  canvas.text(1, 0, `${game.title}  ${score}`, 0xffffff);
  const best = `HI ${Math.max(highScore, score)}`;
  canvas.text(canvas.width - best.length - 1, 0, best, 0xaaaaaa);
  canvas.text(1, canvas.height - 1, game.help, 0x777777);
  const overlay = panel(session);
  if (overlay) drawPanel(canvas, overlay);
}

export function createGameCanvas<S>(game: Game<S>): Canvas {
  return new Canvas(game.width, game.height);
}
