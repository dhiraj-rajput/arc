/** Terminal harness: plays a game without the TUI. */
import os from "node:os";
import path from "node:path";
import { parseArgs } from "node:util";
import { playGame } from "./runner.js";

const USAGE = `usage: play [dino|snake] [options]
  --seed <n>       fixed random seed
  --wrap           snake: wrap around the edges
  --data-dir <dir> where highscores.json lives (default: $ARC_DATA_DIR or ~/.arc)
  --ascii          ASCII glyphs only
  --simulate       fake transfer events: o offer, e error, t complete, f failed
  --stats          print frame rate and CPU use on exit`;

function main(): void {
  const { values, positionals } = parseArgs({
    allowPositionals: true,
    options: {
      seed: { type: "string" },
      wrap: { type: "boolean", default: false },
      "data-dir": { type: "string" },
      ascii: { type: "boolean", default: false },
      simulate: { type: "boolean", default: false },
      stats: { type: "boolean", default: false },
      help: { type: "boolean", default: false },
    },
  });
  const name = positionals[0] ?? "dino";
  const seed = values.seed === undefined ? Date.now() >>> 0 : Number(values.seed);
  if (values.help || (name !== "dino" && name !== "snake") || !Number.isInteger(seed)) {
    console.log(USAGE);
    process.exitCode = values.help ? 0 : 2;
    return;
  }
  if (!process.stdin.isTTY || !process.stdout.isTTY) {
    console.error("The games need an interactive terminal.");
    process.exitCode = 2;
    return;
  }
  void playGame(name, {
    seed,
    wrap: values.wrap,
    ascii: values.ascii,
    simulate: values.simulate,
    stats: values.stats,
    dataDir: values["data-dir"] ?? (process.env.ARC_DATA_DIR || path.join(os.homedir(), ".arc")),
  });
}

main();
