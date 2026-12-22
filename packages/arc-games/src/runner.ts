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
import { createKeyParser, detectRendererOptions, type Key, targetFps } from "./terminal.js";
import {
  enterTerminal,
  formatRunStats,
  restoreTerminal,
  type TerminalInput,
  type TerminalOutput,
} from "./terminal-io.js";

const ESC_FLUSH_MS = 35;

export type GameName = "dino" | "snake";
export type GameExitReason = "leave" | "quit-ui" | "summary";

export interface PlayFlags {
  readonly ascii: boolean;
  readonly simulate: boolean;
  readonly stats: boolean;
  readonly dataDir: string;
  /** Leave `process.exitCode` alone; the caller is a larger program. */
  readonly embedded?: boolean;
  readonly stdin?: TerminalInput;
  readonly stdout?: TerminalOutput;
  /** Called once the game is on screen; feeds it transfer events. Returns how to stop. */
  readonly subscribe?: (send: (event: SessionEvent) => void) => () => void;
  /** The player chose to cancel the transfer from the pause menu. */
  readonly onCancelTransfer?: () => void;
}

function playLoop<S>(game: Game<S>, seed: number, flags: PlayFlags): Promise<GameExitReason> {
  let done: (reason: GameExitReason) => void = () => undefined;
  const ended = new Promise<GameExitReason>((resolve) => {
    done = resolve;
  });
  const stdin: TerminalInput = flags.stdin ?? process.stdin;
  const stdout: TerminalOutput = flags.stdout ?? process.stdout;
  const { env } = process;
  const detected = detectRendererOptions(env, process.platform);
  const renderer = createFrameRenderer(flags.ascii ? { ...detected, unicode: false } : detected);
  const frameMs = 1000 / targetFps(env);
  const scoreFile = path.join(flags.dataDir, "highscores.json");
  const loaded = loadHighScores(scoreFile);
  let scores = loaded.scores;
  const warnings = loaded.warning ? [loaded.warning] : [];

  const canvas = createGameCanvas(game);
  const keyParser = createKeyParser();
  let session = createSession(game, seed);
  let timer: NodeJS.Timeout | undefined;
  let escTimer: NodeJS.Timeout | undefined;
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
      } else if (effect.type === "quit-ui") {
        finish(0, "quit-ui");
      } else if (effect.type === "show-summary") {
        finish(0, "summary");
      } else {
        finish(0, "leave");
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

  function deliverKeys(keys: readonly Key[]): void {
    for (const key of keys) {
      if (finished) return;
      send(simulated(key) ?? { type: "key", key });
    }
    // While ticking, the next frame shows the change; drawing here would exceed the frame rate.
    if (!isTicking(session)) draw();
    schedule();
  }

  function onData(chunk: string): void {
    if (escTimer !== undefined) {
      clearTimeout(escTimer);
      escTimer = undefined;
    }
    deliverKeys(keyParser.feed(chunk));
    if (!finished && keyParser.hasPending()) {
      escTimer = setTimeout(() => {
        escTimer = undefined;
        if (!finished) deliverKeys(keyParser.flush());
      }, ESC_FLUSH_MS);
    }
  }

  function onResize(): void {
    renderer.invalidate();
    stdout.write("\x1b[0m\x1b[2J");
    send({ type: "resize", ...size() });
    draw();
    schedule();
  }

  const onExit = (): void => restoreTerminal(stdin, stdout);

  function finish(code: number, reason: GameExitReason): void {
    if (finished) return;
    finished = true;
    clearTimeout(timer);
    clearTimeout(escTimer);
    stdin.off("data", onData);
    stdout.off("resize", onResize);
    stdin.pause?.();
    restoreTerminal(stdin, stdout);
    process.off("exit", onExit);
    process.off("SIGHUP", onSignal);
    process.off("SIGTERM", onSignal);
    unsubscribe?.();
    for (const warning of warnings) console.error(`warning: ${warning}`);
    if (flags.stats) {
      const wallMs = performance.now() - startedAt;
      const cpu = process.cpuUsage(startedCpu);
      const cpuMs = (cpu.user + cpu.system) / 1000;
      console.log(formatRunStats({ frameMs, ...stats, wallMs, cpuMs }));
    }
    if (!flags.embedded) process.exitCode = code;
    done(reason);
  }

  // Restores the terminal even if the game throws (docs/ARC-PLAN.md J10).
  process.on("exit", onExit);
  const onSignal = (): void => finish(0, "quit-ui");
  process.on("SIGHUP", onSignal);
  process.on("SIGTERM", onSignal);
  enterTerminal(stdin, stdout);
  stdin.on("data", onData);
  stdout.on("resize", onResize);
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

/** Plays `name` until the player quits or leaves. */
export function playGame(
  name: GameName,
  options: Partial<PlayFlags> & { seed?: number; wrap?: boolean } = {},
): Promise<GameExitReason> {
  const flags: PlayFlags = {
    ascii: options.ascii ?? false,
    simulate: options.simulate ?? false,
    stats: options.stats ?? false,
    dataDir: options.dataDir ?? (process.env.ARC_DATA_DIR || path.join(os.homedir(), ".arc")),
    ...(options.embedded === undefined ? {} : { embedded: options.embedded }),
    ...(options.stdin ? { stdin: options.stdin } : {}),
    ...(options.stdout ? { stdout: options.stdout } : {}),
    ...(options.subscribe ? { subscribe: options.subscribe } : {}),
    ...(options.onCancelTransfer ? { onCancelTransfer: options.onCancelTransfer } : {}),
  };
  const seed = options.seed ?? Date.now() >>> 0;
  return name === "dino"
    ? playLoop(dinoDash, seed, flags)
    : playLoop(createSnake({ wrap: options.wrap ?? false }), seed, flags);
}
