/** A cell buffer that games draw into. It knows nothing about terminals. */

/** 24-bit `0xRRGGBB`, or `DEFAULT_COLOR` for the terminal's own colour. */
export type Color = number;
export const DEFAULT_COLOR: Color = -1;

export interface Cell {
  ch: string;
  fg: Color;
  bg: Color;
}

/**
 * Only single-column, printable characters may reach the terminal. This drops control
 * characters, bidi overrides and wide characters, because overlay text can come from a peer
 * (docs/ARC-PLAN.md §13.3).
 */
function safeChar(ch: string): string {
  const code = ch.codePointAt(0);
  if (code === undefined) return " ";
  const printable =
    (code >= 0x20 && code <= 0x7e) ||
    (code >= 0xa1 && code <= 0xac) ||
    (code >= 0xae && code <= 0x2ff) ||
    (code >= 0x2500 && code <= 0x25cf);
  return printable ? String.fromCodePoint(code) : "?";
}

export class Canvas {
  readonly width: number;
  readonly height: number;
  private readonly cells: Cell[];

  constructor(width: number, height: number) {
    this.width = width;
    this.height = height;
    this.cells = Array.from({ length: width * height }, () => ({
      ch: " ",
      fg: DEFAULT_COLOR,
      bg: DEFAULT_COLOR,
    }));
  }

  clear(): void {
    for (const cell of this.cells) {
      cell.ch = " ";
      cell.fg = DEFAULT_COLOR;
      cell.bg = DEFAULT_COLOR;
    }
  }

  get(x: number, y: number): Readonly<Cell> | undefined {
    if (x < 0 || y < 0 || x >= this.width || y >= this.height) return undefined;
    return this.cells[y * this.width + x];
  }

  /** Writes one cell. Positions outside the canvas are ignored. */
  set(x: number, y: number, ch: string, fg = DEFAULT_COLOR, bg = DEFAULT_COLOR): void {
    if (x < 0 || y < 0 || x >= this.width || y >= this.height) return;
    const cell = this.cells[y * this.width + x];
    if (!cell) return;
    cell.ch = safeChar(ch);
    cell.fg = fg;
    cell.bg = bg;
  }

  text(x: number, y: number, value: string, fg = DEFAULT_COLOR): void {
    let column = x;
    for (const ch of value) {
      this.set(column, y, ch, fg);
      column += 1;
    }
  }

  /** Sets one half-block pixel. The pixel grid is `width` by `height * 2`. */
  pixel(x: number, py: number, color: Color): void {
    const y = Math.floor(py / 2);
    const cell = this.get(x, y);
    if (!cell) return;
    let top = DEFAULT_COLOR;
    let bottom = DEFAULT_COLOR;
    let hasTop = false;
    let hasBottom = false;
    if (cell.ch === "█") {
      top = bottom = cell.fg;
      hasTop = hasBottom = true;
    } else if (cell.ch === "▀") {
      top = cell.fg;
      hasTop = true;
      bottom = cell.bg;
      hasBottom = cell.bg !== DEFAULT_COLOR;
    } else if (cell.ch === "▄") {
      bottom = cell.fg;
      hasBottom = true;
    }
    if (py % 2 === 0) {
      top = color;
      hasTop = true;
    } else {
      bottom = color;
      hasBottom = true;
    }
    if (hasTop && hasBottom) {
      if (top === bottom) this.set(x, y, "█", top);
      else this.set(x, y, "▀", top, bottom);
    } else if (hasTop) {
      this.set(x, y, "▀", top);
    } else {
      this.set(x, y, "▄", bottom);
    }
  }

  /** Draws a pixel sprite: every character other than `.` is a lit pixel. */
  sprite(x: number, py: number, rows: readonly string[], color: Color): void {
    rows.forEach((row, dy) => {
      for (let dx = 0; dx < row.length; dx += 1) {
        if (row[dx] !== ".") this.pixel(x + dx, py + dy, color);
      }
    });
  }

  /** The characters only, one string per row. */
  toLines(): string[] {
    const lines: string[] = [];
    for (let y = 0; y < this.height; y += 1) {
      let line = "";
      for (let x = 0; x < this.width; x += 1) line += this.get(x, y)?.ch ?? " ";
      lines.push(line);
    }
    return lines;
  }
}
