import { EventEmitter } from "node:events";
import { performance } from "node:perf_hooks";
import { Writable } from "node:stream";
import { render, Text } from "ink";
import React, { useEffect, useState } from "react";

const COLS = 80;
const ROWS = 24;
const TARGET_FPS = 30;
const FRAME_INTERVAL_MS = 1000 / TARGET_FPS;
const FRAME_COUNT = Number.parseInt(process.env.SPIKE_FRAMES ?? "120", 10);

class MockTtyWritable extends Writable {
  columns = COLS;
  rows = ROWS;
  isTTY = true;
  bytesWritten = 0;
  writes = 0;

  _write(chunk, _encoding, callback) {
    this.bytesWritten += Buffer.byteLength(chunk);
    this.writes += 1;
    callback();
  }

  getColorDepth() {
    return 24;
  }

  hasColors() {
    return true;
  }
}

class MockStdin extends EventEmitter {
  isTTY = true;
  setRawMode() {
    return this;
  }
  resume() {
    return this;
  }
  pause() {
    return this;
  }
  ref() {
    return this;
  }
  unref() {
    return this;
  }
  read() {
    return null;
  }
}

function buildFrameCells(frameIdx) {
  const cells = new Array(COLS * ROWS);
  const groundRow = 20;
  const dinoX = 12;
  const jumpOffset = Math.round(Math.abs(Math.sin(frameIdx * 0.2)) * 4);
  const dinoY = groundRow - 1 - jumpOffset;
  const cactusX = COLS - 1 - ((frameIdx * 2) % COLS);

  for (let y = 0; y < ROWS; y += 1) {
    for (let x = 0; x < COLS; x += 1) {
      const idx = y * COLS + x;
      const r = Math.min(255, 18 + y * 4 + ((x + frameIdx) % 24));
      const g = Math.min(255, 24 + y * 3);
      const b = Math.min(255, 48 + ((x * 2 + frameIdx) % 40));

      if (x === dinoX && (y === dinoY || y === dinoY - 1)) {
        cells[idx] = { ch: y === dinoY ? "▄" : "▀", fg: [80, 250, 123], bg: [r, g, b] };
      } else if (x === cactusX && (y === groundRow - 1 || y === groundRow - 2)) {
        cells[idx] = { ch: "█", fg: [255, 85, 85], bg: [r, g, b] };
      } else if (y === groundRow) {
        cells[idx] = { ch: "▀", fg: [241, 250, 140], bg: [28, 30, 42] };
      } else if (y > groundRow) {
        cells[idx] = {
          ch: (x + frameIdx) % 7 === 0 ? "·" : " ",
          fg: [98, 114, 164],
          bg: [20, 22, 30],
        };
      } else {
        cells[idx] = { ch: " ", fg: [248, 248, 242], bg: [r, g, b] };
      }
    }
  }
  return cells;
}

function cellsToAnsiText(cells) {
  const lines = new Array(ROWS);
  for (let y = 0; y < ROWS; y += 1) {
    let line = "";
    for (let x = 0; x < COLS; x += 1) {
      const cell = cells[y * COLS + x];
      const [fr, fg, fb] = cell.fg;
      const [br, bg, bb] = cell.bg;
      line += `\x1b[38;2;${fr};${fg};${fb};48;2;${br};${bg};${bb}m${cell.ch}`;
    }
    lines[y] = `${line}\x1b[0m`;
  }
  return lines.join("\n");
}

function summarizeDurations(samplesMs, wallMs, cpuDeltaUs, bytesWritten, writes) {
  const sorted = [...samplesMs].sort((a, b) => a - b);
  const at = (q) => sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * q))] ?? 0;
  const cpuTotalUs = cpuDeltaUs.user + cpuDeltaUs.system;
  const cpuPercent = wallMs > 0 ? (cpuTotalUs / (wallMs * 1000)) * 100 : 0;
  const rssMb = process.memoryUsage().rss / (1024 * 1024);

  return {
    frames: samplesMs.length,
    wallMs: Number(wallMs.toFixed(1)),
    medianFrameMs: Number(at(0.5).toFixed(3)),
    p95FrameMs: Number(at(0.95).toFixed(3)),
    maxFrameMs: Number((sorted[sorted.length - 1] ?? 0).toFixed(3)),
    cpuPercentOfOneCore: Number(cpuPercent.toFixed(2)),
    bytesWritten,
    writes,
    rssMb: Number(rssMb.toFixed(2)),
  };
}

