/** Runs a game full-screen in the terminal, from `arc games` or the play harness. */
import os from "node:os";
import path from "node:path";
import { dinoDash } from "./dino.js";
import type { Game } from "./game.js";
import { createFrameRenderer } from "./renderer.js";
import { addScore, bestScore, loadHighScores, saveHighScores } from "./scores.js";
import {
  advance,
  applyEvent,
  createGameCanvas,
  createSession,
  isTicking,
  renderSession,
  type SessionEvent,
  type Update,
} from "./session.js";
import { createSnake } from "./snake.js";
import { detectRendererOptions, parseKeys, targetFps } from "./terminal.js";

export interface PlayFlags {
  readonly ascii: boolean;
  readonly simulate: boolean;
  readonly stats: boolean;
  readonly dataDir: string;
  /** Leave `process.exitCode` alone; the caller is a larger program. */
  readonly embedded?: boolean;
  /** Called once the game is on screen; feeds it transfer events. Returns how to stop. */
  readonly subscribe?: (send: (event: SessionEvent) => void) => () => void;
  /** The player chose to cancel the transfer from the pause menu. */
  readonly onCancelTransfer?: () => void;
}

function playLoop<S>(game: Game<S>, seed: number, flags: PlayFlags): Promise<void> {
  let done: () => void = () => undefined;
  const ended = new Promise<void>((resolve) => {
    done = resolve;
  });
  const { stdin, stdout, env } = process;
  const detected = detectRendererOptions(env, process.platform);
  const renderer = createFrameRenderer(flags.ascii ? { ...detected, unicode: false } : detected);
  const frameMs = 1000 / targetFps(env);
  const scoreFile = path.join(flags.dataDir, "highscores.json");
  const loaded = loadHighScores(scoreFile);
  let scores = loaded.scores;
  const warnings = loaded.warning ? [loaded.warning] : [];

  const canvas = createGameCanvas(game);
  let session = createSession(game, seed);
  let timer: NodeJS.Timeout | undefined;
  let last = performance.now();
  let nextFrame = last;
  let blocked = false;
  let finished = false;
  let offerOpen = false;
  let errorOpen = false;
  let unsubscribe: (() => void) | undefined;

  const startedAt = last;
  const startedCpu = process.cpuUsage();
  const stats = { frames: 0, bytes: 0, tickingMs: 0 };

  const size = (): { columns: number; rows: number } => ({
    columns: stdout.columns ?? 80,
    rows: stdout.rows ?? 24,
  });

  function draw(): void {
    // A slow terminal drops frames; the diff is only computed for frames that are sent.
    if (blocked || finished) return;
    const { columns, rows } = size();
    let bytes: string;
    if (columns < game.width || rows < game.height) {
      const lines = [
        "Terminal too small",
        `need ${game.width}x${game.height}`,
        "Ctrl+C twice quits",
      ];
      bytes = `\x1b[H\x1b[2J${lines
        .slice(0, rows)
        .map((line) => line.slice(0, columns))
        .join("\r\n")}`;
    } else {
      renderSession(session, canvas, bestScore(scores, game.id));
      bytes = renderer.render(
        canvas,
        Math.floor((columns - game.width) / 2),
        Math.floor((rows - game.height) / 2),
      );
    }
    if (bytes === "") return;
    stats.frames += 1;
    stats.bytes += Buffer.byteLength(bytes);
    if (!stdout.write(bytes)) {
      blocked = true;
      stdout.once("drain", () => {
        blocked = false;
        draw();
      });
    }
  }

  /** Runs a timer only while the game moves, so a paused game costs nothing. */
  function schedule(): void {
    if (finished || timer || !isTicking(session)) return;
    const now = performance.now();
    // Aim at an absolute time so that coarse timers do not accumulate into a lower frame rate.
    nextFrame = Math.max(nextFrame + frameMs, now);
    timer = setTimeout(tick, nextFrame - now);
  }

  function tick(): void {
    timer = undefined;
    const now = performance.now();
    stats.tickingMs += now - last;
    const update = advance(session, now - last);
    last = now;
    apply(update);
    draw();
    schedule();
  }

  function apply(update: Update<S>): void {
    session = update.session;
    for (const effect of update.effects) {
      if (effect.type === "run-ended") {
        scores = addScore(scores, effect.gameId, {
          score: effect.score,
          seed: effect.seed,
          atMs: Date.now(),
        });
        const warning = saveHighScores(scoreFile, scores);
        if (warning) warnings.push(warning);
      } else if (effect.type === "cancel-transfer") {
        flags.onCancelTransfer?.();
        send({ type: "transfer-failed", message: "Cancelled" });
      } else if (effect.type === "retry-transfer") {
        send({ type: "transfer-retried" });
      } else {
        finish(0);
      }
    }
  }

  function send(event: SessionEvent): void {
    const wasTicking = isTicking(session);
    apply(applyEvent(session, event));
    if (!wasTicking && isTicking(session)) {
      last = performance.now();
      nextFrame = last;
    }
  }

  function simulated(key: string): SessionEvent | undefined {
    if (!flags.simulate) return undefined;
    if (key === "o") {
      offerOpen = !offerOpen;
      return offerOpen ? { type: "offer", text: "demo.zip from a peer" } : { type: "offer-closed" };
    }
    if (key === "e") {
      errorOpen = !errorOpen;
      return errorOpen ? { type: "error", message: "demo error" } : { type: "error-cleared" };
    }
    if (key === "t") return { type: "transfer-complete" };
    if (key === "f") return { type: "transfer-failed", message: "connection lost" };
    return undefined;
  }

  function onData(chunk: string): void {
    for (const key of parseKeys(chunk)) {
      if (finished) return;
      send(simulated(key) ?? { type: "key", key });
    }
    // While ticking, the next frame shows the change; drawing here would exceed the frame rate.
    if (!isTicking(session)) draw();
    schedule();
  }

  function onResize(): void {
    renderer.invalidate();
    stdout.write("\x1b[0m\x1b[2J");
    send({ type: "resize", ...size() });
    draw();
    schedule();
  }

  function restoreTerminal(): void {
    stdin.setRawMode(false);
    stdout.write("\x1b[0m\x1b[?25h\x1b[?1049l");
  }

  function finish(code: number): void {
    if (finished) return;
    finished = true;
    clearTimeout(timer);
    stdin.off("data", onData);
    stdout.off("resize", onResize);
    stdin.pause();
    restoreTerminal();
    process.off("exit", restoreTerminal);
    process.off("SIGHUP", onSignal);
    process.off("SIGTERM", onSignal);
    unsubscribe?.();
    for (const warning of warnings) console.error(`warning: ${warning}`);
    if (flags.stats) {
      const wall = performance.now() - startedAt;
      const cpu = process.cpuUsage(startedCpu);
      const cpuMs = (cpu.user + cpu.system) / 1000;
      const fps = stats.tickingMs > 0 ? (stats.frames / stats.tickingMs) * 1000 : 0;
      console.log(
        `target ${1000 / frameMs} fps, drawn ${stats.frames} frames (${fps.toFixed(1)}/s of play), ` +
          `${stats.bytes} bytes, CPU ${((cpuMs / wall) * 100).toFixed(2)}% of one core ` +
          `over ${(wall / 1000).toFixed(1)} s (${(stats.tickingMs / 1000).toFixed(1)} s of play)`,
      );
    }
    if (!flags.embedded) process.exitCode = code;
    done();
  }

  // Restores the terminal even if the game throws (docs/ARC-PLAN.md J10).
  process.on("exit", restoreTerminal);
  const onSignal = () => finish(0);
  process.on("SIGHUP", onSignal);
  process.on("SIGTERM", onSignal);
  stdin.setRawMode(true);
  stdin.setEncoding("utf8");
  stdin.on("data", onData);
  stdout.on("resize", onResize);
  stdout.write("\x1b[?1049h\x1b[?25l\x1b[2J");
  send({ type: "resize", ...size() });
  draw();
  schedule();
  unsubscribe = flags.subscribe?.((event) => {
    if (finished) return;
    send(event);
    if (!isTicking(session)) draw();
    schedule();
  });
  return ended;
}

export type GameName = "dino" | "snake";

/** Plays `name` until the player quits. */
export function playGame(
  name: GameName,
  options: Partial<PlayFlags> & { seed?: number; wrap?: boolean } = {},
): Promise<void> {
  const flags: PlayFlags = {
    ascii: options.ascii ?? false,
    simulate: options.simulate ?? false,
    stats: options.stats ?? false,
    dataDir: options.dataDir ?? (process.env.ARC_DATA_DIR || path.join(os.homedir(), ".arc")),
    ...(options.embedded === undefined ? {} : { embedded: options.embedded }),
    ...(options.subscribe ? { subscribe: options.subscribe } : {}),
    ...(options.onCancelTransfer ? { onCancelTransfer: options.onCancelTransfer } : {}),
  };
  const seed = options.seed ?? Date.now() >>> 0;
  return name === "dino"
    ? playLoop(dinoDash, seed, flags)
    : playLoop(createSnake({ wrap: options.wrap ?? false }), seed, flags);
}
