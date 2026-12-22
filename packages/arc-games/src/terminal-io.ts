/** Safe raw-mode terminal entry/restore and frame stats formatting. */

export interface TerminalInput {
  readonly isTTY?: boolean;
  setRawMode?(mode: boolean): void;
  setEncoding?(encoding: BufferEncoding): void;
  resume?(): void;
  pause?(): void;
  on(event: "data", listener: (chunk: string) => void): unknown;
  off(event: "data", listener: (chunk: string) => void): unknown;
}

export interface TerminalOutput {
  readonly columns?: number;
  readonly rows?: number;
  write(chunk: string): boolean;
  on(event: "resize", listener: () => void): unknown;
  off(event: "resize", listener: () => void): unknown;
  once(event: "drain", listener: () => void): unknown;
}

export function enterTerminal(stdin: TerminalInput, stdout: TerminalOutput): void {
  if (stdin.isTTY && typeof stdin.setRawMode === "function") {
    stdin.setRawMode(true);
  }
  stdin.setEncoding?.("utf8");
  stdin.resume?.();
  stdout.write("\x1b[?1049h\x1b[?25l\x1b[2J");
}

/** Restores cooked mode, cursor visibility, and main screen buffer; never throws. */
export function restoreTerminal(stdin: TerminalInput, stdout: TerminalOutput): void {
  if (stdin.isTTY && typeof stdin.setRawMode === "function") {
    try {
      stdin.setRawMode(false);
    } catch {
      // Stdin may already be closed or detached; still restore stdout below.
    }
  }
  try {
    stdout.write("\x1b[0m\x1b[?25h\x1b[?1049l");
  } catch {
    // Ignore write errors on an already-closed stdout.
  }
}

export interface RunStats {
  readonly frameMs: number;
  readonly frames: number;
  readonly bytes: number;
  readonly tickingMs: number;
  readonly wallMs: number;
  readonly cpuMs: number;
}

export function formatRunStats(stats: RunStats): string {
  const fps = stats.tickingMs > 0 ? (stats.frames / stats.tickingMs) * 1000 : 0;
  const cpuPct = stats.wallMs > 0 ? (stats.cpuMs / stats.wallMs) * 100 : 0;
  return (
    `target ${1000 / stats.frameMs} fps, drawn ${stats.frames} frames (${fps.toFixed(1)}/s of play), ` +
    `${stats.bytes} bytes, CPU ${cpuPct.toFixed(2)}% of one core ` +
    `over ${(stats.wallMs / 1000).toFixed(1)} s (${(stats.tickingMs / 1000).toFixed(1)} s of play)`
  );
}