async function benchInkText() {
  const stdout = new MockTtyWritable();
  const stdin = new MockStdin();
  const samples = [];
  let finishedResolve;
  const finished = new Promise((resolve) => {
    finishedResolve = resolve;
  });

  function CanvasApp() {
    const [frame, setFrame] = useState(0);

    useEffect(() => {
      let current = 0;
      const timer = setInterval(() => {
        current += 1;
        if (current >= FRAME_COUNT) {
          clearInterval(timer);
          finishedResolve();
          return;
        }
        setFrame(current);
      }, FRAME_INTERVAL_MS);

      return () => clearInterval(timer);
    }, []);

    const t0 = performance.now();
    const cells = buildFrameCells(frame);
    const content = cellsToAnsiText(cells);
    samples.push(performance.now() - t0);

    return React.createElement(Text, null, content);
  }

  const cpuStart = process.cpuUsage();
  const wallStart = performance.now();
  const instance = render(React.createElement(CanvasApp), {
    stdout,
    stdin,
    patchConsole: false,
    exitOnCtrlC: false,
    maxFps: TARGET_FPS,
  });

  await finished;
  const wallMs = performance.now() - wallStart;
  const cpuDelta = process.cpuUsage(cpuStart);
  instance.unmount();

  return summarizeDurations(samples, wallMs, cpuDelta, stdout.bytesWritten, stdout.writes);
}

async function benchImperativeDiff() {
  const stdout = new MockTtyWritable();
  const samples = [];
  let prevCells = null;

  const cpuStart = process.cpuUsage();
  const wallStart = performance.now();

  for (let frame = 0; frame < FRAME_COUNT; frame += 1) {
    const t0 = performance.now();
    const nextCells = buildFrameCells(frame);
    let out = "\x1b[?2026h";

    for (let y = 0; y < ROWS; y += 1) {
      for (let x = 0; x < COLS; x += 1) {
        const idx = y * COLS + x;
        const next = nextCells[idx];
        const prev = prevCells ? prevCells[idx] : null;
        if (
          prev &&
          prev.ch === next.ch &&
          prev.fg[0] === next.fg[0] &&
          prev.fg[1] === next.fg[1] &&
          prev.fg[2] === next.fg[2] &&
          prev.bg[0] === next.bg[0] &&
          prev.bg[1] === next.bg[1] &&
          prev.bg[2] === next.bg[2]
        ) {
          continue;
        }
        const [fr, fg, fb] = next.fg;
        const [br, bg, bb] = next.bg;
        out += `\x1b[${y + 1};${x + 1}H\x1b[38;2;${fr};${fg};${fb};48;2;${br};${bg};${bb}m${next.ch}`;
      }
    }
    out += "\x1b[0m\x1b[?2026l";
    stdout.write(out);
    prevCells = nextCells;
    samples.push(performance.now() - t0);

    await new Promise((r) => setTimeout(r, FRAME_INTERVAL_MS));
  }

  const wallMs = performance.now() - wallStart;
  const cpuDelta = process.cpuUsage(cpuStart);
  return summarizeDurations(samples, wallMs, cpuDelta, stdout.bytesWritten, stdout.writes);
}

const inkResult = await benchInkText();
const diffResult = await benchImperativeDiff();

console.log(
  JSON.stringify(
    {
      env: {
        node: process.version,
        platform: process.platform,
        arch: process.arch,
        canvas: `${COLS}x${ROWS}`,
        targetFps: TARGET_FPS,
      },
      inkText: inkResult,
      imperativeSynchronizedDiff: diffResult,
    },
    null,
    2,
  ),
);
